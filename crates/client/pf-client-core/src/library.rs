//! Game-library client for the host management REST API:
//! `GET /api/v1/library/page`, walked to the end, plus the per-title art proxy. Every call
//! rides the stream port's management tunnel first and HTTPS on `<mgmt>` second ([`HostApi`]).
//!
//! Auth is mTLS on both: the client presents the persistent identity paired over QUIC;
//! paired certs may read the library routes (no bearer token). The host cert is
//! checked against the pinned SHA-256 fingerprint (`KnownHost::fp_hex`), not a CA.
//!
//! Types (`GameEntry`, `Artwork`, `RunningGame`, `LibraryError`, `base_url`) are
//! portable. The ureq/rustls fetch path needs the `fetch` feature. What also reads or writes
//! the disk caches (the shelf's open and watch, the poster pool) or launches on this device's
//! own host needs `desktop`.

pub use punktfunk_core::age_rating::AgeRating;
pub use punktfunk_core::game_overrides::GameOverrides;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
#[cfg(desktop)]
use std::collections::VecDeque;
#[cfg(fetch)]
use std::sync::{Arc, Mutex};
#[cfg(any(fetch, test))]
use std::time::Duration;
#[cfg(fetch)]
use std::time::Instant;

/// Matches host `mgmt::DEFAULT_PORT`. Discovered hosts override via mDNS `mgmt`
/// TXT (`DiscoveredHost::mgmt_port`); a saved host that is not advertising falls
/// back here.
pub const DEFAULT_MGMT_PORT: u16 = 47990;

/// Which picture of a title a place shows ([`Artwork::candidates`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArtKind {
    /// What a grid's 2:3 tile shows: the portrait, else the header, else the hero.
    Cover,
    /// What a page has behind it: the hero. Not the header: a store draws the title's name
    /// into that one, and it is too small to fill a page.
    Wide,
    /// What a tile that opens wide shows of a title with no hero: the header. It says the
    /// title's name itself, so nothing is set on it.
    Header,
    /// The title's name as a picture with a transparent background, to lie over the wide one.
    Logo,
}

/// A title's pictures as the host names them: a CDN's URL, or the host-relative
/// `/api/v1/library/art/...` of one the host serves itself.
///
/// `Serialize` so [`crate::library_cache`] can write a catalog back verbatim.
/// `skip_serializing_if` keeps omitted host fields omitted, not `null`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Artwork {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portrait: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

impl Artwork {
    /// The pictures that serve as `kind`, best first.
    fn of(&self, kind: ArtKind) -> impl Iterator<Item = &String> {
        let named = match kind {
            ArtKind::Cover => [&self.portrait, &self.header, &self.hero],
            ArtKind::Wide => [&self.hero, &None, &None],
            ArtKind::Header => [&self.header, &None, &None],
            ArtKind::Logo => [&self.logo, &None, &None],
        };
        named.into_iter().flatten()
    }

    /// Whether the host names a picture that serves as `kind`.
    pub fn has(&self, kind: ArtKind) -> bool {
        self.of(kind).next().is_some()
    }

    /// The URLs to try for a cover, best first, host-relative ones at `base`.
    pub fn poster_candidates(&self, base: &str) -> Vec<String> {
        self.candidates(ArtKind::Cover, base)
    }

    /// The URLs to try for the picture of `kind`, best first, host-relative ones at `base`.
    pub fn candidates(&self, kind: ArtKind, base: &str) -> Vec<String> {
        self.of(kind)
            .map(|u| {
                if u.starts_with('/') {
                    format!("{base}{u}")
                } else {
                    u.clone()
                }
            })
            .collect()
    }

    /// Whether there is nothing to show as a cover. A logo alone is no cover.
    pub fn is_empty(&self) -> bool {
        !self.has(ArtKind::Cover)
    }
}

/// One title. `id` is store-qualified (`steam:<appid>`, `custom:<id>`) and is the
/// launch handle Hello carries. Host `launch` spec is not a field: launch is by
/// id. `Serialize` for [`crate::library_cache`] — see [`Artwork`].
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GameEntry {
    pub id: String,
    /// Store badge on the poster (`"steam"`, `"custom"`, …).
    pub store: String,
    pub title: String,
    #[serde(default)]
    pub art: Artwork,
    /// Free-form display string from the host's flattened `GameMeta`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// The rest of that `GameMeta` the launch hold has room to show. Every one is optional on
    /// the wire, so an older host simply says nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub developer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_year: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    /// What a title's page says about it. A text over [`DESCRIPTION_MAX`] is cut as it is read.
    #[serde(
        default,
        deserialize_with = "cut_description",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    /// How many can play at once on one machine.
    #[serde(
        default,
        deserialize_with = "lenient_count",
        skip_serializing_if = "Option::is_none"
    )]
    pub players: Option<u8>,
    /// What age boards gave the title, which the shelf's age filter goes by.
    #[serde(
        default,
        deserialize_with = "punktfunk_core::age_rating::known",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub age_ratings: Vec<AgeRating>,
    /// `"game"` (default; older hosts omit) or `"launcher"`. A plain string: the
    /// host owns the vocabulary; an unknown value must not fail the catalog decode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Brand-mark slug (`"steam"`, `"heroic"`, `"playnite"`), not image bytes.
    /// Resolve through [`GameEntry::icon_token`] — never interpolate `icon` raw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The play numbers of the profile the catalog was fetched as, or the host's totals when it named
    /// none. `None` until that one has launched the title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<GameStats>,
    /// Unix ms the host first listed the title, 0 for one listed before it kept the time.
    /// `None` from a host that sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen_unix_ms: Option<u64>,
    /// Whether the title's files are on the host. `None`: installed, as every title a plugin
    /// doesn't install is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<TitleInstall>,
    /// What the host set for this game, applied at the connect that launches it. `None`
    /// from a host that sets nothing, or predates game overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<GameOverrides>,
}

/// Bytes kept of a title's description. A catalog has thousands of titles, each text is held
/// twice and cached once, and the host passes on what a library plugin sends at any length.
const DESCRIPTION_MAX: usize = 16 * 1024;

fn cut_description<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let mut text = Option::<String>::deserialize(d)?;
    if let Some(t) = text.as_mut().filter(|t| t.len() > DESCRIPTION_MAX) {
        let whole = (0..=DESCRIPTION_MAX).rev().find(|&i| t.is_char_boundary(i));
        t.truncate(whole.unwrap_or(0));
        t.shrink_to_fit();
    }
    Ok(text)
}

/// A count that does not fit reads as absent, as it does on the host: one title's number must
/// not fail the whole catalog.
fn lenient_count<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u8>, D::Error> {
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(v.and_then(|v| u8::try_from(v.as_u64()?).ok()))
}

/// The limits a shelf of `games` offers in its age filter: none when no title has a rating.
pub fn age_limits(games: &[GameEntry]) -> Vec<AgeRating> {
    AgeRating::limits(games.iter().flat_map(|g| g.age_ratings.iter().copied()))
}

/// A choice of the age filter as a player reads it: `Any rating`, or `Up to PEGI 12`.
pub fn age_label(limit: Option<AgeRating>) -> String {
    match limit {
        None => pf_l10n::client::lib_age_any().into(),
        Some(r) => pf_l10n::client::lib_age_up_to(r.name()),
    }
}

/// `PEGI 12, ESRB T` for a details sheet. `None` when no board rated the title.
pub fn age_line(ratings: &[AgeRating]) -> Option<String> {
    let names: Vec<&str> = ratings.iter().map(|r| r.name()).collect();
    (!names.is_empty()).then(|| names.join(", "))
}

/// One host-set field as a player reads it: `1080p`, `60 Hz`, `HDR off`, `DualSense`. `field`
/// is the settings row's preset field (`resolution`, `refresh_hz`, `hdr_enabled`, `gamepad`);
/// `None` when the override leaves it to the device.
pub fn override_value(o: &GameOverrides, field: &str) -> Option<String> {
    use pf_l10n::client as c;
    match field {
        "resolution" => o.lines.map(|l| format!("{l}p")),
        "refresh_hz" => o.hz.map(pf_l10n::common::common_hz),
        "hdr_enabled" => o.hdr.map(|on| {
            if on {
                c::lib_host_override_hdr_on()
            } else {
                c::lib_host_override_hdr_off()
            }
            .to_string()
        }),
        "gamepad" => o
            .gamepad_pref()
            .map(|p| crate::menu_nav::pad_name(p).to_string()),
        _ => None,
    }
}

/// `Host: 1080p60 DualSense` for a launch hold, a details sheet or a link prompt: the shared
/// override's name, else the values, `Host: 1080p60, DualSense`. `None` when nothing is set.
pub fn host_line(o: &GameOverrides) -> Option<String> {
    if o.is_empty() {
        return None;
    }
    if let Some(name) = o.name.as_deref().filter(|n| !n.trim().is_empty()) {
        return Some(pf_l10n::client::lib_host_override(name));
    }
    let mode = match (o.lines, o.hz) {
        (Some(l), Some(z)) => Some(format!("{l}p{z}")),
        _ => override_value(o, "resolution").or_else(|| override_value(o, "refresh_hz")),
    };
    let values: Vec<String> = [
        mode,
        override_value(o, "hdr_enabled"),
        override_value(o, "gamepad"),
    ]
    .into_iter()
    .flatten()
    .collect();
    // `beyond_screen` alone sets no value a player reads.
    (!values.is_empty()).then(|| pf_l10n::client::lib_host_override(values.join(", ")))
}

/// A title's files on the host, from the library entry's `install`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct TitleInstall {
    /// `installed` or `missing`; a word this build doesn't know reads as installed.
    #[serde(default)]
    pub state: String,
    /// The download size while missing, the size on disk once installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// Free space where the download goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
}

impl TitleInstall {
    pub fn missing(&self) -> bool {
        self.state == "missing"
    }
}

/// One title's play numbers as the host keeps them: the last launch (unix ms), total and
/// last-run play time (ms), and the launch count. Every field defaults, so a host that adds
/// or drops one never fails the catalog.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct GameStats {
    pub last_played_unix_ms: u64,
    pub play_time_ms: u64,
    pub last_run_ms: u64,
    pub launch_count: u32,
}

/// The console's desktop-tile id. `\0` prefix as Home's Add and Rescan tiles use: a host
/// title id is a store reference, and none of them can start with a NUL. Lives here, not in
/// the console, because [`crate::collate`] has to keep the tile out of every group and the
/// shells that have no such tile simply never match it.
pub const DESKTOP_ID: &str = "\0desktop";

/// The mark that tile draws, as an [`icon`](GameEntry::icon) token. Not a brand mark: each
/// shell resolves it through its own icon set — Lucide `monitor` on the three that carry
/// [`crate::lucide`], the nearest system symbol on Apple and Android.
pub const DESKTOP_ICON: &str = "monitor";

/// Monogram for a poster without art: the first letters of the first two words. Every
/// Rust shell draws its placeholder tiles with it.
pub fn initials(title: &str) -> String {
    title
        .split_whitespace()
        .take(2)
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

/// Store id → display label. One table for the console, the GTK dialog and the WinUI dialog.
pub fn store_label(store: &str) -> &'static str {
    store_key_label(store_key(store))
}

/// The poster badge. A `custom` entry names its platform where it has one: an emulator's
/// ROM reads `Wii`, not "Custom". Every other store keeps its brand.
pub fn badge_label<'a>(store: &str, platform: Option<&'a str>) -> &'a str {
    match platform.map(str::trim) {
        Some(p) if store == "custom" && !p.is_empty() => p,
        _ => store_label(store),
    }
}

/// [`store_key`] of a store this build does not know.
pub(crate) const UNKNOWN_STORE: &str = "Game";
const CUSTOM_STORE: &str = "Custom";

/// Store id → the name group keys and the Store sort use: the same in every language, never
/// drawn.
pub(crate) fn store_key(store: &str) -> &'static str {
    match store {
        "steam" => "Steam",
        "custom" => CUSTOM_STORE,
        "heroic" => "Heroic",
        "lutris" => "Lutris",
        "epic" => "Epic",
        "gog" => "GOG",
        "xbox" => "Xbox",
        _ => UNKNOWN_STORE,
    }
}

/// The text for a [`store_key`]. A brand is its own.
pub(crate) fn store_key_label(key: &str) -> &str {
    match key {
        CUSTOM_STORE => pf_l10n::client::lib_store_custom(),
        UNKNOWN_STORE => pf_l10n::client::lib_store_other(),
        brand => brand,
    }
}

impl GameEntry {
    pub fn is_launcher(&self) -> bool {
        self.role.as_deref() == Some("launcher")
    }

    /// Re-check before interpolating into a resource name or path. Callers
    /// concatenate this into `pf-launcher-{t}-symbolic` and asset lookups.
    pub fn icon_token(&self) -> Option<&str> {
        let t = self.icon.as_deref()?;
        let ok = !t.is_empty()
            && t.len() <= 32
            && t.starts_with(|c: char| c.is_ascii_lowercase())
            && t.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        ok.then_some(t)
    }
}

/// Why a management call failed. Only [`Unreachable`](Self::Unreachable) leaves open whether
/// the host is up: behind every other kind is a host that answered, or a call that never went
/// out. A `String` is the cause, in the operator's words.
#[derive(Clone, Debug)]
pub enum LibraryError {
    /// Host rejected the client cert — this device is not on the paired list.
    NotPaired,
    /// Host cert did not hash to the pinned fingerprint (impostor or rotated).
    PinMismatch,
    /// The host has no ML-DSA-87 certificate: its version is older than this client takes.
    HostNeedsUpdate,
    Http(u16),
    /// Nothing answered: a refused connection, no route, or the connect limit spent.
    Unreachable(String),
    /// Connected, then the request ran past its limit.
    Timeout(String),
    /// An answer this build can't read: a cut body, malformed HTTP or JSON, or a body past
    /// its cap.
    BadReply(String),
    /// The TLS handshake failed for another reason than the pin.
    Tls(String),
    /// This device's own certificate or key does not load.
    Identity(String),
}

impl LibraryError {
    /// Whether a shelf that failed offers Retry: the host was silent, slow or garbled, or failed
    /// on its own side. A refusal and a certificate stay as they are however often it is asked.
    pub fn can_retry(&self) -> bool {
        match self {
            Self::Unreachable(_) | Self::Timeout(_) | Self::BadReply(_) => true,
            Self::Http(status) => *status >= 500,
            Self::NotPaired
            | Self::PinMismatch
            | Self::HostNeedsUpdate
            | Self::Tls(_)
            | Self::Identity(_) => false,
        }
    }

    /// Whether pairing with the host again is what helps.
    pub fn needs_pairing(&self) -> bool {
        matches!(self, Self::NotPaired | Self::PinMismatch)
    }

    /// Whether the call ended without the host's verdict. `false` is a refusal, which stays
    /// one however often it is asked.
    #[cfg(any(fetch, test))]
    fn unanswered(&self) -> bool {
        match self {
            Self::NotPaired | Self::PinMismatch | Self::HostNeedsUpdate | Self::Http(_) => false,
            Self::Unreachable(_)
            | Self::Timeout(_)
            | Self::BadReply(_)
            | Self::Tls(_)
            | Self::Identity(_) => true,
        }
    }
}

impl std::fmt::Display for LibraryError {
    /// A phrase, never a sentence. Every caller supplies the frame — a
    /// "Couldn't load the library" title on the three library screens, a
    /// "{label} failed — " lead on a host action, "Couldn't send logs — " on
    /// an upload. A sentence here reads as a second headline under the first.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use pf_l10n::client as m;
        match self {
            LibraryError::NotPaired => f.write_str(m::error_mgmt_not_paired()),
            LibraryError::PinMismatch => f.write_str(m::error_mgmt_pin_mismatch()),
            LibraryError::HostNeedsUpdate => f.write_str(pf_l10n::host::reject_host_needs_update()),
            LibraryError::Http(code) => f.write_str(&m::error_mgmt_refused(code)),
            LibraryError::Unreachable(why)
            | LibraryError::Timeout(why)
            | LibraryError::BadReply(why)
            | LibraryError::Tls(why)
            | LibraryError::Identity(why) => f.write_str(&m::error_mgmt_unreachable(why)),
        }
    }
}

pub fn base_url(addr: &str, mgmt_port: u16) -> String {
    if addr.contains(':') {
        format!("https://[{addr}]:{mgmt_port}")
    } else {
        format!("https://{addr}:{mgmt_port}")
    }
}

/// The time limits of one management request.
#[cfg(fetch)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Until the host takes the TCP connection.
    pub connect: Duration,
    /// Until the answer is read, the connect included.
    pub whole: Duration,
}

#[cfg(fetch)]
impl Budget {
    /// Every request of a desktop client.
    pub const DESKTOP: Budget = Budget {
        connect: Duration::from_secs(5),
        whole: Duration::from_secs(10),
    };
}

/// [`crate::trust::mgmt_certs`], as a management call fails.
#[cfg(fetch)]
fn certs(name: [u8; 32]) -> Result<(&'static (String, String), [u8; 32]), LibraryError> {
    crate::trust::mgmt_certs(name).map_err(|e| LibraryError::Identity(e.to_string()))
}

/// mTLS agent: client cert from `identity`, server checked by `pin`, each request within
/// `budget`. Both certificates are used as given.
#[cfg(fetch)]
pub fn agent_within(
    identity: &(String, String),
    pin: [u8; 32],
    budget: Budget,
) -> Result<ureq::Agent, LibraryError> {
    let verify = punktfunk_core::tls::PinVerify::new(Some(pin));
    let cfg = punktfunk_core::tls::client_auth_config(verify, (&identity.0, &identity.1))
        .map_err(|e| LibraryError::Identity(format!("client auth: {e}")))?;
    // ureq's `TlsConfig` has no custom-verifier hook; wrap this `ClientConfig`
    // via `tls::ureq_agent`.
    Ok(punktfunk_core::tls::ureq_agent::agent(
        Arc::new(cfg),
        ureq::Agent::config_builder()
            .timeout_connect(Some(budget.connect))
            .timeout_global(Some(budget.whole))
            .build(),
    ))
}

