//! `/host/settings` — the [`pf_host_config::registry`] rows the console edits.
//!
//! GET carries everything the page renders: each row's kind and bounds, the value in
//! force, the console's own value, and what set it. A row this host does not act on is
//! left out, not flagged — the Seat defaults while seats are off included. PATCH merges into
//! `host-settings.json`; a value an env var or CLI flag overrides is still stored, and takes
//! effect once that override is gone. On a door, the rows of the host that streams are the owner's
//! host's ([`door_row`]).

use super::shared::*;
use pf_host_config::registry::{Apply, Group, Kind};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SettingKind {
    Bool,
    Int,
    Decimal,
    Enum,
    Text,
    List,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SettingGroup {
    Streaming,
    Video,
    Audio,
    Input,
    Network,
    GameMode,
    Session,
    Seats,
    System,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SettingSource {
    Default,
    Store,
    Env,
    Flag,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SettingApply {
    Now,
    NextSession,
    Restart,
}

/// One setting as the console renders it.
#[derive(Serialize, ToSchema)]
pub(crate) struct SettingState {
    /// Store key; the console's copy key is `setting_<id>`.
    id: String,
    group: SettingGroup,
    kind: SettingKind,
    /// `int` and `decimal` only.
    min: Option<f64>,
    /// `int` and `decimal` only.
    max: Option<f64>,
    /// `int` and `decimal` only, e.g. `fps`.
    unit: Option<String>,
    /// `enum` only, canonical spellings in display order.
    options: Option<Vec<String>>,
    /// `text` only.
    max_len: Option<u32>,
    default: Value,
    /// The value in force.
    value: Value,
    /// The console's value, even while an env var or flag overrides it.
    stored: Option<Value>,
    source: SettingSource,
    /// The env var or CLI flag that set `value` (`source` `env` or `flag`).
    origin: Option<String>,
    /// The name to set in `host.env` to pin this setting.
    env: String,
    apply: SettingApply,
    advanced: bool,
    /// English label, for a setting the console has no copy for.
    title: String,
    /// docs-site page slug under `/docs/`.
    docs: String,
    /// Changed since the host started, and applies only after a restart.
    restart_pending: bool,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct HostSettingsState {
    /// Rows this host acts on, in page order.
    settings: Vec<SettingState>,
    /// Setting ids waiting for a restart.
    restart_pending: Vec<String>,
    /// The file an operator edits to pin a setting.
    #[schema(example = "/home/me/.config/punktfunk/host.env")]
    env_file: String,
}

/// Setting id → new value; `null` returns a setting to its default.
#[derive(Deserialize, ToSchema)]
#[schema(example = json!({"clipboard": "text", "max_fps": null}))]
pub(crate) struct HostSettingsPatch(BTreeMap<String, Value>);

/// Whether this box runs seats, for the Seat defaults. A seat host has none to set.
#[derive(Clone, Copy, Default)]
pub(crate) struct SeatsOn {
    full: bool,
}

pub(crate) async fn seats_on() -> SeatsOn {
    if pf_paths::seat::role().is_seat_host() {
        return SeatsOn::default();
    }
    let full = tokio::task::spawn_blocking(|| crate::seats::snapshot().on)
        .await
        .unwrap_or(false);
    SeatsOn { full }
}

fn shown_for(
    setting: &pf_host_config::registry::Setting,
    seats: SeatsOn,
    follows_contract: bool,
) -> bool {
    (setting.group != Group::Seats || seats.full)
        && !(follows_contract && pf_host_config::seat_defaults::ROWS.contains(&setting.id))
}

pub(crate) fn state(seats: SeatsOn) -> HostSettingsState {
    let snap = pf_host_config::snapshot();
    let pending = pf_host_config::restart_pending();
    let follows_contract = pf_paths::seat::role().follows_contract();
    let settings = snap
        .settings
        .iter()
        .filter(|r| r.setting.available() && shown_for(r.setting, seats, follows_contract))
        .map(|r| {
            let s = r.setting;
            let (kind, min, max, unit, options, max_len) = match s.kind {
                Kind::Bool => (SettingKind::Bool, None, None, None, None, None),
                Kind::Int { min, max, unit } => (
                    SettingKind::Int,
                    Some(min as f64),
                    Some(max as f64),
                    Some(unit.to_string()),
                    None,
                    None,
                ),
                Kind::Decimal { min, max, unit } => (
                    SettingKind::Decimal,
                    Some(min),
                    Some(max),
                    Some(unit.to_string()),
                    None,
                    None,
                ),
                Kind::Enum(o) => (
                    SettingKind::Enum,
                    None,
                    None,
                    None,
                    Some(o.iter().map(|x| x.to_string()).collect()),
                    None,
                ),
                Kind::Text { max_len } => (
                    SettingKind::Text,
                    None,
                    None,
                    None,
                    None,
                    Some(max_len as u32),
                ),
                Kind::List => (SettingKind::List, None, None, None, None, None),
            };
            SettingState {
                id: s.id.into(),
                group: match s.group {
                    Group::Streaming => SettingGroup::Streaming,
                    Group::Video => SettingGroup::Video,
                    Group::Audio => SettingGroup::Audio,
                    Group::Input => SettingGroup::Input,
                    Group::Network => SettingGroup::Network,
                    Group::GameMode => SettingGroup::GameMode,
                    Group::Session => SettingGroup::Session,
                    Group::Seats => SettingGroup::Seats,
                    Group::System => SettingGroup::System,
                },
                kind,
                min,
                max,
                unit,
                options,
                max_len,
                default: s.default.to_value(),
                value: r.value.clone(),
                stored: r.stored.clone(),
                source: match r.source {
                    pf_host_config::Source::Default => SettingSource::Default,
                    pf_host_config::Source::Store => SettingSource::Store,
                    pf_host_config::Source::Env => SettingSource::Env,
                    pf_host_config::Source::Flag => SettingSource::Flag,
                },
                origin: r.origin.map(str::to_string),
                env: s.env.into(),
                apply: match s.apply {
                    Apply::Now => SettingApply::Now,
                    Apply::NextSession => SettingApply::NextSession,
                    Apply::Restart => SettingApply::Restart,
                },
                advanced: s.advanced,
                title: s.title.into(),
                docs: s.docs.into(),
                restart_pending: pending.contains(&s.id),
            }
        })
        .collect();
    HostSettingsState {
        settings,
        restart_pending: pending.iter().map(|id| id.to_string()).collect(),
        env_file: pf_paths::config_dir()
            .join("host.env")
            .display()
            .to_string(),
    }
}

#[derive(Serialize, ToSchema)]
pub(crate) struct PlayingApps {
    /// Lowercased app names, as the voice-chat app list matches them.
    #[schema(example = json!(["discord", "firefox"]))]
    apps: Vec<String>,
}

/// List apps playing audio
///
/// Audio output streams on the host right now, by app. Empty on a host that cannot list them.
#[utoipa::path(
    get,
    path = "/host/audio/apps",
    tag = "host",
    operation_id = "getPlayingApps",
    responses(
        (status = OK, description = "Apps playing audio now", body = PlayingApps),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
    )
)]
pub(crate) async fn get_playing_apps() -> Json<PlayingApps> {
    let apps = tokio::task::spawn_blocking(crate::audio::playing_apps)
        .await
        .unwrap_or_default();
    Json(PlayingApps { apps })
}

/// Get the host settings
///
/// Every setting this host acts on, with the value in force and what set it.
#[utoipa::path(
    get,
    path = "/host/settings",
    tag = "host",
    operation_id = "getHostSettings",
    responses(
        (status = OK, description = "The settings, in page order", body = HostSettingsState),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
    )
)]
pub(crate) async fn get_host_settings(State(st): State<Arc<MgmtState>>) -> Response {
    answer(&st).await
}

