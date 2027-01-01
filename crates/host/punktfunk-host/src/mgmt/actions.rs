//! `/api/v1/actions` — discovery of what this host can run, filtered per caller, and the
//! id-only invoke. See `design/host-actions.md`. Built-ins: four power actions, `host.update`,
//! `display.next` and `display.release`; later host- or plugin-provided actions reuse these two
//! routes.
//!
//! Admin bearer: both routes, everything permitted. Paired streaming cert: both routes; a
//! power invoke re-reads `effective(fp, now)` and demands `GRANT_POWER`, `host.update` and
//! `display.release` the manage grant (`GRANT_MANAGE_GAMES`), `display.next` the caller's own
//! live session and `GRANT_DISPLAY`. Plugin token: neither.
//!
//! Invoke is a trigger: the id selects a fixed host-side behavior, the body is empty, and no
//! request field reaches the privileged path. Power on accept: `202` → typed `HostPower`
//! close of every session → ~1 s so the reply flushes → act. `host.update` installs the
//! signed release the host's own check offers. `display.next` ends nothing. `display.release`
//! ends no stream: it takes down the screens kept after theirs, which lights the monitors again.
//!
//! On a door, a device's `display.*` is about the host whose seat it plays on: that host's rows
//! stand in the list, and it runs the action as that device. The door has no screen.
//!
//! The manage grant covers upkeep by action id. It never covers pairing, access, plugins,
//! hooks or host settings: those widen access or run new code, and stay the operator's.

use super::auth::{AuthLane, PairedDevice};
use super::display::Kept;
use super::shared::*;
use crate::power::{Availability, PowerVerb};
use crate::session_status::GameSnapshot;
use crate::vdisplay::monitors::PhysicalMonitor;
use axum::Extension;
use std::sync::atomic::{AtomicBool, Ordering};

/// What a built-in runs. Only `Power` takes the power tail (end every session, then act).
#[derive(Clone, Copy)]
enum Verb {
    Power(PowerVerb),
    /// Start the update one click installs ([`invoke_update`]).
    Update,
    /// Move the streamed-monitor pin to the next head ([`next_monitor`]).
    DisplayNext,
    /// Release every kept display ([`invoke_display_release`]).
    DisplayRelease,
}

/// Built-in: a stable id (`<group>.<verb>`; `plugin:<id>:<verb>` is reserved) bound to a
/// fixed executor. The registry is code so a request cannot add to it.
struct Builtin {
    id: &'static str,
    /// English fallback. Clients localize known ids and use this for unknown ones.
    title: &'static str,
    /// Two-press confirm hint. Reboot/shutdown lose state; sleep is reversible.
    danger: bool,
    group: &'static str,
    verb: Verb,
}

const BUILTINS: [Builtin; 7] = [
    Builtin {
        id: "power.sleep",
        title: "Sleep host",
        danger: false,
        group: "power",
        verb: Verb::Power(PowerVerb::Sleep),
    },
    Builtin {
        id: "power.reboot",
        title: "Restart host",
        danger: true,
        group: "power",
        verb: Verb::Power(PowerVerb::Reboot),
    },
    Builtin {
        id: "power.shutdown",
        title: "Shut down host",
        danger: true,
        group: "power",
        verb: Verb::Power(PowerVerb::Shutdown),
    },
    Builtin {
        id: "host.restart",
        title: "Restart Punktfunk",
        danger: true,
        group: "host",
        verb: Verb::Power(PowerVerb::Restart),
    },
    Builtin {
        id: "host.update",
        title: "Update host",
        danger: true,
        group: "host",
        verb: Verb::Update,
    },
    Builtin {
        id: "display.next",
        title: "Next monitor",
        danger: false,
        group: "display",
        verb: Verb::DisplayNext,
    },
    Builtin {
        id: "display.release",
        title: "Release kept screens",
        // Raised while a program would close with its screen ([`list_actions`]).
        danger: false,
        group: "display",
        verb: Verb::DisplayRelease,
    },
];