/// One answer of `GET /api/v1/library/page`. `total`, `platforms` and `not_installed` stay
/// undecoded: every shell collates the whole catalog itself. `event_seq` is absent from a host
/// that has no library change route.
#[derive(Deserialize)]
struct LibraryPage<T> {
    items: Vec<T>,
    #[serde(default)]
    next_cursor: Option<String>,
    #[serde(default)]
    event_seq: Option<u64>,
}

/// Titles a request: the host's ceiling for one page.
pub const PAGE_LIMIT: u32 = 200;

/// 500 pages of 200 is 100 000 titles. A host whose cursor never runs out stops here.
const MAX_PAGES: usize = 500;

/// The whole catalog, a page at a time, so no answer grows with the library. `get` takes
/// the cursor of the page before and answers one page's body; `bad_reply` words a body
/// that does not decode. Any page failing fails the walk: half a catalog is not one.
pub fn walk_pages<T: serde::de::DeserializeOwned, E>(
    get: impl FnMut(Option<&str>) -> Result<String, E>,
    bad_reply: impl Fn(String) -> E,
) -> Result<Vec<T>, E> {
    walk_pages_with_seq(get, bad_reply).map(|(games, _)| games)
}

/// [`walk_pages`], with the first page's `event_seq`: the oldest of the walk, so a library
/// watch from it misses no change made while later pages were read.
pub fn walk_pages_with_seq<T: serde::de::DeserializeOwned, E>(
    mut get: impl FnMut(Option<&str>) -> Result<String, E>,
    bad_reply: impl Fn(String) -> E,
) -> Result<(Vec<T>, Option<u64>), E> {
    let mut games = Vec::new();
    let mut seq = None;
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let body = get(cursor.as_deref())?;
        let page: LibraryPage<T> =
            serde_json::from_str(&body).map_err(|e| bad_reply(format!("bad JSON: {e}")))?;
        if cursor.is_none() {
            seq = page.event_seq;
        }
        games.extend(page.items);
        match page.next_cursor {
            // A cursor that does not move would ask for the same page forever.
            Some(next) if !next.is_empty() && cursor.as_deref() != Some(next.as_str()) => {
                cursor = Some(next);
            }
            _ => break,
        }
    }
    Ok((games, seq))
}

/// How long the stream port gets to answer a management connection before HTTPS is asked.
#[cfg(fetch)]
const TUNNEL_WAIT: Duration = Duration::from_secs(3);

/// A management answer: its status and body.
#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Reply {
    /// The body of a 2xx; 401/403 → [`LibraryError::NotPaired`], anything else `Http`.
    pub fn ok(self) -> Result<Vec<u8>, LibraryError> {
        match self.status {
            200..=299 => Ok(self.body),
            401 | 403 => Err(LibraryError::NotPaired),
            code => Err(LibraryError::Http(code)),
        }
    }
}

/// A paired host's management API as this device: over the stream port's tunnel when
/// `stream_port` is known (non-zero), which needs no TCP connection to `mgmt_port`, else over
/// HTTPS on `mgmt_port`.
#[cfg(fetch)]
#[derive(Clone)]
pub struct HostApi {
    pub addr: String,
    pub mgmt_port: u16,
    pub stream_port: u16,
    pub identity: (String, String),
    pub pin: Option<[u8; 32]>,
    /// The longest body an HTTPS answer may have, in decoded bytes. The stream port has its own.
    pub body_cap: u64,
}

#[cfg(fetch)]
impl HostApi {
    /// This host with the desktop's [`body_cap`](Self::body_cap).
    pub fn new(
        addr: &str,
        mgmt_port: u16,
        stream_port: u16,
        identity: &(String, String),
        pin: Option<[u8; 32]>,
    ) -> HostApi {
        HostApi {
            addr: addr.to_string(),
            mgmt_port,
            stream_port,
            identity: identity.clone(),
            pin,
            body_cap: ART_MAX_BYTES,
        }
    }

    /// [`agent_within`] the desktop's limits for this host, on the certificates
    /// [`crate::trust::mgmt_certs`] picks. A host with no pin has no certificate to be checked
    /// against, so no call goes out to it: it fails as not paired.
    pub fn agent(&self) -> Result<ureq::Agent, LibraryError> {
        let (identity, pin) = certs(self.pin.ok_or(LibraryError::NotPaired)?)?;
        agent_within(identity, pin, Budget::DESKTOP)
    }

    /// `https://addr:mgmt_port`, the origin host-relative art resolves against.
    pub fn base(&self) -> String {
        base_url(&self.addr, self.mgmt_port)
    }

    /// Where calls go: [`LOOPBACK`](crate::trust::local::LOOPBACK) for this device's own host,
    /// so it sees a loopback peer, else `addr`.
    fn dial(&self) -> &str {
        use crate::trust::local;
        match self.pin {
            Some(p) if local::is_this_device(&crate::trust::hex(&p)) => local::LOOPBACK,
            _ => &self.addr,
        }
    }

    /// `method` `path` with `body` as (content type, bytes), over the tunnel and then over
    /// HTTPS with `https`, both to [`Self::dial`]. The tunnel's answer stands, except 401, 403
    /// and 405: a host that predates stamping the client certificate on its tunnel refuses the
    /// paired lane there, and one before 0.47 carries no `PUT` or `PATCH`. Its refusal stands
    /// only when HTTPS can't be reached either.
    pub(crate) fn call(
        &self,
        https: &ureq::Agent,
        method: &str,
        path: &str,
        body: Option<(&str, &[u8])>,
    ) -> Result<Reply, LibraryError> {
        let mut refused = None;
        if self.stream_port != 0 {
            let req = punktfunk_core::client::mgmt::Request {
                method,
                path,
                content_type: body.map(|b| b.0),
                body: body.map_or(&[], |b| b.1),
            };
            let (identity, pin) = certs(self.pin.ok_or(LibraryError::NotPaired)?)?;
            let id = (identity.0.as_str(), identity.1.as_str());
            let (addr, port) = (self.dial(), self.stream_port);
            let answer =
                punktfunk_core::client::mgmt::request(addr, port, id, Some(pin), TUNNEL_WAIT, &req);
            match answer {
                Ok(r) => {
                    let reply = Reply {
                        status: r.status,
                        body: r.body,
                    };
                    if !matches!(reply.status, 401 | 403 | 405) {
                        return Ok(reply);
                    }
                    refused = Some(reply);
                }
                Err(punktfunk_core::PunktfunkError::Crypto) => {
                    return Err(LibraryError::PinMismatch)
                }
                Err(punktfunk_core::PunktfunkError::Rejected(..)) => {
                    return Err(LibraryError::HostNeedsUpdate)
                }
                Err(e) => {
                    tracing::debug!(error = %e, path, "stream port did not answer — asking HTTPS")
                }
            }
        }
        match (self.https(https, method, path, body, &[]), refused) {
            (Err(e), Some(refused)) if e.unanswered() => Ok(refused),
            (answer, _) => answer,
        }
    }

    /// [`Self::call`]'s HTTPS half. `decodes` is [`fetch_host_art`]'s.
    fn https(
        &self,
        https: &ureq::Agent,
        method: &str,
        path: &str,
        body: Option<(&str, &[u8])>,
        decodes: &[&str],
    ) -> Result<Reply, LibraryError> {
        let unreachable = |e: &dyn std::fmt::Display| LibraryError::Unreachable(e.to_string());
        let mut req = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", base_url(self.dial(), self.mgmt_port)));
        if let Some((content_type, _)) = body {
            req = req.header("Content-Type", content_type);
        }
        if !decodes.is_empty() {
            req = req.header("Accept", format!("{},image/*;q=0.1", decodes.join(",")));
        }
        let req = req
            .body(body.map_or(&[][..], |b| b.1))
            .map_err(|e| unreachable(&e))?;
        let req = https
            .configure_request(req)
            .http_status_as_error(false)
            .build();
        let mut resp = https.run(req).map_err(classify)?;
        let status = resp.status().as_u16();
        if let Some(kind) = undecodable(&resp, decodes).filter(|_| (200..300).contains(&status)) {
            let why = format!("undecodable art type {kind}");
            return Err(LibraryError::BadReply(why));
        }
        let body = pf_update_check::body::read_capped(&mut resp, self.body_cap)
            .map_err(|e| LibraryError::BadReply(format!("read body: {e}")))?;
        Ok(Reply { status, body })
    }

    /// `GET {path}` on the caller's agent, decoded.
    pub(crate) fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        https: &ureq::Agent,
        path: &str,
    ) -> Result<T, LibraryError> {
        let body = self.call(https, "GET", path, None)?.ok()?;
        serde_json::from_slice(&body).map_err(|e| LibraryError::BadReply(format!("bad JSON: {e}")))
    }
}

/// The image type `resp` names, when `decodes` names types and this is none of them. A body
/// with no type, or not an image's, is read: its bytes will tell.
#[cfg(fetch)]
fn undecodable(resp: &ureq::http::Response<ureq::Body>, decodes: &[&str]) -> Option<String> {
    let kind = resp.headers().get("content-type")?.to_str().ok()?;
    let kind = kind.split(';').next()?.trim().to_ascii_lowercase();
    let foreign = kind.starts_with("image/") && !decodes.contains(&kind.as_str());
    (!decodes.is_empty() && foreign).then_some(kind)
}

/// `path` naming `profile` with the `as` query, as a person's or a side's call does; `None`
/// leaves it as it is.
pub(crate) fn named(path: &str, profile: Option<&str>) -> String {
    match profile {
        Some(p) => {
            let sep = if path.contains('?') { '&' } else { '?' };
            format!("{path}{sep}as={}", query_value(p))
        }
        None => path.to_string(),
    }
}

/// `s` percent-encoded for a query value.
pub(crate) fn query_value(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The catalog as `profile` plays it (`as=`), else the box's, with the profile it was fetched
/// as. `get` answers one path's status and body. A host older than the paged route refuses it,
/// so `GET /api/v1/library` answers whole instead. A profile the host no longer holds (404
/// `profile_unknown`) is asked once more as the box, and that answer stands, as the box's.
/// `clients/shared/library-profile-vectors.json` pins this here, in Swift and in Kotlin.
pub fn fetch_catalog(
    profile: Option<&str>,
    get: impl FnMut(&str) -> Result<(u16, Vec<u8>), LibraryError>,
) -> Result<(Vec<GameEntry>, Option<&str>), LibraryError> {
    fetch_catalog_with_seq(profile, get).map(|(games, profile, _)| (games, profile))
}

/// A fetched catalog, the profile it was fetched as, and where a library watch starts.
pub type Fetched<'p, T = GameEntry> = (Vec<T>, Option<&'p str>, Option<u64>);

/// [`fetch_catalog`], with where a library watch starts: the first page's `event_seq` in the
/// walk that stood. `None` from a host without the change route, or one that answered whole.
pub fn fetch_catalog_with_seq(
    profile: Option<&str>,
    get: impl FnMut(&str) -> Result<(u16, Vec<u8>), LibraryError>,
) -> Result<Fetched<'_>, LibraryError> {
    read_catalog(profile, get)
}

/// A title of an answer to a request that names a profile. Its `stats` are that profile's own,
/// `stats.mine` on the wire, and it has none where that profile never launched it, whoever else
/// did. Every host that has profiles keeps numbers by profile, so a title without `mine` is one
/// that profile never launched. `clients/shared/play-number-vectors.json` pins this here, in
/// Swift and in Kotlin.
pub(crate) struct Own<T>(pub(crate) T);

impl<'de, T: serde::de::DeserializeOwned> Deserialize<'de> for Own<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut row = serde_json::Map::deserialize(d)?;
        if let Some(mut stats) = row.remove("stats") {
            let own = stats.get_mut("mine").map(serde_json::Value::take);
            row.extend(own.map(|own| ("stats".to_owned(), own)));
        }
        let row = T::deserialize(serde_json::Value::Object(row));
        row.map(Own).map_err(serde::de::Error::custom)
    }
}

/// [`fetch_catalog_with_seq`], each title read as the caller's own `T`. A catalog holds one set of
/// play numbers, the profile's or the totals, and it is chosen here: a screen reads `stats`.
fn read_catalog<T: serde::de::DeserializeOwned>(
    profile: Option<&str>,
    mut get: impl FnMut(&str) -> Result<(u16, Vec<u8>), LibraryError>,
) -> Result<Fetched<'_, T>, LibraryError> {
    if profile.is_some() {
        let gone = std::cell::Cell::new(false);
        let own = walk_catalog::<Own<T>>(profile, &gone, &mut get);
        if own.is_ok() || !gone.get() {
            let titles = |rows: Vec<Own<T>>| rows.into_iter().map(|Own(title)| title).collect();
            return own.map(|(rows, seq)| (titles(rows), profile, seq));
        }
    }
    walk_catalog(None, &Default::default(), &mut get).map(|(games, seq)| (games, None, seq))
}

/// The catalog as `profile` plays it, and the first page's `event_seq`. `gone` turns true when the
/// host no longer holds that profile.
fn walk_catalog<T: serde::de::DeserializeOwned>(
    profile: Option<&str>,
    gone: &std::cell::Cell<bool>,
    get: &mut impl FnMut(&str) -> Result<(u16, Vec<u8>), LibraryError>,
) -> Result<(Vec<T>, Option<u64>), LibraryError> {
    let mut body = |path: String| {
        let (status, body) = get(&named(&path, profile))?;
        if profile.is_some() && status == 404 {
            let coded = serde_json::from_slice::<serde_json::Value>(&body);
            gone.set(coded.is_ok_and(|v| v["code"] == "profile_unknown"));
        }
        let body = Reply { status, body }.ok()?;
        Ok(String::from_utf8_lossy(&body).into_owned())
    };
    let paged = walk_pages_with_seq(
        |cursor| {
            let mut path = format!("/api/v1/library/page?limit={PAGE_LIMIT}");
            if let Some(c) = cursor {
                path.push_str("&cursor=");
                path.push_str(&query_value(c));
            }
            body(path)
        },
        LibraryError::BadReply,
    );
    match paged {
        Err(LibraryError::NotPaired | LibraryError::Http(404)) if !gone.get() => {
            let all = body("/api/v1/library".into())?;
            let whole = serde_json::from_str(&all);
            let whole = whole.map_err(|e| LibraryError::BadReply(format!("bad JSON: {e}")));
            whole.map(|games| (games, None))
        }
        walked => walked,
    }
}

/// [`fetch_catalog`] over [`HostApi`]'s lanes. 401/403 → [`LibraryError::NotPaired`]; pin
/// failure → [`LibraryError::PinMismatch`].
#[cfg(fetch)]
pub fn fetch_games<'p>(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
    profile: Option<&'p str>,
) -> Result<(Vec<GameEntry>, Option<&'p str>), LibraryError> {
    let api = HostApi::new(addr, mgmt_port, stream_port, identity, pin);
    api.fetch_games_with_seq(profile)
        .map(|(games, profile, _)| (games, profile))
}

#[cfg(fetch)]
impl HostApi {
    /// [`fetch_games`] with where a library watch starts ([`fetch_catalog_with_seq`]).
    pub fn fetch_games_with_seq<'p>(
        &self,
        profile: Option<&'p str>,
    ) -> Result<Fetched<'p>, LibraryError> {
        self.fetch_catalog(&self.agent()?, profile)
    }

    /// [`Self::fetch_games_with_seq`] on the caller's agent, each title read as the caller's own
    /// `T`: a row that `T` can't read fails the whole catalog.
    pub fn fetch_catalog<'p, T: serde::de::DeserializeOwned>(
        &self,
        https: &ureq::Agent,
        profile: Option<&'p str>,
    ) -> Result<Fetched<'p, T>, LibraryError> {
        read_catalog(profile, |path| {
            let reply = self.call(https, "GET", path, None)?;
            Ok((reply.status, reply.body))
        })
    }

    /// A watch on this host's library from `since`, the seq [`Self::fetch_games_with_seq`]
    /// answered. `None` with no stream port or pin: the watch runs over the stream port alone,
    /// on the certificates [`crate::trust::mgmt_certs`] picks.
    pub fn watch(&self, since: u64) -> Option<punktfunk_core::client::library_watch::LibraryWatch> {
        use punktfunk_core::client::library_watch::LibraryWatch;
        let pin = self.pin.filter(|_| self.stream_port != 0)?;
        let (identity, pin) = certs(pin).ok()?;
        let id = (identity.0.as_str(), identity.1.as_str());
        let watch = LibraryWatch::open(self.dial(), self.stream_port, id, Some(pin), since);
        watch
            .inspect_err(|e| tracing::debug!(error = %e, "library watch did not start"))
            .ok()
    }
}

/// One title currently launched, from `GET /api/v1/status`. Partial
/// `ActiveGame`: grace stays undecoded so a shelf does not break when
/// the operator payload grows.
#[derive(Clone, Debug, Deserialize)]
pub struct RunningGame {
    /// Store-qualified id (`steam:570`); join key onto [`GameEntry`].
    /// Absent for an operator-typed GameStream command (no catalog row).
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default)]
    pub title: String,
    /// `launching` | `running` | `window` | `exited` | `untracked` | `grace` |
    /// `detached`. A String so an unknown host value cannot fail the whole list decode.
    #[serde(default)]
    pub state: String,
    /// `running`, and the host will report `window` once the game's window is up.
    /// False from a host that cannot see windows, or predates them.
    #[serde(default)]
    pub awaiting_window: bool,
    /// The live session streaming it; `None` for a game nobody streams.
    #[serde(default)]
    pub session_id: Option<u64>,
    /// This device may end it ([`end_game`]): a game it launched. False from a
    /// host that predates the field.
    #[serde(default)]
    pub endable: bool,
    /// `native` | `gamestream` | `web` | `local`; empty from a host that predates the field.
    /// `local` is a title the host started on its own screen, with no stream.
    #[serde(default)]
    pub plane: String,
    /// Why a launch on the host's own screen stopped, for a while after it did.
    #[serde(default)]
    pub outcome: Option<LaunchVerdict>,
}

