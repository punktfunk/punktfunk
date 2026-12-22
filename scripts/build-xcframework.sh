#!/usr/bin/env bash
# Build PunktfunkCore.xcframework for the Apple clients — run ON A MAC with Xcode + rustup.
#
#   rustup target add aarch64-apple-darwin x86_64-apple-darwin # + aarch64-apple-ios{,-sim} for iOS
#   bash scripts/build-xcframework.sh
#
# Output: clients/apple/PunktfunkCore.xcframework (consumed by clients/apple/Package.swift).
# The library is clients/apple/native: the C ABI (punktfunk-ffi) WITH the `quic` feature (the
# punktfunk/1 connection API), so the bundled header gets PUNKTFUNK_FEATURE_QUIC pre-defined, plus
# the Skia console (`punktfunk_console.h`).
set -euo pipefail
cd "$(dirname "$0")/.."
# CI points CARGO_TARGET_DIR at a dir that outlives the job (scripts/ci/mac-cargo-target.sh).
TARGET_DIR="${CARGO_TARGET_DIR:-target}"

# The macOS library is universal: Apple silicon and Intel. Simulators stay arm64-only.
# MAC_TARGETS=aarch64-apple-darwin builds a library for Apple silicon alone.
read -ra TARGETS_MAC <<< "${MAC_TARGETS:-aarch64-apple-darwin x86_64-apple-darwin}"
# Extra cargo features for the macOS slices alone. `hands` also needs PF_HANDS_LIB_DIR.
MAC_FEATURES="${MAC_FEATURES:-}"
BUILD_IOS="${BUILD_IOS:-0}" # BUILD_IOS=1 adds iOS device + simulator slices (rustup targets aarch64-apple-ios{,-sim})
BUILD_TVOS="${BUILD_TVOS:-0}" # BUILD_TVOS=1 adds tvOS slices, std built from rust-src with $NIGHTLY
BUILD_VISIONOS="${BUILD_VISIONOS:-0}" # BUILD_VISIONOS=1 adds visionOS slices, same $NIGHTLY

# The one place the nightly toolchain is named — .gitea/workflows/apple.yml reads this line, so keep
# the shape. Pinned: a floating `nightly` swaps the compiler under a TestFlight build with no
# commit. Install with: rustup toolchain install $NIGHTLY --profile minimal --component rust-src
NIGHTLY=nightly-2026-08-11

# Toolchain resolution. Cargo's HOST artifacts (proc-macros, build scripts) are loaded by
# the RUNNING OS, so a beta Xcode's ld must not link them. CLT ships no iOS/tvOS SDKs.
# Resolution: a NON-BETA full Xcode for everything; with only a beta installed, macOS
# slices build against CLT and iOS/tvOS slices are refused.
pick_nonbeta_xcode() {
    local app
    for app in /Applications/Xcode.app /Applications/Xcode*.app; do
        case "$app" in *[Bb]eta*) continue ;; esac
        [ -x "$app/Contents/Developer/usr/bin/xcodebuild" ] && { echo "$app/Contents/Developer"; return; }
    done
}
case "${DEVELOPER_DIR:-}" in *[Bb]eta*) unset DEVELOPER_DIR ;; esac # never let a beta in via env
if [[ -z "${DEVELOPER_DIR:-}" ]]; then
    DEFAULT_DIR="$(xcode-select -p 2>/dev/null || true)"
    case "$DEFAULT_DIR" in
    *[Bb]eta*|*CommandLineTools*|'')
        NONBETA="$(pick_nonbeta_xcode || true)"
        if [[ -n "$NONBETA" ]]; then
            export DEVELOPER_DIR="$NONBETA"
        elif [[ "$BUILD_IOS$BUILD_TVOS$BUILD_VISIONOS" == *1* ]]; then
            echo "ERROR: iOS/tvOS/visionOS slices need a full NON-BETA Xcode in /Applications" >&2
            echo "       (CLT has no iOS SDK; a beta's ld breaks host proc-macro dylibs)." >&2
            exit 1
        elif [[ "$DEFAULT_DIR" != *CommandLineTools* ]]; then
            echo "ERROR: xcode-select default is a beta (or missing) and no non-beta Xcode/CLT" >&2
            echo "       fallback exists — install CLT or a release Xcode." >&2
            exit 1
        fi
        # else: the default IS CLT — dyld-safe for the mac slices; deliberately leave the
        # env untouched (an EXPLICIT DEVELOPER_DIR=<CLT> export trips xcrun's Xcode
        # license check when a full Xcode is also installed).
        ;;
    esac # a non-beta xcode-select default is fine as-is
