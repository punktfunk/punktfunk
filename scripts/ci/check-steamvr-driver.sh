#!/bin/sh
# Check a built SteamVR driver folder: the library vrserver loads and the manifest beside it.
#
# vrserver runs in Steam's runtime container (Debian 11, glibc 2.31) beside its own C++
# libraries. The driver exports HmdDriverFactory alone, needs libc, libdl and libpthread, and
# binds no symbol newer than glibc 2.31. A build that took its libgcc_s, libstdc++ or glibc from
# the builder fails here instead of on a user's machine.
#
#   check-steamvr-driver.sh <folder>    driver.vrdrivermanifest and bin/linux64/driver_punktfunk.so
#   check-steamvr-driver.sh --self-test
#
# PF_STEAMVR_GLIBC_MAX sets the newest glibc version a symbol may bind. Default 2.31.
set -eu
export LC_ALL=C
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
GLIBC_MAX=${PF_STEAMVR_GLIBC_MAX:-2.31}
NEEDED_OK=" libc.so.6 libdl.so.2 libpthread.so.0 ld-linux-x86-64.so.2 "

# check <folder>: each broken rule on stderr, status 1 when there is one.
check() {
  so=$1/bin/linux64/driver_punktfunk.so
  manifest=$1/driver.vrdrivermanifest
  rc=0
  [ -f "$manifest" ] || { echo "no $manifest" >&2; return 1; }
  header=$(readelf -h "$so" 2>/dev/null) || { echo "$so is missing or not an ELF file" >&2; return 1; }
  case $header in
    *ELF64*DYN*X86-64*) ;;
    *) echo "$so is not an x86-64 shared object" >&2; rc=1 ;;
  esac
  syms=$(readelf --dyn-syms -W "$so")
  exported=$(echo "$syms" | awk '$1 ~ /^[0-9]+:$/ && $7 != "UND" && $5 != "LOCAL" { sub(/@.*/, "", $8); print $8 }' | tr '\n' ' ')
  [ "$exported" = "HmdDriverFactory " ] || { echo "$so exports '$exported', not HmdDriverFactory alone" >&2; rc=1; }
  for lib in $(readelf -d "$so" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p'); do
    case $NEEDED_OK in
      *" $lib "*) ;;
      *) echo "$so needs $lib; the driver may link libc, libdl and libpthread only" >&2; rc=1 ;;
    esac
  done
  newest=$(echo "$syms" | grep -o 'GLIBC_[0-9][0-9.]*' | sed 's/GLIBC_//' | sort -V | tail -n 1)
  if [ -n "$newest" ] && [ "$(printf '%s\n%s\n' "$newest" "$GLIBC_MAX" | sort -V | tail -n 1)" != "$GLIBC_MAX" ]; then
    echo "$so binds glibc $newest; the runtime has $GLIBC_MAX" >&2
    rc=1
  fi
  want=$(sed -n 's/^const DRIVER_NAME: &str = "\(.*\)";/\1/p' "$ROOT/crates/host/punktfunk-host/src/native/stream/vr/steamvr.rs")
  have=$(sed -n 's/.*"name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$manifest")
  [ -n "$want" ] && [ "$have" = "$want" ] || { echo "$manifest names '$have'; the host looks for '$want'" >&2; rc=1; }
  return $rc
}

# fixture <dir> [cc flag ...]: a folder around a one-function library built with the given flags.
fixture() {
  dir=$1; shift
  mkdir -p "$dir/bin/linux64"
  cp "$ROOT/drivers/steamvr/driver.vrdrivermanifest" "$dir/"
  cc -shared -fPIC -o "$dir/bin/linux64/driver_punktfunk.so" "$WORK/f.c" "$@"
}

# must_fail <rule> <folder>: the check fails and its message names <rule>.
must_fail() {
  if out=$(check "$2" 2>&1); then echo "self-test: '$1' passed" >&2; exit 1; fi
  case $out in *"$1"*) ;; *) echo "self-test: '$1' failed with: $out" >&2; exit 1 ;; esac
}

self_test() {
  [ "$(uname -m)" = x86_64 ] || { echo "check-steamvr-driver self-test skipped: x86_64 only"; return 0; }
  WORK=$(mktemp -d)
  trap 'rm -rf "$WORK"' EXIT
  printf '%s\n' '#include <stdlib.h>' 'int other(void) { return 1; }' \
    'void *HmdDriverFactory(const char *n, int *c) { (void)c; return getenv(n); }' > "$WORK/f.c"
  printf '%s\n' '{ global: HmdDriverFactory; local: *; };' > "$WORK/one.map"
  printf '%s\n' '{ global: HmdDriverFactory; other; local: *; };' > "$WORK/two.map"
  fixture "$WORK/good" -Wl,--version-script="$WORK/one.map"
  check "$WORK/good"
  fixture "$WORK/export" -Wl,--version-script="$WORK/two.map"
  must_fail "not HmdDriverFactory alone" "$WORK/export"
  fixture "$WORK/needed" -Wl,--version-script="$WORK/one.map" -Wl,--no-as-needed -lm
  must_fail "needs libm.so.6" "$WORK/needed"
  GLIBC_MAX=1.0
  must_fail "binds glibc" "$WORK/good"
  GLIBC_MAX=2.31
  sed 's/"punktfunk"/"other"/' "$WORK/good/driver.vrdrivermanifest" > "$WORK/m" && cp "$WORK/m" "$WORK/good/driver.vrdrivermanifest"
  must_fail "the host looks for" "$WORK/good"
  fixture "$WORK/gone" -Wl,--version-script="$WORK/one.map"
  echo text > "$WORK/gone/bin/linux64/driver_punktfunk.so"
  must_fail "not an ELF file" "$WORK/gone"
  echo "check-steamvr-driver self-test ok"
}

case ${1:-} in
  --self-test) self_test ;;
  '') echo "usage: check-steamvr-driver.sh <folder> | --self-test" >&2; exit 2 ;;
  *) check "$1" && echo "check-steamvr-driver: $1 ok" ;;
esac
