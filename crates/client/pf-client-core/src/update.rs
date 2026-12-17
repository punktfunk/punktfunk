//! The client's update check and install, on Linux and Windows.
//!
//! Counterpart to `punktfunk-host::update`. Trust — per-channel signed manifest, validation,
//! "is this newer?" — lives in [`pf_update_check`] so host and client cannot disagree about
//! who may announce a release.
//!
//! This module is the engine. The GTK and WinUI shells, the console, Decky and
//! `punktfunk-client --check-update` call it; Decky cannot verify a signature (unprivileged
//! Python, no crypto). [`check`] and [`install`] block on the network or the installer: call
//! them off the UI thread.
//!
//! Nothing here is privileged. A Flatpak updates through the Flatpak portal, a package through
//! the parameterless `pf-update` oneshot (polkit), the Windows installer by download. Every other
//! install gets the command or the download page. The helper request carries no version, URL, or
//! package name — it derives those from root-owned state.

#[cfg(target_os = "linux")]
mod flatpak;
#[cfg(target_os = "linux")]
mod linux;
mod state;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::{apply, restart, ApplyOutcome};
pub use state::{auto_check, set_auto_check, set_later, startup_notice, Notice};

use pf_update_check::detect::{self, InstallKind, Product};
use pf_update_check::floor;
use pf_update_check::manifest::{Manifest, WindowsClientAsset};
use pf_update_check::version::{is_newer, Channel};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// Mirrors `packaging/linux/49-punktfunk-client-update.rules`.
const OPT_IN_GROUP: &str = "punktfunk-update";

/// Serializes this process's edits of this module's files: two threads would share one temp
/// file name in [`crate::trust::write_atomic`].
static FILES: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Apply {
    Full,
    /// A reboot finishes it (rpm-ostree).
    Staged,
    /// Nothing here can install it — show [`Status::command`].
    Notify,
}

/// Who runs the update for `--apply-update` and Decky, which have no desktop to ask on. The app
/// itself goes by [`Status::action`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Applier {
    /// Decky runs `flatpak update` on the app from outside its sandbox.
    Flatpak,
    /// `punktfunk-client --apply-update` drives the packaged root helper.
    Helper,
    None,
}

/// What the app's Update button does for this install.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// [`install`] updates it here.
    Install,
    /// Open [`Status::download_url`].
    Download,
    /// Show [`Status::command`] with a Copy button.
    Command,
    /// Show no notice: the Store, or whoever built it, updates this install.
    None,
}

/// A check's answer: the JSON `--check-update` prints for Decky, and what the apps show.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub kind: String,
    pub channel: String,
    pub current: String,
    /// Newest for this install, or `current` when the check could not run.
    pub latest: String,
    pub update_available: bool,
    pub apply: Apply,
    pub applier: Applier,
    /// Copy-pastable install line; always populated.
    pub command: String,
    /// Set when one-click would work after the operator joins the group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opt_in_hint: Option<String>,
    /// Manifest notes URL (forge-validated), empty when unknown.
    pub notes_url: String,
    /// What changed, as Markdown: bullets and bold. English. Empty on canary.
    pub notes: String,
    pub action: Action,
    /// Installing also upgrades this box's host package, which restarts the host.
    pub restarts_host: bool,
    /// Why the check could not complete. `update_available` is false when set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Feed answered, but this channel has no release. Not a malfunction.
    /// Unlike the host's `UpdateStatus`, `error` stays set and `--check-update` exits 1:
    /// an empty channel is not evidence this build is current, and a mistyped
    /// `PUNKTFUNK_UPDATE_FEED` is indistinguishable from here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_published: bool,
    /// The verified Windows installer [`install`] runs. Set only when it is newer.
    #[serde(skip)]
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "only Windows installs a download")
    )]
    asset: Option<WindowsClientAsset>,
}

impl Status {
    /// The check finished and found nothing newer. A check that could not tell is not this.
    pub fn up_to_date(&self) -> bool {
        self.error.is_none() && !self.update_available
    }