fi

# Proc-macros are dylibs the running OS loads. With chained fixups — on at any deployment
# target >= 12, which the mac slices set — Xcode 27's ld writes one macOS 27 refuses
# ("mis-aligned LINKEDIT string pool", reported by cargo as E0463), so host links go without.
# The linker file lives in the target dir. Cargo fingerprints its path, not its contents, so an
# edit to HOST_LINKER_SH needs a fresh target dir.
HOST_LINKER="$(mkdir -p "$TARGET_DIR" && cd "$TARGET_DIR" && pwd)/proc-macro-linker"
HOST_LINKER_SH='#!/bin/sh
exec cc -Wl,-no_fixup_chains "$@"'
if [[ "$(cat "$HOST_LINKER" 2>/dev/null)" != "$HOST_LINKER_SH" ]]; then
    printf '%s\n' "$HOST_LINKER_SH" > "$HOST_LINKER"
    chmod +x "$HOST_LINKER"
fi
# Both host triples, so an Apple-silicon or an Intel runner links its host artifacts through it.
export CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER="$HOST_LINKER"
export CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER="$HOST_LINKER"

# Skia for the console comes as prebuilt archives keyed by target + features. skia-bindings
# downloads with no content check and, when no archive matches, builds Skia from source for
# hours without failing. So it only ever reads files verified here against these digests.
# The tvOS and visionOS archives are ours (scripts/skia-apple/), the rest rust-skia's; re-derive
# all eight on every skia-safe bump. A SKIA_BINARIES_URL from the caller skips the check.
SKIA_TAG=0.158.0
SKIA_HASH=92f4495fa0fd94959e3b
SKIA_FEATURES=ganesh-jpegd-jpege-metal-pdf-textlayout
skia_sha256() {
    case "$1" in
    aarch64-apple-darwin) echo e0bb17c7fbdf1d87d4d249b7c6ac75a180bde439bd02bceaaca92eac24704a06 ;;
    x86_64-apple-darwin) echo 786dbaf5b3f797576c09ce0e033007d38aa21df4971778f3ce3ba2e66237bcd2 ;;
    aarch64-apple-ios) echo d67a60c050746392f349560a498216656a2ae8ef156748ba550473e3cafab0b0 ;;
    aarch64-apple-ios-sim) echo 6ee4785cd77ffe61cd4d0d20c4d918f2d190554a7a7aeab5c428f88fc567cc3e ;;
    aarch64-apple-tvos) echo b07aaafc4bcb56758144a7f48b54f3368fff79e621645445dfb0fdbe82368d37 ;;
    aarch64-apple-tvos-sim) echo fc9818c0f013f902ea3c4acacd6f5030047cb5e80baef0d78d394c00da540798 ;;
    aarch64-apple-visionos) echo a6e2639edbebe2823deccaf4f29422eb78dd8f866cbdcd30d05b80906be7e354 ;;
    aarch64-apple-visionos-sim) echo 275900723e1900b5a4ead74d5ef77ef15c7b7f512582df8097bdd7fcaca38569 ;;
    esac
}
SKIA_DIR="$(cd "$TARGET_DIR" && pwd)/skia-binaries"
SKIA_OVERRIDE="${SKIA_BINARIES_URL:-}"
skia_fetch() { # target...
    [[ -n "$SKIA_OVERRIDE" ]] && return
    local t f want
    mkdir -p "$SKIA_DIR"
    for t in "$@"; do
        f="skia-binaries-$SKIA_HASH-$t-$SKIA_FEATURES.tar.gz"
        want="$(skia_sha256 "$t")"
        [[ "$(shasum -a 256 "$SKIA_DIR/$f" 2>/dev/null | cut -d' ' -f1)" == "$want" ]] && continue
        case "$t" in
        *-tvos* | *-visionos*) url="https://git.unom.io/unom/skia-binaries/releases/download/$SKIA_TAG/$f" ;;
        *) url="https://github.com/rust-skia/skia-binaries/releases/download/$SKIA_TAG/$f" ;;
        esac
        curl -fsSL --retry 3 -o "$SKIA_DIR/$f.part" "$url"
        if [[ "$(shasum -a 256 "$SKIA_DIR/$f.part" | cut -d' ' -f1)" != "$want" ]]; then
            echo "ERROR: $url does not match its pinned SHA-256" >&2
            exit 1
        fi
        mv "$SKIA_DIR/$f.part" "$SKIA_DIR/$f"
    done
}
if [[ -n "$SKIA_OVERRIDE" ]]; then
    echo "WARN: SKIA_BINARIES_URL=$SKIA_OVERRIDE — Skia archives are NOT digest-verified" >&2
