#!/bin/sh
# Check a built SteamVR driver folder: the library vrserver loads, the manifest beside it, and the
# controller files SteamVR reads from resources.
#
# vrserver runs in Steam's runtime container (Debian 11, glibc 2.31) beside its own C++
# libraries. The driver exports HmdDriverFactory alone, needs libc, libdl and libpthread, and
# binds no symbol newer than glibc 2.31. A build that took its libgcc_s, libstdc++ or glibc from
# the builder fails here instead of on a user's machine.
#
#   check-steamvr-driver.sh <folder>    bin/linux64/driver_punktfunk.so, with driver.vrdrivermanifest
#                                       and resources equal to the checkout's: plain files, each in
#                                       payload.txt, and no empty folder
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
  odd=$(find "$1/" ! -type f ! -type d)
  [ -z "$odd" ] || { echo "neither a file nor a folder: $odd" >&2; rc=1; }
  empty=$(find "$1/" -type d -empty)
  [ -z "$empty" ] || { echo "empty folder: $empty" >&2; rc=1; }
  cmp "$ROOT/drivers/steamvr/driver.vrdrivermanifest" "$manifest" >&2 ||
    { echo "$manifest is not drivers/steamvr/driver.vrdrivermanifest" >&2; rc=1; }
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
  diff -r "$ROOT/drivers/steamvr/resources" "$1/resources" >&2 || { echo "$1/resources is not drivers/steamvr/resources" >&2; rc=1; }
  for file in $(cd "$1" && find . -type f); do
    grep -qxF "host usr/lib/punktfunk/steamvr/${file#./}" "$ROOT/packaging/linux/payload.txt" ||
      { echo "packaging/linux/payload.txt does not list ${file#./}" >&2; rc=1; }
  done
  return $rc
}

# fixture <dir> [cc flag ...]: a folder around a one-function library built with the given flags.
fixture() {
  dir=$1; shift
  mkdir -p "$dir/bin/linux64"
  cp -R "$ROOT/drivers/steamvr/driver.vrdrivermanifest" "$ROOT/drivers/steamvr/resources" "$dir/"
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
  fixture "$WORK/bare" -Wl,--version-script="$WORK/one.map"
  rm "$WORK/bare/resources/input/playstation_vr2_sense_profile.json"
  must_fail "is not drivers/steamvr/resources" "$WORK/bare"
  rm -r "$WORK/bare/resources"
  must_fail "is not drivers/steamvr/resources" "$WORK/bare"
  fixture "$WORK/more" -Wl,--version-script="$WORK/one.map"
  echo text > "$WORK/more/unlisted.json"
  must_fail "does not list unlisted.json" "$WORK/more"
  fixture "$WORK/dir" -Wl,--version-script="$WORK/one.map"
  mkdir "$WORK/dir/resources/extra"
  must_fail "empty folder" "$WORK/dir"
  # A link is refused where it leads to the right files too: the package would not hold them.
  resources=$ROOT/drivers/steamvr/resources
  profile=input/playstation_vr2_sense_profile.json
  fixture "$WORK/links" -Wl,--version-script="$WORK/one.map"
  ln -s "$resources/$profile" "$WORK/links/extra.json"
  must_fail "neither a file nor a folder" "$WORK/links"
  rm "$WORK/links/extra.json"
  ln -sf "$resources/$profile" "$WORK/links/resources/$profile"
  must_fail "neither a file nor a folder" "$WORK/links"
  rm -r "$WORK/links/resources"
  ln -s "$resources" "$WORK/links/resources"
  must_fail "neither a file nor a folder" "$WORK/links"
  fixture "$WORK/off" -Wl,--version-script="$WORK/one.map"
  sed 's/"alwaysActivate": true/"alwaysActivate": false/' "$ROOT/drivers/steamvr/driver.vrdrivermanifest" > "$WORK/off/driver.vrdrivermanifest"
  must_fail "is not drivers/steamvr/driver.vrdrivermanifest" "$WORK/off"
  { cat "$ROOT/drivers/steamvr/driver.vrdrivermanifest"; echo ,; } > "$WORK/off/driver.vrdrivermanifest"
  must_fail "is not drivers/steamvr/driver.vrdrivermanifest" "$WORK/off"
  echo "check-steamvr-driver self-test ok"
}

case ${1:-} in
  --self-test) self_test ;;
  '') echo "usage: check-steamvr-driver.sh <folder> | --self-test" >&2; exit 2 ;;
  *) check "$1" && echo "check-steamvr-driver: $1 ok" ;;
esac