    /// Show the banner: a newer build this install can act on, not set aside with Later.
    pub fn notice(&self) -> bool {
        self.update_available
            && self.action != Action::None
            && state::later().as_deref() != Some(self.latest.as_str())
    }

    /// The release page [`Action::Download`] opens.
    pub fn download_url(&self) -> &str {
        match self.notes_url.as_str() {
            "" => detect::RELEASES_URL,
            url => url,
        }
    }
}

/// Operator kill switch for checks. Same env name the host honours.
pub fn check_disabled() -> bool {
    crate::env_on("PUNKTFUNK_UPDATE_CHECK") == Some(false)
}

/// Operator kill switch for apply. Status still reports what is available and the hand command.
pub fn apply_disabled() -> bool {
    crate::env_on("PUNKTFUNK_UPDATE_APPLY") == Some(false)
}

/// Client install kind + channel (marker files are per-[`Product`], not shared with the host).
///
/// `current` is a parameter, not `env!`: only the binary is version-stamped
/// (`clients/linux/build.rs` / `PUNKTFUNK_BUILD_VERSION`, including canary `~ciN`).
/// A library `env!` would report the workspace version.
pub fn detect_install(current: &str) -> (InstallKind, Channel) {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut probe = detect::gather(Product::Client, current);
    #[cfg(windows)]
    {
        probe.package = package_family();
    }
    detect::classify(&probe, Product::Client)
}

/// This process's MSIX package family name, `None` without package identity.
#[cfg(windows)]
fn package_family() -> Option<String> {
    use ::windows::core::PWSTR;
    use ::windows::Win32::appmodel::GetCurrentPackageFamilyName;
    let mut len: u32 = 0;
    // SAFETY: `len = 0` with no buffer is the documented size probe; the call writes only `len`.
    unsafe { GetCurrentPackageFamilyName(&mut len, None) };
    if len == 0 {
        return None;
    }
    let mut name = vec![0u16; len as usize];
    // SAFETY: `name` holds `len` UTF-16 units, the size the probe reported, and the call writes
    // at most `len` units, the closing NUL included. `name` outlives the call.
    let status = unsafe { GetCurrentPackageFamilyName(&mut len, Some(PWSTR(name.as_mut_ptr()))) };
    let end = (len as usize).saturating_sub(1).min(name.len());
    (status == 0).then(|| String::from_utf16_lossy(&name[..end]))
}

/// The command that lets this user start the update helper. It counts at once, no re-login:
/// the opt-in probe and polkit read groups through NSS. Each interface says what it does in its
/// own words.
pub fn opt_in_hint() -> String {
    format!("sudo usermod -aG {OPT_IN_GROUP} $USER")
}

/// Box capabilities, probed once so the routes are pure functions of (kind, caps).
/// Env and root-owned files are read here only — tests can exhaust the routes without a box.
#[derive(Debug, Clone, Copy)]
struct Caps {
    apply_disabled: bool,
    helper: bool,
    opted_in: bool,
    pacman_optin: bool,
}

impl Caps {
    fn probe() -> Self {
        #[cfg(target_os = "linux")]
        {
            let helper = linux::helper_installed();
            Self {
                apply_disabled: apply_disabled(),
                helper,
                // Skip: both shell out / read root-owned config, and neither can change the
                // answer when no helper is installed.
                opted_in: helper && linux::opted_in(),
                pacman_optin: helper && linux::pacman_opted_in(),
            }
        }
        #[cfg(not(target_os = "linux"))]
        Self {
            apply_disabled: apply_disabled(),
            helper: false,
            opted_in: false,
            pacman_optin: false,
        }
    }
}