/// A launch that was refused late or died at the start: the host's `LaunchOutcome` id and its
/// parameters, worded here ([`crate::host_text::word`]).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct LaunchVerdict {
    pub code: String,
    #[serde(default)]
    pub params: serde_json::Map<String, serde_json::Value>,
}

impl LaunchVerdict {
    /// The sentence for `title`: the host's message in this app's language, `title` filled in
    /// where the host left it out; a code this build doesn't know reads as "didn't start".
    pub fn line(&self, title: &str) -> String {
        let values: Vec<(&str, String)> = (self.params.iter())
            .map(|(k, v)| {
                (
                    k.as_str(),
                    v.as_str().map_or_else(|| v.to_string(), str::to_string),
                )
            })
            .chain((!self.params.contains_key("title")).then(|| ("title", title.to_string())))
            .collect();
        let params: Vec<(&str, &str)> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let fallback = pf_l10n::client::lib_hold_gave_up_not_started(title);
        crate::host_text::word(&self.code, &params, &fallback)
    }
}

/// What asking the host to start a title on its own screen came to
/// (`POST /api/v1/game/launch`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalLaunch {
    /// The host took it and starts the title.
    Started,
    /// The host already runs it.
    Running,
    /// The host's own sentence for why not.
    Refused(String),
    /// A host without the route.
    HostTooOld,
    Failed(String),
}

impl LocalLaunch {
    /// A 2xx is taken: `running: true` in its body means it was already up. Otherwise the
    /// host's sentence from its `ApiError` body, worded by its code; with none, 404 and 405 mean
    /// the route is missing and any other status is a failure.
    pub fn from_reply(code: u16, body: &str) -> LocalLaunch {
        let running =
            || serde_json::from_str::<serde_json::Value>(body).is_ok_and(|v| v["running"] == true);
        match (code, crate::host_text::api_error(body)) {
            (200..=299, _) if running() => LocalLaunch::Running,
            (200..=299, _) => LocalLaunch::Started,
            (_, Some(m)) => LocalLaunch::Refused(m),
            (404 | 405, _) => LocalLaunch::HostTooOld,
            (code, _) => LocalLaunch::Failed(pf_l10n::client::error_mgmt_refused(code)),
        }
    }

    /// Whether an answer leaves the host's version open: a refusal with no `code`, which a
    /// host without the route gives too (401 to a path no device may use).
    pub fn uncoded(code: u16, body: &str) -> bool {
        let coded = serde_json::from_str::<serde_json::Value>(body)
            .is_ok_and(|v| v["code"].as_str().is_some_and(|c| !c.is_empty()));
        !(200..=299).contains(&code) && !coded
    }

    /// An uncoded refusal, judged by `host`, the body of `GET /api/v1/host`: a host that does
    /// not say `local_play: true` has no route, one that does refused for its own reason, and
    /// no answer is this device's own miss (not paired, unreachable).
    pub fn judged_by_host(self, host: Result<&[u8], &LibraryError>) -> LocalLaunch {
        let plays = |body: &[u8]| {
            serde_json::from_slice::<serde_json::Value>(body).is_ok_and(|v| v["local_play"] == true)
        };
        match host {
            Ok(body) if plays(body) => self,
            Ok(_) => LocalLaunch::HostTooOld,
            Err(e) => LocalLaunch::Failed(e.to_string()),
        }
    }

    /// The sentence for a launch that did not happen; `None` when the host took it.
    pub fn refusal(&self) -> Option<String> {
        use pf_l10n::client as m;
        match self {
            LocalLaunch::Started | LocalLaunch::Running => None,
            LocalLaunch::Refused(why) => Some(why.clone()),
            LocalLaunch::HostTooOld => Some(m::error_local_host_too_old().into()),
            LocalLaunch::Failed(why) => Some(m::dial_connect_failed(why)),
        }
    }
}

/// `POST /api/v1/game/launch` for `app_id` to this device's own host, at
/// [`LOOPBACK`](crate::trust::local::LOOPBACK) on `mgmt_port` and `stream_port`. The host
/// starts it on its own screen. An uncoded refusal asks `GET /api/v1/host` once whether the
/// host has the route at all ([`LocalLaunch::judged_by_host`]). Blocking.
#[cfg(desktop)]
pub fn launch_local(
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: [u8; 32],
    app_id: &str,
) -> LocalLaunch {
    let lo = crate::trust::local::LOOPBACK;
    let api = HostApi::new(lo, mgmt_port, stream_port, identity, Some(pin));
    let https = match api.agent() {
        Ok(a) => a,
        Err(e) => return LocalLaunch::Failed(e.to_string()),
    };
    let body = serde_json::json!({ "app_id": app_id }).to_string();
    // The host's game is not this process's child: Windows lets it take the foreground only
    // when the window in front says so first.
    #[cfg(windows)]
    {
        use windows::Win32::winuser::{AllowSetForegroundWindow, ASFW_ANY};
        // SAFETY: takes a process id by value and touches no memory of ours.
        if !unsafe { AllowSetForegroundWindow(ASFW_ANY) }.as_bool() {
            tracing::debug!("foreground not handed on");
        }
    }
    let json = Some(("application/json", body.as_bytes()));
    let reply = match api.call(&https, "POST", "/api/v1/game/launch", json) {
        Ok(r) => r,
        Err(e) => return LocalLaunch::Failed(e.to_string()),
    };
    let said = String::from_utf8_lossy(&reply.body);
    let answer = LocalLaunch::from_reply(reply.status, &said);
    if !LocalLaunch::uncoded(reply.status, &said) {
        return answer;
    }
    let host = (api.call(&https, "GET", "/api/v1/host", None)).and_then(Reply::ok);
    answer.judged_by_host(host.as_deref())
}

/// One title's download, from `GET /api/v1/status` `downloads[]`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct DownloadProgress {
    #[serde(default)]
    pub app_id: String,
    /// `queued` | `downloading` | `paused` | `installing` | `done` | `failed` | `cancelled`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub done_bytes: u64,
    #[serde(default)]
    pub total_bytes: Option<u64>,
    #[serde(default)]
    pub rate_bps: Option<u64>,
    #[serde(default)]
    pub eta_s: Option<u64>,
    /// The plugin's words: `File 2 of 3`, `Verifying`.
    #[serde(default)]
    pub phase: Option<String>,
    /// Why it failed, one sentence.
    #[serde(default)]
    pub error: Option<String>,
}

impl DownloadProgress {
    /// Making progress, or expected to: a launch waits on it.
    pub fn live(&self) -> bool {
        matches!(self.state.as_str(), "queued" | "downloading" | "installing")
    }

    /// 0–1 of the total, when the total is known.
    pub fn fraction(&self) -> Option<f64> {
        self.total_bytes
            .filter(|t| *t > 0)
            .map(|t| (self.done_bytes as f64 / t as f64).clamp(0.0, 1.0))
    }

    /// What a launch screen says under the title: `12.3 GB of 26 GB · 48 MB/s · about 4 min
    /// left`, `Installing…`, `Waiting for its turn to download…`.
    pub fn line(&self) -> String {
        use pf_l10n::client as m;
        match self.state.as_str() {
            "queued" => return m::lib_download_queued().into(),
            "installing" => {
                return self
                    .phase
                    .clone()
                    .unwrap_or_else(|| m::lib_download_installing().into())
            }
            _ => {}
        }
        let done = human_bytes(self.done_bytes);
        let mut parts = vec![match self.total_bytes.filter(|t| *t > 0) {
            Some(total) => m::lib_download_progress(done, human_bytes(total)),
            None => m::lib_download_so_far(done),
        }];
        if let Some(rate) = self.rate_bps.filter(|_| self.state == "downloading") {
            parts.push(m::lib_download_rate(human_bytes(rate)));
        }
        if let Some(eta) = self.eta_s.filter(|_| self.state == "downloading") {
            parts.push(match eta {
                0..60 => m::lib_download_eta_soon().into(),
                60..3600 => m::lib_download_eta_minutes((eta + 30) / 60),
                _ => m::lib_download_eta_hours(eta / 3600, (eta % 3600) / 60),
            });
        }
        parts.join(" \u{b7} ")
    }

    /// Why a launch that waited on it didn't start the title; `None` while it may still.
    pub fn stopped(&self, title: &str) -> Option<String> {
        use pf_l10n::host as m;
        Some(match self.state.as_str() {
            "failed" => match self.error.as_deref() {
                Some(why) => m::launch_download_failed_reason(title, why),
                None => m::launch_download_failed(title),
            },
            "cancelled" => m::launch_download_cancelled(title),
            "paused" => m::launch_download_paused(title),
            _ => return None,
        })
    }
}

/// What a title menu offers for a title's files. At most one applies at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallAction {
    Install,
    Pause,
    Resume,
    Remove,
}

impl InstallAction {
    /// The one row a title menu shows, if any. `grants` is `/status` `grants`; `None` (a host
    /// that predates it) allows starting a download and nothing else.
    pub fn for_title(
        install: Option<&TitleInstall>,
        download: Option<&DownloadProgress>,
        grants: Option<u32>,
    ) -> Option<InstallAction> {
        use punktfunk_core::quic::{GRANT_LAUNCH, GRANT_MANAGE_GAMES};
        let install = install?;
        let launch = grants.is_none_or(|g| g & GRANT_LAUNCH != 0);
        let manage = grants.is_some_and(|g| g & GRANT_MANAGE_GAMES != 0);
        let action = match download.map(|d| d.state.as_str()) {
            Some("queued" | "downloading") => InstallAction::Pause,
            Some("installing") => return None,
            Some("paused") => InstallAction::Resume,
            Some("done") => InstallAction::Remove,
            _ if install.missing() => InstallAction::Install,
            _ => InstallAction::Remove,
        };
        let allowed = match action {
            InstallAction::Install | InstallAction::Resume => launch,
            InstallAction::Pause | InstallAction::Remove => manage,
        };
        allowed.then_some(action)
    }

    /// The menu row: `Install · 26 GB (212 GB free)`, `Remove download · 26 GB`.
    pub fn label(self, install: Option<&TitleInstall>) -> String {
        use pf_l10n::client as m;
        let size = install.and_then(|i| i.size_bytes).map(human_bytes);
        match self {
            InstallAction::Install => {
                let free = install.and_then(|i| i.free_bytes).map(human_bytes);
                match (size, free) {
                    (Some(s), Some(f)) => m::lib_install_size_free(s, f),
                    (Some(s), None) => m::lib_install_size(s),
                    _ => m::lib_install().into(),
                }
            }
            InstallAction::Pause => m::lib_download_pause().into(),
            InstallAction::Resume => m::lib_download_resume().into(),
            InstallAction::Remove => match size {
                Some(s) => m::lib_download_remove_size(s),
                None => m::lib_download_remove().into(),
            },
        }
    }
}

/// A tile's mark for a title's files: an installed title has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileBadge {
    /// `download`, `pause` or `alert`. Each shell draws its own mark for it.
    pub icon: &'static str,
    /// `42%`, `26 GB`, `Not installed`, `Queued`.
    pub text: String,
}

impl TileBadge {
    pub fn for_title(
        install: Option<&TitleInstall>,
        download: Option<&DownloadProgress>,
    ) -> Option<TileBadge> {
        use pf_l10n::client as m;
        let pct = |d: &DownloadProgress| match d.fraction() {
            Some(f) => m::lib_badge_percent((f * 100.0).floor()),
            None => m::lib_badge_queued().into(),
        };
        match download {
            Some(d) if d.live() => Some(TileBadge {
                icon: "download",
                text: pct(d),
            }),
            Some(d) if d.state == "paused" => Some(TileBadge {
                icon: "pause",
                text: pct(d),
            }),
            Some(d) if d.state == "failed" => Some(TileBadge {
                icon: "alert",
                text: m::lib_badge_not_installed().into(),
            }),
            _ => {
                let install = install.filter(|i| i.missing())?;
                Some(TileBadge {
                    icon: "download",
                    text: install
                        .size_bytes
                        .map(human_bytes)
                        .unwrap_or_else(|| m::lib_badge_not_installed().into()),
                })
            }
        }
    }
}

/// What asking the host to change a title's files came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    Done,
    /// `403`/`404`/`409` with the host's own sentence.
    Refused(String),
    /// A host without the route.
    Unsupported,
    Failed(String),
}

impl InstallOutcome {
    /// A 2xx is done. Otherwise the host's sentence from its `ApiError` body when it sent one,
    /// worded by its code ([`crate::host_text::api_error`]); with none, 401/404/405 mean the
    /// route is missing and any other status is a failure.
    pub fn from_reply(code: u16, body: &str) -> InstallOutcome {
        match (code, crate::host_text::api_error(body)) {
            (200..=299, _) => InstallOutcome::Done,
            (_, Some(m)) => InstallOutcome::Refused(m),
            (401 | 404 | 405, _) => InstallOutcome::Unsupported,
            (code, _) => InstallOutcome::Failed(pf_l10n::client::error_mgmt_refused(code)),
        }
    }

    /// The player-facing line. The Swift and Kotlin clients use the same words.
    pub fn notice(&self, action: InstallAction, title: &str) -> String {
        use pf_l10n::client as m;
        match self {
            InstallOutcome::Done => match action {
                InstallAction::Install | InstallAction::Resume => m::lib_install_started(title),
                InstallAction::Pause => m::lib_download_paused_done(title),
                InstallAction::Remove => m::lib_removed(title),
            },
            InstallOutcome::Refused(why) => why.clone(),
            InstallOutcome::Unsupported => m::lib_install_unsupported().into(),
            InstallOutcome::Failed(why) => match action {
                InstallAction::Install => m::lib_install_failed(title, why),
                InstallAction::Pause => m::lib_pause_failed(title, why),
                InstallAction::Resume => m::lib_resume_failed(title, why),
                InstallAction::Remove => m::lib_remove_failed(title, why),
            },
        }
    }
}

/// Ask the host to start, resume, pause or remove a title's download. Blocking.
#[cfg(fetch)]
pub fn change_install(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
    app_id: &str,
    action: InstallAction,
) -> InstallOutcome {
    let api = HostApi::new(addr, mgmt_port, stream_port, identity, pin);
    let https = match api.agent() {
        Ok(a) => a,
        Err(e) => return InstallOutcome::Failed(e.to_string()),
    };
    let path = format!("/api/v1/library/install/{}", path_segment(app_id));
    let reply = match action {
        InstallAction::Install | InstallAction::Resume => api.call(&https, "POST", &path, None),
        InstallAction::Pause => api.call(&https, "POST", &format!("{path}/pause"), None),
        InstallAction::Remove => api.call(&https, "DELETE", &path, None),
    };
    match reply {
        Ok(r) => InstallOutcome::from_reply(r.status, &String::from_utf8_lossy(&r.body)),
        Err(e) => InstallOutcome::Failed(e.to_string()),
    }
}

/// `id` as one URL path segment: unreserved characters and `:` stay, the rest is escaped.
pub(crate) fn path_segment(id: &str) -> String {
    id.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b':' => {
                (b as char).to_string()
            }
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// Decimal units, as stores count: `12.3 GB`, `48 MB`, `512 kB`.
pub fn human_bytes(n: u64) -> String {
    use pf_l10n::common as m;
    let num = |value: f64| {
        let rounded = (value * 10.0).round() / 10.0;
        if value >= 100.0 || rounded.fract() == 0.0 {
            format!("{value:.0}")
        } else {
            format!("{rounded:.1}")
        }
    };
    let n = n as f64;
    if n >= 1e9 {
        m::common_size_gb(num(n / 1e9))
    } else if n >= 1e6 {
        m::common_size_mb(num(n / 1e6))
    } else {
        m::common_size_kb(num(n / 1e3))
    }
}

impl RunningGame {
    /// True unless `state == "exited"`. `untracked` (host cannot follow the
    /// process), `grace` and `detached` (session gone, process still up) count as up.
    pub fn is_up(&self) -> bool {
        self.state != "exited"
    }

    /// A game this device launched that a live session streams: what an in-stream
    /// End game ends.
    pub fn streamed_here(&self) -> bool {
        self.endable && self.session_id.is_some() && self.app_id.is_some()
    }

    /// A stream of this title gets back into it: this device launched it, and the host gives
    /// a device its own running launch back when the launch names the title. Another device's
    /// title would start a second copy, and a `local` one was never streamed.
    pub fn resumable(&self) -> bool {
        self.is_up() && self.endable && self.plane != "local" && self.app_id.is_some()
    }
}

/// The game a host's menu offers to resume ([`RunningGame::resumable`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct ResumeGame {
    /// Library title id, what the connect launches.
    pub id: String,
    pub title: String,
}

impl ResumeGame {
    /// The first of `games` this device can resume that has a title to name.
    pub fn of(games: &[RunningGame]) -> Option<ResumeGame> {
        let g = (games.iter()).find(|g| g.resumable() && !g.title.is_empty())?;
        Some(ResumeGame {
            id: g.app_id.clone()?,
            title: g.title.clone(),
        })
    }
}

