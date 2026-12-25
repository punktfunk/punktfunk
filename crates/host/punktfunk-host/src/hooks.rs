//! Fire-and-forget operator commands and webhooks for host lifecycle events.
//!
//! `hooks.json` is operator-privileged (`/api/v1/hooks`). Commands get event JSON and
//! `PF_EVENT_*` env; Windows SYSTEM hosts run them as their WTS session user, and `elevated`
//! ones on that user's administrator token once an administrator opted in ([`elevated_refusal`]).
//! A seat on a person's own account runs only what that person wrote on their own lane
//! ([`HooksStore::set`]), and the console sets none there ([`own_account_refusal`]).
//! Webhooks use verified TLS, do not follow redirects or attach host credentials,
//! and may carry an HMAC signature.
//!
//! Debounce, timeout, process-group kill, and [`MAX_CONCURRENT_HOOKS`] bound work.
//! Absolute script paths must pass ownership/writability checks. Logs use sanitized
//! labels — command lines and webhook URLs may contain credentials.

use crate::mgmt::shared::Code;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use utoipa::ToSchema;

/// In-flight exec + webhook cap. Excess firings drop — hooks are observers, not a queue.
const MAX_CONCURRENT_HOOKS: usize = 8;

const DEFAULT_TIMEOUT_S: u32 = 30;
const MAX_TIMEOUT_S: u32 = 600;

const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(10);

fn default_timeout_s() -> u32 {
    DEFAULT_TIMEOUT_S
}

/// The kinds a hook may hold: the launch, which plugins hold too
/// ([`crate::plugin_host::registry::STAGES`]), and the sleep ([`crate::sleep_watch`]).
const HOLD_KINDS: &[&str] = &["game.launching", "host.sleeping"];

/// Operator hook config: `hooks.json` and the `/api/v1/hooks` body.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
pub struct HooksConfig {
    #[serde(default)]
    pub hooks: Vec<HookEntry>,
}

/// One hook: `run` and/or `webhook` when `on` (+ `filter`) matches.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct HookEntry {
    /// Exact kind (`stream.started`) or `domain.*` prefix; same vocabulary as SSE `?kinds=`.
    pub on: String,
    /// Switched off: the hook stays in the list and never runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// Exact-match constraints; every present field must match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<HookFilter>,
    /// Detached shell command: event JSON on stdin, `PF_EVENT_*` env.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook: Option<String>,
    /// Exec timeout in seconds (1–600, default 30); the process group is killed on expiry.
    #[serde(default = "default_timeout_s")]
    pub timeout_s: u32,
    /// Minimum interval between firings, in milliseconds. 0 = fire every time. A `hold` ignores it.
    #[serde(default)]
    pub debounce_ms: u64,
    /// What `on` names waits for this hook, up to `timeout_s`: the launch for `game.launching`,
    /// the machine's sleep for `host.sleeping`. No other kind takes it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold: bool,
    /// Windows: `run` gets the signed-in administrator's full token, with no UAC prompt. Runs
    /// only after an administrator ran `punktfunk-host hooks elevated on`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub elevated: bool,
    /// HMAC secret file (`X-Punktfunk-Signature: sha256=<hex>`). Warns if world-readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub hmac_secret_file: Option<PathBuf>,
}

/// Exact-match filters on event identity fields. Absent fields do not constrain;
/// a field set on a kind that does not carry it (e.g. `client` on `host.started`) never matches.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
pub struct HookFilter {
    /// Client/device name (`session.*`: the Dashboard's short client label).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// Certificate fingerprint (hex, case-insensitive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plane: Option<crate::events::Plane>,
    /// Launched app id/title (`stream.*` events).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// The dialled settings preset, by id or name (`client.*`, `session.*`, `stream.*`, `game.*`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// The profile played as, by id (`client.*`, `session.*`, `stream.*`, `game.*`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

impl HookFilter {
    fn matches(&self, kind: &crate::events::EventKind) -> bool {
        if let Some(want) = &self.client {
            if kind.client_name() != Some(want.as_str()) {
                return false;
            }
        }
        if let Some(want) = &self.fingerprint {
            match kind.fingerprint() {
                Some(fp) if fp.eq_ignore_ascii_case(want) => {}
                _ => return false,
            }
        }
        if let Some(want) = self.plane {
            if kind.plane() != Some(want) {
                return false;
            }
        }
        if let Some(want) = &self.app {
            if kind.app() != Some(want.as_str()) {
                return false;
            }
        }
        if let Some(want) = &self.preset {
            match kind.preset() {
                Some(p) if p.id == *want || p.name.eq_ignore_ascii_case(want) => {}
                _ => return false,
            }
        }
        if let Some(want) = &self.profile {
            if kind.profile().is_none_or(|p| p.id != *want) {
                return false;
            }
        }
        true
    }
}

impl HooksConfig {
    /// Structural errors fail the PUT; unknown kinds are accepted (additive catalog).
    pub fn validate(&self) -> Result<(), String> {
        for (i, h) in self.hooks.iter().enumerate() {
            let at = |msg: &str| format!("hooks[{i}]: {msg}");
            if h.on.trim().is_empty() {
                return Err(at("`on` must be an event kind or `domain.*` pattern"));
            }
            if h.run.as_deref().is_none_or(|r| r.trim().is_empty())
                && h.webhook.as_deref().is_none_or(|w| w.trim().is_empty())
            {
                return Err(at("needs `run` and/or `webhook`"));
            }
            if let Some(url) = h.webhook.as_deref().filter(|w| !w.trim().is_empty()) {
                if !url.starts_with("https://") && !url.starts_with("http://") {
                    return Err(at("`webhook` must be an http(s):// URL"));
                }
                if webhook_host_is_internal(url) {
                    return Err(at(
                        "`webhook` must not target a loopback/link-local/metadata host",
                    ));
                }
                // Warn, don't reject: an internal-only http:// receiver may be intentional.
                if h.hmac_secret_file.is_some() && url.starts_with("http://") {
                    tracing::warn!(
                        url = %webhook_origin(url),
                        "webhook has an hmac_secret_file but is http:// — the signed body is sent in cleartext; prefer https://"
                    );
                }
            }
            if let Some(p) = h.hmac_secret_file.as_deref() {
                if let Some(why) = secret_file_complaint(p) {
                    tracing::warn!(path = %p.display(),
                        "webhook hmac_secret_file is {why} — it should be operator-owned and chmod 600");
                }
            }
            if h.timeout_s == 0 || h.timeout_s > MAX_TIMEOUT_S {
                return Err(at(&format!("`timeout_s` must be 1–{MAX_TIMEOUT_S}")));
            }
            if h.hold && !HOLD_KINDS.contains(&h.on.as_str()) {
                return Err(at(&format!(
                    "`hold` needs `on` set to one of: {}",
                    HOLD_KINDS.join(", ")
                )));
            }
            if h.elevated && h.run.as_deref().is_none_or(|r| r.trim().is_empty()) {
                return Err(at("`elevated` needs `run`"));
            }
        }
        Ok(())
    }
}

/// `<config_dir>/elevated-commands`: present = `elevated` commands may run.
fn elevated_marker() -> PathBuf {
    pf_paths::config_dir().join("elevated-commands")
}

/// An administrator turned elevated commands on. Only administrators can write the config dir,
/// and a marker a non-admin planted before install is renamed aside, as `hooks.json` is.
pub(crate) fn elevated_on() -> bool {
    let path = elevated_marker();
    !crate::planted::quarantine_planted_secret(&path) && path.is_file()
}

/// Why an `elevated` command won't run on this host, as the host message `apierr_<code>` that
/// words it. `None` when it may. The console can't turn it on: its password must not become
/// administrator rights.
pub(crate) fn elevated_refusal() -> Option<Code> {
    if !cfg!(windows) {
        return Some(Code("hooks_elevated_windows_only"));
    }
    (!elevated_on()).then_some(Code("hooks_elevated_off"))
}

/// Why this host takes no hooks from a lane other than its person's, as the host message
/// `apierr_<code>` that words it. `None` where it does. A seat on a person's own account takes them from that person alone: the
/// console's password must not run commands as them.
pub(crate) fn own_account_refusal() -> Option<Code> {
    pf_paths::seat::own_account().then_some(Code("hooks_own_account"))
}

/// `punktfunk-host hooks elevated on|off`. The config dir admits administrators alone, so a
/// refused write is the elevation check.
#[cfg(windows)]
pub(crate) fn set_elevated(on: bool) -> Result<()> {
    use anyhow::Context;
    let path = elevated_marker();
    let done = if on {
        // Re-own to Administrators: a marker owned by the admin's own SID reads as planted.
        pf_paths::replace_secret_file(&path, b"on\n")
            .map(|()| pf_paths::restrict_existing_secret_file(&path))
    } else {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            done => done,
        }
    };
    match done {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            anyhow::bail!("change elevated commands: run this from an administrator PowerShell")
        }
        done => done.with_context(|| format!("write {}", path.display())),
    }
}