/// The route for `--apply-update` and Decky: no desktop to ask on, so the helper needs the group.
fn apply_route(kind: InstallKind, c: Caps) -> (Apply, Applier) {
    if c.apply_disabled {
        return (Apply::Notify, Applier::None);
    }
    let helper_ready = c.helper && c.opted_in;
    match kind {
        // Per-user install the user already owns — no helper, no group.
        InstallKind::Flatpak => (Apply::Full, Applier::Flatpak),
        InstallKind::Apt | InstallKind::Dnf | InstallKind::Zypper if helper_ready => {
            (Apply::Full, Applier::Helper)
        }
        InstallKind::RpmOstree if helper_ready => (Apply::Staged, Applier::Helper),
        InstallKind::Pacman if helper_ready && c.pacman_optin => (Apply::Full, Applier::Helper),
        // Client sysext has no feed (the signed image is the host). Nix, source, Deck tree,
        // and every Windows install: same.
        _ => (Apply::Notify, Applier::None),
    }
}

/// True when joining the group would change [`apply_route`] — drives [`Status::opt_in_hint`].
fn opt_in_would_help(kind: InstallKind, c: Caps) -> bool {
    !c.apply_disabled && c.helper && !c.opted_in && helper_kind(kind)
}

/// Kinds the packaged root helper updates.
fn helper_kind(kind: InstallKind) -> bool {
    matches!(
        kind,
        InstallKind::Apt
            | InstallKind::Dnf
            | InstallKind::Zypper
            | InstallKind::RpmOstree
            | InstallKind::Pacman
    )
}

/// The app's Update button. The app has a desktop to ask on, so the helper runs whenever it is
/// installed: polkit asks for the admin password, and members of the group skip the prompt.
/// Pacman also needs its root-owned full-sysupgrade opt-in: a partial upgrade breaks Arch.
fn action(kind: InstallKind, c: Caps) -> Action {
    use InstallKind as K;
    match kind {
        K::MsStore | K::Source | K::SteamosSource => Action::None,
        K::Msix | K::WindowsPortable | K::MacApp => Action::Download,
        _ if c.apply_disabled => Action::Command,
        K::WindowsInstaller | K::Flatpak => Action::Install,
        K::Pacman if c.helper && c.pacman_optin => Action::Install,
        K::Pacman => Action::Command,
        k if helper_kind(k) && c.helper => Action::Install,
        _ => Action::Command,
    }
}

/// The helper upgrades every installed `punktfunk*` package, the host's too.
fn restarts_host(kind: InstallKind) -> bool {
    helper_kind(kind) && Path::new(Product::Host.marker_path()).exists()
}

/// This machine's client installer. An ARM64 client never takes the x64 one.
fn windows_asset(manifest: &Manifest) -> Option<&WindowsClientAsset> {
    if cfg!(target_arch = "aarch64") {
        manifest.windows_client_arm64.as_ref()
    } else {
        manifest.windows_client.as_ref()
    }
}

/// The replay floor's file. Clients up to 0.49 share it, so it keeps its name and layout.
fn floor_path() -> Option<PathBuf> {
    crate::trust::config_dir()
        .ok()
        .map(|d| d.join("client-update-state.json"))
}

/// Write a file of this module through [`crate::trust::write_atomic`], whose in-place fallback
/// still lands the bytes when rename cannot work.
fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    crate::trust::write_atomic(path, bytes)
}

/// Anti-rollback: refuse a serial below the channel's floor, then raise the floor to it. The
/// shell, the console and Decky's `--check-update` share the file. Two processes that race can
/// leave the lower of two verified serials, never less than the floor either one read.
fn keep_floor(channel: Channel, serial: u64) -> Result<(), String> {
    let Some(path) = floor_path() else {
        return Ok(());
    };
    let _files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
    floor::check(&path, channel.as_str(), serial)?;
    if let Err(e) = floor::raise(&path, channel.as_str(), serial, write_file) {
        tracing::warn!(path = %path.display(), error = %e, "update serial floor not raised");
    }
    Ok(())
}

