//! The Seat defaults a seat applies itself (`design/web-console-structure-2026-10.md` §2.1).
//!
//! The box resolves them from its own settings and writes [`FILE`] into its config dir, at start
//! and after every settings write. A seat that follows the contract reads it from its trust dir,
//! re-reading when the file changes, so a default reaches a running seat's next session. The
//! Linux supervisor reads `library_writable` from the box's copy at each seat start, and
//! `seat_limit` before it adds a seat. The box's upkeep reads the other two (kept warm, idle
//! stop) from its own config. `dualsense_usbip` and `mouse_speed` are the box's own settings
//! handed on, not Seats rows, and `mouse_speed` applies during a session; box switches outside the
//! Seats group that are handed on (`clipboard`, `dualsense_usbip`, `gamescope_mouse_speed`,
//! `webtransport`, `ipv6`) sit beside them in [`ROWS`]. A seat's profile may hold session settings
//! of its own in the box's library, which come before `end_on_game_exit`.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

pub const FILE: &str = "seat-defaults.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatDefaults {
    /// A seat's stream ends when its game exits.
    pub end_on_game_exit: bool,
    /// The highest mode a seat grants a device without a cap of its own, `WIDTHxHEIGHT@HZ`.
    pub max_mode: Option<String>,
    /// A device may take a seat over from the one that streams it ([`takeover`]).
    pub takeover: bool,
    /// A seat updates and installs into the owner's Steam libraries; off mounts them read-only.
    pub library_writable: bool,
    /// A seat's DualSense is a USB/IP device with a real sound card, as the box's is.
    pub dualsense_usbip: bool,
    /// Percent of a client mouse's counts that a seat's gamescope gets, as the box's does.
    pub mouse_speed: u32,
    /// The box streams to browsers, so each seat runs a browser plane of its own.
    pub browser: bool,
    /// The browser origins the box admits, which each seat's plane admits too.
    pub browser_origins: Vec<String>,
    /// Every app a Windows seat starts reads GameInput in the background.
    pub background_input: bool,
    /// The box listens on IPv6, so each seat does: the door redirects a client to the address
    /// it dialed.
    pub ipv6: bool,
    /// The box answers public IPv6 addresses (`PUNKTFUNK_IPV6_PUBLIC`), so each seat does.
    pub ipv6_public: bool,
    /// The box's shared-clipboard policy (`off` / `text` / `files`), handed on to every seat.
    /// `None` while an upgraded door has not yet taken over the owner's setting (seats keep
    /// their own value until it arrives).
    pub clipboard: Option<crate::ClipboardPolicy>,
    /// The most seats the box holds. No seat applies it: the Linux supervisor reads it.
    pub seat_limit: usize,
}

/// The rows [`SeatDefaults::of`] reads. On a door they are the door's own: its file is the one
/// the seats' copies come from.
pub const ROWS: &[&str] = &[
    "seat_end_on_game_exit",
    "seat_max_mode",
    "seat_takeover",
    "seat_library_writable",
    "dualsense_usbip",
    "gamescope_mouse_speed",
    "clipboard",
    "webtransport",
    "webtransport_origins",
    "seat_background_input",
    "ipv6",
    "seat_limit",
];

impl SeatDefaults {
    pub fn of(config: &crate::HostConfig) -> Self {
        SeatDefaults {
            end_on_game_exit: config.seat_end_on_game_exit,
            max_mode: config.seat_max_mode.clone(),
            takeover: config.seat_takeover,
            library_writable: config.seat_library_writable,
            dualsense_usbip: config.dualsense_usbip,
            mouse_speed: config.gamescope_mouse_speed,
            browser: config.webtransport,
            browser_origins: config.webtransport_origins.clone(),
            background_input: config.seat_background_input,
            ipv6: config.ipv6,
            ipv6_public: config.ipv6_public,
            clipboard: Some(config.clipboard),
            seat_limit: config.seat_limit,
        }
    }

    pub fn to_json(&self) -> Value {
        let mut obj = json!({
            "end_on_game_exit": self.end_on_game_exit,
            "max_mode": self.max_mode,
            "takeover": self.takeover,
            "library_writable": self.library_writable,
            "dualsense_usbip": self.dualsense_usbip,
            "mouse_speed": self.mouse_speed,
            "browser": self.browser,
            "browser_origins": self.browser_origins,
            "background_input": self.background_input,
            "ipv6": self.ipv6,
            "ipv6_public": self.ipv6_public,
            "seat_limit": self.seat_limit,
        });
        if let Some(clipboard) = self.clipboard {
            obj["clipboard"] = json!(clipboard.as_str());
        }
        obj
    }

