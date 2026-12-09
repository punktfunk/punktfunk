//! `/api/v1/update/*` — host update-check and apply.
//!
//! Admin lane only: denied to the plugin token (`auth::plugin_may_access`) and
//! absent from the paired-cert allowlist. A paired device starts an update only through the
//! `host.update` action (`actions.rs`), which demands the manage grant.
//! On a door, the owner's host answers a packaged install's update ([`owner_answer`]).
//!
//! Pin the wire types at [`UpdateStatus`]. Evidence:
//! `design/host-update-from-web-console.md`.

use super::owner::Answer;
use super::shared::*;
use crate::update::{self, detect};

/// On a door, the owner's host's answer to a packaged install's update call. polkit lets only
/// the operator's `punktfunk-update` group start the root helper, and the door runs as
/// `punktfunk`. `None` keeps the call on the door: a Deck build, or no owner's host running.
async fn owner_answer(
    st: &MgmtState,
    method: &str,
    target: &str,
    body: Option<Vec<u8>>,
) -> Option<Response> {
    let reply = owner_reply(st, method, target, body).await?;
    Some(reply.into_response())
}

/// [`owner_answer`] before it becomes a response: status, content type and body.
async fn owner_reply(
    st: &MgmtState,
    method: &str,
    target: &str,
    body: Option<Vec<u8>>,
) -> Option<Answer> {
    if st.door.is_none() || !update::helper_kind(detect::detect().0) {
        return None;
    }
    match st.owner_call(method, target, body, false).await {
        reply @ Answer::Reply(..) => Some(reply),
        _ => None,
    }
}

#[derive(Serialize, Deserialize, ToSchema)]
pub(crate) struct UpdateManifestInfo {
    pub version: String,
    /// Unix seconds; monotonic per channel.
    pub serial: u64,
    /// RFC-3339; display only, never compared.
    pub published_at: String,
    /// Forge-pinned by the manifest validator.
    pub notes_url: String,
    /// Last verified manifest older than 45 days.
    pub stale: bool,
}

/// In-process apply, or a leftover installer that has not resolved yet.
#[derive(Serialize, Deserialize, ToSchema)]
pub(crate) struct UpdateJobInfo {
    pub target_version: String,
    /// `downloading` | `verifying` | `applying` | `restarting`.
    pub stage: String,
    pub received_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    pub started_unix: u64,
}

/// Last apply outcome. Survives the host's own restart.
#[derive(Serialize, Deserialize, ToSchema)]
pub(crate) struct UpdateResultInfo {
    pub ok: bool,
    pub from: String,
    pub to: String,
    pub finished_unix: u64,
    /// Failed stage; absent on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<String>,
    /// Applied; activates on the next reboot (rpm-ostree).
    #[serde(default)]
    pub staged: bool,
    /// The failure in words, as the host message `hostupdate_<error_code>` with `from`, `to`
    /// and `error_params`; `error` keeps the detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// The values of that message's other placeholders, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_params: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub(crate) struct UpdateStatus {
    /// `windows-installer` | `mac-app` | `sysext` | `rpm-ostree` | `apt` | `dnf` | `zypper` |
    /// `pacman` | `steamos-source` | `nix` | `source`.
    pub install_kind: String,
    /// `stable` | `canary`.
    pub channel: String,
    pub current_version: String,
    /// `notify` (show the command) | `full` (one-click) | `staged` (apply + reboot).
    pub apply: String,
    /// Copy-paste update command for this install kind; for `mac-app`, the newer disk image's
    /// download link once a check found one.
    pub channel_hint: String,
    /// `PUNKTFUNK_UPDATE_CHECK=0`.
    pub check_disabled: bool,
    /// Newer than `current_version` on this channel. Unparseable pairs never flag.
    pub available: bool,
    pub manifest: Option<UpdateManifestInfo>,
    /// Last successful check (unix seconds).
    pub last_checked_unix: Option<u64>,
    /// Last check failure, verbatim.
    pub last_error: Option<String>,
    /// Feed 404 for this channel: nothing published yet, not a check failure.
    /// Mutually exclusive with `last_error`. Never set once a manifest has been
    /// seen — a feed that then 404s is an error.
    pub not_published: bool,
    /// One-click apply is possible but not opted in — command to run
    /// (Linux: join `punktfunk-update`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opt_in_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<UpdateJobInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<UpdateResultInfo>,
}

