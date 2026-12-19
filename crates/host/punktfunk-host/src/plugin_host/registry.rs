//! In-memory, lease-based directory of running plugins and their loopback UI surfaces.
//!
//! Plugins register a port, per-boot secret, title, and icon. The console obtains credentials
//! server-side and proxies only to `127.0.0.1`. Registrations are never persisted or health-
//! checked and expire lazily after [`LEASE_TTL`].
//!
//! The shared `plugin-token` authenticates the runner, not an individual plugin: its holder can
//! replace any id's registration. A plugin with its own token may write only its own id; the
//! route's `OwnedId` extractor decides that, not this registry.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};
use utoipa::ToSchema;

/// 90 s ≈ two missed 30 s SDK renewals before a plugin drops out of the listing.
const LEASE_TTL: Duration = Duration::from_secs(90);

/// The stages a plugin or hook may hold.
pub const STAGES: &[&str] = &["game.launching"];

/// The longest a plugin may hold. Clients cover a launch for 120 s.
pub const HOLD_MAX_MS: u32 = 120_000;
/// A plugin's deadline when it names none.
pub const HOLD_DEFAULT_MS: u32 = 30_000;

/// Request body only — carries the secret. [`PluginUiPublic`] is the response view.
#[derive(Deserialize, ToSchema)]
pub(crate) struct PluginUi {
    /// Loopback only — the host dials `127.0.0.1:<port>`; a registration cannot carry a hostname.
    pub port: u16,
    /// Per-boot; the console proxy presents it as `Authorization: Bearer`. Rotated on plugin restart.
    pub secret: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Serves a page the console opens and lists in the nav. Absent means yes, as before the flag.
    #[serde(default = "yes")]
    pub page: bool,
    /// Serves `GET/PUT /__config`, the plugin-wide settings form.
    #[serde(default)]
    pub config: bool,
    /// Serves `GET/PUT /__game?entry=<id>`, a tab on each library entry's page.
    #[serde(default)]
    pub game: bool,
    /// Serves `POST /__install`: installs, pauses, cancels and removes its titles' files.
    #[serde(default)]
    pub install: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct PluginRegistration {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Absent `ui` is a live listing with no nav entry — not an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<PluginUi>,
    /// Plugin kind, not a UI field. Console hides `library` from the nav (those plugins already have
    /// Game sources); omit the field to keep a nav page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Stages this plugin holds (`game.launching`). The host POSTs the event to `/__hold` on
    /// `ui.port` and waits for a 2xx. Needs `ui`.
    #[serde(default)]
    pub holds: Vec<String>,
    /// How long a hold may take, 1–120 000 ms. Absent means 30 000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_timeout_ms: Option<u32>,
}

/// Secret-free UI view for the listing. The secret never goes here.
#[derive(Serialize, ToSchema)]
pub(crate) struct PluginUiPublic {
    pub port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// See [`PluginUi::page`].
    pub page: bool,
    /// See [`PluginUi::config`].
    pub config: bool,
    /// See [`PluginUi::game`].
    pub game: bool,
    /// See [`PluginUi::install`].
    pub install: bool,
}

/// Listing row. Never carries the secret — the browser reaches the UI only through the console proxy.
#[derive(Serialize, ToSchema)]
pub(crate) struct PluginSummary {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui: Option<PluginUiPublic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

/// The only shape that returns a secret. The console BFF denylists this lookup from the browser.
#[derive(Serialize, ToSchema)]
pub(crate) struct UiCredential {
    pub port: u16,
    pub secret: String,
}

/// Internal, validated. No wire derives — must not leak the secret.
#[derive(Clone, PartialEq)]
struct StoredUi {
    port: u16,
    secret: String,
    icon: Option<String>,
    page: bool,
    config: bool,
    game: bool,
    install: bool,
}

/// `expires_at` is monotonic [`Instant`] — a wall-clock jump must not expire a live lease.
struct Stored {
    title: String,
    version: Option<String>,
    ui: Option<StoredUi>,
    category: Option<String>,
    holds: Vec<String>,
    hold_timeout: Duration,
    expires_at: Instant,
}

impl Stored {
    /// Operator-visible fields only. A pure lease renewal matches and emits no event.
    fn public_eq(&self, v: &Valid) -> bool {
        self.title == v.title
            && self.version == v.version
            && self.ui == v.ui
            && self.category == v.category
    }
}

pub(crate) struct PluginRegistry {
    inner: RwLock<HashMap<String, Stored>>,
}

pub(crate) struct Valid {
    title: String,
    version: Option<String>,
    ui: Option<StoredUi>,
    category: Option<String>,
    holds: Vec<String>,
    hold_timeout: Duration,
}

impl PluginRegistry {
    pub(crate) fn new() -> Self {
        Self {
            inner: RwLock::new(HashMap::new()),
        }
    }