/// What the door acts on itself: its name and discovery, its invites, the seats and every row
/// their Seat defaults carry, and the updates. Every other row is the owner's host's.
fn door_row(id: &str) -> bool {
    pf_host_config::registry::find(id).is_some_and(|s| s.group == Group::Seats)
        || pf_host_config::seat_defaults::ROWS.contains(&id)
        || matches!(
            id,
            "host_name" | "mdns" | "invite_server" | "update_check" | "update_apply"
        )
}

/// Serializes one-time door clipboard adoption against concurrent `PATCH /host/settings`.
static CLIPBOARD_ADOPT: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn clipboard_adopted(st: &MgmtState) -> bool {
    use std::sync::atomic::Ordering;
    if st.clipboard_adopted.load(Ordering::Acquire) {
        return true;
    }
    if pf_host_config::seat_defaults::has_clipboard(&pf_paths::config_dir()) {
        st.clipboard_adopted.store(true, Ordering::Release);
        return true;
    }
    false
}

/// Takes over the owner's effective `clipboard` value once on a door's first start with
/// `clipboard` in `seat_defaults::ROWS`, so upgrading an existing door never reverts to a stale
/// initial copy of `host-settings.json` or drops `PUNKTFUNK_CLIPBOARD` from the owner's `host.env`.
/// `owner_body` is `None` on an unowned door (`Answer::NoSeat`). Returns whether adoption is done.
fn apply_adopted_clipboard(config_dir: &std::path::Path, owner_body: Option<&[u8]>) -> bool {
    let _guard = CLIPBOARD_ADOPT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if pf_host_config::seat_defaults::has_clipboard(config_dir) {
        return true;
    }
    if let Some(bytes) = owner_body {
        let Ok(root) = serde_json::from_slice::<Value>(bytes) else {
            return false;
        };
        let Some(rows) = root.get("settings").and_then(Value::as_array) else {
            return false;
        };
        if let Some(val) = rows
            .iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some("clipboard"))
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .filter(|s| pf_host_config::ClipboardPolicy::parse(s).is_some())
        {
            let mut patch = serde_json::Map::new();
            patch.insert("clipboard".into(), Value::String(val.to_string()));
            if let Err(error) = pf_host_config::save(&patch) {
                tracing::warn!(%error, "adopted clipboard setting not saved");
                return false;
            }
        }
    }
    write_seat_defaults_with(config_dir, true)
}