/// What a host has up, by title id: of two rows for one title, the one this device may end.
pub fn by_title(games: impl IntoIterator<Item = RunningGame>) -> HashMap<String, RunningGame> {
    let mut by_id: HashMap<String, RunningGame> = HashMap::new();
    for g in games.into_iter().filter(RunningGame::is_up) {
        let Some(id) = g.app_id.clone() else { continue };
        if by_id.get(&id).is_none_or(|kept| !kept.endable) {
            by_id.insert(id, g);
        }
    }
    by_id
}

/// The ids of `up` this device can resume, sorted: the Running row's titles.
pub fn resumable_ids(up: &HashMap<String, RunningGame>) -> Vec<String> {
    let mut ids: Vec<String> = (up.iter().filter(|(_, g)| g.resumable()))
        .map(|(id, _)| id.clone())
        .collect();
    ids.sort();
    ids
}

/// What Play on a title does in the desktop clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayAct {
    /// Launch it.
    Play,
    /// Launch it, which the host answers with this device's own running copy.
    Resume,
    /// Stream the host's desktop: a launch would start a second copy of another device's game.
    Desktop,
}

impl PlayAct {
    /// `up` is the title's row in what the host runs; `here`, the host is this device's own,
    /// which streams nothing.
    pub fn of(up: Option<&RunningGame>, here: bool) -> PlayAct {
        match up {
            Some(g) if !here && g.resumable() => PlayAct::Resume,
            Some(_) if !here => PlayAct::Desktop,
            _ => PlayAct::Play,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PlayAct::Play => pf_l10n::common::common_play(),
            PlayAct::Resume => pf_l10n::client::lib_resume(),
            PlayAct::Desktop => pf_l10n::client::lib_desktop_action(),
        }
    }
}

/// What asking the host to end a game came to (`POST /api/v1/game/end`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GameEnd {
    Ended,
    /// `409`: the host had nothing of this title left to end.
    NotRunning,
    /// `401`/`404`: a host that predates ending games from a device.
    Unsupported,
    /// `403`: this device's access to the host expired.
    Expired,
    Failed(String),
}

impl GameEnd {
    pub fn from_status(code: u16) -> GameEnd {
        match code {
            200..=299 => GameEnd::Ended,
            409 => GameEnd::NotRunning,
            401 | 404 => GameEnd::Unsupported,
            403 => GameEnd::Expired,
            code => GameEnd::Failed(pf_l10n::client::error_mgmt_refused(code)),
        }
    }

    /// [`Self::from_status`], except a `403` whose body names another reason than an expired
    /// access: that is the host's own sentence. A `403` with no reason is an older host's
    /// expired access.
    pub fn from_reply(code: u16, body: &[u8]) -> GameEnd {
        let coded = serde_json::from_slice::<serde_json::Value>(body).unwrap_or_default();
        let why = coded["code"].as_str().unwrap_or("device_access_expired");
        if code == 403 && why != "device_access_expired" {
            let said = crate::host_text::api_error(&String::from_utf8_lossy(body));
            return GameEnd::Failed(
                said.unwrap_or_else(|| pf_l10n::client::error_mgmt_refused(code)),
            );
        }
        GameEnd::from_status(code)
    }

    /// The outcome as an id, for a plugin that words it in its own language.
    pub fn id(&self) -> &'static str {
        match self {
            GameEnd::Ended => "ended",
            GameEnd::NotRunning => "not_running",
            GameEnd::Unsupported => "unsupported",
            GameEnd::Expired => "expired",
            GameEnd::Failed(_) => "failed",
        }
    }

    /// The player-facing line. The Swift, Kotlin and web clients use the same words.
    pub fn notice(&self, title: &str) -> String {
        use pf_l10n::client as m;
        match self {
            GameEnd::Ended => m::lib_end_game_done(title),
            GameEnd::NotRunning => m::lib_end_game_not_running(title),
            GameEnd::Unsupported => m::lib_end_game_unsupported().into(),
            GameEnd::Expired => m::lib_end_game_expired().into(),
            GameEnd::Failed(why) => m::lib_end_game_failed(title, why),
        }
    }
}

/// `POST /api/v1/game/end` for one title, live session included. The host ends
/// it only if this device launched it. `profile` names the profile this device streams as, so a
/// box's door ends it on that profile's seat; on a split screen, [`crate::sides::seat_profile`]
/// picks it. Blocking.
#[cfg(fetch)]
pub fn end_game(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
    app_id: &str,
    profile: Option<&str>,
) -> GameEnd {
    let api = HostApi::new(addr, mgmt_port, stream_port, identity, pin);
    let answer = (api.agent()).and_then(|https| api.end_game(&https, app_id, profile));
    answer.unwrap_or_else(|e| GameEnd::Failed(e.to_string()))
}

#[cfg(fetch)]
impl HostApi {
    /// [`end_game`] on the caller's agent.
    pub fn end_game(
        &self,
        https: &ureq::Agent,
        app_id: &str,
        profile: Option<&str>,
    ) -> Result<GameEnd, LibraryError> {
        let body = serde_json::json!({ "app_id": app_id, "streaming": true }).to_string();
        let json = Some(("application/json", body.as_bytes()));
        let reply = self.call(https, "POST", &named("/api/v1/game/end", profile), json)?;
        Ok(GameEnd::from_reply(reply.status, &reply.body))
    }
}

/// `/status` slice the shelf needs. Other operator fields stay undecoded so a
/// schema change there cannot break the library screen.
#[cfg(fetch)]
#[derive(Deserialize, Default)]
pub struct HostStatus {
    #[serde(default)]
    pub games: Vec<RunningGame>,
    /// Kept apart from `games`: a launch the host declined over its download has no game
    /// row left to carry it.
    #[serde(default)]
    pub downloads: Vec<DownloadProgress>,
    /// This device's live grants; `None` from a host that predates the field.
    #[serde(default)]
    pub grants: Option<u32>,
}

/// `GET {path}` on the host's mgmt API, decoded. Any miss (unreachable, an older host
/// without the route, an unknown shape) is `T::default()`, never an error.
#[cfg(fetch)]
pub(crate) fn get_json<T: serde::de::DeserializeOwned + Default>(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
    path: &str,
) -> T {
    let api = HostApi::new(addr, mgmt_port, stream_port, identity, pin);
    let answer = api.agent().and_then(|https| api.get_json(&https, path));
    answer.unwrap_or_default()
}

/// `GET /api/v1/status` `games[]`. Best-effort: older host, unreachable, or
/// unknown shape → empty list, never an error. A missing Resume badge is
/// cheaper than failing the library screen.
#[cfg(fetch)]
pub fn fetch_running(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
) -> Vec<RunningGame> {
    fetch_status(addr, mgmt_port, stream_port, identity, pin).games
}

/// `GET /api/v1/status`. Best-effort, as [`fetch_running`].
#[cfg(fetch)]
pub fn fetch_status(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
) -> HostStatus {
    let path = "/api/v1/status";
    get_json::<HostStatus>(addr, mgmt_port, stream_port, identity, pin, path)
}