    /// `true` iff an operator-visible field changed (the caller emits `plugins.changed`). A pure
    /// renewal is `false`. A registration with no `ui` over a live page only extends its lease:
    /// the runner renews every plugin it runs, page or not.
    pub(crate) fn upsert(&self, id: &str, v: Valid) -> bool {
        let expires_at = Instant::now() + LEASE_TTL;
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if v.ui.is_none() {
            let page = map.get_mut(id).filter(|s| s.is_live() && s.ui.is_some());
            if let Some(page) = page {
                page.expires_at = expires_at;
                return false;
            }
        }
        let changed = match map.get(id) {
            // An expired prior entry counts as a change — it had stopped listing.
            Some(prev) => !prev.is_live() || !prev.public_eq(&v),
            None => true,
        };
        map.insert(
            id.to_string(),
            Stored {
                title: v.title,
                version: v.version,
                ui: v.ui,
                category: v.category,
                holds: v.holds,
                hold_timeout: v.hold_timeout,
                expires_at,
            },
        );
        changed
    }

    /// Also returns ids pruned this call (caller emits `plugins.changed`). Write lock so a stale
    /// entry is reaped exactly once.
    pub(crate) fn snapshot(&self) -> (Vec<PluginSummary>, Vec<String>) {
        let now = Instant::now();
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let mut expired: Vec<String> = map
            .iter()
            .filter(|(_, s)| now >= s.expires_at)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &expired {
            map.remove(id);
        }
        expired.sort();
        let mut live: Vec<PluginSummary> = map
            .iter()
            .map(|(id, s)| PluginSummary {
                id: id.clone(),
                title: s.title.clone(),
                version: s.version.clone(),
                ui: s.ui.as_ref().map(|u| PluginUiPublic {
                    port: u.port,
                    icon: u.icon.clone(),
                    page: u.page,
                    config: u.config,
                    game: u.game,
                    install: u.install,
                }),
                category: s.category.clone(),
            })
            .collect();
        live.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.id.cmp(&b.id)));
        (live, expired)
    }

    /// Does not prune — a stale entry is reaped by the next [`snapshot`](Self::snapshot).
    pub(crate) fn credential(&self, id: &str) -> Option<UiCredential> {
        self.credential_if(id, |_| true)
    }

    fn credential_if(&self, id: &str, serves: impl Fn(&StoredUi) -> bool) -> Option<UiCredential> {
        let map = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let s = map.get(id)?;
        if !s.is_live() {
            return None;
        }
        let ui = s.ui.as_ref().filter(|u| serves(u))?;
        Some(UiCredential {
            port: ui.port,
            secret: ui.secret.clone(),
        })
    }

    /// Live plugins holding `stage`, with the credentials to call them. Read-only.
    fn holders(&self, stage: &str) -> Vec<Holder> {
        let map = self.inner.read().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter(|(_, s)| s.is_live() && s.holds.iter().any(|h| h == stage))
            .filter_map(|(id, s)| {
                let ui = s.ui.as_ref()?;
                Some(Holder {
                    id: id.clone(),
                    port: ui.port,
                    secret: ui.secret.clone(),
                    timeout: s.hold_timeout,
                })
            })
            .collect()
    }

