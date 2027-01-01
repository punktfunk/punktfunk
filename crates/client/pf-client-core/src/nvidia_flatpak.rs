//! NVIDIA's driver inside a Flatpak.
//!
//! Flatpak carries its own copy of the driver, and only the copy with the running driver's exact
//! version works. After a system driver update that copy is missing until `flatpak update`
//! fetches it. The sandbox then has Mesa alone: a software renderer on NVIDIA, which streams
//! slowly, and which on NVIDIA's X server ends a GTK app with an X error.

use std::path::Path;

/// The command that fetches the missing copy.
pub const FIX: &str = "flatpak update";

/// The running NVIDIA driver's version, where this Flatpak has no copy of it and that harms the
/// app. On Wayland an Intel or AMD GPU beside the NVIDIA one carries the app, so that is `None`.
pub fn missing() -> Option<String> {
    let info = std::fs::read_to_string("/.flatpak-info").ok()?;
    // Flatpak hides `/sys/module`; `/proc/driver` is the system's own.
    let proc = std::fs::read_to_string("/proc/driver/nvidia/version").ok()?;
    let version = missing_from(&info, &proc)?;
    // Flatpak hands over X11 only where the session has no Wayland.
    let harmless = std::env::var_os("WAYLAND_DISPLAY").is_some() && mesa_gpu();
    tracing::warn!(%version, harmless, "Flatpak has no copy of the running NVIDIA driver");
    (!harmless).then_some(version)
}

/// `info` is the sandbox's `/.flatpak-info`, `proc` the kernel module's version file.
fn missing_from(info: &str, proc: &str) -> Option<String> {
    let version = proc
        .lines()
        .find_map(|l| l.strip_prefix("NVRM version:"))?
        .split_whitespace()
        .find(|w| w.contains('.') && w.chars().all(|c| c.is_ascii_digit() || c == '.'))?;
    let copy = format!(".GL.nvidia-{}=", version.replace('.', "-"));
    // `GL.host` is the system's own driver, which a user can choose with FLATPAK_GL_DRIVERS.
    let found = info.contains(&copy) || info.contains(".GL.host=");
    (!found).then(|| version.to_string())
}

/// Whether an Intel or AMD GPU is present. Mesa in the sandbox drives those.
fn mesa_gpu() -> bool {
    let Ok(cards) = Path::new("/sys/class/drm").read_dir() else {
        return false;
    };
    cards.flatten().any(|card| {
        std::fs::read_to_string(card.path().join("device/vendor"))
            .is_ok_and(|v| matches!(v.trim(), "0x8086" | "0x1002"))
    })
}

#[cfg(test)]
mod tests {
    use super::missing_from;

    const OPEN: &str = "NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  620.85.02  \
        Release Build  (akmods@)  Sat Dec 19 17:59:37 UTC 2026\n\
        GCC version:  gcc version 16.2.1 20261029 (Red Hat 16.2.1-3) (GCC) \n";
    const CLOSED: &str = "NVRM version: NVIDIA UNIX x86_64 Kernel Module  535.161.07  \
        Sat Feb 17 22:55:48 UTC 2024\nGCC version:  gcc version 12.3.0\n";

    fn info(gl: &str) -> String {
        format!(
            "[Instance]\nruntime-extensions=org.gnome.Platform.Locale=9f6e;\
             org.freedesktop.Platform.GL.default=faea;{gl}\
             org.freedesktop.Platform.VAAPI.nvidia=5daf\nflatpak-version=1.18.6\n"
        )
    }

    #[test]
    fn a_missing_copy_names_the_running_driver() {
        assert_eq!(missing_from(&info(""), OPEN).as_deref(), Some("620.85.02"));
        assert_eq!(
            missing_from(&info(""), CLOSED).as_deref(),
            Some("535.161.07")
        );
        let older = info("org.freedesktop.Platform.GL.nvidia-535-161-07=1624;");
        assert_eq!(missing_from(&older, OPEN).as_deref(), Some("620.85.02"));
    }

    #[test]
    fn the_matching_copy_or_the_systems_own_is_enough() {
        let matching = info("org.freedesktop.Platform.GL.nvidia-620-85-02=1624;");
        assert_eq!(missing_from(&matching, OPEN), None);
        let host = info("org.freedesktop.Platform.GL.host=local;");
        assert_eq!(missing_from(&host, OPEN), None);
        assert_eq!(missing_from(&info(""), ""), None, "no NVIDIA driver runs");
    }
}
