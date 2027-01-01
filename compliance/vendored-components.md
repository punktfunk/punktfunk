# Vendored & bundled components — CVE watch and update cadence

Due-diligence record for every third-party component that ships with Punktfunk but is
**not** tracked by a package manager's advisory feed (CRA Art. 13(5); Annex I Part II §1).
Everything resolved through a lockfile is already scanned weekly by
`.gitea/workflows/audit.yml` (cargo-audit against RustSec, bun/pnpm audit, osv-scanner for the
Android and Apple apps) — this file
covers what those scanners cannot see: vendored source trees, git-rev pins, and binaries
staged into installers. The component inventory itself lives in
`compliance/sbom/manual-components.cdx.json` and is merged into every release SBOM;
keep the two files in sync when a component is added, removed, or re-pinned. audit.yml
fails when a `vendor/` tree under `crates/`, `clients/` or `packaging/` has no row here.

Owner for all of it: Enrico (sole maintainer). Standing cadence: **walk this table once
per quarter and before every stable release**; act immediately on any advisory from the
watch feeds below.

| Component | Where / pin | How to update | Watch |
|---|---|---|---|
| **pyrowave** (+ Granite, volk, Vulkan-Headers subtree) | `crates/codec/pyrowave-sys/vendor/pyrowave`, pin = `PYROWAVE_COMMIT` in `scripts/vendor-pyrowave.sh`; exact commits recorded in `vendor/pyrowave/PUNKTFUNK-VENDOR.txt` | Bump the commit in the script, re-run it (network required; never from CI), re-apply `crates/codec/pyrowave-sys/patches/`. ⚠️ **Bitstream changes are protocol-affecting** — the wire bit means "PyroWave as of this pin"; a bitstream-changing bump must bump the protocol version and re-diff the Apple Metal hand-port (see the script header). | GitHub releases/commits of Themaister/pyrowave + Themaister/Granite (niche projects, no CVE feed — repo watch is the feed) |
| **libvpl** 2.17.0 | `crates/codec/libvpl-sys/vendor/libvpl` (dispatcher statically linked; needs cmake + libclang) | Manual re-vendor from intel/libvpl at the new tag; rebuild `libvpl-sys` | Intel Security Center (INTEL-SA advisories for oneVPL/media) + intel/libvpl releases |
| **fec-rs** 0.1.0, forked | `crates/core/punktfunk-core/vendor/fec-rs`: hgaiser/fec-rs with the Cauchy generator matrix Moonlight's `nanors` uses (see `crates/core/punktfunk-core/Cargo.toml`) | First-party fork: fix in place, port upstream fixes by hand. ⚠️ The matrix is wire format: a stock Moonlight client must still decode our parity | hgaiser/fec-rs commits + releases (no CVE feed) |
| **cros-codecs** parser layer | `crates/codec/pf-bitstream/vendor/cros-codecs`, pin and every local deviation in its `PROVENANCE.md`. Parses untrusted stream bytes in every client | Follow the re-sync procedure at the end of `PROVENANCE.md`, then re-apply the deviations | AOSP `platform/system/cros-codecs` log (GitHub mirror chromeos/cros-codecs) + Android Security Bulletins |
| **usbip** 0.8.0, trimmed as `usbip-sim` | `crates/host/pf-inject/vendor/usbip-sim`; removals and additions listed in its `NOTICE` | Diff the new upstream release against that list and port by hand | jiegec/usbip releases + RustSec `usbip` |
| **rusty_enet** 0.4.1, patched | `crates/host/vendor/rusty_enet`, wired in by `[patch.crates-io]` in the root `Cargo.toml`; source checksum and every patch hunk in its `PROVENANCE.md`. Parses the GameStream control stream from the paired Moonlight client | Follow the re-sync steps in `PROVENANCE.md`, then re-apply the `punktfunk vendored patch` hunks | jabuwu/rusty_enet releases + lsalzman/enet releases and security fixes + RustSec `rusty_enet` |
| **mdns-sd** 0.22.0, patched | `crates/core/vendor/mdns-sd`, wired in by `[patch.crates-io]` in the root `Cargo.toml`; source checksum and the patches in its `README.punktfunk.md`. The host advertises with it and the clients browse with it | Follow the re-sync steps in `README.punktfunk.md`: copy the new published crate, re-apply the `punktfunk vendored patch` hunks, run its tests from a copy outside the workspace | keepsimple1/mdns-sd releases + RustSec `mdns-sd` |
| **Halliday** `328ce69`, nine files | `crates/client/pf-psvr2/src/vendor/halliday`: the PS VR2 parsers and head tracker, copied as source. Each file's header names its upstream path and any change; the licences of Halliday, Monado and GAV PSVR2 Player sit beside them. Parses the headset's USB reports in the Mac client. The lens model and its table (`distortion.rs`, `distortion_lut.rs`) are ported to Swift as `clients/apple/Sources/PunktfunkKit/VR/vendor/Psvr2Lens.swift`, with the Halliday and Monado licences beside it: `clients/apple/Sources/PunktfunkKit/VR/vendor/LICENSE-HALLIDAY` and `clients/apple/Sources/PunktfunkKit/VR/vendor/LICENSE-MONADO` | Diff the upstream files against the headers' commit and copy or port again; keep each header's list of changes | ThiagoTelho/halliday commits (no CVE feed) |
| **Monado's Mac port** `9982f4a`, the constellation tracker's pieces | `crates/client/pf-psvr2/vendor/monado` (BSL-1.0): the solver that places the PS VR2 Sense controllers, C++ compiled into the macOS client by the `hands` feature; every file and change in its `PROVENANCE.md`. `crates/client/pf-psvr2/src/hands/light_table.rs` takes the 17 light places and the motion sensor's mount from the same commit's `pssense_led_model.h`. Those numbers were read out of Sony's PC driver; they ship by the maintainer's decision of 2026-12-23 | Diff the upstream files against the lists in `PROVENANCE.md` and port by hand, then run `cargo test -p pf-psvr2 --features hands` | NikNakk/monado commits + monado/monado releases (no CVE feed) |
| **Eigen** 3.4.0, eight modules | `crates/client/pf-psvr2/vendor/eigen`, unchanged headers (MPL-2.0) for the solver above; modules and licences in its `PROVENANCE.md` | Copy the same modules from the new tag | libeigen/eigen releases (no CVE feed) |
| **FidelityFX Super Resolution** 1.0, two headers | `crates/client/pf-client-video/shaders/vendor/fsr1`, unmodified (MIT); the commit is in its `README.md`. Compiled into the clients' upscale shaders | Copy both headers from the new commit and build the shaders again | GPUOpen-Effects/FidelityFX-FSR releases (no CVE feed) |
| **OpenVR SDK** 2.15.6, one header | `drivers/steamvr/openvr/openvr_driver.h`, unchanged but for a header line naming its source; the licence sits beside it. Declares the interfaces SteamVR calls the Punktfunk SteamVR driver through | Copy the header from the new SDK release; the driver's interface versions follow it | ValveSoftware/openvr releases (no CVE feed) |
| **ndk** 0.9.0, patched | `clients/android/native/vendor/ndk`, wired in by `[patch.crates-io]` in the root `Cargo.toml`, which lists the patch set | Copy the new published crate and re-apply the patches. Only `as_ptr` carries the `punktfunk vendored patch` marker; diff against published 0.9.0 for the rest | rust-mobile/ndk releases + RustSec `ndk` |
| **windows-drivers-rs** `wdk-sys` / `wdk-build` 0.5.1 | `packaging/windows/drivers/vendor/wdk-sys` and `packaging/windows/drivers/vendor/wdk-build`, wired in by `[patch.crates-io]` in `packaging/windows/drivers/Cargo.toml`, plus an added `iddcx` ApiSubset | Re-vendor the published crates at the new version and re-apply the `iddcx` subset; the pin is deliberate | microsoft/windows-drivers-rs releases + GitHub security advisories |
| **windows-rs** git pin | `rev = 58217a69…` on microsoft/windows-rs (the `windows` git entry in the root `[workspace.dependencies]`) | Move the rev / return to crates.io once the needed fixes are released. Note: cargo-audit matches these by name+version from Cargo.lock, but a pre-release rev may not map cleanly onto RustSec advisories — treat the pin itself as the thing to retire. | RustSec (already weekly) + microsoft/windows-rs releases |
| **usbfs-iso / uac-host** git pin | `rev = ff5468a…` on unom-io/usbfs-iso | First-party fork — we are upstream; fix in the fork, move the rev | Own repo (issues land in our tracker) |
| **SDL3** | Desktop clients, dynamically linked; system-provided or bundled per platform package | Bump the bundled copy in the affected package; system copies are distro-updated | libsdl-org/SDL GitHub security advisories + releases |
| **gamescope** + patch series | Pin in `packaging/nix/gamescope.nix` / built by `packaging/gamescope/build-punktfunk-gamescope.sh`; local patches in `packaging/gamescope/patches/` | Bump the pin, re-rebase the patch series, rebuild sysext/Arch/nix + .deb channels. ⚠️ the gamescope CI legs are best-effort: a broken patch shows up as a *missing package*, not a red build | ValveSoftware/gamescope releases + security advisories |
| **wayland, libdrm, xkbcommon, pixman** | Debian 13 `punktfunk-gamescope` (.deb, SteamOS box) only: pinned wraps in `packaging/gamescope/subprojects/`, linked static into the compositor where the system is below wlroots' floors | Move the wrap to the fixed release's commit; rebuild the .deb and the SteamOS gamescope | freedesktop.org GitLab releases (wayland, mesa/drm, pixman), xkbcommon GitHub releases; Debian security tracker for the same CVEs |
| **Bun runtime** 1.5.0 | Pinned in `.gitea/workflows/windows-host.yml` (`bun-v1.5.0`); bundled portable in the Windows host installer to run the web console + plugin runner. Embeds JavaScriptCore | Bump the version string in the workflow; next installer build picks it up | oven-sh/bun releases (security notes ride in release notes) |

