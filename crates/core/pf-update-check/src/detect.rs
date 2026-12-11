//! Install-kind and channel detection for the host and the Linux client.
//!
//! The apply path (and the command hint when there is none) hangs off the
//! install kind. The ladder reads facts the request side cannot influence:
//! a root-owned marker, a merged sysext extension-release, a flatpak
//! sandbox, a Nix store path.
//!
//! Host and client share the ladder; [`Product`] picks the marker, whether
//! a flatpak rung exists, and what a user-owned binary means. [`classify`]
//! is a pure function over [`Probe`], so each rung is unit-testable without
//! a box.

use crate::version::{canary_run, conf_channel, windows_channel_of, Channel};
use std::path::{Path, PathBuf};

/// Which program is asking. Mixing host and client would misreport a client-only box as an un-updatable host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Product {
    Host,
    Client,
}

impl Product {
    /// First word = kind (`apt`|`dnf`|`zypper`|`pacman`), optional second = channel
    /// (`stable`|`canary`).
    ///
    /// Separate files: a box can carry both packages, and two packages owning one path is a
    /// packaging conflict. The client file is in its own directory because the host RPM
    /// claims `%{_datadir}/punktfunk/*` — a sibling would be owned by both subpackages.
    pub fn marker_path(self) -> &'static str {
        match self {
            Product::Host => "/usr/share/punktfunk/install-kind",
            Product::Client => "/usr/share/punktfunk-client/install-kind",
        }
    }

    /// Merged sysext identity. Presence means `/usr` came from that image, even if a leftover marker remains.
    pub fn sysext_marker(self) -> &'static str {
        match self {
            Product::Host => "/usr/lib/extension-release.d/extension-release.punktfunk",
            Product::Client => "/usr/lib/extension-release.d/extension-release.punktfunk-client",
        }
    }

    pub fn binary(self) -> &'static str {
        match self {
            Product::Host => "punktfunk-host",
            Product::Client => "punktfunk-client",
        }
    }
}

/// `CHANNEL=stable|canary` for the sysext updater.
const SYSEXT_CONF: &str = "/etc/punktfunk-sysext.conf";

/// The updater, which only the host image from the signed feed carries
/// (`packaging/bazzite/build-sysext.sh`).
pub const SYSEXT_UPDATER: &str = "/usr/bin/punktfunk-sysext";

/// Present on rpm-ostree and bootc boxes.
pub const OSTREE_BOOTED: &str = "/run/ostree-booted";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    WindowsInstaller,
    /// The macOS app bundle from the disk image. It updates by hand.
    MacApp,
    /// Client only — the sandboxed GTK app (`io.unom.punktfunk`).
    Flatpak,
    Sysext,
    RpmOstree,
    Apt,
    Dnf,
    Zypper,
    Pacman,
    SteamosSource,
    Nix,
    Source,
}

impl InstallKind {
    pub fn as_str(self) -> &'static str {
        match self {
            InstallKind::WindowsInstaller => "windows-installer",
            InstallKind::MacApp => "mac-app",
            InstallKind::Flatpak => "flatpak",
            InstallKind::Sysext => "sysext",
            InstallKind::RpmOstree => "rpm-ostree",
            InstallKind::Apt => "apt",
            InstallKind::Dnf => "dnf",
            InstallKind::Zypper => "zypper",
            InstallKind::Pacman => "pacman",
            InstallKind::SteamosSource => "steamos-source",
            InstallKind::Nix => "nix",
            InstallKind::Source => "source",
        }
    }
}

/// Inputs to [`classify`]. Tests construct this; [`gather`] fills it from the box.
#[derive(Debug, Default)]
pub struct Probe {
    pub windows: bool,
    pub macos: bool,
    pub exe: PathBuf,
    pub home: Option<PathBuf>,
    pub flatpak: bool,
    pub marker: Option<String>,
    pub sysext: bool,
    pub sysext_conf: Option<String>,
    /// `/run/ostree-booted` (rpm-ostree / bootc).
    pub ostree_booted: bool,
    /// Fed to [`windows_channel_of`].
    pub version: String,
    /// `.git/HEAD` of the Deck build's checkout ([`SOURCE_CHECKOUT`]). Fed to [`source_channel`].
    pub source_head: Option<String>,
}