/// One action as the caller sees it (`GET /actions`).
#[derive(Serialize, Deserialize, ToSchema)]
pub(crate) struct ActionInfo {
    /// Invoke path parameter (`power.sleep`, …).
    #[schema(example = "power.sleep")]
    pub id: String,
    /// Clients localize known ids and fall back to this for unknown ones.
    pub title: String,
    pub group: String,
    /// Double-confirm hint: reboot/shutdown lose state, and so does `display.release` while a
    /// kept screen is a gamescope, whose programs close with it.
    pub danger: bool,
    /// Platform probe. A VM that cannot S3 lists sleep as unavailable rather than a dead switch.
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    /// The id of `unavailable_reason`: the host message `apierr_<code>`. Absent when the reason
    /// is the system's own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_code: Option<String>,
    /// Whether THIS caller may invoke it. Admin: always. Cert: the live `GRANT_POWER` bit for
    /// power, the manage grant for `host.update` and `display.release`, its own live session for
    /// `display.next`.
    pub permitted: bool,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub(crate) struct ActionList {
    pub actions: Vec<ActionInfo>,
}

/// What `display.next` or `display.release` did (`200`). Power actions answer `202` with no body.
#[derive(Serialize, Deserialize, ToSchema)]
pub(crate) struct ActionOutcome {
    /// `display.next`: the connector streamed from now on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(example = "HDMI-A-1")]
    pub monitor: Option<String>,
}

/// Admin always; a paired cert iff its live mask (re-read now — expiry- and edit-aware)
/// carries [`punktfunk_core::quic::GRANT_POWER`]. Any other lane: no.
fn power_permitted(st: &MgmtState, lane: AuthLane, fp: Option<&str>) -> bool {
    match lane {
        AuthLane::Admin => true,
        AuthLane::Cert => fp.is_some_and(|fp| {
            st.native
                .as_ref()
                .and_then(|n| n.effective(fp, crate::clock::unix_secs()))
                .is_some_and(|mask| mask & punktfunk_core::quic::GRANT_POWER != 0)
        }),
        AuthLane::Plugin | AuthLane::Person | AuthLane::PersonVouched | AuthLane::Public => false,
    }
}

/// Whether a paired cert streams a session of its own, not a join onto another's display.
fn streams_own_session(fp: Option<&str>) -> bool {
    fp.is_some_and(crate::session_status::owns_live_session)
}

/// Admin always; a paired cert iff it streams its own session and its live mask carries
/// [`punktfunk_core::quic::GRANT_DISPLAY`]. A device's action writes its own pick, which
/// counts only with that grant.
fn display_permitted(st: &MgmtState, lane: AuthLane, fp: Option<&str>) -> bool {
    match lane {
        AuthLane::Admin => true,
        AuthLane::Cert => {
            streams_own_session(fp)
                && super::downloads::granted(st, fp, punktfunk_core::quic::GRANT_DISPLAY)
        }
        AuthLane::Plugin | AuthLane::Person | AuthLane::PersonVouched | AuthLane::Public => false,
    }
}

/// Admin always; a paired cert iff its live mask carries the manage grant
/// ([`punktfunk_core::quic::GRANT_MANAGE_GAMES`]). Any other lane: no.
fn manage_permitted(st: &MgmtState, lane: AuthLane, fp: Option<&str>) -> bool {
    match lane {
        AuthLane::Admin => true,
        AuthLane::Cert => {
            super::downloads::granted(st, fp, punktfunk_core::quic::GRANT_MANAGE_GAMES)
        }
        AuthLane::Plugin | AuthLane::Person | AuthLane::PersonVouched | AuthLane::Public => false,
    }
}

/// Why `caller` may not release what is kept, if so. `None` is the console, which always may.
/// A gamescope closes its programs, and a game another device left there isn't `caller`'s to end.
fn release_refused(kept: Kept, games: &[GameSnapshot], caller: Option<&str>) -> Option<Code> {
    caller?;
    let anothers = |g: &GameSnapshot| {
        matches!(g.state, "grace" | "detached")
            && !crate::gamelease::launched_by(g.launched_by.as_deref(), caller)
    };
    (kept == Kept::Programs && games.iter().any(anothers))
        .then_some(Code("display_release_other_game"))
}

/// The device [`release_refused`] judges: a paired cert's, never the console.
fn releasing_device(lane: AuthLane, fp: Option<&str>) -> Option<String> {
    (lane != AuthLane::Admin).then(|| fp.unwrap_or_default().to_string())
}

/// Platform probe per verb. Blocking (logind D-Bus, compositor IPC): call it off the worker.
fn probe(verb: Verb, kept: Kept, caller: Option<&str>) -> Availability {
    match verb {
        Verb::Power(v) if crate::power::supported() => crate::power::probe(v),
        Verb::Power(_) => Availability::refused(POWER_UNSUPPORTED.0),
        // Listed only while an update is on offer ([`list_actions`]), and then it can run.
        Verb::Update => Availability::yes(),
        Verb::DisplayNext => match next_monitor_target(caller) {
            Ok(_) => Availability::yes(),
            Err(said) => Availability::refused(said.0),
        },
        Verb::DisplayRelease => {
            match release_refused(kept, &crate::session_status::games(), caller) {
                None => Availability::yes(),
                Some(said) => Availability::refused(said.0),
            }
        }
    }
}

/// Whether `verb` has a row now: none for an update this host can't start (none is out, or it
/// updates by a command), and none for a release with no screen kept.
fn listed(verb: Verb, update_offered: bool, kept: Kept) -> bool {
    match verb {
        Verb::Update => update_offered,
        Verb::DisplayRelease => kept != Kept::Nothing,
        Verb::Power(_) | Verb::DisplayNext => true,
    }
}

/// What a power action answers on a host with no power backend.
const POWER_UNSUPPORTED: Code = Code("host_power_unsupported");

/// The enabled, unmanaged head after `current` in `(x, y, connector)` order, wrapping; the
/// first one when `current` is not among them. A head in `taken`, which another device
/// streams, is passed over. `None` below two: nothing to switch to.
fn next_monitor(heads: &[PhysicalMonitor], current: &str, taken: &[String]) -> Option<String> {
    let free = |m: &&PhysicalMonitor| {
        let is = |c: &String| c.eq_ignore_ascii_case(&m.connector);
        m.connector.eq_ignore_ascii_case(current) || !taken.iter().any(is)
    };
    let on = heads.iter().filter(|m| m.enabled && !m.managed);
    let mut heads: Vec<&PhysicalMonitor> = on.filter(free).collect();
    if heads.len() < 2 {
        return None;
    }
    heads.sort_by(|a, b| (a.x, a.y, &a.connector).cmp(&(b.x, b.y, &b.connector)));
    let at = heads
        .iter()
        .position(|m| m.connector.eq_ignore_ascii_case(current));
    let next = at.map_or(0, |i| (i + 1) % heads.len());
    Some(heads[next].connector.clone())
}

/// `(current, next)` for `display.next`, or the user-facing reason it is unavailable.
///
/// The env pin outranks every stored screen, so a write would not take effect under it.
/// `current` is the monitor the caller moves off: the one a device's own stream mirrors, the
/// stored host-wide one for the console. `heads` runs only once there is one: a host that
/// streams no monitor pays no compositor IPC. `taken` are the heads other devices stream.
fn plan_display_next(
    env_pin: Option<&str>,
    current: Option<String>,
    heads: impl FnOnce() -> anyhow::Result<Vec<PhysicalMonitor>>,
    taken: &[String],
) -> Result<(String, String), Code> {
    if env_pin.is_some() {
        return Err(Code("display_next_fixed_by_settings"));
    }
    let current = current.ok_or(Code("display_next_virtual"))?;
    let heads = heads().map_err(|_| Code("display_next_monitors_unread"))?;
    let next = next_monitor(&heads, &current, taken);
    Ok((current, next.ok_or(Code("display_next_no_other_monitor"))?))
}

/// [`plan_display_next`] on this host for `caller`, a device by its fingerprint or the
/// console. Blocking: one monitor-list IPC when there is a monitor to move off.
fn next_monitor_target(caller: Option<&str>) -> Result<(String, String), Code> {
    if !cfg!(any(
        target_os = "linux",
        target_os = "windows",
        target_os = "macos"
    )) {
        return Err(NO_MIRROR);
    }
    let (current, taken) = match caller {
        Some(device) => crate::vdisplay::streamed_by(device),
        None => {
            let policy = crate::vdisplay::policy::prefs().get();
            let pin = policy.screen_for(None, false);
            let pin = pin.and_then(crate::vdisplay::policy::DisplayTarget::into_monitor);
            (pin, Vec::new())
        }
    };
    plan_display_next(
        pf_host_config::config().capture_monitor.as_deref(),
        current,
        host_monitors,
        &taken,
    )
}

/// What `display.next` answers on a host with no mirror backend.
const NO_MIRROR: Code = Code("display_next_unsupported");

/// The heads `display.next` cycles through.
fn host_monitors() -> anyhow::Result<Vec<crate::vdisplay::monitors::PhysicalMonitor>> {
    #[cfg(windows)]
    {
        crate::vdisplay::monitors::list_windows()
    }
    #[cfg(not(windows))]
    {
        crate::vdisplay::detect().and_then(crate::vdisplay::monitors::list)
    }
}

/// List host actions
///
/// Per-caller view: platform availability plus whether this caller may invoke each one.
/// Admin: everything permitted. Paired cert: power per the device's live Host-power grant,
/// `host.update` per its Manage-host grant, `display.next` while the device streams a session
/// of its own and may choose its screen, `display.release` per its Manage-host grant.
/// `host.update` is listed only while a newer release is out and this install updates in one
/// click, `display.release` only while a screen is kept after its stream. Unknown ids still
/// render with the server-supplied title.
#[utoipa::path(
    get,
    path = "/actions",
    tag = "actions",
    operation_id = "listActions",
    responses(
        (status = OK, description = "The actions, per-caller", body = ActionList),
        (status = UNAUTHORIZED, description = "Missing or invalid credentials", body = ApiError),
    )
)]
pub(crate) async fn list_actions(
    State(st): State<Arc<MgmtState>>,
    Extension(lane): Extension<AuthLane>,
    device: Option<Extension<PairedDevice>>,
) -> Result<Json<ActionList>, Response> {
    let fp = device.as_ref().map(|e| e.0 .0.as_str());
    let power = power_permitted(&st, lane, fp);
    let manage = manage_permitted(&st, lane, fp);
    let display = display_permitted(&st, lane, fp);
    let update_offered = super::update::one_click_offer(&st).await.is_some();
    // D-Bus and compositor round trips — off the async worker, all of them in one hop.
    let caller = releasing_device(lane, fp);
    let (kept, probed) = blocking("action_check", move || {
        let kept = super::display::kept();
        let probed = BUILTINS.map(|b| probe(b.verb, kept, caller.as_deref()));
        (kept, probed)
    })
    .await?;
    let seat_rows = super::owner::ask_its_seat(&st, fp, "GET", "actions".into())
        .await
        .map(screen_rows);
    let own_screens = seat_rows.is_none();
    let actions = BUILTINS
        .iter()
        .zip(probed)
        .filter(|(b, _)| listed(b.verb, update_offered, kept))
        .filter(|(b, _)| own_screens || !on_screens(b.verb))
        .map(|(b, avail)| ActionInfo {
            id: b.id.into(),
            title: b.title.into(),
            group: b.group.into(),
            danger: b.danger || (matches!(b.verb, Verb::DisplayRelease) && kept == Kept::Programs),
            available: avail.available,
            unavailable_reason: avail
                .reason
                .or_else(|| avail.code.map(|code| ApiError::coded(code).error)),
            unavailable_code: avail.code.map(str::to_string),
            permitted: match b.verb {
                Verb::Power(_) => power,
                Verb::Update | Verb::DisplayRelease => manage,
                Verb::DisplayNext => display,
            },
        })
        .chain(seat_rows.into_iter().flatten())
        .collect();
    Ok(Json(ActionList { actions }))
}