Not on this list on purpose:

- **VB-CABLE** — no longer bundled (audio-substrate program, 2026-08; the host mints its
  own virtual audio devices). If it ever returns, it returns to this table first.
- **openh264 / rav1d CPU decode floor** — crates.io dependencies with vendored C/asm
  inside the `-sys` crates; cargo-audit tracks the crate advisories, and the upstream
  (Cisco openh264, memorysafety/rav1d) security feeds surface through RustSec. No
  separate manual watch needed unless we pin them to git.
- **libopus** — the same shape: `opusic-sys` builds its bundled libopus static on every
  platform, Linux packages included, so a libopus fix ships as an `opusic-sys` bump
  rather than a distro update. Watch xiph/opus releases alongside RustSec.

## Security-update availability (CRA: ≥10 years)

Where users fetch fixes, and why old artifacts don't vanish (verified 2026-09-18):

- **Gitea releases + package registries** (git.unom.io): Gitea never expires releases.
  The org package cleanup rules prune canary builds only: each rule's `keep_pattern`
  matches release versions (and the generic `latest`/`canary` aliases). Gitea matches
  the pattern against the whole version string. The full release history
  (v0.17.x through current) is still served with assets. Blobs live in the `unom-git`
  S3 bucket with an R2 mirror, and the box is restic-backed every 6 h. Old release
  assets (and their `.sha256` sidecars) therefore stay downloadable.
- **Bazzite sysext feeds**: stable channels publish with `KEEP=0` (keep everything);
  only canary channels prune (`KEEP=6`) — see `rpm.yml` + `publish-sysext-feed.sh`.
- **Flatpak repo** (flatpak.unom.io): published by rsync *without* `--delete`; stable
  OSTree commits accumulate, canary commits older than 30 days are pruned, both channels
  stay in the signed summary — see `flatpak.yml`.
- **Policy**: never add cleanup that deletes *security* releases; if storage pressure
  ever forces pruning, prune canary builds, never tagged stable releases. SBOMs are
  release assets, so the ≥10-year SBOM retention rides on the same guarantee.