/// The Deck build's checkout, under `$HOME`.
pub const SOURCE_CHECKOUT: &str = "punktfunk";

/// Where a Deck build's checkout comes from. A system copy has no checkout to ask, so a door
/// built from a fork reads as behind.
pub const SOURCE_REMOTE: &str = "https://git.unom.io/unom/punktfunk";

/// The copy of a Deck build that its door and seats run, outside the owner's 0700 home
/// (`scripts/steamdeck/door.sh`). `source-head` and `source-commit` beside it are the checkout's
/// `.git/HEAD` and the commit it was built from.
pub const STEAMOS_SYSTEM_COPY: &str = "/opt/punktfunk/host";

/// A system copy built from `built`, against its branch's `git ls-remote` line: 1 when the tip has
/// moved on, 0 when it hasn't, `None` when the remote has no such branch.
pub fn copy_behind(built: &str, ls_remote: &str) -> Option<u64> {
    let tip = ls_remote.split_whitespace().next()?;
    Some(u64::from(tip != built.trim()))
}

/// A Deck build's channel is the branch its checkout follows: `stable` moves at each announced
/// release, anything else (`main`, a detached tree) is canary.
pub fn source_channel(head: Option<&str>) -> Channel {
    match head.map(str::trim) {
        Some("ref: refs/heads/stable") => Channel::Stable,
        _ => Channel::Canary,
    }
}

/// Live probe for `product`. Consumers cache [`classify`], not this.
pub fn gather(product: Product, version: &str) -> Probe {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let exe = std::env::current_exe().unwrap_or_default();
    let head = if exe.starts_with(STEAMOS_SYSTEM_COPY) {
        Some(Path::new(STEAMOS_SYSTEM_COPY).join("source-head"))
    } else {
        home.as_ref()
            .map(|h| h.join(SOURCE_CHECKOUT).join(".git/HEAD"))
    };
    Probe {
        windows: cfg!(target_os = "windows"),
        macos: cfg!(target_os = "macos"),
        source_head: head
            .filter(|_| product == Product::Host)
            .and_then(|h| std::fs::read_to_string(h).ok()),
        exe,
        home,
        // FLATPAK_ID can be missing after a portal spawn; `/.flatpak-info` still exists.
        flatpak: product == Product::Client
            && (std::env::var_os("FLATPAK_ID").is_some() || Path::new("/.flatpak-info").exists()),
        marker: std::fs::read_to_string(product.marker_path()).ok(),
        sysext: Path::new(product.sysext_marker()).exists(),
        sysext_conf: std::fs::read_to_string(SYSEXT_CONF).ok(),
        ostree_booted: Path::new(OSTREE_BOOTED).exists(),
        version: version.to_string(),
    }
}