/// Fetch and verify the channel manifest. Blocking. A failed check sets `error` and
/// `update_available: false` — "could not tell" must never render as "up to date".
///
/// Windows compares the client installer's own version: a canary client and host are separate
/// builds. A release without this machine's installer offers nothing.
pub fn check(current: &str) -> Status {
    let (kind, channel) = detect_install(current);
    let caps = Caps::probe();
    let (apply, applier) = apply_route(kind, caps);
    let mut status = Status {
        kind: kind.as_str().to_string(),
        channel: channel.as_str().to_string(),
        current: current.to_string(),
        latest: current.to_string(),
        update_available: false,
        apply,
        applier,
        command: detect::update_command(kind, Product::Client),
        opt_in_hint: opt_in_would_help(kind, caps).then(opt_in_hint),
        notes_url: String::new(),
        notes: String::new(),
        action: action(kind, caps),
        restarts_host: restarts_host(kind),
        error: None,
        not_published: false,
        asset: None,
    };

    if check_disabled() {
        status.error = Some("update checks are disabled (PUNKTFUNK_UPDATE_CHECK=0)".into());
        return status;
    }

    // ureq panics without a process-wide provider. [`install`]'s download follows a check, so
    // this covers it too.
    punktfunk_core::tls::install_default_provider();
    let manifest = match pf_update_check::feed::fetch_manifest_blocking(
        &pf_update_check::feed::feed_base(),
        channel.as_str(),
        &pf_update_check::pinned_keys(),
        &format!("punktfunk-client/{current} (update-check)"),
    ) {
        Ok(m) => m,
        Err(e) => {
            status.not_published = e.is_not_published();
            status.error = Some(e.to_string());
            return status;
        }
    };
    if let Err(e) = keep_floor(channel, manifest.serial) {
        status.error = Some(e);
        return status;
    }

    status.notes_url = manifest.notes_url.clone();
    status.notes = manifest.notes.clone();
    if cfg!(windows) {
        if let Some(asset) = windows_asset(&manifest) {
            status.latest = asset.version.clone();
            // The top-level run and commit name the host build.
            status.update_available = is_newer(&asset.version, None, None, current, channel);
            status.asset = status.update_available.then(|| asset.clone());
        }
    } else {
        status.latest = manifest.version.clone();
        status.update_available = is_newer(
            &manifest.version,
            manifest.ci_run,
            manifest.commit.as_deref(),
            current,
            channel,
        );
    }
    status
}

/// How an [`install`] ended, for the app to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Installed. On Linux [`restart`] starts it. On Windows the installer closes this app and
    /// starts the new version itself.
    Restart,
    /// Installed; it takes over when the computer restarts (rpm-ostree).
    RestartComputer,
    /// The new version was installed already. [`restart`] starts it.
    AlreadyInstalled,
    /// Where this install updates from does not carry the new version yet.
    NotYetAvailable,
    /// Refused or not possible here: no admin prompt to ask on, a dismissed prompt, a denied
    /// Flatpak update, or a version that asks for new permissions. Show this command, with Copy.
    Command(String),
    /// The install failed. `log` is a file that explains it, when one exists.
    Failed {
        detail: String,
        log: Option<PathBuf>,
    },
}

/// Install the update `status` offers, when its [`Status::action`] is [`Action::Install`].
/// Blocking: call it off the UI thread. `progress(done, total)` reports the work in any unit
/// (bytes on Windows, percent for a Flatpak); a package update reports none.
///
/// The install is recorded before it starts, so the next start can say how it ended
/// ([`startup_notice`]) even when this process does not live to see it.
pub fn install(status: &Status, progress: &dyn Fn(u64, Option<u64>)) -> Outcome {
    let (kind, _) = detect_install(&status.current);
    if action(kind, Caps::probe()) != Action::Install {
        return Outcome::Command(status.command.clone());
    }
    state::begin(&status.current, &status.latest);
    let outcome = install_here(kind, status, progress);
    state::settle(&outcome);
    outcome
}