fn status_from(snap: update::Snapshot) -> UpdateStatus {
    let (kind, channel) = detect::detect();
    let current = crate::version::get();
    let stale = snap.stale();
    // Apply refuses without a verified manifest, so an offer needs one too.
    let available = snap.checked.as_ref().is_some_and(|c| {
        update::offers_update(kind, channel, current, &c.manifest, snap.source_behind)
    });
    // Leftover installer intent still shows as `restarting` so the console
    // poller does not see a gap after the previous host died.
    let job = snap
        .job
        .as_ref()
        .map(|j| UpdateJobInfo {
            target_version: j.target_version.clone(),
            stage: j.stage.into(),
            received_bytes: j.received_bytes,
            total_bytes: j.total_bytes,
            started_unix: j.started_unix,
        })
        .or_else(|| {
            snap.applying_from_intent().map(|i| UpdateJobInfo {
                target_version: i.to,
                stage: "restarting".into(),
                received_bytes: 0,
                total_bytes: None,
                started_unix: i.started_unix,
            })
        });
    UpdateStatus {
        install_kind: kind.as_str().into(),
        channel: channel.as_str().into(),
        current_version: current.into(),
        apply: update::apply_support().into(),
        channel_hint: snap
            .checked
            .as_ref()
            .and_then(|c| update::download_url(kind, &c.manifest))
            .unwrap_or_else(|| detect::channel_hint(kind)),
        check_disabled: update::check_disabled(),
        available,
        manifest: snap.checked.as_ref().map(|c| UpdateManifestInfo {
            version: c.manifest.version.clone(),
            serial: c.manifest.serial,
            published_at: c.manifest.published_at.clone(),
            notes_url: c.manifest.notes_url.clone(),
            stale,
        }),
        last_checked_unix: snap.checked.as_ref().map(|c| c.fetched_unix),
        last_error: snap.last_error,
        not_published: snap.not_published,
        opt_in_hint: update::opt_in_hint(),
        job,
        last_result: snap.last_result.as_ref().map(|r| UpdateResultInfo {
            ok: r.ok,
            from: r.from.clone(),
            to: r.to.clone(),
            finished_unix: r.finished_unix,
            stage: r.stage.clone(),
            error: r.error.clone(),
            log_path: r.log_path.clone(),
            staged: r.staged,
            error_code: r.error_code.clone(),
            error_params: (!r.error_params.is_empty()).then(|| r.error_params.clone()),
        }),
    }
}

/// Cached update-check state.
///
/// A cache older than 6 h may kick a background refresh. The response never
/// blocks on the network.
#[utoipa::path(
    get,
    path = "/update/status",
    tag = "update",
    operation_id = "getUpdateStatus",
    responses(
        (status = OK, description = "Current update-check state", body = UpdateStatus),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
    )
)]
pub(crate) async fn get_update_status(State(st): State<Arc<MgmtState>>) -> Response {
    if let Some(owner) = owner_answer(&st, "GET", "update/status", None).await {
        return owner;
    }
    Json(status_from(update::snapshot_and_maybe_refresh())).into_response()
}

/// Force a manifest fetch and verification.
///
/// One forced check per 30 s. `last_error` is a failed check; `not_published`
/// is an empty channel, not a failure.
#[utoipa::path(
    post,
    path = "/update/check",
    tag = "update",
    operation_id = "forceUpdateCheck",
    responses(
        (status = OK, description = "Refreshed update-check state (`last_error` carries a failed check; `not_published` an empty channel, which is not one)", body = UpdateStatus),
        (status = CONFLICT, description = "Update checks are disabled on this host", body = ApiError),
        (status = TOO_MANY_REQUESTS, description = "A forced check ran less than 30 s ago", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
    )
)]
pub(crate) async fn force_update_check(State(st): State<Arc<MgmtState>>) -> Response {
    if let Some(owner) = owner_answer(&st, "POST", "update/check", None).await {
        return owner;
    }
    match update::force_check().await {
        Ok(snap) => Json(status_from(snap)).into_response(),
        Err(update::ForceError::Disabled) => api_error_coded(
            StatusCode::CONFLICT,
            "update_checks_disabled",
            "Update checks are disabled on this host (PUNKTFUNK_UPDATE_CHECK=0)",
        ),
        Err(update::ForceError::TooSoon) => api_error_coded(
            StatusCode::TOO_MANY_REQUESTS,
            "update_check_too_soon",
            "A forced update check ran less than 30 s ago — try again shortly",
        ),
    }
}

#[derive(Default, Deserialize, ToSchema)]
pub(crate) struct ApplyRequest {
    /// Apply even with a live stream (the stream drops when the host restarts).
    #[serde(default)]
    pub force: bool,
}