/// Order matters; each rung is a fact the caller cannot forge. Windows and macOS each have one
/// delivery. Elsewhere: flatpak > sysext > Nix store > cargo `target/` > a Deck build's system
/// copy > user-owned Deck build > package marker (rpm-ostree when ostree-booted) > `source`.
pub fn classify(p: &Probe, product: Product) -> (InstallKind, Channel) {
    if p.windows {
        // Only the installer is a Windows delivery. A cargo build is not under
        // Program Files. Canary installers put the CI run in the third version
        // component (`M.m.<run>`).
        let installed = p
            .exe
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains("\\program files\\punktfunk");
        return if installed {
            (
                InstallKind::WindowsInstaller,
                windows_channel_of(&p.version),
            )
        } else {
            (InstallKind::Source, Channel::Stable)
        };
    }

    // An app bundle wherever it was dragged, `/Applications` or `~/Applications`, but not one
    // assembled in a cargo tree. A canary bundle's version carries its CI run.
    if p.macos {
        let exe = p.exe.to_string_lossy();
        return if exe.contains(".app/Contents/MacOS/") && !exe.contains("/target/") {
            let channel = match canary_run(&p.version) {
                Some(_) => Channel::Canary,
                None => Channel::Stable,
            };
            (InstallKind::MacApp, channel)
        } else {
            (InstallKind::Source, Channel::Stable)
        };
    }

    // Sandbox `/usr` is the runtime; file rungs below would read the wrong box. Stay first.
    if p.flatpak {
        return (InstallKind::Flatpak, Channel::Stable);
    }

    if p.sysext {
        let channel = p
            .sysext_conf
            .as_deref()
            .and_then(conf_channel)
            .unwrap_or(Channel::Stable);
        return (InstallKind::Sysext, channel);
    }

    if p.exe.starts_with("/nix/store") {
        return (InstallKind::Nix, Channel::Stable);
    }

    // Cargo `target/` is source even under $HOME. The Deck install lives in
    // `target-steamos/`, user-owned but not a cargo tree.
    let exe_str = p.exe.to_string_lossy().to_string();
    if exe_str.contains("/target/") {
        return (InstallKind::Source, Channel::Stable);
    }
    // The door and seats of a Deck build run its copy as users with another home.
    if product == Product::Host && p.exe.starts_with(STEAMOS_SYSTEM_COPY) {
        return (
            InstallKind::SteamosSource,
            source_channel(p.source_head.as_deref()),
        );
    }
    if let Some(home) = &p.home {
        if p.exe.starts_with(home) {
            // Only the host has an on-device Deck build (`scripts/steamdeck/update.sh`).
            // A client under $HOME is a private copy — report `source`.
            return match product {
                Product::Host => (
                    InstallKind::SteamosSource,
                    source_channel(p.source_head.as_deref()),
                ),
                Product::Client => (InstallKind::Source, Channel::Stable),
            };
        }
    }

    p.marker
        .as_deref()
        .and_then(|m| parse_marker(m, p.ostree_booted))
        .unwrap_or((InstallKind::Source, Channel::Stable))
}

/// A [`Product::marker_path`] file: kind, then an optional channel. `None` for a kind no
/// package manager delivers. The root helper reads the kind through this too.
pub fn parse_marker(text: &str, ostree_booted: bool) -> Option<(InstallKind, Channel)> {
    let mut words = text.split_whitespace();
    let kind = match words.next()? {
        "apt" => InstallKind::Apt,
        // Ostree consumed the RPM by layering; `dnf upgrade` is not the update path.
        "dnf" if ostree_booted => InstallKind::RpmOstree,
        "dnf" => InstallKind::Dnf,
        "zypper" => InstallKind::Zypper,
        "pacman" => InstallKind::Pacman,
        _ => return None,
    };
    let channel = match words.next() {
        Some("canary") => Channel::Canary,
        _ => Channel::Stable,
    };
    Some((kind, channel))
}

/// One-line "how to update" hint that runs as pasted. A note rides behind `#`, which both bash
/// and PowerShell ignore. A sysext's hint reads the box: [`sysext_command`].
///
/// The apt, dnf and zypper hints refresh the repo metadata, then upgrade every installed
/// `punktfunk*` package, the set pf-update's one-click apply upgrades, so the console and plugin
/// runner move with the host. A cached repo list can predate the release the check saw.
pub fn update_command(kind: InstallKind, product: Product) -> String {
    let bin = product.binary();
    match (kind, product) {
        (InstallKind::WindowsInstaller, _) => {
            "winget upgrade unom.PunktfunkHost   # or run the newer installer".into()
        }
        // The host shows the manifest's disk image instead when it knows one.
        (InstallKind::MacApp, _) => "https://git.unom.io/unom/punktfunk/releases".into(),
        (InstallKind::Flatpak, _) => "flatpak update --user io.unom.punktfunk".into(),
        (InstallKind::Sysext, _) => sysext_command(product, Path::new(SYSEXT_UPDATER).exists()),
        (InstallKind::RpmOstree, Product::Host) => {
            "sudo /usr/share/punktfunk/update-punktfunk.sh   # then reboot to finish".into()
        }
        (InstallKind::RpmOstree, Product::Client) => {
            format!("sudo rpm-ostree update --uninstall {bin} --install {bin}   # then reboot to finish")
        }
        (InstallKind::Apt, _) => {
            r"sudo apt update && sudo apt install --only-upgrade $(dpkg-query -W -f='${Package}\n' 'punktfunk*')".into()
        }
        (InstallKind::Dnf, _) => "sudo dnf upgrade --refresh 'punktfunk*'".into(),
        (InstallKind::Zypper, _) => {
            "sudo zypper refresh && sudo zypper update 'punktfunk*'".into()
        }
        (InstallKind::Pacman, _) => "sudo pacman -Syu".into(),
        (InstallKind::SteamosSource, _) => {
            "bash ~/punktfunk/scripts/steamdeck/update.sh --pull".into()
        }
        (InstallKind::Nix, _) => "nix flake update punktfunk   # then rebuild your system".into(),
        (InstallKind::Source, Product::Host) => {
            "git pull && cargo build --release -p punktfunk-host".into()
        }
        (InstallKind::Source, Product::Client) => {
            "git pull && cargo build --release -p punktfunk-client-linux".into()
        }
    }
}