#[cfg(target_os = "linux")]
fn install_here(
    kind: InstallKind,
    status: &Status,
    progress: &dyn Fn(u64, Option<u64>),
) -> Outcome {
    match kind {
        InstallKind::Flatpak => flatpak::update(&status.command, progress),
        _ => linux::install_package(&status.current, &status.command),
    }
}

#[cfg(windows)]
fn install_here(_: InstallKind, status: &Status, progress: &dyn Fn(u64, Option<u64>)) -> Outcome {
    let Some(asset) = &status.asset else {
        return Outcome::NotYetAvailable;
    };
    match windows::install(asset, progress) {
        Ok(()) => Outcome::Restart,
        Err(detail) => Outcome::Failed {
            detail,
            log: log_path(&asset.version),
        },
    }
}

/// The log an install to `version` left, when it left one.
fn log_path(version: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        Some(windows::log_path(version)).filter(|p| p.exists())
    }
    #[cfg(not(windows))]
    {
        let _ = version;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> Caps {
        Caps {
            apply_disabled: false,
            helper: true,
            opted_in: true,
            pacman_optin: true,
        }
    }

    /// The route table of the in-app update plan, one row per install kind, on a box with the
    /// helper and both opt-ins.
    #[test]
    fn each_install_kind_has_its_update_button() {
        use InstallKind as K;
        let rows = [
            (K::WindowsInstaller, Action::Install),
            (K::Msix, Action::Download),
            (K::WindowsPortable, Action::Download),
            (K::MsStore, Action::None),
            (K::Flatpak, Action::Install),
            (K::Apt, Action::Install),
            (K::Dnf, Action::Install),
            (K::Zypper, Action::Install),
            (K::RpmOstree, Action::Install),
            (K::Pacman, Action::Install),
            (K::Nix, Action::Command),
            (K::Sysext, Action::Command),
            (K::Source, Action::None),
            (K::SteamosSource, Action::None),
            (K::MacApp, Action::Download),
        ];
        for kind in K::ALL {
            assert!(
                rows.iter().any(|r| r.0 == kind),
                "{} has no row",
                kind.as_str()
            );
        }
        for (kind, want) in rows {
            assert_eq!(action(kind, ready()), want, "{}", kind.as_str());
        }
    }

    /// The app asks for the admin password instead of the group. Without the helper there is
    /// nothing to start, and pacman still needs its full-sysupgrade opt-in.
    #[test]
    fn the_app_offers_the_helper_without_the_group() {
        let outside = Caps {
            opted_in: false,
            ..ready()
        };
        for kind in [
            InstallKind::Apt,
            InstallKind::RpmOstree,
            InstallKind::Pacman,
        ] {
            assert_eq!(action(kind, outside), Action::Install, "{}", kind.as_str());
            let none = Caps {
                helper: false,
                ..outside
            };
            assert_eq!(action(kind, none), Action::Command, "{}", kind.as_str());
        }
        let partial = Caps {
            pacman_optin: false,
            ..ready()
        };
        assert_eq!(action(InstallKind::Pacman, partial), Action::Command);
    }

    /// The apply kill switch turns every install into its command. A download is not an apply.
    #[test]
    fn the_kill_switch_leaves_the_command_or_the_download() {
        let off = Caps {
            apply_disabled: true,
            ..ready()
        };
        for kind in InstallKind::ALL {
            let want = match action(kind, ready()) {
                Action::Install => Action::Command,
                other => other,
            };
            assert_eq!(action(kind, off), want, "{}", kind.as_str());
        }
    }

    /// Kill switch beats every kind, including flatpak (needs no other permission).
    #[test]
    fn kill_switch_forces_notify() {
        let off = Caps {
            apply_disabled: true,
            ..ready()
        };
        for kind in InstallKind::ALL {
            assert_eq!(
                apply_route(kind, off),
                (Apply::Notify, Applier::None),
                "{}",
                kind.as_str()
            );
        }
    }

    /// No feed ⇒ notify, however permissive the box. A button that cannot work is worse.
    #[test]
    fn feedless_kinds_are_notify_only() {
        for kind in [
            InstallKind::Sysext,
            InstallKind::Nix,
            InstallKind::Source,
            InstallKind::SteamosSource,
            InstallKind::WindowsInstaller,
            InstallKind::Msix,
            InstallKind::MsStore,
            InstallKind::WindowsPortable,
        ] {
            assert_eq!(
                apply_route(kind, ready()),
                (Apply::Notify, Applier::None),
                "{}",
                kind.as_str()
            );
        }
    }

    #[test]
    fn helper_kinds_need_helper_and_opt_in() {
        for kind in [
            InstallKind::Apt,
            InstallKind::Dnf,
            InstallKind::Zypper,
            InstallKind::RpmOstree,
        ] {
            for caps in [
                Caps {
                    helper: false,
                    ..ready()
                },
                Caps {
                    opted_in: false,
                    ..ready()
                },
            ] {
                assert_eq!(
                    apply_route(kind, caps),
                    (Apply::Notify, Applier::None),
                    "{}",
                    kind.as_str()
                );
            }
            let (tier, applier) = apply_route(kind, ready());
            assert_eq!(applier, Applier::Helper, "{}", kind.as_str());
            let want = if kind == InstallKind::RpmOstree {
                Apply::Staged
            } else {
                Apply::Full
            };
            assert_eq!(tier, want, "{}", kind.as_str());
        }
    }

    /// Pacman also needs the root-owned hatch: a full `-Syu` is a whole-system action.
    #[test]
    fn pacman_needs_its_own_opt_in() {
        assert_eq!(
            apply_route(
                InstallKind::Pacman,
                Caps {
                    pacman_optin: false,
                    ..ready()
                }
            ),
            (Apply::Notify, Applier::None)
        );
        assert_eq!(
            apply_route(InstallKind::Pacman, ready()),
            (Apply::Full, Applier::Helper)
        );
    }

    #[test]
    fn flatpak_needs_no_opt_in_and_is_applied_by_the_caller() {
        let bare = Caps {
            apply_disabled: false,
            helper: false,
            opted_in: false,
            pacman_optin: false,
        };
        assert_eq!(
            apply_route(InstallKind::Flatpak, bare),
            (Apply::Full, Applier::Flatpak)
        );
    }

    #[test]
    fn opt_in_hint_only_where_it_would_help() {
        let not_opted = Caps {
            opted_in: false,
            ..ready()
        };
        assert!(opt_in_would_help(InstallKind::Apt, not_opted));
        assert!(!opt_in_would_help(InstallKind::Sysext, not_opted));
        assert!(!opt_in_would_help(InstallKind::Flatpak, not_opted));
        assert!(!opt_in_would_help(
            InstallKind::Apt,
            Caps {
                helper: false,
                ..not_opted
            }
        ));
        assert!(!opt_in_would_help(InstallKind::Apt, ready()));
    }

    /// Windows reads its own installer leg, and the other architecture's leg is not a fallback.
    #[test]
    fn a_windows_client_takes_only_its_machines_installer() {
        let leg = serde_json::json!({
            "version": "0.50.55570", "url": "https://x/setup.exe", "sha256": "aa".repeat(32),
        });
        let (own, other) = if cfg!(target_arch = "aarch64") {
            ("windows_client_arm64", "windows_client")
        } else {
            ("windows_client", "windows_client_arm64")
        };
        let release = |key: &str| -> Manifest {
            serde_json::from_value(serde_json::json!({
                "schema": 1, "channel": "canary", "serial": 1,
                "version": "0.50.55600", "ci_run": 55600, key: leg,
            }))
            .unwrap()
        };
        assert_eq!(
            windows_asset(&release(own)).map(|a| a.version.as_str()),
            Some("0.50.55570")
        );
        assert!(windows_asset(&release(other)).is_none());
    }
}