    /// The title live plugin `id` registered. Read-only; does not prune or emit.
    pub(crate) fn title(&self, id: &str) -> Option<String> {
        let map = self.inner.read().unwrap_or_else(|e| e.into_inner());
        map.get(id).filter(|s| s.is_live()).map(|s| s.title.clone())
    }

    /// Whether `id` holds a live lease registered or renewed at or after `t`. Read-only.
    pub(crate) fn registered_since(&self, id: &str, t: Instant) -> bool {
        let map = self.inner.read().unwrap_or_else(|e| e.into_inner());
        // Each registration and renewal sets `expires_at` to its own instant plus the lease.
        map.get(id)
            .is_some_and(|s| s.is_live() && s.expires_at >= t + LEASE_TTL)
    }

    /// Read-only; does not prune or emit.
    fn live_ids(&self) -> Vec<String> {
        let map = self.inner.read().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter(|(_, s)| s.is_live())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// `true` only if a live entry existed. Expired or unknown is silent.
    pub(crate) fn remove(&self, id: &str) -> bool {
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        map.remove(id).is_some_and(|s| s.is_live())
    }
}

impl Stored {
    fn is_live(&self) -> bool {
        Instant::now() < self.expires_at
    }
}

/// Process-wide singleton, same shape as [`crate::events::bus`].
pub(crate) fn registry() -> &'static PluginRegistry {
    static REG: OnceLock<PluginRegistry> = OnceLock::new();
    REG.get_or_init(PluginRegistry::new)
}

/// Ids for the store's running column. Read-only: [`PluginRegistry::snapshot`] prunes, and its
/// caller emits `plugins.changed`, which would fire on every store poll.
pub(crate) fn live_plugin_ids() -> Vec<String> {
    registry().live_ids()
}

/// A plugin that holds a stage, as [`crate::holds`] calls it. Carries the secret: never serialize.
pub(crate) struct Holder {
    pub id: String,
    pub port: u16,
    pub secret: String,
    pub timeout: Duration,
}

/// Live plugins registered to hold `stage`.
pub(crate) fn holders(stage: &str) -> Vec<Holder> {
    registry().holders(stage)
}

/// In-process `{port, secret}` of live plugin `id`. Same lookup as
/// `GET /plugins/{id}/ui-credential`, without a management-API round trip to a port this process
/// already holds.
pub(crate) fn ui_credential(id: &str) -> Option<UiCredential> {
    registry().credential(id)
}

/// `{port, secret}` of live plugin `id` when it serves `/__install`.
pub(crate) fn installer(id: &str) -> Option<UiCredential> {
    registry().credential_if(id, |u| u.install)
}

/// A hold's deadline from a registration: default when absent, `None` when out of range.
pub fn deadline(ms: Option<u32>) -> Option<Duration> {
    match ms.unwrap_or(HOLD_DEFAULT_MS) {
        0 => None,
        ms if ms > HOLD_MAX_MS => None,
        ms => Some(Duration::from_millis(u64::from(ms))),
    }
}

/// A title must not smuggle escapes, newlines or bidi marks into a log line or the nav.
pub(crate) fn sanitize(s: &str) -> String {
    s.chars()
        .filter(|&c| !c.is_control() && !crate::native_pairing::is_spoofy_char(c))
        .collect::<String>()
        .trim()
        .to_string()
}