/// Whether `verb` acts on the screens of the host a device plays on.
fn on_screens(verb: Verb) -> bool {
    match verb {
        Verb::DisplayNext | Verb::DisplayRelease => true,
        Verb::Power(_) | Verb::Update => false,
    }
}

/// The screen actions in a seat host's list. None when it didn't answer with one.
fn screen_rows(answer: crate::seats::hosts::Answer) -> Vec<ActionInfo> {
    let crate::seats::hosts::Answer::Reply(200, _, body) = answer else {
        return Vec::new();
    };
    let Ok(ActionList { mut actions }) = serde_json::from_slice(&body) else {
        return Vec::new();
    };
    actions.retain(|a| BUILTINS.iter().any(|b| b.id == a.id && on_screens(b.verb)));
    actions
}

/// One action in flight host-wide (`409` otherwise). The actions end the conversation, so
/// this is all the rate limiting v1 needs.
static IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// Once per (fingerprint, action) per boot — a retrying client must not turn the host log
/// into the DoS (`GrantDrops`). `grant` names what the device's access lacks.
fn log_denial_once(fp: &str, action: &str, device: &str, grant: &str) {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static LOGGED: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();
    let mut set = LOGGED
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if set.insert((fp.to_string(), action.to_string())) {
        tracing::info!(
            device,
            fingerprint = fp,
            action,
            grant,
            "host action denied: the device's access lacks the grant (further denials of \
             this pair are silent this boot)"
        );
    }
}