/// Runs once at door boot when `seat-defaults.json` does not yet carry `clipboard`: asks the
/// owner's host for its effective `clipboard` value without waking its desktop (`start: false`),
/// stores it on the door, and writes `seat-defaults.json`. Keeps retrying with backoff after
/// every answer that does not finish adoption until it succeeds or another path adopts first.
pub(crate) async fn adopt_clipboard_on_boot(
    door: Arc<dyn crate::seats::hosts::Seats>,
    config_dir: std::path::PathBuf,
) {
    adopt_clipboard_on_boot_with(
        door,
        config_dir,
        std::time::Duration::from_secs(2),
        std::time::Duration::from_secs(30),
    )
    .await;
}

pub(crate) async fn adopt_clipboard_on_boot_with(
    door: Arc<dyn crate::seats::hosts::Seats>,
    config_dir: std::path::PathBuf,
    fast_delay: std::time::Duration,
    slow_delay: std::time::Duration,
) {
    use crate::seats::hosts::{Answer, Forwarded, Target};
    use crate::seats::Caller;
    let mut attempt: u32 = 0;
    loop {
        if pf_host_config::seat_defaults::has_clipboard(&config_dir) {
            return;
        }
        let answer = super::owner::call_seat(
            door.clone(),
            Target::Owner,
            Caller::Admin,
            Forwarded {
                method: "GET".into(),
                target: "host/settings".into(),
                content_type: None,
                body: Vec::new(),
                device: None,
                person: None,
                local: false,
                stream: false,
                start: false,
            },
        )
        .await;
        match answer {
            Answer::NoSeat => {
                if apply_adopted_clipboard(&config_dir, None) {
                    return;
                }
            }
            Answer::Reply(200, _, body) => {
                if apply_adopted_clipboard(&config_dir, Some(&body)) {
                    return;
                }
            }
            Answer::Starting | Answer::Down => {}
            _ => {
                tracing::warn!("door could not adopt owner clipboard setting at boot; will retry");
            }
        }
        let delay = if attempt < 10 { fast_delay } else { slow_delay };
        attempt = attempt.saturating_add(1);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }
}

/// Before the door switches off, the rows it kept go to the owner's host, which serves the box
/// again: what the console set on the door stays set. A row the door never stored stays the
/// owner's. `Err` while the owner's host can't take them yet.
pub(crate) async fn hand_door_rows_home(st: &MgmtState) -> Result<(), Response> {
    let Some(door) = st.door.clone() else {
        return Ok(());
    };
    hand_door_rows_home_with(door, &pf_paths::config_dir(), &st.clipboard_adopted).await
}