/// Start a one-click update
///
/// Only for install kinds that support it. No version or URL in the body — the host
/// installs the verified manifest. Poll `GET /update/status` (`job`); after restart,
/// the outcome is `last_result`.
#[utoipa::path(
    post,
    path = "/update/apply",
    tag = "update",
    operation_id = "applyUpdate",
    request_body = ApplyRequest,
    responses(
        (status = ACCEPTED, description = "Apply started — poll `GET /update/status`", body = UpdateStatus),
        (status = CONFLICT, description = "Refused: unsupported install kind, apply disabled (PUNKTFUNK_UPDATE_APPLY=0), a job already running, an active streaming session without `force`, or nothing newer to apply", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
    )
)]
pub(crate) async fn apply_update(
    State(st): State<Arc<MgmtState>>,
    // Axum has no optional-body extractor; send `{}` for defaults.
    ApiJson(req): ApiJson<ApplyRequest>,
) -> Response {
    let forwarded = serde_json::json!({ "force": req.force }).to_string();
    if let Some(owner) = owner_answer(&st, "POST", "update/apply", Some(forwarded.into())).await {
        return owner;
    }
    if let Some(refusal) = apply_here(&st, req.force) {
        return refusal;
    }
    let snap = update::snapshot_and_maybe_refresh();
    (StatusCode::ACCEPTED, Json(status_from(snap))).into_response()
}

/// Starts the update this host's verified cache offers. `Some` is the refusal as the route
/// words it; `None` means it started.
fn apply_here(st: &MgmtState, force: bool) -> Option<Response> {
    // Either streaming plane counts as an active session (`get_status` same).
    let session_active = st.app.streaming.load(std::sync::atomic::Ordering::SeqCst)
        || !crate::session_status::snapshot().is_empty();
    let refused = update::start_apply(force, session_active).err()?;
    Some(match refused {
        update::ApplyError::Unsupported => api_error_coded(
            StatusCode::CONFLICT,
            "update_no_one_click",
            "This host can't update in one click. Update it with the command shown on the Host page.",
        ),
        update::ApplyError::DiskImage => api_error_coded(
            StatusCode::CONFLICT,
            "update_disk_image",
            "Punktfunk Host can't update itself. Download the new disk image, then drag the app \
             into Applications.",
        ),
        update::ApplyError::Disabled => api_error_coded(
            StatusCode::CONFLICT,
            "update_apply_disabled",
            "One-click updates are disabled on this host (PUNKTFUNK_UPDATE_APPLY=0)",
        ),
        update::ApplyError::JobRunning => api_error(
            StatusCode::CONFLICT,
            "an update is already being applied — poll GET /update/status",
        ),
        // The code is the console's cue to offer the forced update; the text stays the API's.
        update::ApplyError::SessionActive => api_error_coded(
            StatusCode::CONFLICT,
            "update_session_active",
            "a streaming session is active — pass {\"force\": true} to update anyway (the stream will drop)",
        ),
        update::ApplyError::NothingToApply => api_error_coded(
            StatusCode::CONFLICT,
            "update_none_known",
            "No newer release is known for this channel — run a check first",
        ),
    })
}

/// The newer version a host action can install in one click. `None` when the host knows of
/// none, or this install updates by a command. On a door the owner's host answers.
pub(crate) async fn one_click_offer(st: &MgmtState) -> Option<String> {
    let status = match owner_reply(st, "GET", "update/status", None).await {
        Some(Answer::Reply(_, _, body)) => serde_json::from_slice(&body).ok()?,
        _ => status_from(update::snapshot_and_maybe_refresh()),
    };
    one_click(status)
}

fn one_click(status: UpdateStatus) -> Option<String> {
    let version = status.manifest?.version;
    (status.available && status.apply != "notify").then_some(version)
}

/// Starts the offered update for a host action. It drops every stream, so the caller has
/// ruled out another device's. On a door the owner's host applies a packaged install. `Some`
/// is the refusal as `POST /update/apply` words it; `None` means it started.
pub(crate) async fn start_for_action(st: &MgmtState) -> Option<Response> {
    let force = serde_json::json!({ "force": true }).to_string();
    match owner_reply(st, "POST", "update/apply", Some(force.into())).await {
        Some(Answer::Reply(200..=299, ..)) => None,
        Some(refusal) => Some(refusal.into_response()),
        None => apply_here(st, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(available: bool, apply: &str, version: Option<&str>) -> UpdateStatus {
        serde_json::from_value(serde_json::json!({
            "install_kind": "dnf", "channel": "stable", "current_version": "0.48.0",
            "apply": apply, "channel_hint": "", "check_disabled": false,
            "available": available, "not_published": false,
            "manifest": version.map(|v| serde_json::json!({
                "version": v, "serial": 1, "published_at": "", "notes_url": "", "stale": false,
            })),
        }))
        .unwrap()
    }

    /// An action is offered a version only where one click installs it.
    #[test]
    fn an_action_is_offered_only_what_one_click_installs() {
        let offer = |available, apply, version| one_click(status(available, apply, version));
        assert_eq!(
            offer(true, "full", Some("0.49.0")).as_deref(),
            Some("0.49.0")
        );
        assert_eq!(
            offer(true, "staged", Some("0.49.0")).as_deref(),
            Some("0.49.0")
        );
        assert_eq!(offer(true, "notify", Some("0.49.0")), None);
        assert_eq!(offer(false, "full", Some("0.48.0")), None);
        assert_eq!(offer(false, "full", None), None);
    }
}