/// `over_pipe`: the registration came in on the plugin's own pipe, which is what lets it serve
/// its page through the host (`ui.port` 0) instead of on a port.
pub(crate) fn validate(reg: PluginRegistration, over_pipe: bool) -> Result<Valid, String> {
    let title = sanitize(&reg.title);
    if title.is_empty() {
        return Err("title must not be empty".into());
    }
    if title.chars().count() > 64 {
        return Err("title must be at most 64 characters".into());
    }
    let version = match reg.version {
        Some(v) => {
            let v = sanitize(&v);
            if v.chars().count() > 32 {
                return Err("version must be at most 32 characters".into());
            }
            (!v.is_empty()).then_some(v)
        }
        None => None,
    };
    let ui = match reg.ui {
        Some(u) => Some(validate_ui(u, over_pipe)?),
        None => None,
    };
    // Closed charset, open vocabulary: an unknown category is stored and matches no console rule,
    // so a newer plugin still registers against an older host.
    let category = match reg.category {
        Some(c) => {
            if !crate::slug::category(&c) {
                return Err(
                    "category must be 1–32 chars of [a-z0-9-], starting with a letter".into(),
                );
            }
            Some(c)
        }
        None => None,
    };
    if let Some(bad) = reg.holds.iter().find(|h| !STAGES.contains(&h.as_str())) {
        return Err(format!(
            "holds: unknown stage `{}` — known: {}",
            sanitize(bad),
            STAGES.join(", ")
        ));
    }
    if !reg.holds.is_empty() && ui.is_none() {
        return Err("holds needs ui.port and ui.secret — the host calls /__hold there".into());
    }
    let Some(hold_timeout) = deadline(reg.hold_timeout_ms) else {
        return Err(format!("hold_timeout_ms must be 1–{}", HOLD_MAX_MS));
    };
    let mut holds = reg.holds;
    holds.sort();
    holds.dedup();
    Ok(Valid {
        title,
        version,
        ui,
        category,
        holds,
        hold_timeout,
    })
}