/// Hygiene warning for [`HookEntry::hmac_secret_file`]. `None` if the file is fine or
/// absent — unreadability is [`post_webhook`]'s fail-closed case. Warn, do not refuse:
/// refusing here would silently drop a signing the operator asked for.
#[cfg(unix)]
fn secret_file_complaint(path: &std::path::Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    let euid = crate::geteuid();
    if meta.uid() != euid && meta.uid() != 0 {
        return Some(format!(
            "owned by uid {} (host runs as uid {euid})",
            meta.uid()
        ));
    }
    (meta.mode() & 0o077 != 0)
        .then(|| format!("group/world-accessible (mode {:o})", meta.mode() & 0o7777))
}

/// Windows: the SYSTEM/Admins-DACL'd config dir is the boundary (same as [`exec_path_check`]).
#[cfg(not(unix))]
fn secret_file_complaint(_path: &std::path::Path) -> Option<String> {
    None
}

// ------------------------------------------------------------------------- store

/// Persisted `hooks.json` (same recipe as [`crate::vdisplay::policy::DisplayPolicyStore`]):
/// private dir, temp-write + atomic rename; memory updates only after the write succeeds.
/// [`get`] re-stats mtime+length so a hand edit applies without a restart.
pub struct HooksStore {
    path: PathBuf,
    cur: Mutex<StoreState>,
}

struct StoreState {
    cfg: Option<Stored>,
    /// mtime + length of the revision `cfg` was parsed from. `None` = the file did not exist.
    file_id: Option<(std::time::SystemTime, u64)>,
}

/// `hooks.json` as stored: the hooks, and whether this seat host's person wrote them.
#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    cfg: HooksConfig,
    /// Set by [`HooksStore::set`] from the lane, never from a body. On a person's own account
    /// a document without it runs nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    person: bool,
}

impl HooksStore {
    /// Missing or corrupt file ⇒ no hooks (warn on corrupt); never fail host startup.
    pub fn load_from(path: PathBuf) -> Self {
        let (cfg, file_id) = Self::read_disk(&path);
        HooksStore {
            path,
            cur: Mutex::new(StoreState { cfg, file_id }),
        }
    }

    /// On-disk identity. `None` if missing or unstatable — both mean no usable file.
    fn file_identity(path: &PathBuf) -> Option<(std::time::SystemTime, u64)> {
        let meta = std::fs::metadata(path).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    /// Same lenient contract as [`Self::load_from`]: missing, invalid, or planted by a
    /// non-admin before the first elevated run ⇒ no hooks. Hooks run commands.
    fn read_disk(path: &PathBuf) -> (Option<Stored>, Option<(std::time::SystemTime, u64)>) {
        let file_id = Self::file_identity(path);
        if crate::planted::quarantine_planted_secret(path) {
            return (None, file_id);
        }
        let cfg = match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<Stored>(&bytes) {
                Ok(c) => {
                    if let Err(e) = c.cfg.validate() {
                        tracing::warn!(path = %path.display(),
                            "hooks.json invalid — hooks disabled until fixed: {e}");
                        None
                    } else {
                        Some(c)
                    }
                }
                Err(e) => {
                    tracing::warn!(path = %path.display(),
                        "hooks.json unreadable — hooks disabled until fixed: {e}");
                    None
                }
            },
            Err(_) => None,
        };
        (cfg, file_id)
    }

    /// Empty when unconfigured. Reloads `hooks.json` if identity moved — hand edits apply
    /// on the next event (`docs-site/content/docs/(guide)/(host)/automation.md`).
    pub fn get(&self) -> HooksConfig {
        self.get_marked().0
    }

    /// [`Self::get`], and whether this seat host's person wrote it ([`Self::set`]).
    pub fn get_marked(&self) -> (HooksConfig, bool) {
        let mut st = self.cur.lock().unwrap();
        let now_id = Self::file_identity(&self.path);
        if now_id != st.file_id {
            let (cfg, file_id) = Self::read_disk(&self.path);
            tracing::info!(path = %self.path.display(), hooks = cfg.as_ref().map_or(0, |c| c.cfg.hooks.len()),
                "hooks.json changed on disk — reloaded");
            st.cfg = cfg;
            st.file_id = file_id;
        }
        st.cfg
            .as_ref()
            .map_or_else(Default::default, |s| (s.cfg.clone(), s.person))
    }

    /// Persist then adopt (caller validates first). Memory updates only if the write succeeds.
    /// `person`: written on this seat host's person lane, the one mark that runs it on a
    /// person's own account.
    pub fn set(&self, cfg: HooksConfig, person: bool) -> Result<()> {
        let stored = Stored { cfg, person };
        pf_paths::replace_secret_file(&self.path, &serde_json::to_vec_pretty(&stored)?)?;
        let mut st = self.cur.lock().unwrap();
        st.file_id = Self::file_identity(&self.path);
        st.cfg = Some(stored);
        Ok(())
    }
}

/// Process-wide store (`<config_dir>/hooks.json`); reloads on disk change ([`HooksStore::get`]).
pub fn store() -> &'static HooksStore {
    static STORE: OnceLock<HooksStore> = OnceLock::new();
    STORE.get_or_init(|| HooksStore::load_from(pf_paths::config_dir().join("hooks.json")))
}

// ------------------------------------------------------------------------- runner

