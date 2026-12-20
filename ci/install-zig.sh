#!/bin/sh
# Install the zig and cargo-zigbuild pinned in ci/zig.env to /usr/local, each checked by SHA-256.
#
# The builder images run this at build time. A job runs it again because it may be on the previous
# image; with both pins already on PATH it only prints their versions.
#
# Usage: sh ci/install-zig.sh   (needs curl, tar and sha256sum; xz is added on a Debian base)
set -eu
. "$(dirname "$0")/zig.env"

command -v xz >/dev/null || { apt-get update -qq && apt-get install -y -qq --no-install-recommends xz-utils; }

if [ "$(zig version 2>/dev/null || true)" != "$ZIG_VERSION" ]; then
  dir=$(mktemp -d)
  curl -fsSL --retry 5 --retry-all-errors -o "$dir/zig.tar.xz" \
    "https://ziglang.org/download/$ZIG_VERSION/zig-x86_64-linux-$ZIG_VERSION.tar.xz"
  echo "$ZIG_SHA  $dir/zig.tar.xz" | sha256sum -c -
  rm -rf "/usr/local/lib/zig-$ZIG_VERSION"
  mkdir -p "/usr/local/lib/zig-$ZIG_VERSION"
  tar -xJf "$dir/zig.tar.xz" -C "/usr/local/lib/zig-$ZIG_VERSION" --strip-components=1
  ln -sf "/usr/local/lib/zig-$ZIG_VERSION/zig" /usr/local/bin/zig
  rm -rf "$dir"
fi

if [ "$(cargo-zigbuild --version 2>/dev/null | awk '{print $2}')" != "$CARGO_ZIGBUILD_VERSION" ]; then
  dir=$(mktemp -d)
  curl -fsSL --retry 5 --retry-all-errors -o "$dir/czb.tar.xz" \
    "https://github.com/rust-cross/cargo-zigbuild/releases/download/v$CARGO_ZIGBUILD_VERSION/cargo-zigbuild-x86_64-unknown-linux-musl.tar.xz"
  echo "$CARGO_ZIGBUILD_SHA  $dir/czb.tar.xz" | sha256sum -c -
  tar -xJf "$dir/czb.tar.xz" -C "$dir" --strip-components=1 --wildcards '*/cargo-zigbuild'
  install -m0755 "$dir/cargo-zigbuild" /usr/local/bin/cargo-zigbuild
  rm -rf "$dir"
fi
echo "zig $(zig version), $(cargo-zigbuild --version)"
