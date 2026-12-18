#!/bin/sh
# Which ci.yml buckets a PR's changed paths can break. Reads a file of paths, writes
# `bucket=true|false` lines for $GITHUB_OUTPUT. Buckets are coarse and must fail towards
# true: an unlisted path that belongs in a bucket is a break that merges green.
set -eu

cd "$(dirname "$0")/../.." || exit 2

classify() {
    files=$1
    rust=false
    rust_arm64=false
    web=false
    docs_site=false
    sdk_plugin_kit=false
    decky_typecheck=false

    if [ "${CHANGED_ALL:-0}" = 1 ]; then
        rust=true
        rust_arm64=true
        web=true
        docs_site=true
        sdk_plugin_kit=true
        decky_typecheck=true
    else
        while IFS= read -r path; do
            case "$path" in
                .gitea/workflows/ci.yml|scripts/ci/changed.sh)
                    rust=true
                    rust_arm64=true
                    web=true
                    docs_site=true
                    sdk_plugin_kit=true
                    decky_typecheck=true
                    ;;
            esac
            case "$path" in
                .cargo/*|Cargo.toml|Cargo.lock|rust-toolchain.toml|rustfmt.toml|l10n/*|\
                crates/*|tools/*|drivers/*|clients/cli/*|clients/linux/*|clients/probe/*|clients/session/*|\
                clients/shared/*|clients/android/native/*|clients/apple/native/*|include/*|\
                api/openapi.json|l10n/*|\
                packaging/platforms.json|ci/rust-ci.Dockerfile|web/src/lib/command-execution.ts|\
                web/project.inlang/settings.json|\
                scripts/ci/ensure-sccache.sh|scripts/ci/install-retrying-curl.sh|\
                scripts/ci/check-installer-behavior.sh|scripts/ci/check-install-defaults.sh|\
                scripts/ci/check-unsafe-hygiene.sh|scripts/ci/check-android-jni-names.sh|\
                clients/android/kit/src/main/kotlin/io/unom/punktfunk/kit/NativeBridge.kt|\
                scripts/unsafe-census.py|scripts/ci/unsafe-census-baseline.json|\
                scripts/ci/compositor-census.py|scripts/ci/compositor-census-baseline.json|\
                scripts/ci/codec-census.py|scripts/ci/codec-census-baseline.json|\
                scripts/ci/pad-census-baseline.json|\
                packaging/windows/drivers/*.rs|packaging/windows/drivers/*/*.inx|\
                clients/windows/*.rs|packaging/windows/pf-vkhdr-layer/*.rs|\
                scripts/ci/check-workflow-paths.py|scripts/ci/cargo_graph.py|\
                scripts/gen-third-party-notices.sh|scripts/gen-third-party-notices.py|\
                compliance/about.toml|compliance/about.hbs|\
                assets/os-icons/LICENSES/*|assets/launcher-icons/LICENSES/*|\
                THIRD-PARTY-NOTICES.txt|clients/windows/THIRD-PARTY-NOTICES.txt|\
                clients/apple/Sources/PunktfunkKit/Resources/THIRD-PARTY-NOTICES.txt|\
                clients/android/app/src/main/assets/THIRD-PARTY-NOTICES.txt)
                    rust=true
                    ;;
            esac
            case "$path" in
                .cargo/*|Cargo.toml|Cargo.lock|rust-toolchain.toml|rustfmt.toml|\
                clients/linux/*|clients/session/*|clients/shared/*|\
                crates/core/*|crates/client/*|\
                crates/codec/pf-bitstream/*|crates/codec/pf-dxvadec/*|crates/codec/pf-libva/*|crates/codec/pf-vaapi/*|\
                crates/codec/pf-v4l2dec/*|crates/codec/pf-v4l2/*|crates/codec/pf-vkdecode/*|crates/codec/pyrowave-sys/*|\
                ci/rust-ci-arm64cross.Dockerfile|\
                scripts/ci/ensure-sccache.sh|scripts/ci/install-retrying-curl.sh)
                    rust_arm64=true
                    ;;
            esac
            case "$path" in
                web/*|api/openapi.json|scripts/ci/retry.sh|clients/shared/library-id-vectors.json|\
                l10n/messages/web/*|l10n/messages/common/*|l10n/messages/client/*|l10n/messages/host/*|\
                l10n/vectors.json|\
                crates/host/punktfunk-host/src/library/custom.rs|plugin-kit/src/wire.ts|\
                crates/host/punktfunk-host/src/mgmt/owner.rs|\
                crates/core/punktfunk-core/testdata/grant-vectors.json|\
                crates/core/punktfunk-core/testdata/gamepad-button-vectors.json)
                    web=true
                    ;;
            esac
            case "$path" in
                docs-site/*|scripts/ci/retry.sh)
                    docs_site=true
                    ;;
            esac
            case "$path" in
                sdk/*|plugin-kit/*|api/openapi.json|scripts/ci/retry.sh|\
                clients/shared/library-id-vectors.json|\
                crates/host/punktfunk-host/testdata/path-refusal-vectors.json|\
                packaging/nix/packages.nix|packaging/nix/nixos-module.nix)
                    sdk_plugin_kit=true
                    ;;
            esac
            case "$path" in
                clients/decky/*|clients/shared/host-row-vectors.json)
                    decky_typecheck=true
                    ;;
            esac
        done < "$files"
    fi

    printf '%s\n' \
        "rust=$rust" \
        "rust_arm64=$rust_arm64" \
        "web=$web" \
        "docs_site=$docs_site" \
        "sdk_plugin_kit=$sdk_plugin_kit" \
        "decky_typecheck=$decky_typecheck"
}

self_test() {
    tmp="${TMPDIR:-/tmp}/changed-self-test.$$"
    trap 'rm -f "$tmp"' EXIT

    check() {
        name=$1
        paths=$2
        want=$3
        printf '%s\n' "$paths" > "$tmp"
        got=$(classify "$tmp" | tr '\n' ' ')
        if [ "$got" != "$want " ]; then
            echo "changed self-test $name: got '$got', want '$want'" >&2
            exit 1
        fi
    }

    check docs-site 'docs-site/src/app.tsx' \
        'rust=false rust_arm64=false web=false docs_site=true sdk_plugin_kit=false decky_typecheck=false'
    check packaging 'packaging/linux/omarchy/plugin/Panel.qml' \
        'rust=false rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check android 'clients/android/app/build.gradle.kts' \
        'rust=false rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    # The rust job compares its JNI names with the native exports.
    check android-bridge 'clients/android/kit/src/main/kotlin/io/unom/punktfunk/kit/NativeBridge.kt' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    # A workspace member with no cfg gate: workspace clippy compiles it on Linux, android.yml
    # (cargo-ndk, android cfg) does not stand in for that.
    check android-native 'clients/android/native/src/lib.rs' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    # The console header's drift gate runs in the rust job.
    check apple-console 'clients/apple/native/src/console.rs' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check notice-config 'compliance/about.toml' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check notice-template 'compliance/about.hbs' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check host 'crates/host/punktfunk-host/src/main.rs' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    # The rust job runs pf-l10n's tests over the message files.
    check messages 'l10n/messages/desktop/en.json' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check workspace-tool 'tools/loss-harness/src/main.rs' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check notice-generator 'scripts/gen-third-party-notices.py' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    # The unsafe gates in the rust job read the driver workspace's sources too.
    check driver-rust 'packaging/windows/drivers/pf-vdisplay/src/lib.rs' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    # And the Windows client's and the Vulkan layer's: the census counts both.
    check client-windows-rust 'clients/windows/src/main.rs' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check vkhdr-rust 'packaging/windows/pf-vkhdr-layer/src/lib.rs' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    # A driver INF names the hardware ids a Rust table holds, so an INF-only change runs rust.
    check driver-inf 'packaging/windows/drivers/pf-vdisplay/pf_vdisplay.inx' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check driver-script 'packaging/windows/drivers/deploy-dev.ps1' \
        'rust=false rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check unsafe-census 'scripts/ci/unsafe-census-baseline.json' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check compositor-census 'scripts/ci/compositor-census-baseline.json' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check codec-census 'scripts/ci/codec-census-baseline.json' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check pad-census 'scripts/ci/pad-census-baseline.json' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check workflow-paths 'scripts/ci/cargo_graph.py' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check notice-license 'assets/os-icons/LICENSES/simple-icons.txt' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check client-shared 'clients/shared/deeplink-vectors.json' \
        'rust=true rust_arm64=true web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    # Decky replays the host rows through its own merge.
    check host-row-vectors 'clients/shared/host-row-vectors.json' \
        'rust=true rust_arm64=true web=false docs_site=false sdk_plugin_kit=false decky_typecheck=true'
    check library-id-vectors 'clients/shared/library-id-vectors.json' \
        'rust=true rust_arm64=true web=true docs_site=false sdk_plugin_kit=true decky_typecheck=false'
    # The host's unprivileged launch kinds and the console's copy: each side's test reads the other.
    check launch-kinds-console 'web/src/lib/command-execution.ts' \
        'rust=true rust_arm64=false web=true docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    # `pf-l10n check` compares the console's language list with locales.json.
    check web-locales 'web/project.inlang/settings.json' \
        'rust=true rust_arm64=false web=true docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check launch-kinds-host 'crates/host/punktfunk-host/src/library/custom.rs' \
        'rust=true rust_arm64=false web=true docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    # The console's tests read the door's stream list from the source, and the scopes from the
    # API document.
    check seat-proxy-host 'crates/host/punktfunk-host/src/mgmt/seat_proxy.rs' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check door-table-host 'crates/host/punktfunk-host/src/mgmt/owner.rs' \
        'rust=true rust_arm64=false web=true docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check grant-vectors 'crates/core/punktfunk-core/testdata/grant-vectors.json' \
        'rust=true rust_arm64=true web=true docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check gamepad-button-vectors 'crates/core/punktfunk-core/testdata/gamepad-button-vectors.json' \
        'rust=true rust_arm64=true web=true docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    # The console types the plugin surfaces from the kit's wire.ts.
    check plugin-surface 'plugin-kit/src/wire.ts' \
        'rust=false rust_arm64=false web=true docs_site=false sdk_plugin_kit=true decky_typecheck=false'
    # The runner's sandbox replays the host's path refusals.
    check path-refusal-vectors 'crates/host/punktfunk-host/testdata/path-refusal-vectors.json' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=true decky_typecheck=false'
    # The runner tests read how the Nix packages install its unit.
    check nix-runner-unit 'packaging/nix/packages.nix' \
        'rust=false rust_arm64=false web=false docs_site=false sdk_plugin_kit=true decky_typecheck=false'
    check openapi 'api/openapi.json' \
        'rust=true rust_arm64=false web=true docs_site=false sdk_plugin_kit=true decky_typecheck=false'
    # pf-l10n's tests are the message check; the console compiles four of its parts.
    check l10n-web 'l10n/messages/web/en.json' \
        'rust=true rust_arm64=false web=true docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check l10n-client 'l10n/messages/client/en.json' \
        'rust=true rust_arm64=false web=true docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check platforms 'packaging/platforms.json' \
        'rust=true rust_arm64=false web=false docs_site=false sdk_plugin_kit=false decky_typecheck=false'
    check workflow '.gitea/workflows/ci.yml' \
        'rust=true rust_arm64=true web=true docs_site=true sdk_plugin_kit=true decky_typecheck=true'

    echo "changed: self-test passed"
}

case "${1:-}" in
    --self-test)
        self_test
        ;;
    "")
        echo "usage: $0 <changed-paths-file> | --self-test" >&2
        exit 2
        ;;
    *)
        classify "$1"
        ;;
esac