/// Invoke a host action
///
/// Id-only, empty body: nothing in the request reaches the privileged path. Power actions
/// answer `202`, end every session (typed HostPower close), wait ~1 s so this response
/// flushes, then act; paired-cert callers need Host power and are `409` while another
/// device's session is live or a seat host doesn't answer, the admin console never is. One
/// power action at a time.
/// `host.update` answers `202` and starts the update the host's own check offers, which ends
/// every stream when the host restarts; a paired cert needs Manage host and is `409` while
/// another device's session is live. Progress and outcome are on `GET /update/status`.
/// `display.next` answers `200` with the monitor now streamed and ends nothing; a paired
/// cert needs a live session of its own and the Choose-its-screen grant.
/// `display.release` answers `200` once every screen kept after its stream is gone and the
/// monitors it turned off are back; no stream ends. A paired cert needs Manage host and is
/// `409` while that would close a game another device left running.
#[utoipa::path(
    post,
    path = "/actions/{id}",
    tag = "actions",
    operation_id = "invokeAction",
    params(("id" = String, Path, description = "Action id (`power.sleep`, `power.reboot`, `power.shutdown`, `host.restart`, `host.update`, `display.next`, `display.release`)")),
    responses(
        (status = OK, description = "Done: the monitor streamed from now on (`display.next`), or the kept screens are released (`display.release`)", body = ActionOutcome),
        (status = ACCEPTED, description = "Accepted — sessions are being ended and the action follows in about a second; for `host.update`, the update has started"),
        (status = FORBIDDEN, description = "This caller's access does not include this action (no Host power grant; for `host.update` and `display.release`, no Manage host grant; for `display.next`, no live session of its own or no Choose-its-screen grant)", body = ApiError),
        (status = NOT_FOUND, description = "Unknown action id", body = ApiError),
        (status = CONFLICT, description = "Refused: an action is already in flight, another device's session is live or a seat host doesn't answer (cert lane), the platform said no (a foreign sleep inhibitor, a second local user, a single monitor, a Mac host asked to restart or shut down, …), `host.update` has nothing to install or no one-click update on this install, or `display.release` would close another device's game (cert lane)", body = ApiError),
        (status = NOT_IMPLEMENTED, description = "This host platform has no power executor: neither Linux, Windows nor macOS", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "`display.next` could not store the new monitor", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid credentials", body = ApiError),
    )
)]
pub(crate) async fn invoke_action(
    State(st): State<Arc<MgmtState>>,
    Extension(lane): Extension<AuthLane>,
    device: Option<Extension<PairedDevice>>,
    Path(id): Path<String>,
) -> Response {
    let Some(builtin) = BUILTINS.iter().find(|b| b.id == id) else {
        return api_error(StatusCode::NOT_FOUND, "unknown action id");
    };
    let fp = device.as_ref().map(|e| e.0 .0.as_str());
    if on_screens(builtin.verb) {
        let route = format!("actions/{}", builtin.id);
        if let Some(answer) = super::owner::ask_its_seat(&st, fp, "POST", route).await {
            return answer.into_response();
        }
    }
    let device = fp.and_then(|fp| {
        st.native.as_ref().and_then(|n| {
            n.list()
                .into_iter()
                .find(|c| c.fingerprint.eq_ignore_ascii_case(fp))
                .map(|c| crate::events::DeviceRef {
                    name: c.name,
                    fingerprint: c.fingerprint,
                    plane: crate::events::Plane::Native,
                })
        })
    });
    let verb = match builtin.verb {
        Verb::Power(verb) => verb,
        Verb::Update => return invoke_update(&st, builtin.id, lane, fp, device).await,
        Verb::DisplayNext => return invoke_display_next(&st, builtin.id, lane, fp, device).await,
        Verb::DisplayRelease => {
            return invoke_display_release(&st, builtin.id, lane, fp, device).await
        }
    };
    if !power_permitted(&st, lane, fp) {
        let device_name = device.as_ref().map(|d| d.name.as_str()).unwrap_or("");
        log_denial_once(fp.unwrap_or(""), builtin.id, device_name, "Host power");
        return api_error_coded(StatusCode::FORBIDDEN, "device_not_allowed_host_power");
    }
    if !crate::power::supported() {
        return api_error_coded(StatusCode::NOT_IMPLEMENTED, POWER_UNSUPPORTED.0);
    }
    if let Some(busy) = busy_with_another_device(&st, lane, fp).await {
        return busy;
    }
    let avail = match blocking("power_check", move || crate::power::probe(verb)).await {
        Ok(avail) => avail,
        Err(resp) => return resp,
    };
    if !avail.available {
        return match (avail.code, avail.reason) {
            (Some(code), _) => api_error_coded(StatusCode::CONFLICT, code),
            (None, reason) => api_error(
                StatusCode::CONFLICT,
                reason.as_deref().unwrap_or("the platform said no"),
            ),
        };
    }
    if IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return api_error_coded(StatusCode::CONFLICT, "host_action_in_flight");
    }
    let invoker = device
        .as_ref()
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "the host console".into());
    tracing::info!(action = builtin.id, invoked_by = %invoker, "host action accepted");
    crate::events::emit(crate::events::EventKind::ActionInvoked {
        id: builtin.id.into(),
        device: device.clone(),
        outcome: "accepted".into(),
    });
    // 202 must flush before the NIC goes away. Typed close now; quit-flavored stop catches
    // anonymous sessions; the compat plane tears down on its own path.
    let id_owned: String = builtin.id.into();
    let app = st.app.clone();
    let shared = st.clone();
    tokio::spawn(async move {
        // A restart-class setting may be the owner's host's: on a door, that host restarts
        // first. Its runner starts it over; nothing waits on it.
        if verb == PowerVerb::Restart {
            let _ = shared
                .owner_call("POST", "actions/host.restart", None, false)
                .await;
        }
        crate::power::set_closing(true);
        crate::session_status::stop_all_quit();
        let _ = app.gs.quit_session("host power action");
        // Seat hosts run their own sessions and never hear this close. A process restart leaves
        // them standing. A supervisor that doesn't answer must not hold the action back.
        if verb != PowerVerb::Restart {
            let ended = tokio::task::spawn_blocking(crate::seats::end_all_sessions);
            let _ = tokio::time::timeout(SEATS_END_BUDGET, ended).await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        // Displays first: going under on a still-up display is not a transient.
        drain_displays().await;
        // Drop our suspend veto before asking logind — we never hold -ignore-inhibit rights.
        crate::sleep_inhibit::release_now();
        let outcome = tokio::task::spawn_blocking(move || crate::power::act(verb))
            .await
            .unwrap_or_else(|e| Err(format!("executor task panicked: {e}")));
        match outcome {
            // Reboot/shutdown ends this process shortly; sleep resumes here on wake.
            Ok(()) => tracing::info!(action = %id_owned, "host power action handed to the OS"),
            Err(e) => {
                tracing::warn!(action = %id_owned, error = %e, "host power action failed");
                crate::events::emit(crate::events::EventKind::ActionInvoked {
                    id: id_owned,
                    device,
                    outcome: format!("failed: {e}"),
                });
            }
        }
        crate::power::set_closing(false);
        IN_FLIGHT.store(false, Ordering::SeqCst);
    });
    StatusCode::ACCEPTED.into_response()
}

