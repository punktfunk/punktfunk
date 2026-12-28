//! The start of a Flatpak that lacks the system's NVIDIA driver.

use adw::prelude::*;
use pf_client_core::nvidia_flatpak::FIX;
use pf_l10n::{common, desktop};
use std::os::unix::process::CommandExt as _;
use std::process::Command;

/// The variable GTK reads once, at its start, for what it must not use.
const GTK_WITHOUT: &str = "GDK_DISABLE";

/// Starts the app over with GTK drawing on the CPU: without NVIDIA's driver, its OpenGL and
/// Vulkan windows end the app on NVIDIA's X server. Returns in the process that already runs
/// that way. Call before GTK starts.
pub fn draw_without_gpu() {
    if std::env::var_os(GTK_WITHOUT).is_some() {
        return;
    }
    let error = match std::env::current_exe() {
        Ok(exe) => Command::new(exe)
            .args(std::env::args_os().skip(1))
            .env(GTK_WITHOUT, "gl,vulkan")
            .exec(),
        Err(e) => e,
    };
    tracing::warn!(%error, "restart with CPU drawing did not happen");
}

/// Says that driver `version` is missing, and offers the command that fetches it.
pub fn present_missing(window: &adw::ApplicationWindow, version: &str) {
    let body = format!(
        "{}\n\n{}",
        desktop::desktop_nvidia_flatpak_body(version, FIX),
        desktop::desktop_nvidia_flatpak_later_hint(),
    );
    let dialog = adw::AlertDialog::new(Some(desktop::desktop_nvidia_flatpak_title()), Some(&body));
    dialog.add_responses(&[
        ("close", common::common_close()),
        ("copy", desktop::desktop_nvidia_flatpak_copy()),
    ]);
    dialog.set_response_appearance("copy", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("copy"));
    dialog.set_close_response("close");
    let clipboard = window.clipboard();
    dialog.connect_response(Some("copy"), move |_, _| clipboard.set_text(FIX));
    dialog.present(Some(window));
}
