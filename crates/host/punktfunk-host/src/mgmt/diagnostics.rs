//! HTTP handlers for [`crate::diagnostics`].
//!
//! `GET /diagnostics` returns the last report; `POST /diagnostics/refresh` re-runs
//! probes. Both are absent from `auth::plugin_may_access` and `cert_may_access`:
//! the body names users, groups, and device nodes. Pin: `mgmt::tests` lane matrix.
//! On a door both carry the owner's host's verdicts too ([`with_owner`]).
//! `GET /diagnostics/export` is the same lane: a zip of every log the host can read.

use super::auth::AuthLane;
use super::owner::call_seat;
use super::shared::*;
use crate::diagnostics::{CheckSource, DiagnosticsReport};
use crate::log_capture::{LogEntry, LogPage, MAX_PAGE};
use crate::seats::hosts::{Answer, Forwarded, Target};
use crate::seats::Caller;
use crate::telemetry::export::{self, Export};
use axum::Extension;

/// Last cached health report
///
/// Probes run at startup and on `POST /diagnostics/refresh`.
#[utoipa::path(
    get,
    path = "/diagnostics",
    tag = "diagnostics",
    operation_id = "getDiagnostics",
    responses(
        (status = OK, description = "The current verdicts, worst-first", body = DiagnosticsReport),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
    )
)]
pub(crate) async fn get_diagnostics(State(st): State<Arc<MgmtState>>) -> Json<DiagnosticsReport> {
    let own = crate::diagnostics::registry().report();
    Json(with_owner(&st, own, "GET", "diagnostics").await)
}

/// Re-run every probe
///
/// Returns the new report. Poll GET; membership and udev rules only change
/// after the operator changes them.
#[utoipa::path(
    post,
    path = "/diagnostics/refresh",
    tag = "diagnostics",
    operation_id = "refreshDiagnostics",
    responses(
        (status = OK, description = "The refreshed verdicts, worst-first", body = DiagnosticsReport),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
    )
)]
pub(crate) async fn refresh_diagnostics(
    State(st): State<Arc<MgmtState>>,
) -> Json<DiagnosticsReport> {
    // Probes `stat` sysfs and shell out to `id`; NSS on a remote directory can block.
    let report = tokio::task::spawn_blocking(|| {
        let reg = crate::diagnostics::registry();
        reg.run_all(CheckSource::Refresh);
        reg.report()
    })
    .await
    .unwrap_or_else(|_| crate::diagnostics::registry().report());
    Json(with_owner(&st, report, "POST", "diagnostics/refresh").await)
}

/// `own`, merged on a door with what the owner's host answers to `method` `path`. The door opens
/// no device and runs no plugin, so the owner's host is where those checks mean anything. The
/// door's alone while that host is down; asking never starts the owner's session.
async fn with_owner(
    st: &MgmtState,
    own: DiagnosticsReport,
    method: &str,
    path: &str,
) -> DiagnosticsReport {
    let body = st.owner_call(method, path, None, false).await.ok_body();
    match body.and_then(|b| serde_json::from_slice::<DiagnosticsReport>(&b).ok()) {
        Some(owner) => own.merged(owner),
        None => own,
    }
}

#[derive(Deserialize)]
pub(crate) struct ExportQuery {
    session: Option<u64>,
    seat: Option<String>,
}

/// Export a session's diagnostics
///
/// One zip to attach to a bug report, under 10 MB: the host's debug log, its log files and the
/// system's, gamescope's, the logs the device sent since the session began, the session's
/// bitrate record and performance recording, the checks and the settings. `about.txt` in it says
/// what was cut or unreadable. The file names devices, addresses and games.
///
/// `session` is an `id` from `GET /session/last`. Without one the zip is about the host, with the
/// log of each seat that runs. `seat` is the profile whose seat host the session ran on, for an
/// `id` from that host's own list.
#[utoipa::path(
    get,
    path = "/diagnostics/export",
    tag = "diagnostics",
    operation_id = "exportDiagnostics",
    params(
        ("session" = Option<u64>, Query, description = "A finished session's id"),
        ("seat" = Option<String>, Query, description = "The profile whose seat host is asked"),
    ),
    responses(
        (status = OK, description = "The zip", content_type = "application/zip"),
        (status = NOT_FOUND, description = "No finished session, or no profile, with that id", body = ApiError),
        (status = CONFLICT, description = "The profile has no seat", body = ApiError),
        (status = BAD_GATEWAY, description = "The seat's host doesn't answer", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't put the export together", body = ApiError),
    )
)]
pub(crate) async fn export_diagnostics(
    State(st): State<Arc<MgmtState>>,
    Query(q): Query<ExportQuery>,
) -> Response {
    if let Some(profile) = &q.seat {
        let seats = st.seats_snapshot().await;
        return match super::profiles::seat_of(&st, profile, &seats) {
            Ok((_, seat)) => forwarded_export(&st, Target::Seat(seat), q.session).await,
            Err(refusal) => super::profiles::refused(refusal),
        };
    }
    if st.door.is_some() {
        return forwarded_export(&st, Target::Owner, q.session).await;
    }
    let of = q.session.map(|id| {
        let mut recent = crate::session_status::recent().into_iter();
        recent.find(|s| s.id == id)
    });
    let of = match of {
        Some(None) => return api_error(StatusCode::NOT_FOUND, "no finished session with that id"),
        of => of.flatten(),
    };
    let host = host_facts(&st).await;
    let system = export::read_system_logs(of.as_ref()).await;
    let seats = match of {
        Some(_) => Vec::new(),
        None => seat_logs(&st).await,
    };
    zip_answer(move || {
        let zip = export::build(of.as_ref(), &host, system, &st.stats, &st.client_logs)?;
        with_seat_logs(Export::reopen(zip)?, &seats)?.finish()
    })
    .await
}