/// Host-lifetime task: live event tail → matching hooks. Spawned by `serve()` before
/// `host.started`. Lag skips missed events — fire-and-forget, never an unbounded queue.
pub async fn runner() {
    let mut rx = crate::events::bus().subscribe_live();
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_HOOKS));
    let mut debounce: HashMap<u64, Instant> = HashMap::new();
    loop {
        match rx.recv().await {
            Ok(ev) => dispatch(&ev, &sem, &mut debounce),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!(
                    missed = n,
                    "hook runner lagged — skipped events fire no hooks"
                );
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// Debounce key: hash of the serialized entry, so an unchanged hook keeps its window across a PUT.
fn entry_key(h: &HookEntry) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(h)
        .unwrap_or_default()
        .hash(&mut hasher);
    hasher.finish()
}

/// The kind matched but the name did not, so this hook stayed silent — say so once per
/// wanted/seen pair. A display name is neither unique nor fixed (renaming a device changes
/// it), which is why the console writes `fingerprint`; a hand-written name filter has only
/// this line to go on. Capped: one event carries one pair, and a host sees few devices.
fn note_client_mismatch(h: &HookEntry, ev: &crate::events::EventKind, kind: &str) {
    let Some(want) = h.filter.as_ref().and_then(|f| f.client.as_deref()) else {
        return;
    };
    let Some(got) = ev.client_name().filter(|got| *got != want) else {
        return;
    };
    static SEEN: OnceLock<Mutex<std::collections::HashSet<(String, String)>>> = OnceLock::new();
    let mut seen = SEEN.get_or_init(Default::default).lock().unwrap();
    if seen.len() < 64 && seen.insert((want.to_string(), got.to_string())) {
        tracing::info!(
            on = %h.on, kind, want, got,
            "hook filtered on a client name the event does not carry — filter on the device's \
             fingerprint instead"
        );
    }
}

/// The hooks this host runs: every stored one that is switched on, but on a person's own account
/// only a document that person wrote on their own lane.
fn runnable() -> HooksConfig {
    let (cfg, person) = store().get_marked();
    if pf_paths::seat::own_account() && !person {
        return HooksConfig::default();
    }
    switched_on(cfg)
}

fn switched_on(mut cfg: HooksConfig) -> HooksConfig {
    cfg.hooks.retain(|h| !h.disabled);
    cfg
}

/// Fires every [`runnable`] hook `ev` matches, and the env-var mirrors. A seat's event fires
/// none: it is on this bus for the plugins, and hooks run on this host's own. A person's own
/// account fires no mirror: nobody wrote it on their lane.
fn dispatch(
    ev: &crate::events::HostEvent,
    sem: &std::sync::Arc<tokio::sync::Semaphore>,
    debounce: &mut HashMap<u64, Instant>,
) {
    if ev.seat.is_some() {
        return;
    }
    let kind = ev.kind.name();
    let cfg = runnable();
    for h in &cfg.hooks {
        // Whoever waits on the kind runs its holds ([`hold`]); firing one here would run it twice.
        if h.hold || !crate::events::kind_matches(&h.on, kind) {
            continue;
        }
        if !h
            .filter
            .as_ref()
            .unwrap_or(&HookFilter::default())
            .matches(&ev.kind)
        {
            note_client_mismatch(h, &ev.kind, kind);
            continue;
        }
        if h.debounce_ms > 0 {
            let key = entry_key(h);
            let now = Instant::now();
            if debounce
                .get(&key)
                .is_some_and(|t| now.duration_since(*t) < Duration::from_millis(h.debounce_ms))
            {
                tracing::debug!(on = %h.on, kind, "hook debounced");
                continue;
            }
            debounce.insert(key, now);
        }
        if let Some(cmd) = h.run.as_deref().filter(|c| !c.trim().is_empty()) {
            fire_exec(cmd.to_string(), ev, h.timeout_s, h.elevated, sem);
        }
        if let Some(url) = h.webhook.as_deref().filter(|u| !u.trim().is_empty()) {
            fire_webhook(url.to_string(), h.hmac_secret_file.clone(), ev, sem);
        }
    }
    // Env-var mirrors of `PUNKTFUNK_ON_CONNECT_CMD` / `PUNKTFUNK_ON_DISCONNECT_CMD`.
    let mirror = match kind {
        "client.connected" => pf_host_config::config().on_connect_cmd.clone(),
        "client.disconnected" => pf_host_config::config().on_disconnect_cmd.clone(),
        _ => None,
    };
    if let Some(cmd) = mirror.filter(|_| !pf_paths::seat::own_account()) {
        fire_exec(cmd, ev, DEFAULT_TIMEOUT_S, false, sem);
    }
}

/// The [`runnable`] hooks that hold `ev`'s stage: `hold` set, kind and filter matching.
pub(crate) fn holding(ev: &crate::events::HostEvent) -> Vec<HookEntry> {
    let kind = ev.kind.name();
    runnable()
        .hooks
        .into_iter()
        .filter(|h| h.hold && crate::events::kind_matches(&h.on, kind))
        .filter(|h| h.filter.as_ref().is_none_or(|f| f.matches(&ev.kind)))
        .collect()
}

/// Run one holding hook to completion, blocking: `run`, then `webhook`, each bounded by
/// `timeout_s`. Failures log; the caller proceeds either way.
pub(crate) fn hold(h: &HookEntry, ev: &crate::events::HostEvent) {
    let json = serde_json::to_string(ev).unwrap_or_else(|_| "{}".to_string());
    let timeout = Duration::from_secs(u64::from(h.timeout_s));
    if let Some(cmd) = h.run.as_deref().filter(|c| !c.trim().is_empty()) {
        let label = cmd_label(cmd);
        match exec_path_check(cmd) {
            Err(e) => tracing::error!(cmd = %label, reason = %e, "hook command refused"),
            Ok(()) => {
                tracing::info!(cmd = %label, kind = ev.kind.name(), "hook: holding");
                run_hook_process(cmd, &json, &flatten_env(ev), timeout, h.elevated);
            }
        }
    }
    if let Some(url) = h.webhook.as_deref().filter(|u| !u.trim().is_empty()) {
        post_webhook(url, &json, h.hmac_secret_file.as_deref(), timeout);
    }
}

// ------------------------------------------------------------------------- exec action

/// Process-lifetime `#xxxxxxxx` of the secret-bearing part of a log line. Same id on every
/// line of one firing; different ids for two hooks that share a program or host.
fn short_id(s: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut hasher);
    format!("#{:08x}", hasher.finish() as u32)
}

/// Log `cmd`: program file name + [`short_id`]. Arguments are dropped — they carry tokens
/// and `GET /api/v1/logs` serves the tracing ring verbatim. Refusals still name the path
/// via [`exec_path_check`].
fn cmd_label(cmd: &str) -> String {
    let prog = cmd
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_matches(['"', '\'']);
    let file = prog.rsplit(['/', '\\']).next().unwrap_or(prog);
    format!("{file} {}", short_id(cmd))
}

fn fire_exec(
    cmd: String,
    ev: &crate::events::HostEvent,
    timeout_s: u32,
    elevated: bool,
    sem: &std::sync::Arc<tokio::sync::Semaphore>,
) {
    let label = cmd_label(&cmd);
    let Ok(permit) = sem.clone().try_acquire_owned() else {
        tracing::warn!(cmd = %label, "hook dropped — too many hook executions in flight");
        return;
    };
    if let Err(e) = exec_path_check(&cmd) {
        tracing::error!(cmd = %label, reason = %e, "hook command refused");
        return;
    }
    let json = serde_json::to_string(ev).unwrap_or_else(|_| "{}".to_string());
    let env = flatten_env(ev);
    let kind = ev.kind.name();
    let timeout = Duration::from_secs(u64::from(timeout_s));
    tracing::info!(cmd = %label, kind, "hook: running command");
    // Off-thread: streaming planes never wait on operator code. Permit frees on thread exit,
    // or with the closure when the OS refuses the thread.
    let spawned = std::thread::Builder::new()
        .name("punktfunk-hook".into())
        .spawn(move || {
            run_hook_process(&cmd, &json, &env, timeout, elevated);
            drop(permit);
        });
    if let Err(e) = spawned {
        tracing::error!(cmd = %label, error = %e, "hook command did not launch");
    }
}

/// Event as `PF_EVENT_*` env: scalar JSON leaves, path joined with `_` and uppercased
/// (`client.name` → `PF_EVENT_CLIENT_NAME`), plus `PF_EVENT_JSON`. Control chars stripped
/// so a device name cannot smuggle newlines into a shell consumer.
fn flatten_env(ev: &crate::events::HostEvent) -> Vec<(String, String)> {
    fn walk(prefix: &str, v: &serde_json::Value, out: &mut Vec<(String, String)>) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, val) in map {
                    let key = k
                        .chars()
                        .map(|c| {
                            if c.is_ascii_alphanumeric() {
                                c.to_ascii_uppercase()
                            } else {
                                '_'
                            }
                        })
                        .collect::<String>();
                    walk(&format!("{prefix}_{key}"), val, out);
                }
            }
            serde_json::Value::Null => {}
            serde_json::Value::String(s) => {
                let clean: String = s.chars().filter(|c| !c.is_control()).collect();
                out.push((prefix.to_string(), clean));
            }
            other => out.push((prefix.to_string(), other.to_string())),
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::to_value(ev) {
        walk("PF_EVENT", &v, &mut out);
    }
    if let Ok(json) = serde_json::to_string(ev) {
        out.push(("PF_EVENT_JSON".to_string(), json));
    }
    out
}

/// Refuse a referenced script/binary that is group/world-writable or owned by neither the
/// host user nor root; walk every parent (a writable parent can swap the file). Bare names
/// are left to PATH. Every absolute-path token is checked, not just argv0 — otherwise
/// `bash /tmp/x` vets the interpreter and skips the script.
#[cfg(unix)]
fn exec_path_check(cmd: &str) -> Result<(), String> {
    let tokens = shell_tokens(cmd);
    if tokens.is_empty() {
        return Err("empty command".into());
    }
    let euid = crate::geteuid();
    for token in &tokens {
        if !token.starts_with('/') {
            continue;
        }
        let path = std::path::Path::new(token);
        if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
            continue; // not an existing file — the shell reports it
        }
        for node in path.ancestors() {
            let Ok(meta) = std::fs::metadata(node) else {
                continue;
            };
            path_node_check(node, &meta, euid)?;
        }
    }
    Ok(())
}

/// Ownership/mode rule for the script and each parent. A sticky world-writable directory
/// (`/tmp`) passes: only the entry's owner can replace it, so the swap is already blocked.
#[cfg(unix)]
fn path_node_check(
    path: &std::path::Path,
    meta: &std::fs::Metadata,
    euid: u32,
) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    if meta.uid() != euid && meta.uid() != 0 {
        return Err(format!(
            "{} is owned by uid {} (host runs as uid {euid}) — a hook script and the directories \
             holding it must be owned by the operator or root",
            path.display(),
            meta.uid()
        ));
    }
    let sticky_dir = meta.is_dir() && meta.mode() & 0o1000 != 0;
    if meta.mode() & 0o022 != 0 && !sticky_dir {
        return Err(format!(
            "{} is group/world-writable (mode {:o}) — chmod go-w it first",
            path.display(),
            meta.mode() & 0o7777
        ));
    }
    Ok(())
}

