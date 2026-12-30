#!/bin/sh
# Put the pinned prebuilt Skia where SKIA_BINARIES_URL=file:///opt/skia-binaries/… reads it.
#
# skia-bindings otherwise fetches ~19 MB from github.com in its build script on every cold
# compile, and a failed fetch falls through to a from-source build these images cannot run.
# The builder images run this at build time. A job runs it again because it may be on the
# previous image; with the archives present it only checks their digests.
#
# Bump the pins with skia-safe in crates/client/pf-console-ui/Cargo.toml. Same archives and sums as
# packaging/flatpak/io.unom.punktfunk.yml and packaging/nix/packages.nix.
#
# Usage: sh ci/skia-binaries.sh <target-triple>...
# `<target-triple>/cpu` is the archive without a GPU backend, for the Kodi client.
# SKIA_BINARIES_DIR is another folder than /opt/skia-binaries, for the Windows runner.
set -e

VERSION=0.158.0
KEY=92f4495fa0fd94959e3b
FEATURES=ganesh-jpegd-jpege-pdf-textlayout-vulkan
DEST=${SKIA_BINARIES_DIR:-/opt/skia-binaries}

# A newer skia-bindings wants archives nobody pinned; stop before cargo falls back to a source build.
if [ -f Cargo.lock ] && ! grep -A1 '^name = "skia-bindings"$' Cargo.lock | grep -qx "version = \"$VERSION\""; then
  echo "::error::Cargo.lock no longer resolves skia-bindings $VERSION. Update the pins in ci/skia-binaries.sh."
  exit 1
fi

mkdir -p "$DEST"
for want in "$@"; do
  triple=${want%/cpu}
  features=$FEATURES
  url=https://github.com/rust-skia/skia-binaries/releases/download/$VERSION
  case $want in
    x86_64-unknown-linux-gnu) sha=ecf807d76752d141f3c2ba2d00da72011b6d99382cd9b954a512a1ddb6e1fb01 ;;
    aarch64-unknown-linux-gnu) sha=de0dd2a85506e52349d10bbee0832d4dfc8a7783f5208950f5da476e2e75095c ;;
    aarch64-unknown-linux-gnu/cpu)
      sha=2dad2b6a3135a46cf8116babf6aef3d01d1f028168986a7f3a4cdbf89f633a36
      features=jpegd-jpege-pdf-textlayout ;;
    x86_64-pc-windows-msvc) sha=8d8618ba3e8763844f87792f80988ac702d3bab0b3e3ba77f6f6c1a058cc3ab2 ;;
    aarch64-pc-windows-msvc) sha=63714412a9e983b0228e3374c58608c1edc92301f321e53c1aee2cce93b064ea ;;
    # rust-skia's wasm archive uses emscripten exceptions, which Rust's wasm std cannot link.
    # This one is built with -fwasm-exceptions by punktfunk/client-web's build.sh.
    wasm32-unknown-emscripten)
      sha=a64815c995701c7491f0d0492666b5c9557777da64ffbd9529681831ca05fd50
      features=ganesh-gl-jpegd-jpege-pdf-textlayout
      url=https://git.unom.io/api/packages/unom/generic/skia-binaries/$VERSION ;;
    *) echo "no Skia pin for $want" >&2; exit 1 ;;
  esac
  name=skia-binaries-$KEY-$triple-$features.tar.gz
  if echo "$sha  $DEST/$name" | sha256sum -c --quiet >/dev/null 2>&1; then
    echo "$name present"
    continue
  fi
  curl -fsSL --retry 10 --retry-delay 10 --retry-all-errors -o "$DEST/$name.part" \
    "$url/$name"
  echo "$sha  $DEST/$name.part" | sha256sum -c --quiet
  mv "$DEST/$name.part" "$DEST/$name"
  echo "$name fetched"
done
