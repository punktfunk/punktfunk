//! Skia console UI: one shell — home, library, settings, add-host, pairing — drawn onto
//! whatever `skia_safe::Canvas` a host hands it. Design: `android-skia-console-port.md`,
//! `console-ui-element-layer.md`.
//!
//! Hosts drive the portable [`Console`]: the Vulkan session's [`SkiaOverlay`] (feature
//! `vulkan-overlay`; an [`Overlay`](pf_presenter::overlay::Overlay) on the presenter's
//! device, composited as one premultiplied quad), the Android GL host and the Apple Metal
//! host (both `default-features = false`), and the web, webOS, PS5 and Switch titles from
//! their own repositories. Everything but `skia_overlay.rs` is platform-free.
//!
//! Who reads what: every host takes the root exports, [`bridge`], [`console`] and
//! [`model`]. The webOS, PS5 and Switch titles also draw their own chrome with [`theme`],
//! [`palette`], [`glyphs`], [`icons`], [`os_theme`], [`art_stats`], the mark tables and
//! [`widgets`]' keyboard. [`el`] and [`coverflow`] have no outside reader; items only their
//! tests use keep them `pub`. No stability promise: changing a `pub` module is a re-pin and
//! a compile fix in those repositories.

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

pub(crate) mod anim;
pub(crate) mod art;
pub mod art_stats;
mod blur;
pub mod brand;
pub mod bridge;
pub(crate) mod collections;
// The sort/group policy lives in pf-client-core so the GTK and WinUI dialogs share it rather
// than growing a second order. Aliased here because every screen names `crate::collate`.
pub(crate) use pf_client_core::collate;
pub mod console;
pub mod coverflow;
#[cfg(test)]
mod dump;
pub mod el;
#[cfg(test)]
mod gallery;
pub mod glyphs;
pub(crate) mod grid;
pub mod icons;
pub(crate) mod input;
pub mod launcher_icons;
pub(crate) mod library;
pub mod model;
pub mod os_marks;
pub mod os_theme;
mod pad_art;
pub mod palette;
pub(crate) mod platform;
pub(crate) mod pointer;
#[allow(dead_code, unused_imports)] // No screen draws from it yet.
mod render;
// In-stream ring: the desktop overlay hosts it, and so does a GL shell (webOS) through
// [`Ring`]. Android draws it only as the settings editor. The host-action cache is
// desktop-gated and is not consulted elsewhere.
mod ring;
mod roster;
mod screens;
mod shell;
#[cfg(all(any(target_os = "linux", windows), feature = "vulkan-overlay"))]
mod skia_overlay;
pub(crate) mod store;
// The overlay's stream HUD; built for tests everywhere, which prove its drawn rects.
#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
mod stream_chrome;
#[cfg(test)]
mod textprobe;
pub mod theme;
#[allow(dead_code, unused_imports)] // No screen is a component yet.
mod view;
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
    AppUpdate, BluetoothView, BtAdapter, BtStep, ConsoleBus, ConsoleCmd, ConsoleShared, FoundPad,
    HiddenAnswer, HideAnswer, HostAction, HostRow, LicenseSection, OtherDevice, PadTestState,
    PairPhase, PairStatus, PresetChip, ProfilesAnswer, RequestKey, SeatWake, SpeedPhase,
    SpeedStatus, UpdateAsk, UpdateEnd, UpdateHow, UpdateOffer, UpdatePhase, WakeStatus,
};
pub use platform::Platform;
pub use ring::Ring;
pub use roster::Roster;
pub use screens::map::{Map, MapAction, Plays};
pub use screens::prompt::Prompt;
pub use screens::{Device, EditField, Pairs};
pub use shell::{ConsoleOptions, DeviceScreen, DEFAULT_GPU_CACHE_BYTES, MIN_GPU_CACHE_BYTES};
#[cfg(all(any(target_os = "linux", windows), feature = "vulkan-overlay"))]
pub use skia_overlay::SkiaOverlay;
pub use store::{PresetEntry, SettingsStore, SnapshotStore};

/// This kit's release: what [`Device::version`] shows when the host names no build of its own.
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