/// The `409` for a paired cert while another device streams, else `None`. The caller's own
/// session never blocks it, and the admin lane is never blocked. A GameStream stream is always
/// another device: its cert is never native. On a box with seats, a stream on any seat host
/// counts, and so does a seat that doesn't answer.
async fn busy_with_another_device(
    st: &MgmtState,
    lane: AuthLane,
    fp: Option<&str>,
) -> Option<Response> {
    if lane != AuthLane::Cert {
        return None;
    }
    let fp_hex = fp.unwrap_or("").to_string();
    let others_native = crate::session_status::other_client_live(&fp_hex);
    let gamestream = st.app.gs.streaming.load(Ordering::SeqCst);
    let on_seat = match blocking("seat_check", move || {
        crate::seats::other_client_on_a_seat(&fp_hex)
    })
    .await
    {
        Ok(busy) => busy,
        Err(resp) => return Some(resp),
    };
    (others_native || gamestream || on_seat)
        .then(|| api_error_coded(StatusCode::CONFLICT, "host_power_busy_other_device"))
}

/// `host.update`: start the update one click installs, as **Update now** does in the console.
/// The host restarts at the end, which ends every stream, so a paired cert is refused while
/// another device streams. The update job is its own in-flight guard, not [`IN_FLIGHT`].
async fn invoke_update(
    st: &MgmtState,
    id: &'static str,
    lane: AuthLane,
    fp: Option<&str>,
    device: Option<crate::events::DeviceRef>,
) -> Response {
    if !manage_permitted(st, lane, fp) {
        let device_name = device.as_ref().map(|d| d.name.as_str()).unwrap_or("");
        log_denial_once(fp.unwrap_or(""), id, device_name, "Manage host");
        return api_error_coded(StatusCode::FORBIDDEN, "device_not_allowed_to_manage_host");
    }
    if let Some(busy) = busy_with_another_device(st, lane, fp).await {
        return busy;
    }
    if let Some(refusal) = super::update::start_for_action(st).await {
        return refusal;
    }
    let invoker = device
        .as_ref()
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "the host console".into());
    tracing::info!(action = id, invoked_by = %invoker, "host update started");
    crate::events::emit(crate::events::EventKind::ActionInvoked {
        id: id.into(),
        device,
        outcome: "accepted".into(),
    });
    StatusCode::ACCEPTED.into_response()
}