pub(crate) async fn hand_door_rows_home_with(
    door: Arc<dyn crate::seats::hosts::Seats>,
    config_dir: &std::path::Path,
    adopted_flag: &std::sync::atomic::AtomicBool,
) -> Result<(), Response> {
    use crate::seats::hosts::{Answer, Forwarded, Target};
    use crate::seats::Caller;
    use std::sync::atomic::Ordering;
    let adopted = adopted_flag.load(Ordering::Acquire)
        || pf_host_config::seat_defaults::has_clipboard(config_dir);
    let rows: serde_json::Map<String, Value> = pf_host_config::snapshot()
        .settings
        .iter()
        .filter(|r| {
            r.setting.available()
                && door_row(r.setting.id)
                && (adopted || r.setting.id != "clipboard")
        })
        .filter_map(|r| Some((r.setting.id.to_string(), r.stored.clone()?)))
        .collect();
    if rows.is_empty() {
        return Ok(());
    }
    let body = Value::Object(rows).to_string().into_bytes();
    match super::owner::call_seat(
        door,
        Target::Owner,
        Caller::Admin,
        Forwarded {
            method: "PATCH".into(),
            target: "host/settings".into(),
            content_type: Some("application/json".into()),
            body,
            device: None,
            person: None,
            local: false,
            stream: false,
            start: true,
        },
    )
    .await
    {
        answer @ (Answer::Starting | Answer::Down) => Err(answer.into_response()),
        Answer::Reply(200, ..) | Answer::NoSeat => Ok(()),
        // An owner's host that won't take a row never keeps the box behind the door.
        _ => {
            tracing::warn!("door settings not handed to the owner's host");
            Ok(())
        }
    }
}

/// This host's state; on a door, its own rows and the owner's host's others.
async fn answer(st: &MgmtState) -> Response {
    use std::sync::atomic::Ordering;
    let mut own = state(seats_on().await);
    if st.door.is_none() {
        return Json(own).into_response();
    }
    match st.owner_call("GET", "host/settings", None, true).await {
        crate::seats::hosts::Answer::NoSeat => {
            if !clipboard_adopted(st) && apply_adopted_clipboard(&pf_paths::config_dir(), None) {
                st.clipboard_adopted.store(true, Ordering::Release);
            }
            Json(own).into_response()
        }
        crate::seats::hosts::Answer::Reply(200, _, body) => {
            if !clipboard_adopted(st)
                && apply_adopted_clipboard(&pf_paths::config_dir(), Some(&body))
            {
                st.clipboard_adopted.store(true, Ordering::Release);
                own = state(seats_on().await);
            }
            match with_owner_rows(own, &body) {
                Some(merged) => Json(merged).into_response(),
                None => api_error_coded(StatusCode::BAD_GATEWAY, "owner_settings_unreadable"),
            }
        }
        other => other.into_response(),
    }
}

/// The door's rows of `own` and the other rows of the owner's `owner`, in page order. A row is
/// pinned in the owner's `host.env`, so that is the file named.
fn with_owner_rows(own: HostSettingsState, owner: &[u8]) -> Option<Value> {
    let owner: Value = serde_json::from_slice(owner).ok()?;
    let own = serde_json::to_value(own).ok()?;
    let keep = |state: &Value, key: &str, door: bool| -> Vec<Value> {
        state
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|v| {
                let id = v.get("id").unwrap_or(v).as_str().unwrap_or_default();
                door_row(id) == door
            })
            .cloned()
            .collect()
    };
    let mut settings = [
        keep(&own, "settings", true),
        keep(&owner, "settings", false),
    ]
    .concat();
    let page = |row: &Value| {
        let id = row.get("id").and_then(Value::as_str);
        pf_host_config::registry::SETTINGS
            .iter()
            .position(|s| Some(s.id) == id)
    };
    settings.sort_by_key(page);
    let pending = [
        keep(&own, "restart_pending", true),
        keep(&owner, "restart_pending", false),
    ]
    .concat();
    Some(serde_json::json!({
        "settings": settings,
        "restart_pending": pending,
        "env_file": owner.get("env_file").cloned().unwrap_or(Value::Null),
    }))
}

