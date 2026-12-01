//! Skia console UI: one shell — home, library, settings, add-host, pairing —
//! drawn onto whatever `skia_safe::Canvas` a host hands it. Design:
//! `android-skia-console-port.md`, `console-ui-element-layer.md`.
//!
//! Hosts sit on the portable [`Console`] driver, among them:
//! - the Vulkan session's [`SkiaOverlay`] (feature `vulkan-overlay`) — an
//!   [`Overlay`](pf_presenter::overlay::Overlay) on the presenter's device,
//!   offscreen RGBA, composited as one premultiplied quad. Skia never
//!   touches the swapchain; the overlay draws only when it has something
//!   to show (`skia_overlay.rs`);
//! - the Android GL host (`clients/android/native`), which owns EGL and
//!   drives [`Console`] with `default-features = false`;
//! - the Apple Metal host (`clients/apple/native`), also `default-features = false`.
//!
//! Everything but `skia_overlay.rs` is platform-free: screens draw to
//! `&Canvas`, settings through [`store::SettingsStore`], keys as
//! [`input::Key`], platform rows as [`platform::Platform`].
//!
//! The drawing kit — [`theme`], [`widgets`], [`icons`], [`glyphs`], [`anim`],
//! [`pointer`], the mark tables — is `pub` for one consumer: the webOS
//! pointer UI (`webos-pointer-ui-overhaul.md` D3). No stability promise; a
//! kit change there is a re-pin plus a compile fix, by design.

// The shell runs on Linux, Windows, Android, wasm and Apple's platforms (Metal there; the
// Mac also runs the tests). Cargo.toml gates every dependency on the same list.
#![cfg(any(
    target_os = "linux",
    windows,
    target_os = "android",
    target_vendor = "apple",
    target_family = "wasm",
    all(target_os = "freebsd", target_vendor = "sie"),
    target_os = "horizon"
))]
// Android has no native TLS, so std wraps a `const { }` thread-local initializer in a plain
// fn and clippy asks for the `const` the source already has.
#![cfg_attr(target_os = "android", allow(clippy::missing_const_for_thread_local))]

pub mod anim;
pub mod art_stats;
mod blur;
pub mod brand;
pub mod bridge;
// The sort/group policy lives in pf-client-core so the GTK and WinUI dialogs share it rather
// than growing a second order. Aliased here because every screen names `crate::collate`.
pub(crate) use pf_client_core::collate;
pub mod console;
pub mod coverflow;
pub mod el;
pub mod glyphs;
pub mod grid;
pub mod icons;
pub mod input;
pub mod launcher_icons;
pub mod library;
pub mod model;
pub mod os_marks;
pub mod os_theme;
mod pad_art;
pub mod palette;
pub mod platform;
pub mod pointer;
// In-stream ring: the desktop overlay hosts it, and so does a GL shell (webOS) through
// [`Ring`]. Android draws it only as the settings editor. The host-action cache is
// desktop-gated and is not consulted elsewhere.
mod ring;
mod screens;
mod shell;
#[cfg(all(any(target_os = "linux", windows), feature = "vulkan-overlay"))]
mod skia_overlay;
// The overlay's stream HUD; built for tests everywhere, which prove its drawn rects.
#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
mod stream_chrome;
#[cfg(test)]
mod textprobe;
/// The settings rows' engine — ids, platform gate, spec, step — for a shell that lays the
/// same rows out its own way (the webOS pointer UI's page map). Same kit terms as
/// [`widgets`]: one consumer, no stability promise.
pub mod settings_rows {
    pub use crate::screens::settings::rows::{
        adjust, advanced, changed, detail, row_applies, row_on, row_spec, RowId,
    };
    pub use crate::screens::{Ctx, Device};
}
pub mod store;
pub mod theme;
pub mod widgets;

pub use art_stats::{art_stats, ArtStats};
pub use blur::{set_style_override, Style as BackdropStyle};
pub use console::{Console, ConsoleEntry, ConsoleHandles, InputSource, Insets, Viewport};
pub use input::Key;
pub use library::decode_poster_off_thread;
pub use library::{
    DecodedPoster, DownloadsPush, LibraryGame, LibraryPhase, LibraryShared, Stale, TitleFiles,
};
pub use model::{
    ConsoleBus, ConsoleCmd, ConsoleShared, HiddenAnswer, HideAnswer, HostAction, HostRow,
    LicenseSection, OtherDevice, PadTestState, PairPhase, PairStatus, PresetChip, ProfilesAnswer,
    RequestKey, SeatWake, SpeedPhase, SpeedStatus, WakeStatus,
};
pub use platform::Platform;
pub use ring::Ring;
pub use screens::prompt::Prompt;
pub use screens::{Device, EditField};
pub use shell::{ConsoleOptions, DeviceScreen, DEFAULT_GPU_CACHE_BYTES, MIN_GPU_CACHE_BYTES};
#[cfg(all(any(target_os = "linux", windows), feature = "vulkan-overlay"))]
pub use skia_overlay::SkiaOverlay;
pub use store::{SettingsStore, SnapshotStore};

/// This kit's release: the About row's default and the licences' title.
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