/// `display.next`: store the next head, as a device's own pick or as the console's host-wide
/// screen. The write is screen news, which moves each live mirror that follows it
/// ([`crate::vdisplay::Followed`]). Ends nothing, so none of the power tail (live-device `409`,
/// [`IN_FLIGHT`], session close) applies.
async fn invoke_display_next(
    st: &MgmtState,
    id: &'static str,
    lane: AuthLane,
    fp: Option<&str>,
    device: Option<crate::events::DeviceRef>,
) -> Response {
    let streaming = lane == AuthLane::Admin || (lane == AuthLane::Cert && streams_own_session(fp));
    if !streaming {
        return api_error_coded(StatusCode::FORBIDDEN, "display_next_not_streaming");
    }
    if !display_permitted(st, lane, fp) {
        return super::display::screen_choice_refused();
    }
    if !cfg!(any(
        target_os = "linux",
        target_os = "windows",
        target_os = "macos"
    )) {
        return api_error_coded(StatusCode::NOT_IMPLEMENTED, NO_MIRROR.0);
    }
    let caller = releasing_device(lane, fp);
    let switched = blocking("monitor_switch", move || {
        let caller = caller.as_deref();
        let (from, to) = next_monitor_target(caller).map_err(|r| (StatusCode::CONFLICT, r))?;
        let next = crate::vdisplay::policy::DisplayTarget::Monitor(to.clone());
        let store = |p: &mut crate::vdisplay::policy::DisplayPolicy| match caller {
            Some(device) => {
                let row = p.clients.entry(device.to_ascii_lowercase()).or_default();
                row.set_device_pick(Some(next), None);
            }
            None => p.screen = Some(next),
        };
        super::display::write_with(store).map_err(|e| {
            tracing::warn!(error = %format!("{e:#}"), "streamed monitor not saved");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Code("display_next_not_saved"),
            )
        })?;
        Ok::<_, (StatusCode, Code)>((from, to))
    })
    .await;
    let (from, to) = match switched {
        Ok(Ok(pair)) => pair,
        Ok(Err((status, said))) => return api_error_coded(status, said.0),
        Err(resp) => return resp,
    };
    let invoker = device
        .as_ref()
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "the host console".into());
    tracing::info!(action = id, %from, %to, invoked_by = %invoker, "next monitor stored");
    crate::events::emit(crate::events::EventKind::ActionInvoked {
        id: id.into(),
        device,
        outcome: "accepted".into(),
    });
    Json(ActionOutcome { monitor: Some(to) }).into_response()
}

/// `display.release`: release every kept display, as **Release all kept screens** does in the
/// console. A streamed display stays, so another device's stream is no reason to refuse.
async fn invoke_display_release(
    st: &MgmtState,
    id: &'static str,
    lane: AuthLane,
    fp: Option<&str>,
    device: Option<crate::events::DeviceRef>,
) -> Response {
    if !manage_permitted(st, lane, fp) {
        let device_name = device.as_ref().map(|d| d.name.as_str()).unwrap_or("");
        log_denial_once(fp.unwrap_or(""), id, device_name, "Manage host");
        return api_error_coded(StatusCode::FORBIDDEN, "device_not_allowed_to_manage_host");
    }
    let caller = releasing_device(lane, fp);
    let done = blocking("display_release", move || {
        let games = crate::session_status::games();
        match release_refused(super::display::kept(), &games, caller.as_deref()) {
            Some(said) => Err(said),
            None => Ok(super::display::release_kept(None)),
        }
    })
    .await;
    let released = match done {
        Ok(Ok(released)) => released,
        Ok(Err(said)) => return api_error_coded(StatusCode::CONFLICT, said.0),
        Err(resp) => return resp,
    };
    let invoker = device
        .as_ref()
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "the host console".into());
    tracing::info!(action = id, released, invoked_by = %invoker, "kept displays released");
    crate::events::emit(crate::events::EventKind::ActionInvoked {
        id: id.into(),
        device,
        outcome: "accepted".into(),
    });
    // 200 with a body, not 204: the Apple client takes only 200 and 202 for a success.
    Json(ActionOutcome { monitor: None }).into_response()
}

