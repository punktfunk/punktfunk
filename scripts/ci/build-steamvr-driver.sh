#!/bin/sh
# Build the SteamVR driver folder at <out-dir> from this checkout, then check it.
#
# The library is linked for glibc 2.31, the floor of Steam's runtime container, whatever glibc
# the builder has: zig is the linker, so no libgcc_s or libstdc++ comes along either. Each
# package job builds the driver itself, so the driver and the host in one package come from one
# commit. x86_64 only.
#
# Usage: sh scripts/ci/build-steamvr-driver.sh <out-dir>
set -eu
out=${1:?usage: build-steamvr-driver.sh <out-dir>}
cd "$(dirname "$0")/../.."
sh ci/install-zig.sh

# Jobs point the C and C++ compilers at sccache; the shim must be compiled by zig's.
unset CC_x86_64_unknown_linux_gnu CXX_x86_64_unknown_linux_gnu
# Its own target directory: this build must not touch the release tree the jobs cache.
CARGO_TARGET_DIR=${PF_STEAMVR_TARGET_DIR:-${TMPDIR:-/tmp}/pf-steamvr-target}
export CARGO_TARGET_DIR
# cargo-zigbuild asks `rustc` for its version through sccache. Given rustup's proxy, sccache runs
# `rustc +stable`, and rustup downloads that whole toolchain. Arch has no rustup.
if [ -z "${RUSTC:-}" ] && command -v rustup >/dev/null; then
  RUSTC=$(rustup which rustc)
  export RUSTC
fi
cargo zigbuild --locked --release -p punktfunk-vr-driver --target x86_64-unknown-linux-gnu.2.31

rm -rf "$out"
install -Dm0644 drivers/steamvr/driver.vrdrivermanifest "$out/driver.vrdrivermanifest"
install -Dm0644 "$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release/libdriver_punktfunk.so" \
  "$out/bin/linux64/driver_punktfunk.so"
cp -R drivers/steamvr/resources "$out/"
chmod -R u=rwX,go=rX "$out"
sh scripts/ci/check-steamvr-driver.sh "$out"