/// Tokenize like `/bin/sh` for path finding: whitespace splits; quoted or backslash-escaped
/// runs stay one token. `split_whitespace` would miss `"/opt/my hooks/run.sh"`.
#[cfg(unix)]
fn shell_tokens(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            // Inside '' a backslash is literal; inside "" and unquoted it escapes the next char.
            Some('"') if c == '\\' => cur.extend(chars.next()),
            Some(_) => cur.push(c),
            None if c == '\\' => cur.extend(chars.next()),
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// True if this process is `NT AUTHORITY\SYSTEM` (S-1-5-18) — the SCM service, or the `serve`
/// child it launches into the interactive session.
///
/// Fail closed: an unreadable token reads as SYSTEM. Every caller wants the cautious answer —
/// a skipped hook beats a SYSTEM command, and no tray beats a SYSTEM-owned one.
#[cfg(windows)]
pub(crate) fn running_as_system() -> bool {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::{
        CreateWellKnownSid, EqualSid, GetTokenInformation, TokenUser, WinLocalSystemSid, PSID,
        SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = HANDLE::default();
    // SAFETY: pseudo-handle from GetCurrentProcess; `token` is a live out-param.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return true; // fail closed
    }
    // SAFETY: the open succeeded, so `token` is a handle this frame alone owns.
    let token = unsafe { windows::core::Owned::new(token) };
    // TOKEN_USER is align-8; `[u8; 256]` is align-1 — a `&TOKEN_USER` into it is UB if
    // the slot is misaligned. Keep 256 BYTES: `[u64; 32]` would pass `len()`=32 to
    // GetTokenInformation and misclassify a 44-byte console TOKEN_USER as SYSTEM.
    #[repr(align(8))]
    struct TokenUserBuf([u8; 256]);
    let mut buf = TokenUserBuf([0u8; 256]);
    let mut len = 0u32;
    // SAFETY: `buf` is a writable local of the length passed; `len` is a live out-param.
    let got = unsafe {
        GetTokenInformation(
            *token,
            TokenUser,
            Some(buf.0.as_mut_ptr().cast()),
            std::mem::size_of_val(&buf) as u32,
            &mut len,
        )
    };
    if got.is_err() {
        return true; // fail closed
    }
    let mut system = [0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut cb = system.len() as u32;
    // SAFETY: the buffer is SECURITY_MAX_SID_SIZE, the documented maximum SID size.
    if unsafe {
        CreateWellKnownSid(
            WinLocalSystemSid,
            None,
            Some(PSID(system.as_mut_ptr().cast())),
            &mut cb,
        )
    }
    .is_err()
    {
        return true; // fail closed
    }
    // SAFETY: `buf` holds a TOKEN_USER written by GetTokenInformation (align guaranteed by
    // TokenUserBuf); its `User.Sid` points into the same buffer, and both SIDs are valid for
    // this comparison.
    unsafe {
        let tu = &*(&raw const buf).cast::<TOKEN_USER>();
        // EqualSid maps BOOL(0) and a genuine failure both to Err; tell them apart via
        // GetLastError. Clear it first — a stale value would read as failure. Treating
        // EqualSid Err as "not SYSTEM" is fail-open.
        windows::Win32::Foundation::SetLastError(windows::Win32::Foundation::WIN32_ERROR(0));
        match EqualSid(tu.User.Sid, PSID(system.as_mut_ptr().cast())) {
            Ok(()) => true,                      // equal: we are SYSTEM
            Err(e) if e.code().is_ok() => false, // BOOL(0), last-error 0: genuinely not equal
            Err(_) => true,                      // EqualSid itself failed: fail closed
        }
    }
}

#[cfg(not(unix))]
fn exec_path_check(_cmd: &str) -> Result<(), String> {
    // Windows commands use the host session's user, while hooks.json has a SYSTEM/Admins DACL.
    // The Windows path therefore has no per-script ownership walk.
    Ok(())
}

/// The longest gap between two looks at a running hook. The first look comes 1 ms after the
/// spawn and each gap doubles, so a step that exits at once costs about its own runtime.
const HOOK_POLL_MAX: Duration = Duration::from_millis(100);

/// Run one hook command to completion or timeout, blocking the reaper thread, looking at it as
/// [`HOOK_POLL_MAX`] says. Returns exit-0 success; prep gates each step's `undo` on that.
/// `elevated` never runs here.
#[cfg(unix)]
fn run_hook_process(
    cmd: &str,
    event_json: &str,
    env: &[(String, String)],
    timeout: Duration,
    elevated: bool,
) -> bool {
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    let label = cmd_label(cmd);
    if let Some(why) = elevated.then(elevated_refusal).flatten() {
        tracing::warn!(cmd = %label, reason = why.0, "elevated command skipped");
        return false;
    }
    let mut c = std::process::Command::new("/bin/sh");
    c.arg("-c")
        .arg(cmd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        // Own process group so timeout can kill the whole tree the shell spawned.
        .process_group(0);
    c.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    // A hook may open a window: it gets the live session's Wayland socket.
    pf_host_config::session::export_to(&mut c);
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            tracing::error!(cmd = %label, error = %e, "hook command did not launch");
            return false;
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(event_json.as_bytes());
        // stdin drops here; a hook that never reads it is unaffected.
    }
    let deadline = Instant::now() + timeout;
    let mut poll = Duration::from_millis(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    tracing::warn!(cmd = %label, %status, "hook command exited non-zero");
                }
                return status.success();
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    tracing::warn!(cmd = %label, timeout_s = timeout.as_secs(),
                        "hook command timed out — killing its process group");
                    // SAFETY: kill(2) with a negative pid signals the process group we
                    // created via process_group(0); no memory is touched.
                    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                    let _ = child.wait(); // reap — never leave a zombie
                    return false;
                }
                std::thread::sleep(poll);
                poll = (poll * 2).min(HOOK_POLL_MAX);
            }
            Err(e) => {
                tracing::warn!(cmd = %label, error = %e, "hook command wait failed");
                return false;
            }
        }
    }
}