else
    export SKIA_BINARIES_URL="file://$SKIA_DIR/skia-binaries-{key}.tar.gz"
fi

# Deployment targets must match Package.swift's platforms, or every consumer link emits
# "object file was built for newer macOS version" warnings.
skia_fetch "${TARGETS_MAC[@]}"
for t in "${TARGETS_MAC[@]}"; do
    MACOSX_DEPLOYMENT_TARGET=14.0 cargo build --release -p punktfunk-client-apple --target "$t" \
        ${MAC_FEATURES:+--features "$MAC_FEATURES"}
done
if [[ "$BUILD_IOS" == "1" ]]; then
    skia_fetch aarch64-apple-ios aarch64-apple-ios-sim
    IPHONEOS_DEPLOYMENT_TARGET=17.0 cargo build --release -p punktfunk-client-apple --target aarch64-apple-ios
    IPHONEOS_DEPLOYMENT_TARGET=17.0 cargo build --release -p punktfunk-client-apple --target aarch64-apple-ios-sim
fi
if [[ "$BUILD_TVOS" == "1" ]]; then
    skia_fetch aarch64-apple-tvos aarch64-apple-tvos-sim
    TVOS_DEPLOYMENT_TARGET=17.0 cargo "+$NIGHTLY" build --release -p punktfunk-client-apple \
        -Z build-std=std,panic_abort --target aarch64-apple-tvos
    TVOS_DEPLOYMENT_TARGET=17.0 cargo "+$NIGHTLY" build --release -p punktfunk-client-apple \
        -Z build-std=std,panic_abort --target aarch64-apple-tvos-sim
fi
if [[ "$BUILD_VISIONOS" == "1" ]]; then
    skia_fetch aarch64-apple-visionos aarch64-apple-visionos-sim
    XROS_DEPLOYMENT_TARGET=26.0 cargo "+$NIGHTLY" build --release -p punktfunk-client-apple \
        -Z build-std=std,panic_abort --target aarch64-apple-visionos
    XROS_DEPLOYMENT_TARGET=26.0 cargo "+$NIGHTLY" build --release -p punktfunk-client-apple \
        -Z build-std=std,panic_abort --target aarch64-apple-visionos-sim
fi

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

mkdir -p "$STAGE/macos"
MAC_LIBS=()
for t in "${TARGETS_MAC[@]}"; do MAC_LIBS+=("$TARGET_DIR/$t/release/libpunktfunk_apple.a"); done
lipo -create "${MAC_LIBS[@]}" \
    -output "$STAGE/macos/libpunktfunk_apple.a"

# Headers dir: the generated C headers (core's with the quic API force-enabled) + a modulemap
# so Swift can `import PunktfunkCore`. Regenerated first: no build step writes include/.
cargo run -q -p gen-headers
# PunktfunkShared's String Catalog and L10n.swift, which no Swift build writes either.
bash scripts/gen-l10n-apple.sh
mkdir -p "$STAGE/include"
{
    echo "#define PUNKTFUNK_FEATURE_QUIC 1"
    cat include/punktfunk_core.h
} > "$STAGE/include/punktfunk_core.h"
cp include/punktfunk_console.h "$STAGE/include/"
cat > "$STAGE/include/module.modulemap" <<'EOF'
module PunktfunkCore {
    header "punktfunk_core.h"
    header "punktfunk_console.h"
    export *
}
EOF