/// The export of the owner's host or a seat's, with this host's log and the device logs, which
/// the box keeps for every seat. About no session, a door's own goes alone while the owner's host
/// is down.
async fn forwarded_export(st: &Arc<MgmtState>, from: Target, session: Option<u64>) -> Response {
    let Some(seats) = st.seats() else {
        return Answer::NoSeat.into_response();
    };
    let query = session.map_or(String::new(), |id| format!("?session={id}"));
    let call = Forwarded::get(format!("diagnostics/export{query}"));
    let whole_box = session.is_none() && from == Target::Owner;
    let theirs = match call_seat(seats, from, Caller::Admin, call).await {
        Answer::Reply(200, _, zip) => Some(zip),
        _ if whole_box => None,
        Answer::Reply(code, content_type, body) => {
            let status = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
            return super::seat_proxy::seat_answer(status, content_type.as_deref(), body);
        }
        answer => return answer.into_response(),
    };
    let logs = match whole_box {
        true => seat_logs(st).await,
        false => Vec::new(),
    };
    let own_log = match st.door {
        Some(_) => "door-debug.log",
        None => "box-debug.log",
    };
    let st = st.clone();
    zip_answer(move || {
        let of = theirs.as_deref().and_then(export::session_of);
        let mut export = theirs.map_or_else(|| Ok(Export::new()), Export::reopen)?;
        let ring = crate::log_capture::ring().text();
        export.add(own_log, ring.as_bytes())?;
        export.add_client_logs(&st.client_logs, of.as_ref())?;
        with_seat_logs(export, &logs)?.finish()
    })
    .await
}

/// Most bytes of one seat's log.
const SEAT_LOG_MAX: usize = 4 << 20;

/// What the host of each seat but the owner's logged, by its row's id. A seat that is down or
/// doesn't answer has none, and asking starts no seat.
async fn seat_logs(st: &MgmtState) -> Vec<(String, String)> {
    let Some(seats) = st.seats() else {
        return Vec::new();
    };
    let mut logs = Vec::new();
    for seat in &st.seats_snapshot().await.seats {
        if seat.kind.is_owner() || crate::seats::wake::needs_start(&seat.runtime.state) {
            continue;
        }
        let id = seat.id.as_str();
        let (mut text, mut after) = (String::new(), 0);
        while text.len() < SEAT_LOG_MAX {
            let call = Forwarded::get(format!("logs?after={after}"));
            let to = Target::Seat(id.into());
            let body = call_seat(seats.clone(), to, Caller::Admin, call).await;
            let page = body
                .ok_body()
                .map(|b| serde_json::from_slice::<LogPage>(&b));
            let Some(Ok(page)) = page else { break };
            text.extend(page.entries.iter().map(LogEntry::line));
            if page.entries.len() < MAX_PAGE || page.next <= after {
                break;
            }
            after = page.next;
        }
        if !text.is_empty() {
            logs.push((id.to_string(), text));
        }
    }
    logs
}

fn with_seat_logs(mut export: Export, logs: &[(String, String)]) -> std::io::Result<Export> {
    for (seat, log) in logs {
        export.add(&format!("seats/{seat}.log"), log.as_bytes())?;
    }
    Ok(export)
}

async fn zip_answer(build: impl FnOnce() -> std::io::Result<Vec<u8>> + Send + 'static) -> Response {
    match blocking("diagnostics_export", build).await {
        Ok(Ok(zip)) => {
            ([(axum::http::header::CONTENT_TYPE, "application/zip")], zip).into_response()
        }
        Ok(Err(e)) => api_error_logged(
            StatusCode::INTERNAL_SERVER_ERROR,
            "diagnostics_not_exported",
            &e,
        ),
        Err(stopped) => stopped,
    }
}

/// What this API answers about the host right now, by route.
async fn host_facts(st: &Arc<MgmtState>) -> serde_json::Value {
    let state = || State(st.clone());
    let admin = || Extension(AuthLane::Admin);
    serde_json::json!({
        "host": json_of(super::host::get_host_info(state(), admin()).await).await,
        "status": json_of(super::host::get_status(state(), admin(), None, None).await).await,
        "diagnostics": json_of(get_diagnostics(state()).await).await,
        "host/settings": json_of(super::settings::get_host_settings(state()).await).await,
        "gpus": json_of(super::gpu::list_gpus().await).await,
        "compositors": json_of(super::host::list_compositors().await).await,
        "display/settings": json_of(super::display::get_display_settings().await).await,
        "display/state": json_of(super::display::get_display_state().await).await,
    })
}

async fn json_of(answer: impl IntoResponse) -> serde_json::Value {
    let body = answer.into_response().into_body();
    let bytes = axum::body::to_bytes(body, usize::MAX).await;
    let json = bytes.ok().and_then(|b| serde_json::from_slice(&b).ok());
    json.unwrap_or_default()
}