fn validate_ui(u: PluginUi, over_pipe: bool) -> Result<StoredUi, String> {
    // Port 0: the page comes through the host's channel (`plugin_channel`), which only a
    // plugin on its own pipe can attach — anyone else naming it would register a dead UI.
    if u.port == 0 && !over_pipe {
        return Err("ui.port 0 names the pipe channel, which needs the plugin's own pipe".into());
    }
    if u.port != 0 && u.port < 1024 {
        return Err("ui.port must be a non-privileged port (>= 1024)".into());
    }
    let n = u.secret.len();
    if !(16..=128).contains(&n) {
        return Err("ui.secret must be 16–128 characters".into());
    }
    if !u
        .secret
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("ui.secret must be [A-Za-z0-9_-]".into());
    }
    let icon = match u.icon {
        Some(icon) => {
            if !crate::slug::lucide_icon(&icon) {
                return Err("ui.icon must be a lucide name ([a-z0-9-], 1–48 chars)".into());
            }
            Some(icon)
        }
        None => None,
    };
    Ok(StoredUi {
        port: u.port,
        secret: u.secret,
        icon,
        page: u.page,
        config: u.config,
        game: u.game,
        install: u.install,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(title: &str, port: u16, secret: &str) -> PluginRegistration {
        PluginRegistration {
            title: title.into(),
            version: None,
            ui: Some(PluginUi {
                port,
                secret: secret.into(),
                icon: Some("gamepad-2".into()),
                page: true,
                config: false,
                game: false,
                install: false,
            }),
            category: None,
            holds: Vec::new(),
            hold_timeout_ms: None,
        }
    }

    const SECRET: &str = "abcdefghijklmnop0123";

    /// A registration over the port, as every test but the channel one sends.
    fn validate(reg: PluginRegistration) -> Result<Valid, String> {
        super::validate(reg, false)
    }

    #[test]
    fn registration_validation() {
        // Port 0 is the host's channel: only a registration from the plugin's own pipe may say so.
        assert!(super::validate(reg("x", 0, SECRET), false).is_err());
        assert!(super::validate(reg("x", 0, SECRET), true).is_ok());
        assert!(validate(reg("ROM Manager", 49321, SECRET)).is_ok());
        let v = validate(PluginRegistration {
            title: "Ro\u{7}\u{202E}m\n".into(),
            version: None,
            ui: None,
            category: None,
            holds: Vec::new(),
            hold_timeout_ms: None,
        })
        .unwrap();
        assert_eq!(v.title, "Rom");
        let lib = |c: &str| PluginRegistration {
            title: "X".into(),
            version: None,
            ui: None,
            category: Some(c.into()),
            holds: Vec::new(),
            hold_timeout_ms: None,
        };
        assert_eq!(
            validate(lib("library")).unwrap().category.as_deref(),
            Some("library")
        );
        assert!(validate(lib("some-future-kind")).is_ok());
        assert!(validate(lib("")).is_err());
        assert!(validate(lib("Library")).is_err());
        assert!(validate(lib("9lives")).is_err());
        assert!(validate(lib("lib_rary")).is_err());
        assert!(validate(lib(&"a".repeat(33))).is_err());
        assert!(validate(reg("x", 80, SECRET)).is_err());
        assert!(validate(reg("x", 49321, "tooshort")).is_err());
        assert!(validate(reg("x", 49321, "bad secret with spaces!!")).is_err());
        assert!(validate(reg("   ", 49321, SECRET)).is_err());
    }

    #[test]
    fn ui_flags_default_to_a_page_only() {
        let old: PluginUi =
            serde_json::from_value(serde_json::json!({"port": 49321, "secret": SECRET})).unwrap();
        assert!(old.page && !old.config && !old.game);
        let tab: PluginUi = serde_json::from_value(
            serde_json::json!({"port": 49321, "secret": SECRET, "page": false, "game": true}),
        )
        .unwrap();
        assert!(!tab.page && !tab.config && tab.game);
        let r = PluginRegistry::new();
        r.upsert("p", validate(reg("T", 49321, SECRET)).unwrap());
        let mut flagged = reg("T", 49321, SECRET);
        flagged.ui.as_mut().unwrap().game = true;
        assert!(
            r.upsert("p", validate(flagged).unwrap()),
            "a flag change is visible"
        );
        let ui = r.snapshot().0.remove(0).ui.unwrap();
        assert!(ui.page && ui.game && !ui.config);
    }

    #[test]
    fn a_hold_needs_a_known_stage_a_ui_and_a_sane_deadline() {
        let held = |holds: &[&str], ms: Option<u32>| PluginRegistration {
            holds: holds.iter().map(|h| h.to_string()).collect(),
            hold_timeout_ms: ms,
            ..reg("Slots", 49321, SECRET)
        };
        let v = validate(held(&["game.launching", "game.launching"], Some(5_000))).unwrap();
        assert_eq!(v.holds, vec!["game.launching".to_string()]);
        assert_eq!(v.hold_timeout, Duration::from_secs(5));
        assert!(validate(held(&["game.exited"], None)).is_err());
        assert!(validate(held(&["game.launching"], Some(0))).is_err());
        assert!(validate(held(&["game.launching"], Some(120_001))).is_err());
        let headless = PluginRegistration {
            ui: None,
            ..held(&["game.launching"], None)
        };
        assert!(validate(headless).is_err());

        let r = PluginRegistry::new();
        r.upsert("slots", validate(held(&["game.launching"], None)).unwrap());
        r.upsert("other", validate(reg("Other", 49322, SECRET)).unwrap());
        let h = r.holders("game.launching");
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].id.as_str(), h[0].port), ("slots", 49321));
        assert_eq!(h[0].timeout, Duration::from_secs(30));
        assert!(r.holders("game.exited").is_empty());
    }

    #[test]
    fn a_deadline_defaults_and_refuses_the_out_of_range() {
        assert_eq!(deadline(None), Some(Duration::from_secs(30)));
        assert_eq!(deadline(Some(0)), None);
        assert_eq!(deadline(Some(HOLD_MAX_MS + 1)), None);
        assert_eq!(deadline(Some(500)), Some(Duration::from_millis(500)));
    }

    #[test]
    fn upsert_reports_change_but_not_renewal() {
        let r = PluginRegistry::new();
        assert!(r.upsert("p", validate(reg("Title", 49321, SECRET)).unwrap()));
        assert!(!r.upsert("p", validate(reg("Title", 49321, SECRET)).unwrap()));
        assert!(r.upsert(
            "p",
            validate(reg("Title", 49321, "ZZZZZZZZZZZZZZZZ")).unwrap()
        ));
        assert!(r.upsert(
            "p",
            validate(reg("New Title", 49321, "ZZZZZZZZZZZZZZZZ")).unwrap()
        ));
    }

    #[test]
    fn a_bare_renewal_keeps_a_live_page() {
        let r = PluginRegistry::new();
        let bare = || {
            validate(PluginRegistration {
                title: "p".into(),
                version: None,
                ui: None,
                category: None,
                holds: Vec::new(),
                hold_timeout_ms: None,
            })
            .unwrap()
        };
        assert!(r.upsert("p", bare()), "a plugin with no page is listed");
        assert!(!r.upsert("p", bare()));
        assert!(r.upsert("p", validate(reg("Page", 49321, SECRET)).unwrap()));

        let stale = Instant::now() + Duration::from_secs(1);
        r.inner.write().unwrap().get_mut("p").unwrap().expires_at = stale;
        assert!(!r.upsert("p", bare()), "the page did not change");
        assert_eq!(r.credential("p").unwrap().port, 49321);
        assert!(r.inner.read().unwrap()["p"].expires_at > stale);
    }

    #[test]
    fn snapshot_lists_secret_free_sorted() {
        let r = PluginRegistry::new();
        r.upsert("zeta", validate(reg("Zeta", 50000, SECRET)).unwrap());
        r.upsert("alpha", validate(reg("Alpha", 50001, SECRET)).unwrap());
        let (plugins, expired) = r.snapshot();
        assert!(expired.is_empty());
        assert_eq!(
            plugins.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "zeta"]
        );
        assert_eq!(r.credential("alpha").unwrap().secret, SECRET);
        assert_eq!(r.credential("alpha").unwrap().port, 50001);
    }

    #[test]
    fn credential_absent_for_ui_less_and_unknown() {
        let r = PluginRegistry::new();
        r.upsert(
            "headless",
            validate(PluginRegistration {
                title: "Headless".into(),
                version: None,
                ui: None,
                category: None,
                holds: Vec::new(),
                hold_timeout_ms: None,
            })
            .unwrap(),
        );
        assert!(r.credential("headless").is_none());
        assert!(r.credential("nope").is_none());
    }

    #[test]
    fn expired_entries_drop_from_listing_and_credential() {
        let r = PluginRegistry::new();
        r.upsert("p", validate(reg("P", 49321, SECRET)).unwrap());
        {
            let mut map = r.inner.write().unwrap();
            map.get_mut("p").unwrap().expires_at =
                Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
        }
        assert!(r.credential("p").is_none());
        let (plugins, expired) = r.snapshot();
        assert!(plugins.is_empty());
        assert_eq!(expired, vec!["p".to_string()]);
        // Second snapshot must not re-announce.
        assert!(r.snapshot().1.is_empty());
    }

    #[test]
    fn registered_since_counts_a_registration_or_renewal_from_then_on() {
        let r = PluginRegistry::new();
        r.upsert("p", validate(reg("P", 49321, SECRET)).unwrap());
        std::thread::sleep(Duration::from_millis(2));
        let t = Instant::now();
        assert!(!r.registered_since("p", t), "registered before");
        assert!(!r.registered_since("q", t), "never registered");
        r.upsert("p", validate(reg("P", 49321, SECRET)).unwrap());
        assert!(r.registered_since("p", t), "renewed after");
        r.inner.write().unwrap().get_mut("p").unwrap().expires_at = t;
        assert!(!r.registered_since("p", t), "expired");
    }

    #[test]
    fn remove_reports_live_only() {
        let r = PluginRegistry::new();
        r.upsert("p", validate(reg("P", 49321, SECRET)).unwrap());
        assert!(r.remove("p"));
        assert!(!r.remove("p"));
    }
}