/// Change host settings
///
/// Partial: only the named settings change, and `null` resets one. Every value is checked
/// before anything is written. Applies per setting's `apply`: at once, the next session, or a
/// restart. `tray_autostart` rewrites the tray's autostart entry here.
#[utoipa::path(
    patch,
    path = "/host/settings",
    tag = "host",
    operation_id = "patchHostSettings",
    request_body = HostSettingsPatch,
    responses(
        (status = OK, description = "Stored; the new state", body = HostSettingsState),
        (status = BAD_REQUEST, description = "An unknown setting or a value it does not accept", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "The settings file could not be written", body = ApiError),
    )
)]
pub(crate) async fn patch_host_settings(
    State(st): State<Arc<MgmtState>>,
    ApiJson(patch): ApiJson<HostSettingsPatch>,
) -> Response {
    let door = st.door.is_some();
    let (patch, mut owner): (
        serde_json::Map<String, Value>,
        serde_json::Map<String, Value>,
    ) = patch
        .0
        .into_iter()
        .partition(|(id, _)| !door || door_row(id));
    if let Some(refused) = refused(&patch) {
        return refused;
    }
    let clipboard_mirror = if door {
        patch.get("clipboard").cloned()
    } else {
        None
    };
    if !owner.is_empty() {
        if let Some(clip) = clipboard_mirror {
            owner.insert("clipboard".into(), clip);
        }
        let body = Value::Object(owner).to_string().into_bytes();
        match st
            .owner_call("PATCH", "host/settings", Some(body), true)
            .await
        {
            crate::seats::hosts::Answer::Reply(200, ..) => {}
            crate::seats::hosts::Answer::NoSeat => {
                return super::owner::no_owner(StatusCode::SERVICE_UNAVAILABLE)
            }
            other => return other.into_response(),
        }
    } else if let Some(clip) = clipboard_mirror {
        // Mirror clipboard writes (including `null` resets) to the owner's own host so switching
        // profiles off or removing the package never restores a stale value from before.
        let mut mirror = serde_json::Map::new();
        mirror.insert("clipboard".into(), clip);
        let body = Value::Object(mirror).to_string().into_bytes();
        match st
            .owner_call("PATCH", "host/settings", Some(body), true)
            .await
        {
            crate::seats::hosts::Answer::Reply(200, ..) | crate::seats::hosts::Answer::NoSeat => {}
            other => return other.into_response(),
        }
    }
    save(&st, patch).await
}

/// Why this host won't store `patch`: a row that doesn't apply here (including box-owned Seat
/// default rows on a contract seat host), or a value its row doesn't take. On a door it runs
/// before the owner's host stores any row of the same patch.
fn refused(patch: &serde_json::Map<String, Value>) -> Option<Response> {
    refused_for(patch, pf_paths::seat::role().follows_contract())
}

fn refused_for(patch: &serde_json::Map<String, Value>, follows_contract: bool) -> Option<Response> {
    let find = pf_host_config::registry::find;
    if let Some(id) = patch.keys().find(|id| {
        find(id).is_some_and(|s| {
            !s.available()
                || (follows_contract && pf_host_config::seat_defaults::ROWS.contains(&s.id))
        })
    }) {
        return Some(api_error(
            StatusCode::BAD_REQUEST,
            &format!("{id} does not apply on this host"),
        ));
    }
    let server = patch.get("invite_server").and_then(Value::as_str);
    if server.is_some_and(|s| !s.trim().is_empty() && crate::invites::parse_server(s).is_none()) {
        return Some(api_error_coded(
            StatusCode::BAD_REQUEST,
            "invite_server_invalid",
        ));
    }
    let (id, reason) = patch.iter().find_map(|(id, v)| {
        let reason = find(id)?.validate(v).err().filter(|_| !v.is_null())?;
        Some((id.clone(), reason))
    })?;
    let invalid = pf_host_config::SaveError::Invalid { id, reason };
    Some(api_error(StatusCode::BAD_REQUEST, &invalid.to_string()))
}