/// How long a power action waits for the seats' sessions to end.
const SEATS_END_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// Wait for signaled sessions to drop their virtual displays before going under anyway.
/// Longer than the handshake's release grace (`RELEASE_CAP` in `native/handshake.rs`), short
/// enough a wedged teardown cannot strand the sleep.
const DISPLAY_DRAIN_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);
const DISPLAY_DRAIN_TICK: std::time::Duration = std::time::Duration::from_millis(100);

/// Lingering slots to release now, and how many displays we are still waiting on. Pinned
/// displays are exempt from both — see [`drain_displays`]. Pure so the exemption is
/// testable; the registry is a process global.
fn drain_plan<'a>(displays: impl Iterator<Item = (&'a str, u64)>) -> (Vec<u64>, usize) {
    let (mut release, mut waiting) = (Vec::new(), 0usize);
    for (state, slot) in displays {
        match state {
            "lingering" => {
                release.push(slot);
                waiting += 1;
            }
            // Active = still tearing down; wait. Pinned = deliberate; leave it.
            "pinned" => {}
            _ => waiting += 1,
        }
    }
    (release, waiting)
}

/// Tear virtual displays down before the box goes under.
///
/// [`crate::session_status::stop_all_quit`] marks teardown deliberate so the display should
/// skip linger, but that drop is async and the 1 s reply-flush grace is shorter than the
/// `RELEASE_CAP` the same wait gets in `native/handshake.rs`.
///
/// Going under on a still-up display is not a transient. The linger deadline is
/// `std::time::Instant`; on Linux that clock does not advance while suspended, so the box
/// wakes with the stale display standing and its window unspent.
///
/// [`crate::vdisplay::registry::release`] refuses ACTIVE displays, so the poll is the wait:
/// each tick sweeps `lingering`, and we return once nothing but pinned displays is left.
///
/// A pinned display stays: `KeepAlive::Forever` means until host shutdown or
/// `POST /display/release`, and a gamescope is pinned while a game left running runs in it.
/// Force-releasing it here would kill that game on every sleep.
async fn drain_displays() {
    let deadline = std::time::Instant::now() + DISPLAY_DRAIN_BUDGET;
    loop {
        let snap = crate::vdisplay::registry::snapshot();
        let (release, waiting) =
            drain_plan(snap.displays.iter().map(|d| (d.state.as_str(), d.slot)));
        let pinned = snap.displays.len() - waiting;
        if waiting == 0 {
            if pinned > 0 {
                tracing::info!(
                    pinned,
                    "pinned display(s) left standing across the power action (keep-alive is \
                     `forever`, or a game runs) — free them with POST /display/release if a \
                     wake lands dark"
                );
            }
            return;
        }
        // Before the release so a slot that refuses to clear cannot spin past the budget.
        if std::time::Instant::now() >= deadline {
            tracing::warn!(
                displays = waiting,
                "virtual display(s) still up at the power-action budget — going under anyway; \
                 a wake may land on a stale display"
            );
            return;
        }
        if !release.is_empty() {
            // `release` tears the display down inline (gamescope + topology/DPMS restore), so
            // not on a runtime worker — same reason `power::act` is spawned blocking.
            let _ = tokio::task::spawn_blocking(move || {
                for slot in release {
                    crate::vdisplay::registry::release(Some(slot));
                }
            })
            .await;
        }
        tokio::time::sleep(DISPLAY_DRAIN_TICK).await;
    }
}

#[cfg(test)]
mod tests {
    use super::{
        drain_displays, drain_plan, listed, next_monitor, plan_display_next, release_refused, Kept,
        Verb, DISPLAY_DRAIN_BUDGET,
    };
    use crate::vdisplay::monitors::PhysicalMonitor;

    fn head(connector: &str, x: i32, enabled: bool, managed: bool) -> PhysicalMonitor {
        PhysicalMonitor {
            connector: connector.into(),
            description: connector.into(),
            width: 1920,
            height: 1080,
            refresh_mhz: 60_000,
            x,
            y: 0,
            scale: 1.0,
            primary: false,
            enabled,
            extent: None,
            managed,
        }
    }

    /// Left to right by origin whatever order the compositor listed them in, wrapping at the end.
    /// A disabled head and one of our own virtual outputs are never a target.
    #[test]
    fn next_monitor_walks_real_heads_left_to_right_and_wraps() {
        let heads = [
            head("HDMI-A-1", 3840, true, false),
            head("Virtual-1", 5760, true, true),
            head("DP-1", 0, true, false),
            head("DP-2", 1920, false, false),
            head("DP-3", 1920, true, false),
        ];
        assert_eq!(next_monitor(&heads, "DP-1", &[]).as_deref(), Some("DP-3"));
        assert_eq!(
            next_monitor(&heads, "dp-3", &[]).as_deref(),
            Some("HDMI-A-1")
        );
        assert_eq!(
            next_monitor(&heads, "HDMI-A-1", &[]).as_deref(),
            Some("DP-1")
        );
        assert_eq!(
            next_monitor(&heads, "DP-2", &[]).as_deref(),
            Some("DP-1"),
            "a pin on a head that is off moves to the first real one"
        );
    }

    #[test]
    fn next_monitor_needs_two_real_heads() {
        let one = [
            head("DP-1", 0, true, false),
            head("DP-2", 1920, false, false),
        ];
        assert_eq!(next_monitor(&one, "DP-1", &[]), None);
        assert_eq!(next_monitor(&[], "DP-1", &[]), None);
    }