ARGS=(-library "$STAGE/macos/libpunktfunk_apple.a" -headers "$STAGE/include")
if [[ "$BUILD_IOS" == "1" ]]; then
    ARGS+=(-library "$TARGET_DIR"/aarch64-apple-ios/release/libpunktfunk_apple.a -headers "$STAGE/include")
    ARGS+=(-library "$TARGET_DIR"/aarch64-apple-ios-sim/release/libpunktfunk_apple.a -headers "$STAGE/include")
fi
if [[ "$BUILD_TVOS" == "1" ]]; then
    ARGS+=(-library "$TARGET_DIR"/aarch64-apple-tvos/release/libpunktfunk_apple.a -headers "$STAGE/include")
    ARGS+=(-library "$TARGET_DIR"/aarch64-apple-tvos-sim/release/libpunktfunk_apple.a -headers "$STAGE/include")
fi
if [[ "$BUILD_VISIONOS" == "1" ]]; then
    ARGS+=(-library "$TARGET_DIR"/aarch64-apple-visionos/release/libpunktfunk_apple.a -headers "$STAGE/include")
    ARGS+=(-library "$TARGET_DIR"/aarch64-apple-visionos-sim/release/libpunktfunk_apple.a -headers "$STAGE/include")
fi

# Cargo does NOT fingerprint MACOSX_DEPLOYMENT_TARGET — units cached from a build without
# it keep their old minos forever. Refuse to ship anything newer than the package floor
# (objects BELOW it, e.g. rustup's precompiled std at 11.0, are fine and unavoidable).
obj="$STAGE/macos/libpunktfunk_apple.a"
bad=$(otool -l "$obj" 2>/dev/null | awk '/minos/ {print $2}' | sort -uV | awk -F. '$1 > 14' | head -1)
if [[ -n "$bad" ]]; then
    echo "ERROR: $obj contains objects built for macOS $bad (> 14.0)." >&2
    echo "Stale cache — rm -rf $TARGET_DIR/{aarch64,x86_64}-apple-darwin and rebuild." >&2
    exit 1
fi

# -create-xcframework needs a full Xcode (CLT has no xcodebuild) but does NO linking —
# it only copies the libs and writes the bundle plist, so a beta Xcode is safe here.
XCODEBUILD=(xcodebuild)
if ! xcodebuild -version >/dev/null 2>&1; then
    for app in /Applications/Xcode.app /Applications/Xcode*.app; do
        if DEVELOPER_DIR="$app/Contents/Developer" xcodebuild -version >/dev/null 2>&1; then
            XCODEBUILD=(env DEVELOPER_DIR="$app/Contents/Developer" xcodebuild)
            echo "==> using $app for -create-xcframework"
            break
        fi
    done
fi

rm -rf clients/apple/PunktfunkCore.xcframework
"${XCODEBUILD[@]}" -create-xcframework "${ARGS[@]}" -output clients/apple/PunktfunkCore.xcframework

# Xcode (unlike `swift build`) refuses to EMBED an unsigned xcframework: the app targets in
# Punktfunk.xcodeproj fail with "The framework 'PunktfunkCore.xcframework' is unsigned". So
# sign the bundle here. Identity: $CODESIGN_IDENTITY if set, else the first "Apple Development"
# identity in the keychain, else ad-hoc ("-") — ad-hoc satisfies `swift build` and most local
# Xcode runs; a real identity is needed for device/distribution. --timestamp=none keeps it
# offline (a secure timestamp only matters for notarized distribution, which re-signs anyway).
SIGN_ID="${CODESIGN_IDENTITY:-}"
if [[ -z "$SIGN_ID" ]]; then
    SIGN_ID=$(security find-identity -v -p codesigning 2>/dev/null \
        | awk -F'"' '/Apple Development/ {print $2; exit}')
fi
SIGN_ID="${SIGN_ID:--}" # ad-hoc fallback when no real identity is available
if codesign --force --timestamp=none --sign "$SIGN_ID" clients/apple/PunktfunkCore.xcframework; then
    echo "OK: clients/apple/PunktfunkCore.xcframework (signed: $SIGN_ID)"
else
    echo "WARN: clients/apple/PunktfunkCore.xcframework built but NOT signed — Xcode app" >&2
    echo "      builds will report it unsigned. Set CODESIGN_IDENTITY and re-run." >&2
    echo "OK: clients/apple/PunktfunkCore.xcframework (unsigned)"
fi