/// A sysext's hint. Only the host image from the signed feed has an `updater`. Any other image
/// was wrapped by hand from a pacman package and is rebuilt the same way, in `packaging/arch`.
fn sysext_command(product: Product, updater: bool) -> String {
    let (package, image) = match product {
        Product::Host if updater => return "sudo punktfunk-sysext update".into(),
        Product::Host => ("punktfunk-host", "punktfunk"),
        Product::Client => ("punktfunk-client", "punktfunk-client"),
    };
    format!(
        "bash build-sysext.sh {package}-*.pkg.tar.zst && sudo cp {image}.raw /var/lib/extensions/ \
         && sudo systemd-sysext refresh   # in packaging/arch, after makepkg"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A feed image never names the script that wraps a pacman package, and an image without
    /// the updater never names a command the box lacks.
    #[test]
    fn a_sysext_hint_names_only_what_the_image_has() {
        assert_eq!(
            sysext_command(Product::Host, true),
            "sudo punktfunk-sysext update"
        );
        let by_hand = sysext_command(Product::Host, false);
        assert!(by_hand.contains("cp punktfunk.raw "), "{by_hand}");
        // The feed carries the host image only, so the updater beside a client changes nothing.
        for updater in [true, false] {
            let client = sysext_command(Product::Client, updater);
            assert!(client.contains("cp punktfunk-client.raw "), "{client}");
        }
        for rebuilt in [by_hand, sysext_command(Product::Client, true)] {
            assert!(rebuilt.contains("build-sysext.sh"), "{rebuilt}");
            assert!(!rebuilt.contains("punktfunk-sysext"), "{rebuilt}");
        }
    }

    /// Every hint runs as pasted: the console's Copy button copies the whole line.
    #[cfg(unix)]
    #[test]
    fn every_hint_parses_as_a_shell_line() {
        use InstallKind as K;
        let kinds = [
            K::WindowsInstaller,
            K::MacApp,
            K::Flatpak,
            K::Sysext,
            K::RpmOstree,
            K::Apt,
            K::Dnf,
            K::Zypper,
            K::Pacman,
            K::SteamosSource,
            K::Nix,
            K::Source,
        ];
        let mut hints: Vec<String> = [Product::Host, Product::Client]
            .iter()
            .flat_map(|&p| kinds.map(|k| update_command(k, p)))
            .collect();
        hints.extend([true, false].map(|u| sysext_command(Product::Host, u)));
        for hint in hints {
            let ok = std::process::Command::new("bash")
                .args(["-n", "-c", &hint])
                .status()
                .unwrap()
                .success();
            assert!(ok, "{hint}");
        }
    }

    #[test]
    fn a_system_copy_is_behind_when_its_branch_moved_on() {
        let tip = "75438381b41dcd3c7514cb1c4e2e868ddc2c122d\trefs/heads/main\n";
        assert_eq!(
            copy_behind("75438381b41dcd3c7514cb1c4e2e868ddc2c122d\n", tip),
            Some(0)
        );
        assert_eq!(
            copy_behind("bd072336f0000000000000000000000000000000\n", tip),
            Some(1)
        );
        assert_eq!(copy_behind("75438381b", ""), None, "no such branch");
    }

    fn probe(exe: &str) -> Probe {
        Probe {
            windows: false,
            exe: PathBuf::from(exe),
            home: Some(PathBuf::from("/home/deck")),
            ..Default::default()
        }
    }

    fn host_probe() -> Probe {
        probe("/usr/bin/punktfunk-host")
    }

    #[test]
    fn ladder_sysext_beats_marker() {
        let mut p = host_probe();
        p.sysext = true;
        p.marker = Some("dnf canary".into());
        p.sysext_conf = Some("CHANNEL=canary\n".into());
        assert_eq!(
            classify(&p, Product::Host),
            (InstallKind::Sysext, Channel::Canary)
        );
        p.sysext_conf = None;
        assert_eq!(
            classify(&p, Product::Host),
            (InstallKind::Sysext, Channel::Stable)
        );
    }

    #[test]
    fn ladder_nix_store_path() {
        let mut p = host_probe();
        p.exe = PathBuf::from("/nix/store/abc123-punktfunk-host-0.22.2/bin/punktfunk-host");
        assert_eq!(classify(&p, Product::Host).0, InstallKind::Nix);
    }

    #[test]
    fn ladder_cargo_target_is_source_even_under_home() {
        let mut p = host_probe();
        p.exe = PathBuf::from("/home/deck/punktfunk/target/release/punktfunk-host");
        assert_eq!(classify(&p, Product::Host).0, InstallKind::Source);
    }

    #[test]
    fn ladder_deck_build_is_steamos_source() {
        let mut p = host_probe();
        p.exe = PathBuf::from("/home/deck/punktfunk/target-steamos/release/punktfunk-host");
        assert_eq!(classify(&p, Product::Host).0, InstallKind::SteamosSource);
    }

    #[test]
    fn a_deck_build_follows_the_branch_its_checkout_tracks() {
        let mut p = host_probe();
        p.exe = PathBuf::from("/home/deck/punktfunk/target-steamos/release/punktfunk-host");
        for (head, channel) in [
            (Some("ref: refs/heads/stable\n"), Channel::Stable),
            (Some("ref: refs/heads/main\n"), Channel::Canary),
            // A tree checked out at a tag by hand pulls nothing, so it is not on stable.
            (
                Some("169730fe73000f4e71411af65e24c82324af8ccb\n"),
                Channel::Canary,
            ),
            (None, Channel::Canary),
        ] {
            p.source_head = head.map(str::to_string);
            assert_eq!(
                classify(&p, Product::Host),
                (InstallKind::SteamosSource, channel),
                "{head:?}"
            );
        }
    }

    /// The door runs as `punktfunk`, whose home is not the owner's; the copy's own stamp of the
    /// checkout's branch is its channel.
    #[test]
    fn a_deck_builds_system_copy_is_still_the_deck_build() {
        let mut p = host_probe();
        p.exe = PathBuf::from("/opt/punktfunk/host/punktfunk-host");
        p.home = Some(PathBuf::from("/var/lib/punktfunk"));
        p.source_head = Some("ref: refs/heads/stable\n".into());
        assert_eq!(
            classify(&p, Product::Host),
            (InstallKind::SteamosSource, Channel::Stable)
        );
        p.source_head = None;
        assert_eq!(
            classify(&p, Product::Host),
            (InstallKind::SteamosSource, Channel::Canary)
        );
    }

    #[test]
    fn ladder_user_owned_client_is_plain_source() {
        let mut p = probe("/home/deck/.local/bin/punktfunk-client");
        p.marker = None;
        assert_eq!(classify(&p, Product::Client).0, InstallKind::Source);
    }

    #[test]
    fn ladder_markers() {
        for (marker, ostree, kind, channel) in [
            ("apt stable", false, InstallKind::Apt, Channel::Stable),
            ("apt canary", false, InstallKind::Apt, Channel::Canary),
            ("dnf stable", false, InstallKind::Dnf, Channel::Stable),
            ("dnf stable", true, InstallKind::RpmOstree, Channel::Stable),
            ("zypper canary", false, InstallKind::Zypper, Channel::Canary),
            ("pacman canary", false, InstallKind::Pacman, Channel::Canary),
        ] {
            let mut p = host_probe();
            p.marker = Some(marker.into());
            p.ostree_booted = ostree;
            assert_eq!(
                classify(&p, Product::Host),
                (kind, channel),
                "marker `{marker}`"
            );
        }
    }

    /// The root helper refuses what this returns `None` for.
    #[test]
    fn a_marker_without_a_package_manager_parses_as_none() {
        for marker in ["", "snap stable", "sysext", "nix"] {
            assert_eq!(parse_marker(marker, false), None, "marker `{marker}`");
        }
    }

    #[test]
    fn ladder_unknown_marker_falls_through_to_source() {
        let mut p = host_probe();
        p.marker = Some("snap stable".into());
        assert_eq!(classify(&p, Product::Host).0, InstallKind::Source);
    }

    #[test]
    fn flatpak_wins_over_every_file_rung() {
        let mut p = probe("/app/bin/punktfunk-client");
        p.flatpak = true;
        p.sysext = true;
        p.marker = Some("pacman canary".into());
        assert_eq!(
            classify(&p, Product::Client),
            (InstallKind::Flatpak, Channel::Stable)
        );
    }

    #[test]
    fn windows_installed_vs_loose_build() {
        let mut p = Probe {
            windows: true,
            exe: PathBuf::from("C:\\Program Files\\Punktfunk\\punktfunk-host.exe"),
            version: "0.23.10118".into(),
            ..Default::default()
        };
        assert_eq!(
            classify(&p, Product::Host),
            (InstallKind::WindowsInstaller, Channel::Canary)
        );
        p.exe = PathBuf::from("C:\\src\\punktfunk\\target\\release\\punktfunk-host.exe");
        assert_eq!(classify(&p, Product::Host).0, InstallKind::Source);
    }

    /// A bundle anywhere a person drags it is the Mac app; a loose binary or a bundle built in a
    /// cargo tree is source. `~/Applications` is not the Deck rung.
    #[test]
    fn a_mac_app_bundle_is_its_own_kind() {
        let mac = |exe: &str, version: &str| Probe {
            macos: true,
            exe: PathBuf::from(exe),
            home: Some(PathBuf::from("/Users/me")),
            version: version.into(),
            ..Default::default()
        };
        let bin = "Punktfunk Host.app/Contents/MacOS/punktfunk-host";
        for (exe, version, want) in [
            (
                format!("/Applications/{bin}"),
                "0.48.0",
                (InstallKind::MacApp, Channel::Stable),
            ),
            (
                format!("/Users/me/Applications/{bin}"),
                "0.48.0~ci41234.g0123abcd",
                (InstallKind::MacApp, Channel::Canary),
            ),
            (
                format!("/Users/me/punktfunk/target/release/{bin}"),
                "0.48.0",
                (InstallKind::Source, Channel::Stable),
            ),
            (
                "/Users/me/punktfunk/target/release/punktfunk-host".to_string(),
                "0.48.0",
                (InstallKind::Source, Channel::Stable),
            ),
            (
                "/usr/local/bin/punktfunk-host".to_string(),
                "0.48.0",
                (InstallKind::Source, Channel::Stable),
            ),
        ] {
            assert_eq!(classify(&mac(&exe, version), Product::Host), want, "{exe}");
        }
    }

    #[test]
    fn package_hints_upgrade_every_installed_punktfunk_package() {
        for product in [Product::Host, Product::Client] {
            assert_eq!(
                update_command(InstallKind::Apt, product),
                r"sudo apt update && sudo apt install --only-upgrade $(dpkg-query -W -f='${Package}\n' 'punktfunk*')"
            );
            assert_eq!(
                update_command(InstallKind::Dnf, product),
                "sudo dnf upgrade --refresh 'punktfunk*'"
            );
            assert_eq!(
                update_command(InstallKind::Zypper, product),
                "sudo zypper refresh && sudo zypper update 'punktfunk*'"
            );
        }
        assert!(update_command(InstallKind::Flatpak, Product::Client).contains("flatpak update"));
    }
}