/// One step of a shelf's open, in the order [`open_shelf`] hands them out.
#[derive(Debug)]
pub enum ShelfStep<'a> {
    /// The catalog this device last stored for the shelf, before the host is asked.
    Cached(&'a [GameEntry]),
    /// The host is being woken: after the first magic packet, then after each silent ask.
    Waking,
    /// The host's catalog, already stored on disk.
    Live(&'a [GameEntry]),
    /// What the host has up: the last answer kept from it, before any catalog, then a read
    /// after its catalog.
    Running(&'a [RunningGame]),
    /// The host did not answer with a catalog; the cached shelf stays.
    Offline(&'a LibraryError),
    /// The host did not answer with a catalog, and none is cached.
    Failed(&'a LibraryError),
}

/// What an open of a shelf reaches outside itself: the host, the magic packet and the clock.
/// [`open_shelf`] hands in the real ones; the shelf table hands in a script.
#[cfg(any(desktop, test))]
struct ShelfIo<'o> {
    /// The host's catalog, stored on disk when it answers.
    catalog: &'o mut dyn FnMut() -> Result<Vec<GameEntry>, LibraryError>,
    running: &'o mut dyn FnMut() -> Vec<RunningGame>,
    /// A magic packet to these MACs.
    packet: &'o mut dyn FnMut(&[String]),
    /// How long the open has run.
    elapsed: &'o mut dyn FnMut() -> Duration,
    sleep: &'o mut dyn FnMut(Duration),
}

/// [`open_shelf`] over `io`. `cached` is the stored catalog; an empty one is none.
#[cfg(any(desktop, test))]
fn open_on(
    host: &crate::connect::HostTarget,
    cached: Option<Vec<GameEntry>>,
    wake: bool,
    io: ShelfIo<'_>,
    each: &mut dyn FnMut(ShelfStep) -> bool,
) {
    use crate::connect::{WAKE_RESEND_SECS, WAKE_TIMEOUT_SECS};
    let cached = cached.filter(|games| !games.is_empty());
    if let Some(games) = &cached {
        if !each(ShelfStep::Cached(games)) {
            return;
        }
    }
    let waking = wake && !host.mac.is_empty();
    if waking {
        (io.packet)(&host.mac);
        if !each(ShelfStep::Waking) {
            return;
        }
    }
    let resend = Duration::from_secs(WAKE_RESEND_SECS);
    let mut sent = Duration::ZERO;
    let answer = loop {
        let e = match (io.catalog)() {
            Ok(games) => break Ok(games),
            Err(e) => e,
        };
        // A refusal is not waited out.
        if !waking || !e.unanswered() || (io.elapsed)() >= Duration::from_secs(WAKE_TIMEOUT_SECS) {
            break Err(e);
        }
        if !each(ShelfStep::Waking) {
            return;
        }
        if (io.elapsed)().saturating_sub(sent) >= resend {
            (io.packet)(&host.mac);
            sent = (io.elapsed)();
        }
        (io.sleep)(resend);
    };
    match &answer {
        Ok(games) => {
            if each(ShelfStep::Live(games)) {
                each(ShelfStep::Running(&(io.running)()));
            }
        }
        Err(e) if cached.is_some() => {
            each(ShelfStep::Offline(e));
        }
        Err(e) => {
            each(ShelfStep::Failed(e));
        }
    }
}

/// Open `host`'s shelf as `profile`, on this thread: what [`running`] kept of the host's last
/// answer, so the shelf's first frame has it, the cached catalog, the host's, stored on disk,
/// then what the host has up. With `wake` (Auto-wake) and a MAC on the target, a magic packet
/// goes out first, and a silent host is asked again every [`WAKE_RESEND_SECS`] for
/// [`WAKE_TIMEOUT_SECS`]; a refusal is asked once. `each` takes every step and returns `false`
/// once a newer open owns the shelf, which ends this one. Answers the host catalog's
/// `event_seq`, where [`watch_shelf`] starts; `None` without a live catalog or from a host
/// without the change route.
///
/// [`WAKE_RESEND_SECS`]: crate::connect::WAKE_RESEND_SECS
/// [`WAKE_TIMEOUT_SECS`]: crate::connect::WAKE_TIMEOUT_SECS
#[cfg(desktop)]
pub fn open_shelf(
    host: &crate::connect::HostTarget,
    profile: Option<&str>,
    identity: &(String, String),
    wake: bool,
    mut each: impl FnMut(ShelfStep) -> bool,
) -> Option<u64> {
    let fp = host.pin();
    let pin = fp.and_then(crate::trust::parse_hex32);
    let mgmt = host.mgmt_port.unwrap_or(DEFAULT_MGMT_PORT);
    let cached = fp.and_then(|fp| crate::library_cache::load(fp, profile));
    let api = host.api(identity);
    let known = fp.map(running).unwrap_or_default();
    if !known.is_empty() && !each(ShelfStep::Running(&known)) {
        return None;
    }
    let started = Instant::now();
    let mut seq = None;
    {
        let io = ShelfIo {
            catalog: &mut || {
                let (games, served, at) = api.fetch_games_with_seq(profile)?;
                // Stored before the shelf shows it: a title's launch reads its overrides here.
                if let Some(fp) = fp {
                    crate::library_cache::store(fp, served, &games);
                }
                seq = at;
                Ok(games)
            },
            running: &mut || fetch_running(&host.addr, mgmt, host.port, identity, pin),
            packet: &mut |macs| crate::wol::wake(macs, host.addr.parse().ok()),
            elapsed: &mut || started.elapsed(),
            sleep: &mut std::thread::sleep,
        };
        open_on(host, cached.map(|c| c.games), wake, io, &mut each);
    }
    seq
}

/// How long a refetch that failed after a change waits before it is tried again.
#[cfg(any(desktop, test))]
const REFETCH_RETRY: Duration = Duration::from_secs(5);

/// What [`watch_shelf`] reaches outside itself: the watch, the host's catalog and the clock.
#[cfg(any(desktop, test))]
struct WatchIo<'o> {
    /// The watch's next answer, within a second.
    next: &'o mut dyn FnMut() -> punktfunk_core::client::library_watch::Next,
    /// The host's catalog, stored on disk when it answers.
    catalog: &'o mut dyn FnMut() -> Result<Vec<GameEntry>, LibraryError>,
    elapsed: &'o mut dyn FnMut() -> Duration,
}

/// [`watch_shelf`] over `io`, until `live` turns false, the watch stops, or `each` declines.
#[cfg(any(desktop, test))]
fn watch_on(io: WatchIo<'_>, live: &dyn Fn() -> bool, each: &mut dyn FnMut(&[GameEntry]) -> bool) {
    use punktfunk_core::client::library_watch::Next;
    // When the refetch a change asked for is due: at once, or after a failed one.
    let mut owed: Option<Duration> = None;
    while live() {
        match (io.next)() {
            Next::Unsupported => return,
            Next::Changed => owed = Some((io.elapsed)()),
            Next::Idle => {}
        }
        if owed.is_none_or(|due| (io.elapsed)() < due) {
            continue;
        }
        match (io.catalog)() {
            Err(e) => {
                tracing::debug!(error = %e, "library not fetched after a change; trying again");
                owed = Some((io.elapsed)() + REFETCH_RETRY);
            }
            Ok(games) => {
                owed = None;
                // An empty answer keeps the shelf: it is a host between scans more often than
                // a library with nothing in it.
                if !games.is_empty() && (!live() || !each(&games)) {
                    return;
                }
            }
        }
    }
}

/// Watches `host`'s library from `since`, the seq [`open_shelf`] answered, on this thread. On
/// each change the catalog is fetched again as `profile`, quietly: no cached step, no wake, and
/// nothing on screen when it fails, which is tried again shortly. A catalog with titles is
/// stored on disk and handed to `each`; an empty one keeps the shelf. Ends once `live` turns
/// false or `each` returns false, which a shell does when a newer open owns the shelf, or when
/// the host refuses the watch or no watch opens.
#[cfg(desktop)]
pub fn watch_shelf(
    host: &crate::connect::HostTarget,
    profile: Option<&str>,
    identity: &(String, String),
    since: u64,
    live: impl Fn() -> bool,
    mut each: impl FnMut(&[GameEntry]) -> bool,
) {
    let api = host.api(identity);
    let Some(mut watch) = api.watch(since) else {
        return;
    };
    let fp = host.pin();
    let started = Instant::now();
    let io = WatchIo {
        next: &mut || watch.next(Duration::from_secs(1)),
        catalog: &mut || {
            let (games, served, _) = api.fetch_games_with_seq(profile)?;
            if let Some(fp) = fp {
                crate::library_cache::store(fp, served, &games);
            }
            Ok(games)
        },
        elapsed: &mut || started.elapsed(),
    };
    watch_on(io, &live, &mut each);
}

/// A process-wide list per host fingerprint, so every tile, shelf and menu reading it
/// agrees. [`FpCache::refresh`] fetches on a worker at most once a `ttl`, stamping the
/// entry before the request so a hung host cannot spawn a worker per tick.
#[cfg(fetch)]
pub(crate) struct FpCache<T> {
    map: std::sync::OnceLock<Mutex<FpEntries<T>>>,
    ttl: Duration,
    thread: &'static str,
}

#[cfg(fetch)]
type FpEntries<T> = HashMap<String, (Instant, Vec<T>)>;

/// A best-effort mgmt GET: address, mgmt port, stream port, identity, pin.
#[cfg(fetch)]
type FpFetch<T> = fn(&str, u16, u16, &(String, String), Option<[u8; 32]>) -> Vec<T>;

#[cfg(fetch)]
impl<T: Clone + Send + 'static> FpCache<T> {
    pub(crate) const fn new(ttl: Duration, thread: &'static str) -> Self {
        FpCache {
            map: std::sync::OnceLock::new(),
            ttl,
            thread,
        }
    }

    fn map(&self) -> std::sync::MutexGuard<'_, FpEntries<T>> {
        self.map
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// What this host last answered. Empty until [`FpCache::refresh`] lands.
    pub(crate) fn get(&self, fp_hex: &str) -> Vec<T> {
        self.map()
            .get(fp_hex)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }

    /// Spawn `fetch` against `addr` on (mgmt port, stream port) unless the entry is still inside
    /// the TTL, keeping the rows `keep` passes. The identity is loaded on the worker so callers
    /// need not thread it through.
    pub(crate) fn refresh(
        &'static self,
        addr: &str,
        (mgmt_port, stream_port): (u16, u16),
        fp_hex: &str,
        fetch: FpFetch<T>,
        keep: fn(&T) -> bool,
    ) {
        if fp_hex.is_empty() {
            return; // empty fingerprint cannot authenticate or key the cache
        }
        {
            let mut c = self.map();
            match c.get_mut(fp_hex) {
                Some(entry) if entry.0.elapsed() < self.ttl => return,
                Some(entry) => entry.0 = Instant::now(),
                None => {
                    c.insert(fp_hex.to_string(), (Instant::now(), Vec::new()));
                }
            }
        }
        let (addr, fp_hex) = (addr.to_string(), fp_hex.to_string());
        std::thread::Builder::new()
            .name(self.thread.into())
            .spawn(move || {
                let Ok(identity) = crate::trust::load_or_create_identity() else {
                    return;
                };
                let pin = crate::trust::parse_hex32(&fp_hex);
                let found: Vec<T> = fetch(&addr, mgmt_port, stream_port, &identity, pin)
                    .into_iter()
                    .filter(keep)
                    .collect();
                self.map().insert(fp_hex, (Instant::now(), found));
            })
            .ok();
    }

    pub(crate) fn invalidate(&self, fp_hex: &str) {
        self.map().remove(fp_hex);
    }

    /// Store rows a caller fetched itself, as fresh as a [`FpCache::refresh`] landing now.
    pub(crate) fn put(&self, fp_hex: &str, rows: Vec<T>) {
        self.map()
            .insert(fp_hex.to_string(), (Instant::now(), rows));
    }
}

/// 20 s. What a host has up changes minute to minute — but a home carousel ticks
/// far faster than that, so this is the rate limit, not the display cadence.
#[cfg(fetch)]
pub const RUNNING_TTL: Duration = Duration::from_secs(20);

#[cfg(fetch)]
static RUNNING: FpCache<RunningGame> = FpCache::new(RUNNING_TTL, "punktfunk-nowplaying");

/// The title to name on a host tile: what this host last said it has up.
///
/// Empty until [`refresh_running`] answers, for a host running nothing, and for
/// one whose entry carries no title — a shell renders the empty string as "no
/// line", which is also the right answer for a host too old to be asked.
#[cfg(fetch)]
pub fn now_playing(fp_hex: &str) -> String {
    RUNNING
        .get(fp_hex)
        .into_iter()
        .find(|g| !g.title.is_empty())
        .map(|g| g.title)
        .unwrap_or_default()
}

/// The game a host's menu offers to resume, from the same answer as [`now_playing`].
#[cfg(fetch)]
pub fn resume_game(fp_hex: &str) -> Option<ResumeGame> {
    ResumeGame::of(&RUNNING.get(fp_hex))
}

/// Ask the host what it has up unless [`RUNNING_TTL`] says the last answer still
/// stands. Idempotent; call it on whatever tick a shell already refreshes host rows on.
#[cfg(fetch)]
pub fn refresh_running(addr: &str, mgmt_port: u16, stream_port: u16, fp_hex: &str) {
    let ports = (mgmt_port, stream_port);
    RUNNING.refresh(addr, ports, fp_hex, fetch_running, RunningGame::is_up);
}

/// Keep each paired host that `online` says answers warm: its own actions, its screens and
/// what it has up, asked at the port `mgmt_port` names, so a menu, a page or a status is built
/// from a settled answer. Every cache is TTL-gated and fetches on a worker.
#[cfg(fetch)]
pub fn refresh_host_state(
    hosts: &[crate::trust::KnownHost],
    online: impl Fn(&crate::trust::KnownHost) -> bool,
    mgmt_port: impl Fn(&crate::trust::KnownHost) -> u16,
) {
    for k in hosts.iter().filter(|k| k.paired && online(k)) {
        let mgmt = mgmt_port(k);
        crate::host_actions::refresh(&k.addr, mgmt, k.port, &k.fp_hex);
        crate::display_targets::refresh(&k.addr, mgmt, k.port, &k.fp_hex);
        refresh_running(&k.addr, mgmt, k.port, &k.fp_hex);
    }
}

/// What this host last said it has up, from the [`refresh_running`] cache.
#[cfg(fetch)]
pub fn running(fp_hex: &str) -> Vec<RunningGame> {
    RUNNING.get(fp_hex)
}

/// Drop what this host said — the caller just ended a session on it, so the
/// answer is about to change and the next tick must ask rather than wait out
/// [`RUNNING_TTL`].
#[cfg(fetch)]
pub fn invalidate_running(fp_hex: &str) {
    RUNNING.invalidate(fp_hex);
}

/// 16 MiB. Steam heroes are a few MB; larger is not an image for the decoder.
/// [`crate::art_cache`] holds the same ceiling, so disk never serves what the
/// network would have refused.
#[cfg(fetch)]
pub(crate) const ART_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Host-origin URLs (under [`HostApi::base`]) go over `api` with the pinned mTLS agent; the art
/// proxy requires the paired cert. Any other origin (custom-entry CDN) uses ureq's default
/// agent: webpki trust, no client cert.
#[cfg(fetch)]
pub fn fetch_art(api: &HostApi, pinned: &ureq::Agent, url: &str) -> Result<Vec<u8>, LibraryError> {
    let base = api.base();
    if let Some(path) = url.strip_prefix(&base).filter(|p| p.starts_with('/')) {
        return fetch_host_art(api, pinned, path, &[]);
    }
    // Default ureq agent uses the process rustls provider. Install it here;
    // several binaries link this crate and may not have done so.
    punktfunk_core::tls::install_default_provider();
    let mut resp = ureq::get(url)
        .config()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .call()
        .map_err(classify)?;
    // ureq 3 reads at most 10 MiB by default; `ART_MAX_BYTES` is this call's ceiling.
    pf_update_check::body::read_capped(&mut resp, ART_MAX_BYTES)
        .map_err(|e| LibraryError::BadReply(format!("read image: {e}")))
}

/// One picture at `path` on the host. `decodes` names the image types the caller can decode:
/// the host is asked for those, and another image type is refused by its header, before its
/// body is read. The stream port carries no such header, so that call goes over HTTPS alone.
/// With no `decodes`, any type is read.
#[cfg(fetch)]
pub fn fetch_host_art(
    api: &HostApi,
    pinned: &ureq::Agent,
    path: &str,
    decodes: &[&str],
) -> Result<Vec<u8>, LibraryError> {
    // Appended to the host's base URL, where anything but a path names another host.
    if !path.starts_with('/') {
        let why = format!("art path {path:?} is not host-relative");
        return Err(LibraryError::BadReply(why));
    }
    match decodes {
        [] => api.call(pinned, "GET", path, None)?.ok(),
        _ => api.https(pinned, "GET", path, None, decodes)?.ok(),
    }
}

/// Three workers: enough for a LAN art proxy without a connection burst.
#[cfg(desktop)]
const ART_WORKERS: usize = 3;

/// Walk each job's candidate URLs until one loads — [`crate::art_cache`] first,
/// then the network, which writes what it fetched back. Results arrive on the
/// returned channel; drop the receiver to stop the workers (page popped).
/// Consumer decodes textures on the main loop, cached bytes included.
#[cfg(desktop)]
pub fn spawn_art_fetch(
    api: HostApi,
    jobs: VecDeque<(String, Vec<String>)>,
) -> async_channel::Receiver<(String, Vec<u8>)> {
    let queue = Arc::new(Mutex::new(jobs));
    let (tx, rx) = async_channel::unbounded::<(String, Vec<u8>)>();
    for _ in 0..ART_WORKERS {
        let queue = queue.clone();
        let tx = tx.clone();
        let api = api.clone();
        std::thread::Builder::new()
            .name("punktfunk-lib-art".into())
            .spawn(move || {
                let Ok(agent) = api.agent() else {
                    return;
                };
                loop {
                    // Checked before every job, not only after a hit: a title whose posters all
                    // miss never reaches `send_blocking`, so a run of misses would otherwise
                    // grind through the whole queue after the page closed.
                    if tx.is_closed() {
                        return;
                    }
                    let job = queue.lock().unwrap().pop_front();
                    let Some((id, candidates)) = job else { break };
                    let bytes = resolve_art(&api, &agent, &id, &candidates, || tx.is_closed());
                    // Receiver dropped (page popped): stop fetching.
                    if let Some(bytes) = bytes {
                        if tx.send_blocking((id, bytes)).is_err() {
                            return;
                        }
                    }
                }
            })
            .expect("spawn art thread");
    }
    rx
}

/// One picture's bytes: every candidate is asked of disk before any of the network, since last
/// launch's winner is often the second URL. A network hit is written back to disk. `gone` is
/// asked between requests, so a closed page stops the walk.
#[cfg(desktop)]
pub fn resolve_art(
    api: &HostApi,
    agent: &ureq::Agent,
    id: &str,
    candidates: &[String],
    gone: impl Fn() -> bool,
) -> Option<Vec<u8>> {
    if let Some(bytes) = candidates.iter().find_map(|u| crate::art_cache::load(u)) {
        return Some(bytes);
    }
    for url in candidates {
        if gone() {
            return None;
        }
        match fetch_art(api, agent, url) {
            Ok(bytes) => {
                crate::art_cache::store(url, &bytes);
                return Some(bytes);
            }
            // Miss (often 404 on a guessed CDN path): try the next URL.
            Err(e) => tracing::debug!(%id, url, error = %e, "poster miss"),
        }
    }
    None
}

/// Posters most shown right now: newer requests are served first, and past this many waiting
/// the oldest are dropped, since a fast scroll asks for thousands it has already passed.
#[cfg(desktop)]
const ART_QUEUE_MAX: usize = 256;

/// One poster to find: its title's id, the URLs to try, and a hint the decoder reads.
#[cfg(desktop)]
pub struct ArtJob<H> {
    pub id: String,
    pub candidates: Vec<String>,
    pub hint: H,
}

/// The waiting jobs, newest last.
#[cfg(desktop)]
struct ArtQueue<H> {
    jobs: VecDeque<ArtJob<H>>,
    closed: bool,
}

#[cfg(desktop)]
impl<H> ArtQueue<H> {
    /// Queue `job`; returns the ids that fell off the old end.
    fn push(&mut self, job: ArtJob<H>) -> Vec<String> {
        self.jobs.push_back(job);
        let over = self.jobs.len().saturating_sub(ART_QUEUE_MAX);
        self.jobs.drain(..over).map(|j| j.id).collect()
    }

    fn pop(&mut self) -> Option<ArtJob<H>> {
        self.jobs.pop_back()
    }
}

/// Posters on demand for one host: jobs arrive as posters are drawn. The workers share the
/// host's stream-port connection, and each keeps one HTTPS connection for the pool's life.
/// `decode` runs on the worker, so the thread that draws only wraps finished pixels. Dropping
/// the pool stops the workers.
#[cfg(desktop)]
pub struct ArtPool<H> {
    shared: Arc<(Mutex<ArtQueue<H>>, std::sync::Condvar)>,
}

#[cfg(desktop)]
impl<H: Send + 'static> ArtPool<H> {
    /// Start the workers against `api`. Each result is the job's id and its decoded poster,
    /// `None` when no candidate loaded or decoded.
    pub fn start<T: Send + 'static>(
        api: HostApi,
        decode: impl Fn(Vec<u8>, &H) -> Option<T> + Send + Sync + 'static,
    ) -> (ArtPool<H>, async_channel::Receiver<(String, Option<T>)>) {
        let shared = Arc::new((
            Mutex::new(ArtQueue {
                jobs: VecDeque::new(),
                closed: false,
            }),
            std::sync::Condvar::new(),
        ));
        let (tx, rx) = async_channel::unbounded();
        let decode = Arc::new(decode);
        for _ in 0..ART_WORKERS {
            let (shared, tx, api, decode) =
                (shared.clone(), tx.clone(), api.clone(), decode.clone());
            let spawned = std::thread::Builder::new()
                .name("punktfunk-lib-art".into())
                .spawn(move || {
                    let Ok(agent) = api.agent() else {
                        return;
                    };
                    let gone = || tx.is_closed() || shared.0.lock().unwrap().closed;
                    loop {
                        let job = {
                            let mut queue = shared.0.lock().unwrap();
                            loop {
                                if queue.closed {
                                    return;
                                }
                                if let Some(job) = queue.pop() {
                                    break job;
                                }
                                queue = shared.1.wait(queue).unwrap();
                            }
                        };
                        let bytes = resolve_art(&api, &agent, &job.id, &job.candidates, gone);
                        let decoded = bytes.and_then(|b| decode(b, &job.hint));
                        if tx.send_blocking((job.id, decoded)).is_err() {
                            return;
                        }
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "poster worker did not start");
            }
        }
        (ArtPool { shared }, rx)
    }

    /// Ask for a poster ahead of everything already waiting. Returns the ids dropped from the
    /// old end, which were never fetched.
    pub fn push(&self, job: ArtJob<H>) -> Vec<String> {
        let dropped = self.shared.0.lock().unwrap().push(job);
        self.shared.1.notify_one();
        dropped
    }
}

#[cfg(desktop)]
impl<H> Drop for ArtPool<H> {
    fn drop(&mut self) {
        self.shared.0.lock().unwrap().closed = true;
        self.shared.1.notify_all();
    }
}