/// Store `patch`, which [`refused`] passed, in this host's own file, then answer with the state.
async fn save(st: &MgmtState, patch: serde_json::Map<String, Value>) -> Response {
    use std::sync::atomic::Ordering;
    if patch.is_empty() {
        return answer(st).await;
    }
    let sets_clipboard = patch.contains_key("clipboard");
    {
        let _guard = CLIPBOARD_ADOPT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match pf_host_config::save(&patch) {
            Ok(()) => {}
            Err(e @ pf_host_config::SaveError::Io(_)) => {
                tracing::warn!(error = %e, "host settings not saved");
                return api_error_coded(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "host_settings_not_saved",
                );
            }
            Err(e) => return api_error(StatusCode::BAD_REQUEST, &e.to_string()),
        }
        if sets_clipboard {
            st.clipboard_adopted.store(true, Ordering::Release);
        }
        let include_clipboard = sets_clipboard || clipboard_adopted(st);
        write_seat_defaults_with(&pf_paths::config_dir(), include_clipboard);
    }
    if patch.contains_key("tray_autostart") {
        crate::tray_autostart::apply();
    }
    if let Some(invites) = st.app.invites.get() {
        if patch.contains_key("invite_server") {
            invites.server_changed();
        }
    }
    let ids: Vec<String> = patch.keys().cloned().collect();
    tracing::info!(settings = ?ids, "management API: host settings updated");
    crate::diagnostics::registry().set(crate::diagnostics::catalog::restart_pending());
    crate::events::emit(crate::events::EventKind::SettingsChanged { ids });
    // Seats read their copy within a tick; a grant made in that tick stays until the box restarts.
    #[cfg(target_os = "windows")]
    if patch.contains_key("seat_background_input") {
        crate::windows::background_input::apply();
    }
    answer(st).await
}

/// Hands every seat the box's Seat defaults into `dir`, optionally omitting `clipboard` until
/// an upgraded door finishes adopting the owner's effective value. Returns whether the write
/// succeeded.
pub(crate) fn write_seat_defaults_with(dir: &std::path::Path, include_clipboard: bool) -> bool {
    match pf_host_config::seat_defaults::write_with_clipboard(dir, include_clipboard) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "seat defaults not written");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The seats' copies come from the door's own file, so the door keeps every row they carry.
    #[test]
    fn every_seat_default_is_a_door_row() {
        for id in pf_host_config::seat_defaults::ROWS {
            assert!(pf_host_config::registry::find(id).is_some(), "{id}");
            assert!(door_row(id), "{id}");
        }
        assert!(!door_row("encoder"));
    }

    /// A door shows its own name and discovery, and the owner's host's value for what streams,
    /// pinned in the owner's `host.env`.
    #[test]
    fn a_door_shows_its_own_rows_and_the_owner_s_others() {
        let own = state(SeatsOn::default());
        let mut owner = serde_json::to_value(state(SeatsOn::default())).unwrap();
        for row in owner["settings"].as_array_mut().unwrap() {
            row["title"] = "owner".into();
        }
        owner["restart_pending"] = serde_json::json!(["mdns", "idle_timeout_ms"]);
        owner["env_file"] = "/home/me/.config/punktfunk/host.env".into();
        let merged = with_owner_rows(own, owner.to_string().as_bytes()).unwrap();
        let title = |id: &str| {
            merged["settings"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == id)
                .map(|row| row["title"].clone())
        };
        assert_eq!(title("mdns"), Some("Local discovery".into()));
        assert_eq!(title("host_name"), Some("Host name".into()));
        assert_eq!(title("idle_timeout_ms"), Some("owner".into()));
        assert_eq!(
            merged["restart_pending"],
            serde_json::json!(["idle_timeout_ms"])
        );
        assert_eq!(merged["env_file"], "/home/me/.config/punktfunk/host.env");
    }

    /// A contract seat host hides box-owned Seat default rows and refuses PATCHes to them so a
    /// write on a seat host never answers 200 while changing nothing; the owner's host keeps
    /// accepting them so `hand_door_rows_home` works when switching the door off.
    #[test]
    fn contract_seat_refuses_and_hides_box_owned_clipboard_row() {
        let clip = pf_host_config::registry::find("clipboard").unwrap();
        assert!(!shown_for(clip, SeatsOn::default(), true));
        assert!(shown_for(clip, SeatsOn::default(), false));

        let mut patch = serde_json::Map::new();
        patch.insert("clipboard".into(), Value::String("files".into()));
        let resp = refused_for(&patch, true).expect("contract seat refuses clipboard PATCH");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert!(
            refused_for(&patch, false).is_none(),
            "non-contract host accepts clipboard PATCH"
        );
    }
}