    /// Offered only while sessions mirror a monitor the action can move: a stored pin, no env
    /// pin over it, and a second head. An unpinned host never pays the compositor round trip.
    #[test]
    fn display_next_is_offered_only_for_a_stored_pin_with_a_second_head() {
        let two = || {
            Ok(vec![
                head("DP-1", 0, true, false),
                head("DP-2", 1920, true, false),
            ])
        };
        assert_eq!(
            plan_display_next(None, Some("DP-1".into()), two, &[]),
            Ok(("DP-1".into(), "DP-2".into()))
        );
        assert!(
            plan_display_next(Some("DP-1"), Some("DP-1".into()), two, &[]).is_err(),
            "the env pin outranks the policy, so writing it would change nothing"
        );
        assert!(
            plan_display_next(
                None,
                None,
                || -> anyhow::Result<Vec<PhysicalMonitor>> {
                    panic!("an unpinned host must not list monitors")
                },
                &[]
            )
            .is_err(),
            "a virtual-display host has nothing to switch"
        );
        assert!(plan_display_next(
            None,
            Some("DP-1".into()),
            || Ok(vec![head("DP-1", 0, true, false)]),
            &[]
        )
        .is_err());
        assert!(plan_display_next(
            None,
            Some("DP-1".into()),
            || Err(anyhow::anyhow!("no kwin")),
            &[]
        )
        .is_err());
    }

    /// A head another device streams is passed over, and the caller's own is where it counts
    /// from. With every other head taken there is none to move to.
    #[test]
    fn display_next_passes_over_a_head_another_device_streams() {
        let three = [
            head("DP-1", 0, true, false),
            head("DP-2", 1920, true, false),
            head("DP-3", 3840, true, false),
        ];
        let taken = |c: &[&str]| c.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        let next = |current, taken: &[String]| next_monitor(&three, current, taken);
        assert_eq!(next("DP-1", &taken(&["dp-2"])), Some("DP-3".into()));
        assert_eq!(next("DP-3", &taken(&["DP-2"])), Some("DP-1".into()));
        assert_eq!(
            next("DP-1", &taken(&["DP-1"])),
            Some("DP-2".into()),
            "its own"
        );
        assert_eq!(next("DP-1", &taken(&["DP-2", "DP-3"])), None);
    }

    /// A release that would close a game is refused only when another device left that game.
    #[test]
    fn a_release_never_closes_another_devices_game() {
        let game = |state, by: Option<&str>| crate::session_status::GameSnapshot {
            session_id: None,
            client: "guest".into(),
            app_id: Some("steam:570".into()),
            title: "Dota 2".into(),
            store: None,
            plane: crate::events::Plane::Native,
            state,
            awaiting_window: false,
            trackable: true,
            grace_remaining_s: None,
            launched_by: by.map(str::to_string),
            outcome: None,
        };
        let refused = |kept, g, caller| release_refused(kept, &[g], caller).is_some();
        let (me, them) = (Some("aaaa01"), Some("bbbb02"));
        for state in ["detached", "grace"] {
            assert!(refused(Kept::Programs, game(state, them), me), "{state}");
            assert!(refused(Kept::Programs, game(state, None), me), "{state}");
            assert!(!refused(Kept::Programs, game(state, me), me), "my own");
            assert!(!refused(Kept::Programs, game(state, them), None), "console");
            assert!(!refused(Kept::Screens, game(state, them), me), "plays on");
        }
        assert!(
            !refused(Kept::Programs, game("running", them), me),
            "a streamed screen is not released"
        );
    }

    #[test]
    fn a_release_is_listed_only_while_a_screen_is_kept() {
        assert!(!listed(Verb::DisplayRelease, true, Kept::Nothing));
        assert!(listed(Verb::DisplayRelease, false, Kept::Screens));
        assert!(listed(Verb::DisplayRelease, false, Kept::Programs));
        assert!(!listed(Verb::Update, false, Kept::Screens));
    }

    /// No display registered: drain must cost nothing. An inverted emptiness check would
    /// add the whole budget to every power action.
    #[tokio::test]
    async fn drain_displays_returns_at_once_when_no_display_is_up() {
        let t0 = std::time::Instant::now();
        drain_displays().await;
        assert!(
            t0.elapsed() < DISPLAY_DRAIN_BUDGET / 2,
            "drain burned the budget with no displays up: {:?}",
            t0.elapsed()
        );
    }

    #[test]
    fn lingering_is_released_active_is_waited_out_pinned_is_left_alone() {
        let (release, waiting) =
            drain_plan([("lingering", 1u64), ("active", 2), ("pinned", 3)].into_iter());
        assert_eq!(release, vec![1], "only a lingering display is released");
        assert_eq!(
            waiting, 2,
            "active + lingering are waited on, pinned is not"
        );
    }

    /// Force-releasing a pin would kill the nested gamescope session and its game on every
    /// sleep. A box with only pinned displays must drain clean, releasing none of them.
    #[test]
    fn a_pinned_only_box_drains_clean_and_releases_nothing() {
        let (release, waiting) = drain_plan([("pinned", 7u64), ("pinned", 8)].into_iter());
        assert!(release.is_empty(), "a pin must survive a power action");
        assert_eq!(waiting, 0, "pinned displays must not hold the drain open");
    }
}