    /// A field the file lacks takes its row default, so an older box's file still reads.
    fn from_json(v: &Value) -> Self {
        SeatDefaults {
            end_on_game_exit: v["end_on_game_exit"].as_bool().unwrap_or(true),
            max_mode: v["max_mode"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            takeover: v["takeover"].as_bool().unwrap_or(true),
            library_writable: v["library_writable"].as_bool().unwrap_or(true),
            dualsense_usbip: v["dualsense_usbip"].as_bool().unwrap_or(false),
            mouse_speed: v["mouse_speed"].as_u64().map_or(100, |n| n as u32),
            browser: v["browser"].as_bool().unwrap_or(false),
            browser_origins: v["browser_origins"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| o.as_str().map(str::to_string))
                .collect(),
            background_input: v["background_input"].as_bool().unwrap_or(true),
            ipv6: v["ipv6"].as_bool().unwrap_or(false),
            ipv6_public: v["ipv6_public"].as_bool().unwrap_or(false),
            clipboard: v["clipboard"]
                .as_str()
                .and_then(crate::ClipboardPolicy::parse),
            seat_limit: v["seat_limit"]
                .as_u64()
                .map_or(pf_paths::seat::DEFAULT_SEAT_LIMIT, |n| n as usize),
        }
    }
}

/// Writes the box's resolved defaults into `dir`. A seat host has none of its own to hand on.
/// `clipboard` is left out while a newly upgraded door still waits for the owner's effective
/// setting. Until it arrives each seat keeps its own value.
pub fn write_with_clipboard(dir: &Path, include_clipboard: bool) -> std::io::Result<()> {
    if pf_paths::seat::role().is_seat_host() {
        return Ok(());
    }
    let mut defaults = SeatDefaults::of(crate::config());
    if !include_clipboard {
        defaults.clipboard = None;
    }
    let body = serde_json::to_vec_pretty(&defaults.to_json()).map_err(std::io::Error::other)?;
    pf_paths::replace_secret_file(&dir.join(FILE), &body)
}

/// Whether `seat-defaults.json` in `dir` already records a `clipboard` policy.
pub fn has_clipboard(dir: &Path) -> bool {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|v| v.get("clipboard").and_then(Value::as_str).is_some())
}

/// The file read last, its mtime then, and what it held.
type Cached = (PathBuf, Option<SystemTime>, Option<SeatDefaults>);

static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

/// This seat's defaults, as the box last wrote them. `None` on any host that does not follow the
/// contract, and while the box has written none: the seat then keeps its built-in defaults.
pub fn current() -> Option<SeatDefaults> {
    if !pf_paths::seat::role().follows_contract() {
        return None;
    }
    of_box()
}

/// Whether this process runs as a seat host behind a box's door.
pub fn is_seat_host() -> bool {
    pf_paths::seat::role().is_seat_host()
}

/// The defaults the box last wrote, as any seat host reads them, the owner's included. Only
/// [`current`] decides which of them a seat applies as its own settings. `None` off a seat host.
pub fn of_box() -> Option<SeatDefaults> {
    if !is_seat_host() {
        return None;
    }
    read_cached(&pf_paths::seat::trust_dir()?.join(FILE))
}

/// The box's **Allow profile takeover**, as this host reads it: the box from its own settings, a
/// seat host from what the box handed on.
pub fn takeover() -> bool {
    of_box().map_or_else(|| crate::config().seat_takeover, |d| d.takeover)
}

/// The box's **Mouse speed**, read the way [`takeover`] is.
pub fn mouse_speed() -> u32 {
    of_box().map_or_else(|| crate::config().gamescope_mouse_speed, |d| d.mouse_speed)
}

fn read_cached(path: &Path) -> Option<SeatDefaults> {
    let stamp = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, _, v)) = cache.as_ref().filter(|(p, s, _)| p == path && *s == stamp) {
        return v.clone();
    }
    let value = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .map(|v| SeatDefaults::from_json(&v));
    *cache = Some((path.to_path_buf(), stamp, value.clone()));
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_file_reads_back_and_a_missing_field_takes_its_default() {
        let d = SeatDefaults {
            end_on_game_exit: false,
            max_mode: Some("2560x1440@120".into()),
            takeover: false,
            library_writable: false,
            dualsense_usbip: true,
            mouse_speed: 60,
            browser: true,
            browser_origins: vec!["https://box:47992".into()],
            background_input: false,
            ipv6: true,
            ipv6_public: true,
            clipboard: Some(crate::ClipboardPolicy::Text),
            seat_limit: 8,
        };
        assert_eq!(SeatDefaults::from_json(&d.to_json()), d);
        assert_eq!(
            SeatDefaults::from_json(&json!({ "max_mode": "" })),
            SeatDefaults {
                end_on_game_exit: true,
                max_mode: None,
                takeover: true,
                library_writable: true,
                dualsense_usbip: false,
                mouse_speed: 100,
                browser: false,
                browser_origins: Vec::new(),
                background_input: true,
                ipv6: false,
                ipv6_public: false,
                clipboard: None,
                seat_limit: 6,
            }
        );
    }

    #[test]
    fn of_carries_clipboard_and_rows_lists_it() {
        assert!(ROWS.contains(&"clipboard"));
        let cfg = crate::HostConfig {
            clipboard: crate::ClipboardPolicy::Files,
            ..Default::default()
        };
        assert_eq!(
            SeatDefaults::of(&cfg).clipboard,
            Some(crate::ClipboardPolicy::Files)
        );
    }

    #[test]
    fn the_reader_follows_the_file() {
        let dir = std::env::temp_dir().join(format!("pf-seat-defaults-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        assert_eq!(read_cached(&path), None);
        std::fs::write(
            &path,
            br#"{"end_on_game_exit":false,"max_mode":"1920x1080@60"}"#,
        )
        .unwrap();
        assert_eq!(
            read_cached(&path).map(|d| d.max_mode),
            Some(Some("1920x1080@60".into()))
        );
        assert!(!has_clipboard(&dir));
        write_with_clipboard(&dir, false).unwrap();
        assert!(!has_clipboard(&dir));
        assert_eq!(read_cached(&path).map(|d| d.clipboard), Some(None));
        write_with_clipboard(&dir, true).unwrap();
        assert!(has_clipboard(&dir));
        assert!(read_cached(&path).and_then(|d| d.clipboard).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
