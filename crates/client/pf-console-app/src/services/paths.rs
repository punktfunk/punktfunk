//! Where this app keeps its files, and the rest of what a client tells the shared program once
//! at startup ([`install`]). Unset reads as the system temp dir, so tests write nowhere odd.
use std::path::PathBuf;
use std::sync::OnceLock;

use pf_client_core::trust::Settings;

use crate::core::caps::VideoCaps;

/// What a client is, as the shared program needs to know it.
pub struct AppFacts {
    /// The data directory: the platform's (`/download0` on a PS5), or `$HOME` on a TV.
    pub dir: PathBuf,
    /// The packaged version, stamped into the document it writes.
    pub version: &'static str,
    /// What this device decodes and presents (`core::caps`).
    pub caps: VideoCaps,
    /// The settings document a fresh install starts from.
    pub defaults: Settings,
}

static APP: OnceLock<(PathBuf, &'static str)> = OnceLock::new();

/// Publishes the client's facts. Call once, before anything reads a file or a setting; later
/// calls are ignored.
pub fn install(facts: AppFacts) {
    let AppFacts {
        dir,
        version,
        caps,
        defaults,
    } = facts;
    if let Err((dir, _)) = APP.set((dir, version)) {
        tracing::warn!("app facts already installed — ignoring {}", dir.display());
        return;
    }
    crate::core::caps::install(caps);
    crate::core::settings::install_defaults(defaults);
}

pub fn app_dir() -> PathBuf {
    APP.get()
        .map_or_else(std::env::temp_dir, |(dir, _)| dir.clone())
}

/// The packaged version [`install`] published, else this crate's.
pub fn app_version() -> &'static str {
    APP.get()
        .map_or(env!("CARGO_PKG_VERSION"), |(_, version)| version)
}

/// Where the rotating logs live, created on first use.
pub fn logs_dir() -> PathBuf {
    let dir = app_dir().join("logs");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// The one charset every packaged asset name and every mDNS-advertised OS token is held to.
pub fn is_asset_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}