/// The kind of a failure ureq hands back, with ureq's words as its cause.
#[cfg(fetch)]
pub fn classify(e: ureq::Error) -> LibraryError {
    use rustls::AlertDescription::HandshakeFailure;
    use rustls::CertificateError::ApplicationVerificationFailure;
    use rustls::Error::{AlertReceived, InvalidCertificate};
    use ureq::{Error, Timeout};
    let why = e.to_string();
    // The pinned connector shakes hands inside its first write or read, so its rustls error
    // arrives inside an io error.
    let tls = match &e {
        Error::Rustls(tls) => Some(tls),
        Error::Io(io) => io.get_ref().and_then(|inner| inner.downcast_ref()),
        _ => None,
    };
    match (tls, &e) {
        // What `PinVerify` raises for another fingerprint, and nothing else does.
        (Some(InvalidCertificate(ApplicationVerificationFailure)), _) => LibraryError::PinMismatch,
        // What a host with only a P-256 certificate answers an ML-DSA-87 identity.
        (Some(AlertReceived(HandshakeFailure)), _) => LibraryError::HostNeedsUpdate,
        (Some(_), _) | (_, Error::Tls(_)) => LibraryError::Tls(why),
        (_, Error::StatusCode(401 | 403)) => LibraryError::NotPaired,
        (_, Error::StatusCode(code)) => LibraryError::Http(*code),
        // The connect has a limit of its own. Any later timeout is on an open connection.
        (_, Error::Timeout(Timeout::Connect | Timeout::Resolve)) => LibraryError::Unreachable(why),
        (_, Error::Timeout(_)) => LibraryError::Timeout(why),
        // Malformed HTTP is still a reply.
        (_, Error::Protocol(_)) => LibraryError::BadReply(why),
        _ => LibraryError::Unreachable(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host's opaque cursor survives the query string whatever it holds.
    #[test]
    fn a_cursor_is_percent_encoded() {
        assert_eq!(query_value("a1-_.~"), "a1-_.~");
        assert_eq!(query_value("b+c/d=&é"), "b%2Bc%2Fd%3D%26%C3%A9");
    }

    /// The newest request is served first, and a full queue drops its oldest.
    #[cfg(desktop)]
    #[test]
    fn the_art_queue_serves_the_newest_and_drops_the_oldest() {
        let job = |i: usize| ArtJob {
            id: format!("t{i}"),
            candidates: Vec::new(),
            hint: (),
        };
        let mut queue = ArtQueue {
            jobs: VecDeque::new(),
            closed: false,
        };
        for i in 0..ART_QUEUE_MAX {
            assert!(queue.push(job(i)).is_empty());
        }
        assert_eq!(queue.push(job(ART_QUEUE_MAX)), ["t0"]);
        assert_eq!(queue.pop().map(|j| j.id), Some(format!("t{ART_QUEUE_MAX}")));
        assert_eq!(
            queue.pop().map(|j| j.id),
            Some(format!("t{}", ART_QUEUE_MAX - 1))
        );
    }

    /// A host with no pin has no certificate to be checked against: no call goes out, and the
    /// caller reads it as not paired, whatever the identity holds.
    #[cfg(fetch)]
    #[test]
    fn a_management_call_needs_the_hosts_pin() {
        let identity = (String::new(), String::new());
        let api = HostApi::new("192.0.2.7", DEFAULT_MGMT_PORT, 0, &identity, None);
        assert!(matches!(api.agent(), Err(LibraryError::NotPaired)));
    }

    /// The desktop's limits, then a console's: 9 s for a request, 3 s of it to connect, and
    /// 200 ms in all for the action it sends as it quits.
    #[cfg(fetch)]
    #[test]
    fn a_request_has_the_callers_limits() {
        punktfunk_core::tls::install_default_provider();
        let me = punktfunk_core::quic::endpoint::generate_identity().unwrap();
        let (s, ms) = (Duration::from_secs, Duration::from_millis);
        let desktop = (Budget::DESKTOP.connect, Budget::DESKTOP.whole);
        assert_eq!(desktop, (s(5), s(10)));
        for (connect, whole) in [desktop, (s(3), s(9)), (ms(200), ms(200))] {
            let agent = agent_within(&me, [7; 32], Budget { connect, whole }).unwrap();
            let set = agent.config().timeouts();
            assert_eq!((set.connect, set.global), (Some(connect), Some(whole)));
        }
    }

    /// A changed host certificate is a pin mismatch however ureq wraps it, never a host that
    /// could not be reached.
    #[cfg(fetch)]
    #[test]
    fn a_failed_pin_is_a_pin_mismatch() {
        let pin = || {
            rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            )
        };
        let wrapped = std::io::Error::new(std::io::ErrorKind::InvalidData, pin());
        assert!(matches!(
            classify(ureq::Error::Io(wrapped)),
            LibraryError::PinMismatch
        ));
        assert!(matches!(
            classify(ureq::Error::Rustls(pin())),
            LibraryError::PinMismatch
        ));
        let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        assert!(matches!(
            classify(ureq::Error::Io(refused)),
            LibraryError::Unreachable(_)
        ));
        let expired = rustls::Error::InvalidCertificate(rustls::CertificateError::Expired);
        let wrapped = std::io::Error::new(std::io::ErrorKind::InvalidData, expired);
        assert!(matches!(
            classify(ureq::Error::Io(wrapped)),
            LibraryError::Tls(_)
        ));
    }

    /// Every kind of failure ureq hands back, and its kind here.
    #[cfg(fetch)]
    #[test]
    fn each_transport_failure_has_its_kind() {
        use rustls::{CertificateError, Error as Rustls};
        use std::io::{Error as Io, ErrorKind};
        use ureq::{Error, Timeout};
        let io = |kind: ErrorKind| Error::Io(Io::from(kind));
        let handshake = |e: Rustls| Error::Io(Io::new(ErrorKind::InvalidData, e));
        let changed =
            || Rustls::InvalidCertificate(CertificateError::ApplicationVerificationFailure);
        let expired = Rustls::InvalidCertificate(CertificateError::Expired);
        let no_mldsa87 = Rustls::AlertReceived(rustls::AlertDescription::HandshakeFailure);
        let no_scheme = ureq::http::Uri::builder()
            .path_and_query("/x")
            .scheme("https");
        let table = [
            (Error::StatusCode(401), "NotPaired"),
            (Error::StatusCode(403), "NotPaired"),
            (Error::StatusCode(404), "Http(404)"),
            (Error::StatusCode(500), "Http(500)"),
            (Error::Rustls(changed()), "PinMismatch"),
            (handshake(changed()), "PinMismatch"),
            (Error::Rustls(Rustls::DecryptError), "Tls"),
            (handshake(Rustls::DecryptError), "Tls"),
            (handshake(expired), "Tls"),
            (handshake(no_mldsa87), "HostNeedsUpdate"),
            (Error::Tls("no server name"), "Tls"),
            (io(ErrorKind::ConnectionRefused), "Unreachable"),
            (io(ErrorKind::ConnectionReset), "Unreachable"),
            (io(ErrorKind::UnexpectedEof), "Unreachable"),
            (Error::Timeout(Timeout::Resolve), "Unreachable"),
            (Error::Timeout(Timeout::Connect), "Unreachable"),
            (Error::Timeout(Timeout::Global), "Timeout"),
            (Error::Timeout(Timeout::PerCall), "Timeout"),
            (Error::Timeout(Timeout::SendRequest), "Timeout"),
            (Error::Timeout(Timeout::SendBody), "Timeout"),
            (Error::Timeout(Timeout::RecvResponse), "Timeout"),
            (Error::Timeout(Timeout::RecvBody), "Timeout"),
            (Error::Http(no_scheme.build().unwrap_err()), "Unreachable"),
            (Error::HostNotFound, "Unreachable"),
            (Error::ConnectionFailed, "Unreachable"),
            (Error::BadUri("x".into()), "Unreachable"),
            (Error::RedirectFailed, "Unreachable"),
            (Error::TooManyRedirects, "Unreachable"),
            (Error::BodyExceedsLimit(1), "Unreachable"),
            (Error::LargeResponseHeader(2, 1), "Unreachable"),
            (Error::TlsRequired, "Unreachable"),
        ];
        for (error, want) in table {
            let (said, cause) = (format!("{error:?}"), error.to_string());
            let kind = format!("{:?}", classify(error));
            match want {
                "NotPaired" | "PinMismatch" | "HostNeedsUpdate" | "Http(404)" | "Http(500)" => {
                    assert_eq!(kind, want, "{said}");
                }
                _ => assert_eq!(kind, format!("{want}({cause:?})"), "{said}"),
            }
        }
    }

    /// The kinds that say more than "unreachable" read as it does on the desktop, and a waking
    /// host is asked again after each of them.
    #[test]
    fn a_finer_kind_changes_nothing_on_the_desktop() {
        let kinds: [fn(String) -> LibraryError; 4] = [
            LibraryError::Timeout,
            LibraryError::BadReply,
            LibraryError::Tls,
            LibraryError::Identity,
        ];
        for kind in kinds {
            let e = kind("the cause".into());
            let phrase = pf_l10n::client::error_mgmt_unreachable("the cause");
            assert_eq!(e.to_string(), phrase, "{e:?}");
            let (_, asks, _) = open_script(None, (true, true), vec![Err(e), Ok(1)], None);
            assert_eq!(asks, 2);
        }
    }

    /// Retry is offered where asking again could work. Every refusal is a 4xx, a locked
    /// profile's included.
    #[test]
    fn a_failed_shelf_offers_retry_where_asking_again_could_work() {
        let why = || "the cause".to_string();
        let kinds = [
            (LibraryError::Unreachable(why()), true),
            (LibraryError::Timeout(why()), true),
            (LibraryError::BadReply(why()), true),
            (LibraryError::Http(500), true),
            (LibraryError::Http(503), true),
            (LibraryError::Http(404), false),
            (LibraryError::Http(409), false),
            (LibraryError::NotPaired, false),
            (LibraryError::PinMismatch, false),
            (LibraryError::Tls(why()), false),
            (LibraryError::Identity(why()), false),
        ];
        for (error, retry) in kinds {
            assert_eq!(error.can_retry(), retry, "{error:?}");
        }
    }

    /// Each failure's phrase on the desktop. The cause a host is unreachable for is part of it.
    #[test]
    fn each_failure_has_its_phrase() {
        use pf_l10n::client as m;
        let why = "no route to host";
        let phrases = [
            (LibraryError::NotPaired, m::error_mgmt_not_paired().into()),
            (
                LibraryError::PinMismatch,
                m::error_mgmt_pin_mismatch().into(),
            ),
            (LibraryError::Http(503), m::error_mgmt_refused(503)),
            (
                LibraryError::Unreachable(why.into()),
                m::error_mgmt_unreachable(why),
            ),
        ];
        for (error, phrase) in phrases {
            assert_eq!(error.to_string(), phrase, "{error:?}");
        }
    }

    /// The phrase the desktop shows for each failure ureq hands back: a refusal and a changed
    /// certificate have their own, and any other is an unreachable host with ureq's cause.
    #[cfg(fetch)]
    #[test]
    fn each_transport_failure_has_its_phrase() {
        use pf_l10n::client as m;
        use ureq::{Error, Timeout};
        for code in [401, 403] {
            let refused = classify(Error::StatusCode(code)).to_string();
            assert_eq!(refused, m::error_mgmt_not_paired());
        }
        for code in [404, 409, 500] {
            let refused = classify(Error::StatusCode(code)).to_string();
            assert_eq!(refused, m::error_mgmt_refused(code));
        }
        let handshake =
            |e: rustls::Error| Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e));
        let changed = rustls::Error::InvalidCertificate(
            rustls::CertificateError::ApplicationVerificationFailure,
        );
        let changed = classify(handshake(changed)).to_string();
        assert_eq!(changed, m::error_mgmt_pin_mismatch());
        let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        let others = [
            Error::Io(refused),
            Error::Timeout(Timeout::Connect),
            Error::Timeout(Timeout::Global),
            Error::Timeout(Timeout::RecvBody),
            Error::Tls("no server name"),
            Error::Rustls(rustls::Error::DecryptError),
            handshake(rustls::Error::DecryptError),
            Error::HostNotFound,
            Error::ConnectionFailed,
            Error::TooManyRedirects,
            Error::BodyExceedsLimit(1),
        ];
        for error in others {
            let phrase = m::error_mgmt_unreachable(&error);
            assert_eq!(classify(error).to_string(), phrase);
        }
    }

    /// A catalog the desktop can't read is an unreachable host with the parser's cause, from
    /// the paged route and from the whole one.
    #[test]
    fn an_unreadable_catalog_has_its_phrase() {
        let phrase = |cause: serde_json::Error| {
            pf_l10n::client::error_mgmt_unreachable(format!("bad JSON: {cause}"))
        };
        let paged = fetch_catalog(None, |_| Ok((200, b"{".to_vec()))).unwrap_err();
        let cause = serde_json::from_str::<LibraryPage<GameEntry>>("{");
        assert_eq!(paged.to_string(), phrase(cause.err().unwrap()));
        let whole = fetch_catalog(None, |path| match path.contains("/page") {
            true => Ok((404, Vec::new())),
            false => Ok((200, b"[".to_vec())),
        });
        let cause = serde_json::from_str::<Vec<GameEntry>>("[").unwrap_err();
        assert_eq!(whole.unwrap_err().to_string(), phrase(cause));
    }

    /// A cover is read whole up to 16 MiB. One byte more is refused, never cut short.
    #[cfg(fetch)]
    #[test]
    fn a_cover_is_read_up_to_its_cap() {
        const COVER_CAP: usize = 16 * 1024 * 1024;
        assert_eq!(ART_MAX_BYTES, COVER_CAP as u64);
        let read = |len: usize| {
            use std::io::{Read as _, Write as _};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/cover", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                let (mut tcp, _) = listener.accept().unwrap();
                let mut head = Vec::new();
                let mut chunk = [0; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = tcp.read(&mut chunk).unwrap();
                    head.extend_from_slice(&chunk[..n]);
                }
                let _ = write!(tcp, "HTTP/1.1 200 OK\r\ncontent-length: {len}\r\n\r\n");
                let _ = tcp.write_all(&vec![b'x'; len]);
            });
            // Only a public cover: this host is never called, so its agent has no identity.
            let me = (String::new(), String::new());
            let api = HostApi::new("192.0.2.7", DEFAULT_MGMT_PORT, 0, &me, None);
            fetch_art(&api, &ureq::Agent::new_with_defaults(), &url)
        };
        assert_eq!(
            read(COVER_CAP).expect("a cover at the cap").len(),
            COVER_CAP
        );
        let past = read(COVER_CAP + 1).unwrap_err().to_string();
        let cause = ureq::Error::BodyExceedsLimit(ART_MAX_BYTES);
        let cause = format!("read image: {cause}");
        assert_eq!(past, pf_l10n::client::error_mgmt_unreachable(cause));
    }

    fn row(json: &str) -> RunningGame {
        serde_json::from_str(json).unwrap()
    }

    /// One open over a scripted host: each ask takes 8 s and pops the next answer (`Ok(n)` is a
    /// catalog of `n` titles), a sleep moves the clock, and `each` refuses its call number
    /// `stop`, counted from 0. The steps seen, a repeat shown once, the asks made, and the second
    /// each packet went out at.
    fn open_script(
        cached: Option<usize>,
        (wake, mac): (bool, bool),
        answers: Vec<Result<usize, LibraryError>>,
        stop: Option<usize>,
    ) -> (Vec<String>, usize, Vec<u64>) {
        let titles = |n: usize| -> Vec<GameEntry> {
            let title =
                |i| serde_json::json!({"id": format!("t{i}"), "store": "steam", "title": "T"});
            (0..n)
                .map(|i| serde_json::from_value(title(i)).unwrap())
                .collect()
        };
        let mut host = crate::connect::HostTarget::typed("Desk".into(), "10.0.0.5".into(), 47984);
        if mac {
            host.mac = vec!["aa:bb:cc:dd:ee:ff".into()];
        }
        let clock = std::cell::Cell::new(Duration::ZERO);
        let mut answers = std::collections::VecDeque::from(answers);
        let (mut asks, mut packets, mut steps, mut calls) = (0, Vec::new(), Vec::new(), 0);
        let io = ShelfIo {
            catalog: &mut || {
                asks += 1;
                clock.set(clock.get() + Duration::from_secs(8));
                answers
                    .pop_front()
                    .expect("an answer for each ask")
                    .map(titles)
            },
            running: &mut || vec![row(r#"{"app_id":"t0","state":"running"}"#)],
            // The packet goes to the MACs of the target the shelf opens (d6601f7ebc).
            packet: &mut |macs| {
                assert_eq!(macs, host.mac);
                packets.push(clock.get().as_secs());
            },
            elapsed: &mut || clock.get(),
            sleep: &mut |d| clock.set(clock.get() + d),
        };
        open_on(&host, cached.map(titles), wake, io, &mut |step| {
            let label = match step {
                ShelfStep::Cached(g) => format!("cached {}", g.len()),
                ShelfStep::Waking => "waking".into(),
                ShelfStep::Live(g) => format!("live {}", g.len()),
                ShelfStep::Running(r) => format!("running {}", r.len()),
                ShelfStep::Offline(_) => "offline".into(),
                ShelfStep::Failed(_) => "failed".into(),
            };
            if steps.last() != Some(&label) {
                steps.push(label);
            }
            calls += 1;
            stop != Some(calls - 1)
        });
        (steps, asks, packets)
    }

    /// Every open of a shelf, against a host that answers, stays silent or refuses. A row: why,
    /// the cached titles, (Auto-wake, a MAC), the host's answers, the step a newer open refuses,
    /// then the steps seen, the asks and the second each packet went out at.
    #[test]
    fn open_shelf_table() {
        let silent = || Err(LibraryError::Unreachable("no route to host".into()));
        let (off, on, no_mac) = ((false, true), (true, true), (true, false));
        let rows = vec![
            (
                "the cached shelf, then the host's, then what it has up",
                (Some(2), off, vec![Ok(3)], None),
                (vec!["cached 2", "live 3", "running 1"], 1, vec![]),
            ),
            (
                "Auto-wake off: no packet, one ask, the cached shelf stays (7d3e2605d8)",
                (Some(2), off, vec![silent()], None),
                (vec!["cached 2", "offline"], 1, vec![]),
            ),
            (
                "no MAC: no packet, one ask",
                (None, no_mac, vec![silent()], None),
                (vec!["failed"], 1, vec![]),
            ),
            (
                "an empty cache is no cache",
                (Some(0), off, vec![silent()], None),
                (vec!["failed"], 1, vec![]),
            ),
            (
                "a silent waking host is asked across the wake window",
                (Some(1), on, (0..7).map(|_| silent()).collect(), None),
                (
                    vec!["cached 1", "waking", "offline"],
                    7,
                    vec![0, 8, 22, 36, 50, 64, 78],
                ),
            ),
            (
                "a waking host that answers fills the shelf",
                (Some(1), on, vec![silent(), silent(), Ok(4)], None),
                (
                    vec!["cached 1", "waking", "live 4", "running 1"],
                    3,
                    vec![0, 8, 22],
                ),
            ),
            (
                "a refusal is not waited out",
                (None, on, vec![Err(LibraryError::NotPaired)], None),
                (vec!["waking", "failed"], 1, vec![0]),
            ),
            (
                "an error status is not waited out either",
                (Some(1), on, vec![Err(LibraryError::Http(500))], None),
                (vec!["cached 1", "waking", "offline"], 1, vec![0]),
            ),
            (
                "a newer open ends this one before it asks",
                (Some(2), on, vec![], Some(0)),
                (vec!["cached 2"], 0, vec![]),
            ),
            (
                "a newer open ends a wait before its first ask",
                (None, on, vec![], Some(0)),
                (vec!["waking"], 0, vec![0]),
            ),
            (
                "a newer open ends a wait between its asks",
                (None, on, vec![silent()], Some(1)),
                (vec!["waking"], 1, vec![0]),
            ),
            (
                "a newer open drops what the host has up (3aa204daa2)",
                (None, off, vec![Ok(2)], Some(0)),
                (vec!["live 2"], 1, vec![]),
            ),
        ];
        for (why, (cached, wake, answers, stop), (steps, asks, packets)) in rows {
            let steps = steps.into_iter().map(String::from).collect();
            let seen = open_script(cached, wake, answers, stop);
            assert_eq!(seen, (steps, asks, packets), "{why}");
        }
    }

    /// One watch over a script: each tick is one answer of the watch and one second, the watch
    /// ends with the script, an ask pops the next catalog (`Ok(n)` is `n` titles), and `each`
    /// declines its call number `stop`. The sizes handed on, and the second of each ask.
    fn watch_script(
        ticks: &str,
        catalogs: Vec<Result<usize, LibraryError>>,
        stop: Option<usize>,
    ) -> (Vec<usize>, Vec<u64>) {
        use punktfunk_core::client::library_watch::Next;
        let ticks: Vec<Next> = (ticks.chars())
            .map(|c| match c {
                'c' => Next::Changed,
                'u' => Next::Unsupported,
                _ => Next::Idle,
            })
            .collect();
        let titles = |n: usize| -> Vec<GameEntry> {
            let title =
                |i| serde_json::json!({"id": format!("t{i}"), "store": "custom", "title": "T"});
            (0..n)
                .map(|i| serde_json::from_value(title(i)).unwrap())
                .collect()
        };
        let clock = std::cell::Cell::new(0usize);
        let mut catalogs = std::collections::VecDeque::from(catalogs);
        let (mut asks, mut shown) = (Vec::new(), Vec::new());
        let io = WatchIo {
            next: &mut || {
                clock.set(clock.get() + 1);
                ticks[clock.get() - 1]
            },
            catalog: &mut || {
                asks.push(clock.get() as u64);
                catalogs
                    .pop_front()
                    .expect("a catalog for each ask")
                    .map(titles)
            },
            elapsed: &mut || Duration::from_secs(clock.get() as u64),
        };
        watch_on(io, &|| clock.get() < ticks.len(), &mut |games| {
            shown.push(games.len());
            stop != Some(shown.len() - 1)
        });
        (shown, asks)
    }

    /// Every change refetches once, a failure is tried again after [`REFETCH_RETRY`], an empty
    /// answer keeps the shelf, and a refusing host or a gone shelf ends the watch.
    #[test]
    fn watch_shelf_table() {
        let silent = || Err(LibraryError::Unreachable("no route to host".into()));
        let rows = vec![
            (
                "a change refetches",
                ("..c..", vec![Ok(3)], None),
                (vec![3], vec![3]),
            ),
            (
                "no change, no ask",
                (".....", vec![], None),
                (vec![], vec![]),
            ),
            (
                "two changes, two asks",
                ("c.c..", vec![Ok(2), Ok(4)], None),
                (vec![2, 4], vec![1, 3]),
            ),
            (
                "a failed ask is tried again five seconds later",
                ("c........", vec![silent(), Ok(5)], None),
                (vec![5], vec![1, 6]),
            ),
            (
                "a change during the wait asks at once",
                ("c.c......", vec![silent(), Ok(5)], None),
                (vec![5], vec![1, 3]),
            ),
            (
                "an empty answer keeps the shelf",
                ("c..", vec![Ok(0)], None),
                (vec![], vec![1]),
            ),
            (
                "a host without the route stops the watch",
                ("u.c..", vec![], None),
                (vec![], vec![]),
            ),
            (
                "a gone shelf stops the watch",
                ("c.c..", vec![Ok(2)], Some(0)),
                (vec![2], vec![1]),
            ),
        ];
        for (why, (ticks, catalogs, stop), want) in rows {
            assert_eq!(watch_script(ticks, catalogs, stop), want, "{why}");
        }
    }

    /// Only a game this device launched and still streams is the in-stream End game's.
    #[test]
    fn streamed_here_is_this_devices_live_launch() {
        let live = r#"{"app_id":"steam:1","state":"running","session_id":3,"endable":true}"#;
        assert!(row(live).streamed_here());
        let other = r#"{"app_id":"steam:1","state":"running","session_id":3}"#;
        assert!(!row(other).streamed_here(), "another device's launch");
        let left = r#"{"app_id":"steam:1","state":"detached","endable":true}"#;
        assert!(!row(left).streamed_here(), "nobody streams it");
        assert!(row(left).is_up());
    }

    /// Only a game this device launched for a stream is its to resume. The Swift and Kotlin
    /// clients keep the same table.
    #[test]
    fn a_device_resumes_only_its_own_streamed_launch() {
        let table = [
            (
                r#""state":"running","session_id":3,"endable":true,"plane":"native""#,
                true,
            ),
            (
                r#""state":"detached","endable":true,"plane":"native""#,
                true,
            ),
            (r#""state":"running","endable":true"#, true),
            (
                r#""state":"running","endable":false,"plane":"native""#,
                false,
            ),
            (r#""state":"running""#, false),
            (r#""state":"running","endable":true,"plane":"local""#, false),
            (r#""state":"exited","endable":true,"plane":"native""#, false),
        ];
        for (fields, want) in table {
            let g = row(&format!(r#"{{"app_id":"steam:1","title":"A",{fields}}}"#));
            assert_eq!(g.resumable(), want, "{fields}");
            assert_eq!(ResumeGame::of(&[g]).is_some(), want, "{fields}");
        }
        let untitled = r#"{"state":"running","endable":true,"title":"Typed command"}"#;
        assert!(!row(untitled).resumable(), "no library id to launch");
        let other = r#"{"app_id":"steam:2","title":"B","state":"running"}"#;
        let own = r#"{"app_id":"steam:3","title":"C","state":"grace","endable":true}"#;
        let got = ResumeGame::of(&[row(other), row(own)]).unwrap();
        assert_eq!((got.id.as_str(), got.title.as_str()), ("steam:3", "C"));

        // Two devices stream one title: this device's row decides.
        let twin = r#"{"app_id":"steam:3","title":"C","state":"running"}"#;
        let up = by_title([row(own), row(twin), row(other)]);
        assert_eq!(resumable_ids(&up), ["steam:3"]);
        for (id, here, want) in [
            ("steam:3", false, PlayAct::Resume),
            ("steam:2", false, PlayAct::Desktop),
            ("steam:1", false, PlayAct::Play),
            ("steam:3", true, PlayAct::Play),
        ] {
            assert_eq!(PlayAct::of(up.get(id), here), want, "{id}, here {here}");
        }
    }

    #[test]
    fn a_download_reads_as_one_line_under_the_title() {
        let d = |json: &str| -> DownloadProgress { serde_json::from_str(json).unwrap() };
        let live = d(
            r#"{"app_id":"a","state":"downloading","done_bytes":12300000000,
            "total_bytes":26000000000,"rate_bps":48000000,"eta_s":240}"#,
        );
        assert!(live.live());
        assert_eq!(
            live.line(),
            "12.3 GB of 26 GB \u{b7} 48 MB/s \u{b7} about 4 min left"
        );
        assert_eq!(live.fraction().map(|f| (f * 100.0).round()), Some(47.0));
        let no_total = d(r#"{"state":"downloading","done_bytes":3100000000}"#);
        assert_eq!(no_total.line(), "3.1 GB so far");
        let slow = d(r#"{"state":"downloading","done_bytes":1,"total_bytes":9,"eta_s":5400}"#);
        assert!(slow.line().ends_with("about 1 h 30 min left"));
        let unpack = d(r#"{"state":"installing","phase":"Verifying"}"#);
        assert_eq!(unpack.line(), "Verifying");
        assert!(live.stopped("Quail").is_none());
        let failed = d(r#"{"state":"failed","error":"the server is down"}"#);
        assert_eq!(
            failed.stopped("Quail").as_deref(),
            Some("Quail didn't download \u{2014} the server is down")
        );
        assert!(!failed.live());
        assert_eq!(human_bytes(512_000), "512 kB");
    }

    #[cfg(fetch)]
    #[test]
    fn status_downloads_decode_beside_the_games_and_an_older_host_sends_none() {
        let json = r#"{"games":[{"app_id":"custom:a","state":"launching"}],
            "downloads":[{"app_id":"custom:a","state":"downloading","done_bytes":5,
            "started_at":"x","title":"Quail"}]}"#;
        let s: HostStatus = serde_json::from_str(json).unwrap();
        assert_eq!(s.downloads[0].done_bytes, 5);
        let old: HostStatus = serde_json::from_str(r#"{"games":[]}"#).unwrap();
        assert!(old.downloads.is_empty());
        assert_eq!(old.grants, None);
    }

    /// One row per title, by its files and download, and only what the device is granted.
    #[test]
    fn a_titles_menu_offers_the_one_action_its_files_allow() {
        use punktfunk_core::quic::{GRANT_ALL, GRANT_GAMEPAD, GRANT_LAUNCH};
        let missing = TitleInstall {
            state: "missing".into(),
            size_bytes: Some(26_000_000_000),
            free_bytes: Some(212_000_000_000),
        };
        let installed = TitleInstall {
            state: "installed".into(),
            ..missing.clone()
        };
        let row = |state: &str| DownloadProgress {
            state: state.into(),
            ..Default::default()
        };
        let all = Some(GRANT_ALL);
        let pick = InstallAction::for_title;
        assert_eq!(pick(None, None, all), None, "not a plugin's title");
        assert_eq!(
            pick(Some(&missing), None, all),
            Some(InstallAction::Install)
        );
        assert_eq!(
            pick(Some(&missing), Some(&row("downloading")), all),
            Some(InstallAction::Pause)
        );
        assert_eq!(pick(Some(&missing), Some(&row("installing")), all), None);
        assert_eq!(
            pick(Some(&missing), Some(&row("paused")), all),
            Some(InstallAction::Resume)
        );
        assert_eq!(
            pick(Some(&missing), Some(&row("failed")), all),
            Some(InstallAction::Install)
        );
        assert_eq!(
            pick(Some(&installed), None, all),
            Some(InstallAction::Remove)
        );
        assert_eq!(
            pick(Some(&missing), Some(&row("done")), all),
            Some(InstallAction::Remove)
        );
        // Launch starts and resumes; pausing and removing need the manage grant.
        let launch = Some(GRANT_LAUNCH);
        assert_eq!(
            pick(Some(&missing), None, launch),
            Some(InstallAction::Install)
        );
        assert_eq!(pick(Some(&installed), None, launch), None);
        assert_eq!(pick(Some(&missing), Some(&row("queued")), launch), None);
        assert_eq!(pick(Some(&missing), None, Some(GRANT_GAMEPAD)), None);
        // A host without grants on /status: starting only.
        assert_eq!(
            pick(Some(&missing), None, None),
            Some(InstallAction::Install)
        );
        assert_eq!(pick(Some(&installed), None, None), None);

        assert_eq!(
            InstallAction::Install.label(Some(&missing)),
            "Install \u{b7} 26 GB (212 GB free)"
        );
        assert_eq!(
            InstallAction::Remove.label(Some(&installed)),
            "Remove download \u{b7} 26 GB"
        );
        assert_eq!(InstallAction::Install.label(None), "Install");
    }

    #[test]
    fn a_tile_marks_only_a_title_that_isnt_installed() {
        let missing = TitleInstall {
            state: "missing".into(),
            size_bytes: Some(26_000_000_000),
            free_bytes: None,
        };
        let badge = TileBadge::for_title;
        assert_eq!(badge(None, None), None);
        let installed = TitleInstall {
            state: "installed".into(),
            ..Default::default()
        };
        assert_eq!(badge(Some(&installed), None), None);
        assert_eq!(badge(Some(&missing), None).unwrap().text, "26 GB");
        let d = |state: &str, total: Option<u64>| DownloadProgress {
            state: state.into(),
            done_bytes: 429,
            total_bytes: total,
            ..Default::default()
        };
        let live = badge(Some(&missing), Some(&d("downloading", Some(1000)))).unwrap();
        assert_eq!((live.icon, live.text.as_str()), ("download", "42%"));
        let paused = badge(Some(&missing), Some(&d("paused", Some(1000)))).unwrap();
        assert_eq!((paused.icon, paused.text.as_str()), ("pause", "42%"));
        assert_eq!(
            badge(Some(&missing), Some(&d("queued", None)))
                .unwrap()
                .text,
            "Queued"
        );
        assert_eq!(
            badge(Some(&missing), Some(&d("failed", None)))
                .unwrap()
                .icon,
            "alert"
        );
    }

    #[test]
    fn an_install_answer_reads_in_the_hosts_words() {
        let notice =
            |code, body, action| InstallOutcome::from_reply(code, body).notice(action, "Quail");
        assert_eq!(
            notice(202, "", InstallAction::Install),
            "Downloading Quail."
        );
        assert_eq!(
            notice(204, "", InstallAction::Remove),
            "Removed Quail. Saves stay on the host."
        );
        assert_eq!(
            notice(
                409,
                r#"{"error":"Quit Quail first."}"#,
                InstallAction::Remove
            ),
            "Quit Quail first."
        );
        // The code outranks the English beside it: it is the message in the app's language.
        let coded =
            r#"{"error":"Quit the game first.","code":"title_in_use","params":{"title":"Quail"}}"#;
        assert_eq!(
            notice(409, coded, InstallAction::Remove),
            "Quit Quail first."
        );
        pf_l10n::with_language("en-XA", || {
            let said = notice(409, coded, InstallAction::Remove);
            assert!(said.starts_with('[') && said.contains("Quail"), "{said}");
        });
        assert_eq!(
            notice(404, "", InstallAction::Pause),
            "This host needs an update to manage games from here."
        );
        assert_eq!(
            notice(
                500,
                r#"{"message":"not the envelope"}"#,
                InstallAction::Pause
            ),
            "Couldn't pause Quail's download \u{2014} the host refused the request (500)"
        );
    }

    #[test]
    fn a_game_end_status_maps_to_what_the_player_is_told() {
        assert_eq!(GameEnd::from_status(200), GameEnd::Ended);
        assert_eq!(GameEnd::from_status(409), GameEnd::NotRunning);
        assert_eq!(GameEnd::from_status(401), GameEnd::Unsupported);
        assert_eq!(GameEnd::from_status(404), GameEnd::Unsupported);
        assert_eq!(GameEnd::from_status(403), GameEnd::Expired);
        // The door refused the profile a split side named: the host's sentence by its code.
        let refused = br#"{"error":"x","code":"profile_change_not_allowed"}"#;
        let said = pf_l10n::host::apierr_profile_change_not_allowed().to_string();
        assert_eq!(GameEnd::from_reply(403, refused), GameEnd::Failed(said));
        let refused = br#"{"error":"x","code":"client_update_required"}"#;
        let said = pf_l10n::host::apierr_client_update_required().to_string();
        assert_eq!(GameEnd::from_reply(403, refused), GameEnd::Failed(said));
        for expired in [
            br#"{"error":"x","code":"device_access_expired"}"#.as_slice(),
            br#"{"error":"x"}"#,
            b"",
        ] {
            assert_eq!(GameEnd::from_reply(403, expired), GameEnd::Expired);
        }
        // How a split side names its profile; the door's test sends this path.
        let path = named("/api/v1/game/end", Some("a1b2c3d4e5f6"));
        assert_eq!(path, "/api/v1/game/end?as=a1b2c3d4e5f6");
        assert_eq!(named("/x?limit=2", Some("k")), "/x?limit=2&as=k");
        assert_eq!(named("/api/v1/game/end", None), "/api/v1/game/end");
        assert_eq!(
            GameEnd::NotRunning.notice("Hades"),
            "Hades isn't running anymore."
        );
    }

    /// A plugin words each outcome by its id; no two share one.
    #[test]
    fn a_game_end_has_an_id_for_each_outcome() {
        let all = [
            GameEnd::Ended,
            GameEnd::NotRunning,
            GameEnd::Unsupported,
            GameEnd::Expired,
            GameEnd::Failed("why".into()),
        ];
        let ids: Vec<_> = all.iter().map(GameEnd::id).collect();
        assert_eq!(
            ids,
            ["ended", "not_running", "unsupported", "expired", "failed"]
        );
    }

    /// A launch on this device reads every answer of the route: taken, already up, the host's
    /// coded sentence, an old host's bare 404 or 405, anything else a failure.
    #[test]
    fn a_local_launch_reads_each_answer_of_the_route() {
        let from = LocalLaunch::from_reply;
        assert_eq!(from(202, r#"{"via":"host"}"#), LocalLaunch::Started);
        assert_eq!(from(202, r#"{"via":"steam"}"#), LocalLaunch::Started);
        assert_eq!(
            from(200, r#"{"via":"host","running":true}"#),
            LocalLaunch::Running
        );
        let coded = r#"{"error":"This game is no longer in the library.","code":"local_no_such_game","params":{}}"#;
        assert_eq!(
            from(404, coded),
            LocalLaunch::Refused("This game is no longer in the library.".into())
        );
        assert_eq!(from(404, ""), LocalLaunch::HostTooOld);
        assert_eq!(from(405, "<html></html>"), LocalLaunch::HostTooOld);
        assert_eq!(
            from(500, ""),
            LocalLaunch::Failed("the host refused the request (500)".into())
        );
        assert_eq!(LocalLaunch::Started.refusal(), None);
        assert_eq!(LocalLaunch::Running.refusal(), None);
        assert_eq!(
            LocalLaunch::HostTooOld.refusal().as_deref(),
            Some("Update Punktfunk on this device to play here.")
        );
    }

    /// An uncoded refusal, as a host without the route gives one, asks the host what it is: no
    /// `local_play` is an old host, `local_play` keeps the refusal, no answer is this device's
    /// miss. A coded refusal or a 2xx never asks.
    #[test]
    fn an_uncoded_refusal_is_judged_by_what_the_host_says_it_is() {
        let old =
            r#"{"error":"missing or invalid credentials (a paired device, or a bearer token)"}"#;
        assert!(LocalLaunch::uncoded(401, old));
        assert!(LocalLaunch::uncoded(404, ""));
        let coded = r#"{"error":"No desk.","code":"local_no_desk","params":{}}"#;
        assert!(!LocalLaunch::uncoded(409, coded));
        assert!(!LocalLaunch::uncoded(202, "{}"));

        let refused = LocalLaunch::from_reply(401, old);
        let judged = |host: Result<&[u8], &LibraryError>| refused.clone().judged_by_host(host);
        assert_eq!(
            judged(Ok(br#"{"name":"Desk"}"#)),
            LocalLaunch::HostTooOld,
            "a host that does not say local_play"
        );
        assert_eq!(judged(Ok(br#"{"local_play":true}"#)), refused);
        assert_eq!(
            judged(Err(&LibraryError::NotPaired)),
            LocalLaunch::Failed(
                "the host doesn't recognize this device, so pair with it first".into()
            )
        );
    }

    /// A row's outcome words the host's launch id with the title filled in; an id this build
    /// doesn't know still says the title didn't start.
    #[test]
    fn a_launch_outcome_reads_in_this_apps_words() {
        let local = row(
            r#"{"app_id":"rom-manager:a","state":"exited","plane":"local",
            "outcome":{"code":"launch_download_failed","params":{}}}"#,
        );
        assert_eq!(local.plane, "local");
        let outcome = local.outcome.expect("decoded");
        assert_eq!(outcome.line("Quail"), "Quail didn't download.");
        let unknown = LaunchVerdict {
            code: "launch_from_the_future".into(),
            ..Default::default()
        };
        assert_eq!(unknown.line("Quail"), "The host didn't start Quail.");
        let old = row(r#"{"app_id":"steam:1","state":"running"}"#);
        assert!(old.outcome.is_none() && old.plane.is_empty());
    }

    #[test]
    fn initials_take_two_words() {
        assert_eq!(initials("Dota 2"), "D2");
        assert_eq!(initials("half-life"), "H");
        assert_eq!(initials("The Witness III"), "TW");
        assert_eq!(initials(""), "");
    }

    #[test]
    fn poster_candidates_order_and_resolution() {
        let art = Artwork {
            portrait: Some("/api/v1/library/art/steam:570/portrait".into()),
            hero: Some("https://cdn.example/hero.jpg".into()),
            header: Some("/api/v1/library/art/steam:570/header".into()),
            logo: Some("/api/v1/library/art/steam:570/logo".into()),
        };
        assert_eq!(
            art.poster_candidates("https://192.168.1.42:47990"),
            vec![
                "https://192.168.1.42:47990/api/v1/library/art/steam:570/portrait",
                "https://192.168.1.42:47990/api/v1/library/art/steam:570/header",
                "https://cdn.example/hero.jpg",
            ]
        );
        assert!(Artwork::default()
            .poster_candidates("https://h:47990")
            .is_empty());
    }

    /// Each kind has its own pictures: a header never stands in for the wide one, and a logo is
    /// no cover.
    #[test]
    fn a_kind_names_only_the_pictures_that_serve_it() {
        let named = |json: &str| serde_json::from_str::<Artwork>(json).unwrap();
        let kinds = [
            ArtKind::Cover,
            ArtKind::Wide,
            ArtKind::Header,
            ArtKind::Logo,
        ];
        let has = |art: &Artwork| kinds.map(|kind| art.has(kind));
        let four = named(r#"{"portrait":"/p","hero":"/h","logo":"/l","header":"/w"}"#);
        assert_eq!(has(&four), [true; 4]);
        assert_eq!(four.candidates(ArtKind::Wide, "https://h"), ["https://h/h"]);
        assert_eq!(
            four.candidates(ArtKind::Header, "https://h"),
            ["https://h/w"]
        );
        assert_eq!(four.candidates(ArtKind::Logo, "https://h"), ["https://h/l"]);
        let header = named(r#"{"header":"/w"}"#);
        assert_eq!(has(&header), [true, false, true, false]);
        let logo = named(r#"{"logo":"/l"}"#);
        assert_eq!(has(&logo), [false, false, false, true]);
        assert!(logo.is_empty(), "nothing to show as a cover");
        assert_eq!(has(&named("{}")), [false; 4]);
    }

    #[test]
    fn game_entry_decodes_the_wire_shape() {
        // Wire shape from mgmt: optional art omitted, `launch` present but ignored.
        let json = r#"[
            {"id":"steam:570","store":"steam","title":"Dota 2","platform":"PC",
             "art":{"portrait":"/api/v1/library/art/steam:570/portrait"},
             "launch":{"kind":"steam_appid","value":"570"}},
            {"id":"custom:abc","store":"custom","title":"My Emu","art":{}}
        ]"#;
        let games: Vec<GameEntry> = serde_json::from_str(json).unwrap();
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].id, "steam:570");
        assert_eq!(games[0].platform.as_deref(), Some("PC"));
        assert!(games[1].art.portrait.is_none());
        assert!(
            games[1].platform.is_none(),
            "pre-metadata hosts still parse"
        );
    }

    /// The logo, the description and the player count, as the host's flattened metadata sends
    /// them. A count that does not fit costs the title its count and nothing else, and what a
    /// host leaves out stays out of the cache's copy.
    #[test]
    fn game_entry_keeps_what_a_titles_page_shows() {
        let wire = r#"[
            {"id":"custom:a","store":"custom","title":"A","description":"Rip and tear.",
             "players":4,"publisher":"id","tags":["kids"],"region":"World",
             "art":{"hero":"/h","logo":"/api/v1/library/art/custom:a/logo?v=1"}},
            {"id":"custom:b","store":"custom","title":"B","art":{},"players":300},
            {"id":"custom:c","store":"custom","title":"C","art":{},"players":"two"},
            {"id":"custom:d","store":"custom","title":"D","art":{}}
        ]"#;
        let games: Vec<GameEntry> = serde_json::from_str(wire).unwrap();
        let cached = serde_json::to_string(&games).unwrap();
        let back: Vec<GameEntry> = serde_json::from_str(&cached).unwrap();
        for list in [&games, &back] {
            assert_eq!(list[0].description.as_deref(), Some("Rip and tear."));
            assert_eq!(
                list[0].art.logo.as_deref(),
                Some("/api/v1/library/art/custom:a/logo?v=1")
            );
            let players: Vec<_> = list.iter().map(|g| g.players).collect();
            assert_eq!(players, [Some(4), None, None, None]);
            assert_eq!(list[3].description, None);
        }
        let plain = serde_json::to_string(&games[3]).unwrap();
        for key in ["logo", "description", "players"] {
            assert!(!plain.contains(key), "{key} in {plain}");
        }
    }

    /// The first-seen time is read and cached as sent. A host that sends none gives none.
    #[test]
    fn game_entry_takes_the_first_seen_time() {
        let wire = r#"[
            {"id":"custom:a","store":"custom","title":"A","first_seen_unix_ms":1757160000000},
            {"id":"custom:b","store":"custom","title":"B"}
        ]"#;
        let games: Vec<GameEntry> = serde_json::from_str(wire).unwrap();
        let cached = serde_json::to_string(&games).unwrap();
        let back: Vec<GameEntry> = serde_json::from_str(&cached).unwrap();
        for list in [&games, &back] {
            let seen: Vec<_> = list.iter().map(|g| g.first_seen_unix_ms).collect();
            assert_eq!(seen, [Some(1_757_160_000_000), None]);
        }
        let plain = serde_json::to_string(&games[1]).unwrap();
        assert!(!plain.contains("first_seen"), "{plain}");
    }

    /// A description over the limit is cut before the character that crosses it. One that just
    /// fits is kept whole.
    #[test]
    fn a_long_description_is_cut_at_a_character() {
        let read = |text: &str| {
            let wire = serde_json::json!({
                "id": "custom:a", "store": "custom", "title": "A", "description": text,
            });
            let game: GameEntry = serde_json::from_value(wire).unwrap();
            game.description.unwrap()
        };
        let fits = "x".repeat(DESCRIPTION_MAX - 1);
        let whole = format!("{fits}y");
        assert_eq!(read(&whole), whole);
        // The two bytes of `é` lie on either side of the limit.
        assert_eq!(read(&format!("{fits}é and more")), fits);
    }

    #[cfg(fetch)]
    #[test]
    fn running_games_decode_and_untracked_counts_as_up() {
        // Host `/status` shape: extra operator fields present; typed command omits `app_id`.
        let json = r#"{"games":[
            {"app_id":"steam:570","title":"Dota 2","state":"running","plane":"native",
             "client":"iPad","session_id":7},
            {"app_id":"steam:1091500","title":"Cyberpunk","state":"untracked","plane":"native",
             "client":"Deck"},
            {"app_id":"custom:x","title":"Waiting","state":"grace","plane":"native",
             "client":"TV","grace_remaining_s":252},
            {"app_id":"steam:4","title":"Gone","state":"exited","plane":"native","client":"TV"},
            {"title":"A typed command","state":"running","plane":"gamestream","client":"TV"}
        ],"video_streaming":false}"#;
        let status: HostStatus = serde_json::from_str(json).expect("the /status slice decodes");
        assert_eq!(status.games.len(), 5);
        assert!(status.games[1].is_up(), "untracked is up");
        assert!(
            status.games[2].is_up(),
            "grace is up — resuming matters most here"
        );
        assert!(!status.games[3].is_up(), "only a confirmed exit is down");
        assert!(
            status.games[4].app_id.is_none(),
            "a typed command has no catalog id"
        );
    }

    #[test]
    fn an_unknown_state_from_a_newer_host_still_decodes_and_reads_as_up() {
        let one: RunningGame =
            serde_json::from_str(r#"{"app_id":"steam:1","title":"T","state":"hibernating"}"#)
                .expect("an unknown state is not a decode failure");
        assert!(one.is_up());
    }

    #[test]
    fn a_catalog_round_trips_through_the_cache_encoding() {
        // Omitted host fields must stay omitted on the way back, not become `null`.
        let json = r#"[{"id":"steam:570","store":"steam","title":"Dota 2","platform":"PC",
             "art":{"portrait":"/api/v1/library/art/steam:570/portrait"},"role":"launcher",
             "icon":"steam"},
            {"id":"custom:abc","store":"custom","title":"My Emu","art":{}}]"#;
        let games: Vec<GameEntry> = serde_json::from_str(json).unwrap();
        let back: Vec<GameEntry> =
            serde_json::from_str(&serde_json::to_string(&games).unwrap()).unwrap();
        assert_eq!(back.len(), 2);
        assert!(back[0].is_launcher());
        assert_eq!(back[0].icon_token(), Some("steam"));
        assert_eq!(back[0].platform.as_deref(), Some("PC"));
        assert_eq!(
            back[0].art.poster_candidates("https://h:47990"),
            vec!["https://h:47990/api/v1/library/art/steam:570/portrait"]
        );
        assert!(back[1].platform.is_none() && back[1].role.is_none());
    }

    fn page(ids: &[&str], next: Option<&str>) -> String {
        let items: Vec<_> = ids
            .iter()
            .map(
                |id| serde_json::json!({"id": id, "store": "custom", "title": id, "hidden": false}),
            )
            .collect();
        serde_json::json!({"items": items, "next_cursor": next, "total": 4, "platforms": []})
            .to_string()
    }

    fn ids(games: &[GameEntry]) -> Vec<&str> {
        games.iter().map(|g| g.id.as_str()).collect()
    }

    #[test]
    fn a_walk_follows_the_cursor_to_the_last_page() {
        let mut asked = Vec::new();
        let games = walk_pages(
            |cursor| {
                asked.push(cursor.map(str::to_string));
                Ok::<_, String>(match cursor {
                    None => page(&["a", "b"], Some("c1")),
                    Some("c1") => page(&["c"], Some("c2")),
                    _ => page(&["d"], None),
                })
            },
            |why| why,
        )
        .unwrap();
        assert_eq!(ids(&games), ["a", "b", "c", "d"]);
        assert_eq!(asked, [None, Some("c1".into()), Some("c2".into())]);
    }

    #[test]
    fn a_walk_ends_on_a_cursor_that_does_not_move() {
        let mut calls = 0;
        let games = walk_pages::<GameEntry, _>(
            |_| {
                calls += 1;
                Ok::<_, String>(page(&["a"], Some("stuck")))
            },
            |why| why,
        )
        .unwrap();
        assert_eq!(
            calls, 2,
            "the second answer repeats the cursor it was asked with"
        );
        assert_eq!(games.len(), 2);
    }

    #[test]
    fn a_failed_page_fails_the_walk() {
        let walked = walk_pages::<GameEntry, _>(
            |cursor| match cursor {
                None => Ok(page(&["a"], Some("c1"))),
                Some(_) => Err("the host went away".to_string()),
            },
            |why| why,
        );
        assert_eq!(walked.unwrap_err(), "the host went away");
        let undecodable = walk_pages::<GameEntry, _>(|_| Ok::<_, String>("[]".into()), |why| why);
        assert!(undecodable.unwrap_err().starts_with("bad JSON"));
    }

    #[derive(Deserialize)]
    struct ProfileVectors {
        cases: Vec<ProfileCase>,
    }

    #[derive(Deserialize)]
    struct ProfileCase {
        name: String,
        pick: Option<String>,
        host: std::collections::BTreeMap<String, HostAnswer>,
        expect: ProfileExpect,
    }

    #[derive(Deserialize)]
    struct HostAnswer {
        status: u16,
        body: serde_json::Value,
    }

    #[derive(Deserialize)]
    struct ProfileExpect {
        asked: Vec<String>,
        #[serde(rename = "as")]
        served: Option<String>,
        ids: Option<Vec<String>>,
        #[serde(default)]
        event_seq: Option<u64>,
    }

    #[test]
    fn a_library_fetch_follows_the_shared_profile_vectors() {
        let raw = include_str!("../../../../clients/shared/library-profile-vectors.json");
        let v: ProfileVectors = serde_json::from_str(raw).expect("vectors parse");
        assert!(!v.cases.is_empty());
        for c in v.cases {
            let mut asked = Vec::new();
            let shown = fetch_catalog_with_seq(c.pick.as_deref(), |path| {
                asked.push(path.to_string());
                Ok(c.host.get(path).map_or((404, Vec::new()), |a| {
                    (a.status, a.body.to_string().into_bytes())
                }))
            });
            assert_eq!(asked, c.expect.asked, "{}: asked", c.name);
            let served = shown
                .as_ref()
                .ok()
                .and_then(|(_, p, _)| p.map(str::to_string));
            assert_eq!(served, c.expect.served, "{}: as", c.name);
            let seq = shown.as_ref().ok().and_then(|(.., seq)| *seq);
            assert_eq!(seq, c.expect.event_seq, "{}: event_seq", c.name);
            let shown = shown
                .ok()
                .map(|(g, ..)| g.into_iter().map(|g| g.id).collect());
            assert_eq!(shown, c.expect.ids, "{}: ids", c.name);
        }
    }

    #[derive(Deserialize)]
    struct PlayVectors {
        library: Vec<PlayCase>,
        hidden_list: Vec<PlayCase>,
    }

    type Shown = std::collections::BTreeMap<String, Option<GameStats>>;

    #[derive(Deserialize)]
    struct PlayCase {
        name: String,
        pick: Option<String>,
        host: std::collections::BTreeMap<String, HostAnswer>,
        expect: Shown,
    }

    impl PlayCase {
        fn answer(&self, path: &str) -> Result<(u16, Vec<u8>), LibraryError> {
            let answer = self.host.get(path);
            Ok(answer.map_or((404, Vec::new()), |a| (a.status, a.body.to_string().into())))
        }

        /// `games` show the expected numbers, and the stored catalog keeps them.
        fn shows(&self, games: Vec<GameEntry>) {
            let stored = serde_json::to_string(&games).unwrap();
            for games in [games, serde_json::from_str(&stored).unwrap()] {
                let shown: Shown = games.into_iter().map(|g| (g.id, g.stats)).collect();
                assert_eq!(shown, self.expect, "{}", self.name);
            }
        }
    }

    /// `clients/shared/play-number-vectors.json`, which Swift and Kotlin replay too: nobody has
    /// the totals, and a person their own numbers, none on a title they never launched.
    #[test]
    fn a_title_has_the_play_numbers_of_who_asked() {
        let raw = include_str!("../../../../clients/shared/play-number-vectors.json");
        let v: PlayVectors = serde_json::from_str(raw).expect("vectors parse");
        assert!(!v.library.is_empty() && !v.hidden_list.is_empty());
        for c in v.library {
            let (games, _) = fetch_catalog(c.pick.as_deref(), |path| c.answer(path)).unwrap();
            c.shows(games);
        }
        for c in v.hidden_list {
            let person = c.pick.as_deref().unwrap();
            c.shows(crate::hide::fetch_hidden(person, |path| c.answer(path)).unwrap());
        }
    }

    #[test]
    fn ipv6_base_url_is_bracketed() {
        assert_eq!(base_url("fe80::1", 47990), "https://[fe80::1]:47990");
        assert_eq!(base_url("192.168.1.42", 1234), "https://192.168.1.42:1234");
    }

    /// The host line names a shared override, else the values it set, and nothing for none.
    #[test]
    fn the_host_line_names_the_set_or_its_values() {
        let named = GameOverrides {
            name: Some("1080p60 DualSense".into()),
            lines: Some(1080),
            ..Default::default()
        };
        assert_eq!(
            host_line(&named).as_deref(),
            Some("Host: 1080p60 DualSense")
        );
        let values = GameOverrides {
            lines: Some(1080),
            hz: Some(60),
            hdr: Some(false),
            gamepad: Some("dualsense".into()),
            ..Default::default()
        };
        assert_eq!(
            host_line(&values).as_deref(),
            Some("Host: 1080p60, HDR off, DualSense")
        );
        let hz = GameOverrides {
            hz: Some(120),
            ..Default::default()
        };
        assert_eq!(host_line(&hz).as_deref(), Some("Host: 120 Hz"));
        assert_eq!(host_line(&GameOverrides::default()), None);
        let beyond = GameOverrides {
            beyond_screen: true,
            ..Default::default()
        };
        assert_eq!(host_line(&beyond), None, "the option alone shows nothing");
    }

    /// `host_line` in `clients/shared/game-override-vectors.json`: the order every client joins.
    #[test]
    fn the_host_line_joins_in_the_shared_order() {
        let raw = include_str!("../../../../clients/shared/game-override-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).unwrap();
        for row in file["host_line"].as_array().unwrap() {
            let o: GameOverrides = serde_json::from_value(row["overrides"].clone()).unwrap();
            let part = |p: &str| match p {
                "name" => o.name.clone(),
                "mode" => Some(format!("{}p{}", o.lines.unwrap(), o.hz.unwrap())),
                "hdr" => override_value(&o, "hdr_enabled"),
                "gamepad" => override_value(&o, "gamepad"),
                _ => panic!("unknown part {p}"),
            };
            let parts: Vec<String> = row["parts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| part(p.as_str().unwrap()).unwrap())
                .collect();
            let want = pf_l10n::client::lib_host_override(parts.join(", "));
            assert_eq!(host_line(&o), Some(want), "{}", row["name"]);
        }
    }

    /// A catalog entry keeps the host's overrides through the cache's write and read.
    #[test]
    fn a_game_entry_round_trips_its_overrides() {
        let wire = r#"{"id":"steam:570","store":"steam","title":"Dota 2",
            "overrides":{"name":"4K","lines":2160,"beyond_screen":true,"future":1}}"#;
        let g: GameEntry = serde_json::from_str(wire).unwrap();
        let o = g.overrides.clone().expect("decoded");
        assert_eq!(
            (o.name.as_deref(), o.lines, o.beyond_screen),
            (Some("4K"), Some(2160), true)
        );
        let back: GameEntry = serde_json::from_str(&serde_json::to_string(&g).unwrap()).unwrap();
        assert_eq!(back.overrides, Some(o));
        let plain: GameEntry =
            serde_json::from_str(r#"{"id":"a","store":"steam","title":"A"}"#).unwrap();
        assert!(plain.overrides.is_none());
        assert!(!serde_json::to_string(&plain).unwrap().contains("overrides"));
    }
}