/// Runs a Windows hook as the signed-in user of the host's WTS session, with the event
/// environment; `elevated` uses that user's administrator token.
///
/// That launch has no stdin, so the event JSON path is the last argument; the file sits in the
/// user's own `TEMP`, which they can read. A non-SYSTEM host falls back to its own token with
/// the JSON on stdin, except for `elevated`, and looks at that child as [`HOOK_POLL_MAX`] says.
/// Either way the call waits for the command to exit, ending it at `timeout`.
#[cfg(windows)]
fn run_hook_process(
    cmd: &str,
    event_json: &str,
    env: &[(String, String)],
    timeout: Duration,
    elevated: bool,
) -> bool {
    use std::io::Write;
    let label = cmd_label(cmd);
    if let Some(why) = elevated.then(elevated_refusal).flatten() {
        tracing::warn!(cmd = %label, reason = why.0, "elevated command skipped");
        return false;
    }
    let stamp = format!(
        "pf-hook-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let write = |dir: &std::path::Path| {
        let p = dir.join(&stamp);
        std::fs::write(&p, event_json).map(|()| p)
    };
    // In the user's TEMP when a session user exists, as that user; else in our own.
    let (written, as_user) = match crate::interactive::in_session_user_temp(write) {
        Ok(w) => (w, true),
        Err(_) => (write(&std::env::temp_dir()), false),
    };
    let json_path = written.unwrap_or_else(|e| {
        tracing::warn!(cmd = %label, error = %e, "hook: event JSON temp file not written");
        std::env::temp_dir().join(&stamp)
    });
    let remove = || {
        if as_user {
            let _ = crate::interactive::in_session_user_temp(|_| std::fs::remove_file(&json_path));
        } else {
            let _ = std::fs::remove_file(&json_path);
        }
    };
    let cmdline = format!("{cmd} \"{}\"", json_path.display());
    match crate::interactive::run_as_current_session_user(&cmdline, env, elevated, timeout) {
        Ok(code) => {
            remove();
            match code {
                Some(0) => true,
                Some(code) => {
                    tracing::warn!(cmd = %label, code, "hook command exited non-zero");
                    false
                }
                None => {
                    tracing::warn!(cmd = %label, timeout_s = timeout.as_secs(),
                        "hook command timed out — killing it");
                    false
                }
            }
        }
        // SYSTEM never runs a hook itself, and only the session user's token can be elevated.
        Err(e) if running_as_system() || elevated => {
            tracing::warn!(cmd = %label, error = %format!("{e:#}"),
                "hook command skipped: no session-user launch");
            remove();
            false
        }
        Err(e) => {
            // The caller's own token is the non-SYSTEM fallback principal.
            tracing::debug!(error = %format!("{e:#}"),
                "session-user spawn unavailable — running hook with the caller's token");
            let mut ok = false;
            let mut c = std::process::Command::new("cmd.exe");
            c.arg("/C")
                .arg(cmd)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            c.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
            match c.spawn() {
                Ok(mut child) => {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(event_json.as_bytes());
                    }
                    let deadline = Instant::now() + timeout;
                    let mut poll = Duration::from_millis(1);
                    loop {
                        match child.try_wait().ok().flatten() {
                            Some(status) => {
                                ok = status.success();
                                break;
                            }
                            None if Instant::now() >= deadline => {
                                tracing::warn!(cmd = %label, "hook command timed out — killing it");
                                let _ = child.kill();
                                let _ = child.wait();
                                break;
                            }
                            None => {
                                std::thread::sleep(poll);
                                poll = (poll * 2).min(HOOK_POLL_MAX);
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::error!(cmd = %label, error = %e, "hook command did not launch")
                }
            }
            remove();
            ok
        }
    }
}

// ------------------------------------------------------------------------- webhook action

fn fire_webhook(
    url: String,
    secret_file: Option<PathBuf>,
    ev: &crate::events::HostEvent,
    sem: &std::sync::Arc<tokio::sync::Semaphore>,
) {
    let origin = webhook_origin(&url);
    let Ok(permit) = sem.clone().try_acquire_owned() else {
        tracing::warn!(url = %origin, "webhook dropped — too many hook executions in flight");
        return;
    };
    let json = serde_json::to_string(ev).unwrap_or_else(|_| "{}".to_string());
    let kind = ev.kind.name();
    tracing::info!(url = %origin, kind, "hook: posting webhook");
    let spawned = std::thread::Builder::new()
        .name("punktfunk-webhook".into())
        .spawn(move || {
            post_webhook(&url, &json, secret_file.as_deref(), WEBHOOK_TIMEOUT);
            drop(permit);
        });
    if let Err(e) = spawned {
        tracing::error!(url = %origin, error = %e, "webhook did not send");
    }
}

/// True if the host is loopback, link-local (incl. `169.254.169.254`), unspecified, or
/// `localhost`. Does not block RFC-1918 / ULA / `.local` — LAN webhooks are valid.
/// Textual + IP-literal only; no DNS, so not an anti-rebinding defense.
fn webhook_host_is_internal(url: &str) -> bool {
    let hostport = webhook_authority(url);
    let host = if let Some(rest) = hostport.strip_prefix('[') {
        rest.split(']').next().unwrap_or("") // [::1]:443 → ::1
    } else {
        hostport
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or(hostport)
    };
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() || host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => {
            v4.is_loopback() || v4.is_link_local() || v4.is_unspecified()
        }
        Ok(std::net::IpAddr::V6(v6)) => {
            // Loopback (::1), unspecified (::), or link-local fe80::/10.
            v6.is_loopback() || v6.is_unspecified() || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
        Err(_) => false, // a resolvable hostname — not statically classifiable here
    }
}

/// `scheme://[userinfo@]host[:port]/...` → the bare `host[:port]`. Textual, no DNS.
fn webhook_authority(url: &str) -> &str {
    let after_scheme = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority)
}

/// Log `url`: `scheme://host[:port]` + [`short_id`]. Path, query, userinfo and control
/// characters dropped — the token is often a path segment, and `GET /api/v1/logs` serves the
/// ring verbatim. Artwork fetches log through this too.
pub(crate) fn webhook_origin(url: &str) -> String {
    let scheme = url
        .split_once("://")
        .map(|(s, _)| format!("{s}://"))
        .unwrap_or_default();
    format!("{scheme}{} {}", webhook_authority(url), short_id(url))
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

fn post_webhook(url: &str, json: &str, secret_file: Option<&std::path::Path>, timeout: Duration) {
    let origin = webhook_origin(url);
    // Verified TLS (ureq rustls roots). max_redirects(0): a compromised receiver cannot bounce the POST.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .build()
        .into();
    let mut req = agent.post(url).header("Content-Type", "application/json");
    if let Some(path) = secret_file {
        match std::fs::read(path) {
            Ok(secret) => {
                use hmac::{Hmac, KeyInit, Mac};
                let mut mac = match Hmac::<sha2::Sha256>::new_from_slice(&secret) {
                    Ok(m) => m,
                    Err(_) => {
                        tracing::error!(path = %path.display(), "webhook HMAC secret unusable");
                        return;
                    }
                };
                mac.update(json.as_bytes());
                let sig = hex::encode(mac.finalize().into_bytes());
                req = req.header("X-Punktfunk-Signature", &format!("sha256={sig}"));
            }
            Err(e) => {
                // Configured but unreadable: the operator wants signing. Do not POST unsigned.
                tracing::error!(path = %path.display(), error = %e,
                    "webhook HMAC secret unreadable — not posting unsigned");
                return;
            }
        }
    }
    match req.send(json) {
        Ok(resp) => {
            tracing::debug!(url = %origin, status = resp.status().as_u16(), "webhook delivered")
        }
        Err(ureq::Error::StatusCode(code)) => {
            tracing::warn!(url = %origin, status = code, "webhook rejected by receiver")
        }
        Err(e) => tracing::warn!(url = %origin, error = %e, "webhook delivery failed"),
    }
}

// ------------------------------------------------------------------------- per-app prep/undo

/// Per-app prep (Sunshine `prep-cmd` parity): `do` runs synchronously before launch;
/// `undo` runs at session end, reverse order, best-effort, including panic-unwind ([`PrepGuard`]).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
pub struct PrepCmd {
    /// Command run before launch. Same recipe and ownership checks as hook `run`; stdin is `{}`.
    #[serde(rename = "do")]
    pub run: String,
    /// After session end. Skipped when its `do` failed (it never took effect).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<String>,
    /// Windows: `do` and `undo` run as administrator, as a hook's `elevated` does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub elevated: bool,
}

/// Negotiated stream mode as `PF_STREAM_*` env for prep `do`/`undo` — same spelling as
/// [`crate::stream_marker`] (keys only ever added). Shared by both serving planes.
pub fn prep_mode_env(width: u32, height: u32, refresh_hz: u32, hdr: bool) -> [(String, String); 4] {
    [
        ("PF_STREAM_WIDTH".to_string(), width.to_string()),
        ("PF_STREAM_HEIGHT".to_string(), height.to_string()),
        ("PF_STREAM_REFRESH".to_string(), refresh_hz.to_string()),
        ("PF_STREAM_HDR".to_string(), u8::from(hdr).to_string()),
    ]
}

/// Armed `undo`s for one session's prep. Drop (end, error, panic-unwind) runs them in
/// reverse on a detached thread — teardown never blocks on operator code.
#[must_use = "dropping the guard immediately runs the undo commands"]
pub struct PrepGuard {
    /// Each armed `undo` with its step's `elevated`.
    undo: Vec<(String, bool)>,
    env: Vec<(String, String)>,
}

/// Run prep steps synchronously, in order — the exception to fire-and-forget, because
/// prep must land before launch. Failed/refused `do` logs and continues; its `undo`
/// stays disarmed. Returns the guard that runs armed `undo`s at drop. A seat on a person's
/// own account runs only a step one of that person's own titles carries
/// ([`crate::library::person_prep`]): every other is the operator's command.
pub fn run_prep(cmds: &[PrepCmd], env: &[(String, String)]) -> PrepGuard {
    let own = pf_paths::seat::own_account();
    let written = if own {
        crate::library::person_prep()
    } else {
        Vec::new()
    };
    run_prep_on(cmds, env, own.then_some(&written[..]))
}

/// [`run_prep`] where `person_wrote`, when given, is every step that may run.
fn run_prep_on(
    cmds: &[PrepCmd],
    env: &[(String, String)],
    person_wrote: Option<&[PrepCmd]>,
) -> PrepGuard {
    let (cmds, left): (Vec<&PrepCmd>, Vec<&PrepCmd>) = cmds
        .iter()
        .partition(|c| person_wrote.is_none_or(|w| w.contains(c)));
    if !left.is_empty() {
        tracing::info!(
            steps = left.len(),
            "prep steps not run: this person didn't write them"
        );
    }
    let timeout = Duration::from_secs(u64::from(DEFAULT_TIMEOUT_S));
    let mut undo = Vec::new();
    for c in cmds {
        let cmd = c.run.trim();
        if cmd.is_empty() {
            continue;
        }
        let label = cmd_label(cmd);
        if let Err(e) = exec_path_check(cmd) {
            tracing::error!(cmd = %label, reason = %e, "prep command refused");
            continue;
        }
        tracing::info!(cmd = %label, "prep: running");
        if run_hook_process(cmd, "{}", env, timeout, c.elevated) {
            if let Some(u) = c.undo.as_deref().filter(|u| !u.trim().is_empty()) {
                undo.push((u.to_string(), c.elevated));
            }
        } else if c.undo.is_some() {
            tracing::warn!(cmd = %label, "prep step failed — its undo is skipped");
        }
    }
    PrepGuard {
        undo,
        env: env.to_vec(),
    }
}

impl Drop for PrepGuard {
    fn drop(&mut self) {
        if self.undo.is_empty() {
            return;
        }
        let undo = std::mem::take(&mut self.undo);
        let env = std::mem::take(&mut self.env);
        let timeout = Duration::from_secs(u64::from(DEFAULT_TIMEOUT_S));
        // Detached: drop may be async or a panic-unwind; teardown must not block.
        // One thread keeps reverse-of-`do` order.
        let spawned = std::thread::Builder::new()
            .name("punktfunk-prep-undo".into())
            .spawn(move || {
                for (cmd, elevated) in undo.iter().rev() {
                    let label = cmd_label(cmd);
                    if let Err(e) = exec_path_check(cmd) {
                        tracing::error!(cmd = %label, reason = %e, "prep undo command refused");
                        continue;
                    }
                    tracing::info!(cmd = %label, "prep: running undo");
                    run_hook_process(cmd, "{}", &env, timeout, *elevated);
                }
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "prep undo did not launch");
        }
    }
}

// ------------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{ClientRef, EventKind, HostEvent, Plane, StreamRef};

    fn sample_event() -> HostEvent {
        HostEvent {
            seq: 7,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::StreamStarted {
                stream: StreamRef {
                    mode: "2560x1440@120".into(),
                    hdr: true,
                    client: "Living Room TV".into(),
                    fingerprint: Some("9f86d081".into()),
                    app: Some("steam:570".into()),
                    plane: Plane::Native,
                    preset: None,
                    profile: None,
                },
            },
        }
    }

    #[test]
    fn validation_rejects_structural_errors() {
        let ok = HooksConfig {
            hooks: vec![HookEntry {
                on: "stream.*".into(),
                disabled: false,
                filter: None,
                run: Some("echo hi".into()),
                webhook: None,
                timeout_s: 30,
                debounce_ms: 0,
                hold: false,
                elevated: false,
                hmac_secret_file: None,
            }],
        };
        assert!(ok.validate().is_ok());

        let mut bad = ok.clone();
        bad.hooks[0].on = " ".into();
        assert!(bad.validate().is_err(), "empty `on`");

        let mut bad = ok.clone();
        bad.hooks[0].run = None;
        assert!(bad.validate().is_err(), "no action");

        let mut bad = ok.clone();
        bad.hooks[0].webhook = Some("ftp://nope".into());
        assert!(bad.validate().is_err(), "non-http webhook");

        let mut bad = ok.clone();
        bad.hooks[0].timeout_s = 0;
        assert!(bad.validate().is_err(), "zero timeout");
        bad.hooks[0].timeout_s = 601;
        assert!(bad.validate().is_err(), "over-ceiling timeout");

        let mut bad = ok.clone();
        bad.hooks[0].hold = true;
        assert!(bad.validate().is_err(), "hold on a kind nothing waits for");
        bad.hooks[0].on = "game.launching".into();
        assert!(bad.validate().is_ok(), "hold on the launch stage");
        bad.hooks[0].on = "host.sleeping".into();
        assert!(bad.validate().is_ok(), "hold on the sleep");
        // A plugin's stage a hook couldn't hold would never run its hook.
        let plugin_stages = crate::plugin_host::registry::STAGES;
        assert!(plugin_stages.iter().all(|s| HOLD_KINDS.contains(s)));

        let mut elevated = ok.clone();
        elevated.hooks[0].elevated = true;
        assert!(elevated.validate().is_ok(), "an elevated command");
        elevated.hooks[0].run = None;
        elevated.hooks[0].webhook = Some("https://ha.example/hook".into());
        assert!(elevated.validate().is_err(), "elevated on a webhook alone");
    }

    #[test]
    fn a_disabled_hook_is_stored_and_never_runs() {
        let doc = r#"{"hooks":[{"on":"stream.*","run":"a","disabled":true},
            {"on":"stream.*","run":"b"}]}"#;
        let cfg: HooksConfig = serde_json::from_str(doc).unwrap();
        assert!(cfg.validate().is_ok());
        let stored = serde_json::to_string(&cfg).unwrap();
        assert_eq!(stored.matches("disabled").count(), 1, "{stored}");
        let runs = switched_on(cfg).hooks;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run.as_deref(), Some("b"));
    }

    /// Only Windows elevates. Anywhere else the command never starts, and the step reads as failed.
    #[cfg(unix)]
    #[test]
    fn an_elevated_command_never_runs_off_windows() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("ran");
        let cmd = format!("touch {}", out.display());
        let run = |elevated| run_hook_process(&cmd, "{}", &[], Duration::from_secs(5), elevated);
        assert!(elevated_refusal().is_some());
        assert!(!run(true));
        assert!(!out.exists(), "the elevated command ran");
        assert!(run(false));
        assert!(out.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_holding_hook_blocks_until_its_command_exits() {
        let h = HookEntry {
            on: "game.launching".into(),
            disabled: false,
            filter: None,
            run: Some("sleep 1".into()),
            webhook: None,
            timeout_s: 5,
            debounce_ms: 0,
            hold: true,
            elevated: false,
            hmac_secret_file: None,
        };
        let ev = crate::events::HostEvent {
            seq: 1,
            ts_ms: 0,
            schema: crate::events::SCHEMA_VERSION,
            seat: None,
            kind: crate::events::EventKind::HostStopping,
        };
        let t = Instant::now();
        hold(&h, &ev);
        assert!(
            t.elapsed() >= Duration::from_millis(950),
            "{:?}",
            t.elapsed()
        );
    }

    #[test]
    fn store_roundtrips_and_survives_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hooks.json");

        let store = HooksStore::load_from(path.clone());
        assert!(store.get().hooks.is_empty(), "unconfigured = no hooks");

        let cfg = HooksConfig {
            hooks: vec![HookEntry {
                on: "pairing.pending".into(),
                disabled: false,
                filter: Some(HookFilter {
                    plane: Some(Plane::Native),
                    ..Default::default()
                }),
                run: None,
                webhook: Some("https://ha.local/api/webhook/punktfunk".into()),
                timeout_s: 30,
                debounce_ms: 500,
                hold: false,
                elevated: false,
                hmac_secret_file: None,
            }],
        };
        store.set(cfg.clone(), false).unwrap();
        assert_eq!(store.get_marked().0.hooks.len(), 1);
        assert!(!store.get_marked().1);

        let reload = HooksStore::load_from(path.clone());
        assert_eq!(reload.get().hooks.len(), 1);
        assert_eq!(reload.get().hooks[0].on, "pairing.pending");
        // The person's mark is the store's to write, and outlives a restart.
        store.set(cfg, true).unwrap();
        assert!(HooksStore::load_from(path.clone()).get_marked().1);
        let planted = r#"{"hooks": [{"on": "stream.*", "run": "true"}]}"#;
        std::fs::write(&path, planted).unwrap();
        assert!(!HooksStore::load_from(path.clone()).get_marked().1);

        std::fs::write(&path, b"{ not json").unwrap();
        let corrupt = HooksStore::load_from(path.clone());
        assert!(corrupt.get().hooks.is_empty());
    }

    #[test]
    fn hand_edited_file_reloads_without_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hooks.json");

        let store = HooksStore::load_from(path.clone());
        assert!(store.get().hooks.is_empty());

        std::fs::write(
            &path,
            br#"{"hooks":[{"on":"stream.started","run":"true"}]}"#,
        )
        .unwrap();
        assert_eq!(store.get().hooks.len(), 1, "hand edit applies on next read");
        assert_eq!(store.get().hooks[0].on, "stream.started");

        // Length differs so same-second mtime granularity cannot mask the second edit.
        std::fs::write(
            &path,
            br#"{"hooks":[{"on":"stream.started","run":"true"},{"on":"client.*","run":"true"}]}"#,
        )
        .unwrap();
        assert_eq!(store.get().hooks.len(), 2, "second hand edit applies too");

        std::fs::remove_file(&path).unwrap();
        assert!(store.get().hooks.is_empty(), "deleted file = no hooks");
    }

    #[test]
    fn filters_constrain_and_missing_fields_never_match() {
        let ev = sample_event();
        let f = HookFilter {
            client: Some("Living Room TV".into()),
            app: Some("steam:570".into()),
            plane: Some(Plane::Native),
            ..Default::default()
        };
        assert!(f.matches(&ev.kind));

        let f = HookFilter {
            client: Some("Bedroom".into()),
            ..Default::default()
        };
        assert!(!f.matches(&ev.kind));

        // What the console writes: the device's certificate, which a rename leaves alone.
        // `stream.*` carries it, so the filter that survives a rename works on this kind too.
        let f = HookFilter {
            fingerprint: Some("9F86D081".into()),
            ..Default::default()
        };
        assert!(f.matches(&ev.kind), "fingerprint match ignores hex case");

        let f = HookFilter {
            fingerprint: Some("dead".into()),
            ..Default::default()
        };
        assert!(!f.matches(&ev.kind));

        let f = HookFilter {
            plane: Some(Plane::Gamestream),
            ..Default::default()
        };
        assert!(!f.matches(&ev.kind));

        // Another device's fingerprint does not match.
        let f = HookFilter {
            fingerprint: Some("ab12".into()),
            ..Default::default()
        };
        assert!(!f.matches(&ev.kind));

        // Fingerprint matching is case-insensitive where the field exists.
        let connected = EventKind::ClientConnected {
            client: ClientRef {
                name: "Deck".into(),
                fingerprint: Some("AB12CD".into()),
                plane: Plane::Native,
                preset: None,
                profile: None,
            },
        };
        let f = HookFilter {
            fingerprint: Some("ab12cd".into()),
            ..Default::default()
        };
        assert!(f.matches(&connected));
    }

    #[test]
    fn a_preset_filter_matches_by_id_or_name() {
        let docked = EventKind::ClientConnected {
            client: ClientRef {
                name: "Deck".into(),
                fingerprint: Some("ab12cd".into()),
                plane: Plane::Native,
                preset: Some(crate::events::PresetRef {
                    id: "3f9a0c11e2b4".into(),
                    name: "Docked".into(),
                }),
                profile: None,
            },
        };
        let by = |want: &str| HookFilter {
            preset: Some(want.into()),
            ..Default::default()
        };
        assert!(by("3f9a0c11e2b4").matches(&docked));
        assert!(by("docked").matches(&docked), "a name matches in any case");
        assert!(!by("Handheld").matches(&docked));
        // No preset on the event: a preset filter never matches it.
        assert!(!by("Docked").matches(&sample_event().kind));
        // It rides the event JSON, so a hook's env names it.
        let json = serde_json::to_value(&docked).unwrap();
        assert_eq!(json["client"]["preset"]["name"], "Docked");
    }

    /// One list of hooks for the box: a profile filter fires for that profile's events only, on
    /// every event that names one.
    #[test]
    fn a_profile_filter_matches_that_profiles_events() {
        let kid = crate::events::ProfileRef {
            id: "9a3f1c2b7e40".into(),
            display_name: "Kid".into(),
        };
        let mut started = sample_event().kind;
        if let EventKind::StreamStarted { stream } = &mut started {
            stream.profile = Some(kid.clone());
        }
        let by = |want: &str| HookFilter {
            profile: Some(want.into()),
            ..Default::default()
        };
        assert!(by("9a3f1c2b7e40").matches(&started));
        assert!(!by("4f1c3a9b0e27").matches(&started));
        assert!(!by("9a3f1c2b7e40").matches(&sample_event().kind));
    }

    #[test]
    fn env_flattening_is_shell_safe_and_complete() {
        let ev = sample_event();
        let env = flatten_env(&ev);
        let get = |k: &str| {
            env.iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("PF_EVENT_KIND"), Some("stream.started"));
        assert_eq!(get("PF_EVENT_SEQ"), Some("7"));
        assert_eq!(get("PF_EVENT_STREAM_MODE"), Some("2560x1440@120"));
        assert_eq!(get("PF_EVENT_STREAM_HDR"), Some("true"));
        assert_eq!(get("PF_EVENT_STREAM_CLIENT"), Some("Living Room TV"));
        assert_eq!(get("PF_EVENT_STREAM_APP"), Some("steam:570"));
        assert_eq!(get("PF_EVENT_STREAM_PLANE"), Some("native"));
        assert!(get("PF_EVENT_JSON").unwrap().contains("\"seq\":7"));

        // Control chars in a client name must not reach env consumers.
        let mut evil = sample_event();
        if let EventKind::StreamStarted { stream } = &mut evil.kind {
            stream.client = "evil\nname\r\t".into();
        }
        let env = flatten_env(&evil);
        let v = env
            .iter()
            .find(|(k, _)| k == "PF_EVENT_STREAM_CLIENT")
            .map(|(_, v)| v.clone())
            .unwrap();
        assert_eq!(v, "evilname");
    }

    #[test]
    fn prep_mode_env_speaks_the_marker_vocabulary() {
        // Same names as the stream-marker file. HDR is 1/0 like the marker, not PF_EVENT_* true/false.
        let env = prep_mode_env(2560, 1440, 120, true);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("PF_STREAM_WIDTH"), Some("2560"));
        assert_eq!(get("PF_STREAM_HEIGHT"), Some("1440"));
        assert_eq!(get("PF_STREAM_REFRESH"), Some("120"));
        assert_eq!(get("PF_STREAM_HDR"), Some("1"));
        assert_eq!(prep_mode_env(1, 1, 1, false)[3].1, "0");
    }

    #[cfg(unix)]
    #[test]
    fn exec_runs_with_stdin_and_env_and_timeout_kills() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("exec.txt");
        let ev = sample_event();
        let env = flatten_env(&ev);
        let json = serde_json::to_string(&ev).unwrap();
        run_hook_process(
            &format!(
                "printf '%s|' \"$PF_EVENT_KIND\" > {p}; cat >> {p}",
                p = out.display()
            ),
            &json,
            &env,
            Duration::from_secs(5),
            false,
        );
        let text = std::fs::read_to_string(&out).expect("hook wrote its file");
        assert!(text.starts_with("stream.started|"), "env delivered: {text}");
        assert!(text.contains("\"seq\":7"), "stdin delivered: {text}");

        // Timeout must kill the process group, not wait out `sleep 30`.
        let started = Instant::now();
        run_hook_process("sleep 30", &json, &env, Duration::from_secs(1), false);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timeout must kill the hook, not wait it out"
        );

        // ... and every process the shell started, not only the shell.
        let pid_file = dir.path().join("pid");
        let cmd = format!("sleep 30 & echo $! > {}; wait", pid_file.display());
        run_hook_process(&cmd, &json, &env, Duration::from_secs(1), false);
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let pid = rustix::process::Pid::from_raw(pid.trim().parse().unwrap()).unwrap();
        // In a container whose init never reaps, a killed orphan stays a zombie, and a zombie
        // still answers kill(pid, 0).
        let zombie = || {
            std::fs::read_to_string(format!("/proc/{}/stat", pid.as_raw_nonzero())).is_ok_and(|s| {
                s.rsplit_once(") ")
                    .is_some_and(|(_, st)| st.starts_with('Z'))
            })
        };
        let gone = (0..50).any(|_| {
            let alive = rustix::process::test_kill_process(pid).is_ok() && !zombie();
            if alive {
                std::thread::sleep(Duration::from_millis(20));
            }
            !alive
        });
        assert!(gone, "the shell's child outlived the timeout");
    }

    /// A step that exits at once returns with its exit: forty of them finish well inside the
    /// 4 s that a look every [`HOOK_POLL_MAX`] would cost.
    #[cfg(unix)]
    #[test]
    fn a_quick_step_returns_with_its_exit() {
        let started = Instant::now();
        for _ in 0..40 {
            assert!(run_hook_process(
                "true",
                "{}",
                &[],
                Duration::from_secs(5),
                false
            ));
        }
        let took = started.elapsed();
        assert!(took < 40 * HOOK_POLL_MAX, "took {took:?}");
    }

    /// On a person's own account only a step that person wrote runs: any other runs nothing
    /// and arms no undo.
    #[cfg(unix)]
    #[test]
    fn prep_runs_nothing_on_a_person_s_own_account() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("prep.txt");
        let cmds = vec![PrepCmd {
            run: format!("echo do >> {}", out.display()),
            undo: Some(format!("echo undo >> {}", out.display())),
            elevated: false,
        }];
        let guard = run_prep_on(&cmds, &[], Some(&[]));
        assert!(guard.undo.is_empty());
        drop(guard);
        assert!(!out.exists(), "a step ran as the person");
        // The step the person wrote runs there, and the same steps on any other host.
        let guard = run_prep_on(&cmds, &[], Some(&cmds));
        assert_eq!(guard.undo.len(), 1);
        std::mem::forget(guard);
        assert!(out.exists());
        std::fs::remove_file(&out).unwrap();
        drop(run_prep_on(&cmds, &[], None));
        assert!(out.exists());
    }

    #[cfg(unix)]
    #[test]
    fn prep_runs_do_in_order_and_undo_in_reverse() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("prep.txt");
        let step = |do_tag: &str, undo_tag: Option<&str>| PrepCmd {
            run: format!("echo {do_tag} >> {}", out.display()),
            undo: undo_tag.map(|t| format!("echo {t} >> {}", out.display())),
            elevated: false,
        };
        let cmds = vec![
            step("do-a", Some("undo-a")),
            step("do-b", Some("undo-b")),
            // `false` must not arm its undo.
            PrepCmd {
                run: "false".into(),
                undo: Some(format!("echo undo-never >> {}", out.display())),
                elevated: false,
            },
        ];
        let guard = run_prep(&cmds, &[]);
        let text = std::fs::read_to_string(&out).expect("prep steps ran synchronously");
        assert_eq!(text, "do-a\ndo-b\n", "dos run in order, before launch");

        drop(guard);
        // The undo thread is detached — poll for its completion.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let text = std::fs::read_to_string(&out).unwrap_or_default();
            if text.lines().count() >= 4 {
                assert_eq!(
                    text, "do-a\ndo-b\nundo-b\nundo-a\n",
                    "undos run in reverse; the failed step's undo is skipped"
                );
                break;
            }
            assert!(Instant::now() < deadline, "undo thread never ran: {text}");
            std::thread::sleep(Duration::from_millis(50));
        }
        // Give the skipped-undo a beat to (wrongly) appear, then assert it didn't.
        std::thread::sleep(Duration::from_millis(200));
        assert!(!std::fs::read_to_string(&out)
            .unwrap()
            .contains("undo-never"));
    }

    #[test]
    fn prep_cmd_wire_shape() {
        // Wire spelling is `{ "do": …, "undo": … }`.
        let c: PrepCmd = serde_json::from_str(r#"{"do":"a","undo":"b"}"#).unwrap();
        assert_eq!(c.run, "a");
        assert_eq!(c.undo.as_deref(), Some("b"));
        let c: PrepCmd = serde_json::from_str(r#"{"do":"a"}"#).unwrap();
        assert!(c.undo.is_none());
        assert!(!c.elevated);
        assert_eq!(serde_json::to_string(&c).unwrap(), r#"{"do":"a"}"#);
        let c: PrepCmd = serde_json::from_str(r#"{"do":"a","elevated":true}"#).unwrap();
        assert!(c.elevated);
    }

    #[cfg(unix)]
    #[test]
    fn ownership_check_refuses_world_writable_scripts() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hook.sh");
        std::fs::write(&path, "#!/bin/sh\ntrue\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(exec_path_check(&format!("{} arg", path.display())).is_ok());

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(
            exec_path_check(&format!("{} arg", path.display())).is_err(),
            "world-writable script must be refused"
        );

        // Bare command names are left to PATH; nonexistent paths are the shell's problem.
        assert!(exec_path_check("systemctl suspend").is_ok());
        assert!(exec_path_check("/nonexistent/definitely-not-here").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn ownership_check_sees_quoted_paths_and_writable_parents() {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::set_permissions(dir, mode(0o755)).unwrap();
        let script = dir.join("my hook.sh");
        std::fs::write(&script, "#!/bin/sh\ntrue\n").unwrap();
        std::fs::set_permissions(&script, mode(0o700)).unwrap();
        let quoted = format!("\"{}\" arg", script.display());

        assert!(exec_path_check(&quoted).is_ok(), "a sane quoted path runs");
        std::fs::set_permissions(&script, mode(0o777)).unwrap();
        assert!(
            exec_path_check(&quoted).is_err(),
            "world-writable script behind a quoted, space-bearing path must be refused"
        );
        assert!(
            exec_path_check(&format!("'{}'", script.display())).is_err(),
            "single quotes too"
        );
        assert!(
            exec_path_check(&script.display().to_string().replace(' ', "\\ ")).is_err(),
            "backslash-escaped spaces too"
        );

        // A writable parent can replace a well-owned script.
        std::fs::set_permissions(&script, mode(0o700)).unwrap();
        std::fs::set_permissions(dir, mode(0o777)).unwrap();
        let err = exec_path_check(&quoted).expect_err("world-writable parent must be refused");
        assert!(err.contains(&dir.display().to_string()), "names it: {err}");
        std::fs::set_permissions(dir, mode(0o755)).unwrap();
        assert!(exec_path_check(&quoted).is_ok(), "chmod go-w fixes it");
    }

    #[cfg(unix)]
    #[test]
    fn secret_file_permissions_are_complained_about() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hook.key");
        std::fs::write(&path, b"s3cret").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(secret_file_complaint(&path).is_none(), "0600 is the ask");

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let why = secret_file_complaint(&path).expect("a world-readable secret is warned about");
        assert!(why.contains("644"), "the complaint names the mode: {why}");

        // Missing/unreadable is post_webhook's fail-closed case, not a permissions complaint.
        std::fs::remove_file(&path).unwrap();
        assert!(secret_file_complaint(&path).is_none());
    }

    /// `GET /api/v1/logs` serves the tracing ring verbatim: drop URL path and command args.
    #[test]
    fn log_labels_drop_the_credential_and_stay_identifiable() {
        let slack = "https://hooks.slack.com/services/T0000/B0000/XXXXsecretXXXX";
        let shown = webhook_origin(slack);
        assert!(
            shown.starts_with("https://hooks.slack.com "),
            "origin: {shown}"
        );
        assert!(!shown.contains("XXXXsecretXXXX"), "token dropped: {shown}");
        assert_ne!(
            shown,
            webhook_origin("https://hooks.slack.com/services/T1/B1/OTHER"),
            "two hooks to one host stay distinguishable"
        );

        // userinfo, path and query all go; the port stays (it names the receiver, not the secret).
        let creds = webhook_origin("https://user:pw@ha.local:8123/api/webhook/zzz?token=qqq");
        assert!(creds.starts_with("https://ha.local:8123 "), "{creds}");
        for secret in ["pw", "zzz", "qqq"] {
            assert!(!creds.contains(secret), "{secret} leaked: {creds}");
        }
        let forged = webhook_origin("https://cdn.example\r\nforged line/x.png");
        assert!(!forged.contains(['\r', '\n']), "{forged:?}");

        let cmd = "/usr/local/bin/notify.sh --token=SEKRIT-zz 'Living Room'";
        let label = cmd_label(cmd);
        assert!(
            label.starts_with("notify.sh #"),
            "says which script ran: {label}"
        );
        assert!(!label.contains("SEKRIT"), "arguments dropped: {label}");
        assert_eq!(
            label,
            cmd_label(cmd),
            "stable across one firing's log lines"
        );
        assert_ne!(
            label,
            cmd_label("/usr/local/bin/notify.sh --token=SEKRIT-yy")
        );
        assert!(cmd_label("curl -H \"Authorization: Bearer t\" https://x/y").starts_with("curl #"));
    }

    /// The token read agrees with `whoami`, whichever account runs the tests.
    #[cfg(windows)]
    #[test]
    fn running_as_system_agrees_with_whoami() {
        let out = std::process::Command::new("whoami")
            .output()
            .expect("run whoami");
        let name = String::from_utf8_lossy(&out.stdout)
            .trim()
            .to_ascii_lowercase();
        assert_eq!(running_as_system(), name == r"nt authority\system");
    }
}
