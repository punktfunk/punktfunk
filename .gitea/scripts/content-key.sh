#!/bin/sh
# Prints a builder image's content key: ck-<12 hex of what the image is built from><suffix>.
# usage: content-key.sh DOCKERFILE CONTEXT [SUFFIX] [BASE-KEY]
# The inputs are the Dockerfile, each file it COPYs from CONTEXT, and rust-toolchain.toml when
# the Dockerfile names RUST_TOOLCHAIN. BASE-KEY is the key of a FROM image this workflow builds.
# A COPY over several lines or in brackets, and a source that is not one committed path, fail
# the script: a key that misses an input leaves a stale image under a fresh tag.
set -euf
df=$1 ctx=$2 suffix=${3:-} base=${4:-}
paths=$df
for src in $(awk '/^(COPY|ADD)[ \t]/ && !/--from=/ { if (/\\$|\[/) print "\\"; n = 0; for (i = 2; i <= NF; i++) if ($i !~ /^--/) a[++n] = $i; for (i = 1; i < n; i++) print a[i] }' "$df"); do
  case $src in
    *[*?[\\]* | . | /* | *://*) echo "content-key: COPY source '$src' in $df is not one plain path" >&2; exit 1 ;;
  esac
  case $ctx in . ) paths="$paths $src" ;; *) paths="$paths $ctx/$src" ;; esac
done
grep -q RUST_TOOLCHAIN "$df" && paths="$paths rust-toolchain.toml"
# ls-tree carries each file's mode as well as its content: COPY keeps the executable bit.
inputs=$base
for path in $paths; do
  entry=$(git ls-tree HEAD -- "$path")
  [ -n "$entry" ] || { echo "content-key: $path, named by $df, is not committed" >&2; exit 1; }
  inputs="$inputs
$entry"
done
echo "ck-$(echo "$inputs" | sha256sum | cut -c1-12)$suffix"
