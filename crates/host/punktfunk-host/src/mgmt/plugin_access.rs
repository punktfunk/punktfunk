//! `/plugin-access`: a plugin asks for a folder, the operator answers.
//!
//! The request lanes take a per-plugin token — the shared runner token carries no identity
//! and gets 403 — and only ever touch the caller's own rows. The overview and the decision
//! are the operator's, and on a seat host also its person's, enforced by the lane allowlists
//! rather than a check here. Every store
//! mutation emits `plugins.changed` so the console re-reads.

use super::shared::*;
use crate::events::{emit, EventKind};
use crate::plugins::access::{with_listeners, AskedPath, Decision, Mutation, PluginAccessSnapshot};
use crate::plugins::netpath::NetRefusal;
use axum::Extension;

/// How long a decision waits for a folder's ACL before it answers. A large Windows tree takes
/// minutes and the console's server gives a request two.
const DECISION_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Plugin-authored text: it lands on the console as a caption, so controls and bidi marks go,
/// as in a device name, and it is capped like a catalog string.
fn sanitize_reason(s: &str) -> Option<String> {
    let out: String = s
        .chars()
        .filter(|&c| !c.is_control() && !crate::native_pairing::is_spoofy_char(c))
        .take(120)
        .collect::<String>()
        .trim()
        .to_string();
    (!out.is_empty()).then_some(out)
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct AccessPathRequest {
    /// The directory the plugin wants, absolute on the host.
    pub path: String,
    /// `true` asks for write access too; a grant is read-only unless the operator allows it.
    #[serde(default)]
    pub write: bool,
    /// `true` asks for the folder and the files directly in it, nothing below. On Windows this
    /// lands at once where a whole folder rewrites every file in its tree. Ignored with `write`.
    #[serde(default)]
    pub files: bool,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct AccessRequest {
    #[serde(default)]
    pub paths: Vec<AccessPathRequest>,
    /// Catalog ids of emulators the plugin wants installed (`pcsx2`). Each answers with the
    /// folder the install lands in; the operator's yes installs it, then grants that folder.
    #[serde(default)]
    pub emulators: Vec<String>,
    /// libretro cores the plugin wants in RetroArch (`snes9x`). Each answers with RetroArch's
    /// cores folder; `refused:no_retroarch` without one on this host.
    #[serde(default)]
    pub cores: Vec<String>,
    /// Ask to read and restore emulator saves. One yes covers every emulator on this host; the
    /// answer names the folder the grant lands on.
    #[serde(default)]
    pub saves: bool,
    /// TCP ports on this computer the plugin wants to connect to, for a server that runs
    /// beside the host. Each answers as `127.0.0.1:<port>`, where the plugin connects once the
    /// operator says yes: a network plugin reaches nothing else on this computer. Refused for
    /// a plugin without `network`, for a port of the host's own, and on Windows.
    #[serde(default)]
    pub ports: Vec<u16>,
    /// Why the plugin wants it, in the plugin's words. Optional, sanitized, ≤120 chars.
    #[serde(default)]
    pub reason: Option<String>,
}

/// One path's answer: `granted`, `pending`, `denied`, `refused:<rule>`, or `unreachable`: a
/// drive letter nobody is signed in on the host to resolve.
#[derive(Serialize, ToSchema)]
pub(crate) struct AccessPathOutcome {
    pub path: String,
    pub outcome: String,
    /// A network folder: the host reaches it as the person signed in on the host, and the
    /// plugin only through the host.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub network: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DecisionInput {
    Allow,
    Deny,
    Forget,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct DecideRequest {
    /// The path as it appears in the request or grant list. A port on this computer is spelled
    /// `127.0.0.1:<port>`; `allow` grants one with or without a pending request.
    pub path: String,
    pub decision: DecisionInput,
    /// With `allow`: grant the path directly, pending request or not, read-write when true.
    /// A file grants its folder. The same refusals apply as to a request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write: Option<bool>,
    /// With `allow` and `write`: the plugin form handing the path over (`config`,
    /// `game:<entry id>`). Its grant goes once every form that handed it lets go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ReleaseRequest {
    /// The plugin form letting go, as named when it handed the paths over.
    pub form: String,
    /// Every path the form still hands over, as saved.
    pub keep: Vec<String>,
}

/// A form name is a key the console makes up, never a path; the grants file stores it.
fn valid_form(form: &str) -> bool {
    !form.is_empty() && form.len() <= 300 && !form.chars().any(char::is_control)
}

const FORM_INVALID: &str =
    "the form name must be 1 to 300 characters, none of them control characters";

/// A sentence for the person: the code of its host message `apierr_<code>`, and its English.
type Said = (&'static str, &'static str);

/// The sentence for a network folder the operator's yes, or a plugin's call, couldn't reach.
pub(super) fn net_said(refusal: NetRefusal) -> (StatusCode, Said) {
    match refusal {
        NetRefusal::SignedOut => (
            StatusCode::SERVICE_UNAVAILABLE,
            ("net_signed_out", "Nobody is signed in on the host, so the network folder can't be reached. Sign in on the host, then try again."),
        ),
        NetRefusal::Offline => (
            StatusCode::SERVICE_UNAVAILABLE,
            ("net_unreachable", "The network folder didn't answer. Check that the computer sharing it is on, then try again."),
        ),
        NetRefusal::NotFolder => (
            StatusCode::BAD_REQUEST,
            ("net_not_folder", "That path isn't a folder on the network share"),
        ),
    }
}

/// [`store_err`] on the console's lane: one sentence for the person, the cause to the log.
fn console_store_err(e: std::io::Error, (code, text): Said) -> Response {
    let refusal = e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<NetRefusal>());
    if let Some(&refusal) = refusal {
        let (status, (code, text)) = net_said(refusal);
        return api_error_coded(status, code, text);
    }
    match e.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidInput => store_err(e, text),
        _ => api_error_logged(StatusCode::INTERNAL_SERVER_ERROR, code, text, &e),
    }
}

fn store_err(e: std::io::Error, what: &str) -> Response {
    match e.kind() {
        std::io::ErrorKind::NotFound => api_error(
            StatusCode::NOT_FOUND,
            "there is no pending request for that path",
        ),
        std::io::ErrorKind::InvalidInput => api_error(StatusCode::BAD_REQUEST, &e.to_string()),
        _ => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Couldn't {what} — {e}"),
        ),
    }
}

/// The caller's plugin id; `None` is the shared runner token, which carries no identity.
pub(super) fn caller_id(
    who: Option<Extension<crate::mgmt::auth::PluginIdentity>>,
) -> Option<String> {
    who.map(|Extension(w)| w.0)
}

pub(super) fn no_identity() -> Response {
    api_error(
        StatusCode::FORBIDDEN,
        "folder access requests need a plugin's own token — the shared runner token carries no identity",
    )
}

/// Ask for folders this plugin cannot reach
///
/// Each path is validated against the real filesystem before it becomes a row the operator
/// sees: `granted` (already reachable), `pending`, `denied` (a sticky no), or `refused:<rule>`.
#[utoipa::path(
    post,
    path = "/plugin-access/requests",
    tag = "plugin-access",
    operation_id = "requestPluginAccess",
    request_body = AccessRequest,
    responses(
        (status = OK, description = "Per-path outcomes", body = [AccessPathOutcome]),
        (status = FORBIDDEN, description = "The shared runner token has no plugin identity", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "The request could not be recorded", body = ApiError),
    )
)]
pub(crate) async fn request_plugin_access(
    State(st): State<Arc<MgmtState>>,
    who: Option<Extension<crate::mgmt::auth::PluginIdentity>>,
    ApiJson(req): ApiJson<AccessRequest>,
) -> Response {
    let Some(id) = caller_id(who) else {
        return no_identity();
    };
    let reason = req.reason.as_deref().and_then(sanitize_reason);
    let paths: Vec<AskedPath> = req
        .paths
        .iter()
        .map(|p| AskedPath {
            path: p.path.clone(),
            write: p.write,
            files: p.files,
        })
        .collect();
    let mut changed = false;
    let mut outcomes = match st.access.request_paths(&id, &paths, reason.clone()) {
        Ok(m) => {
            changed |= m.changed;
            m.value
        }
        Err(e) => return store_err(e, "record the access request"),
    };
    for emulator in &req.emulators {
        let (path, _) = crate::emulators::grant_target(emulator);
        let refused = |rule: &str| crate::plugins::access::RequestOutcome {
            path: emulator.clone(),
            outcome: format!("refused:{rule}"),
            network: false,
        };
        let outcome = match crate::emulators::offered(emulator) {
            Ok(true) => match st
                .access
                .request_emulator(&id, emulator, &path, reason.clone())
            {
                Ok(m) => {
                    changed |= m.changed;
                    m.value
                }
                Err(e) => return store_err(e, "record the emulator request"),
            },
            Ok(false) => refused("not_offered"),
            Err(_) => refused("not_in_catalog"),
        };
        outcomes.push(outcome);
    }
    if !req.cores.is_empty() {
        let cores_dir = crate::emulators::cores_dir().ok().flatten();
        for core in &req.cores {
            let refused = |rule: &str| crate::plugins::access::RequestOutcome {
                path: core.clone(),
                outcome: format!("refused:{rule}"),
                network: false,
            };
            let outcome = if !crate::emulators::valid_core(core) {
                refused("bad_core")
            } else if let Some(dir) = cores_dir
                .as_ref()
                .filter(|d| crate::emulators::has_core(d, core))
            {
                // A sandbox that can't read the folder sees no cores; one already there needs
                // only the folder.
                let folder = [(dir.to_string_lossy().into_owned(), false)];
                match st.access.request(&id, &folder, reason.clone()) {
                    Ok(m) => {
                        changed |= m.changed;
                        m.value
                            .into_iter()
                            .next()
                            .unwrap_or_else(|| refused("not_directory"))
                    }
                    Err(e) => return store_err(e, "record the core request"),
                }
            } else if let Some(dir) = &cores_dir {
                match st.access.request_core(&id, core, dir, reason.clone()) {
                    Ok(m) => {
                        changed |= m.changed;
                        m.value
                    }
                    Err(e) => return store_err(e, "record the core request"),
                }
            } else {
                refused("no_retroarch")
            };
            outcomes.push(outcome);
        }
    }
    if req.saves {
        let dir = crate::emulators::saves_grant();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return store_err(e, "make the saves folder");
        }
        match st.access.request_saves(&id, &dir, reason.clone()) {
            Ok(m) => {
                changed |= m.changed;
                outcomes.push(m.value);
            }
            Err(e) => return store_err(e, "record the saves request"),
        }
    }
    if !req.ports.is_empty() {
        let networked =
            crate::plugins::manifest::for_provider(&id).is_some_and(|manifest| manifest.network);
        for &port in &req.ports {
            if !crate::plugins::access::FORWARDS_PORTS {
                outcomes.push(crate::plugins::access::RequestOutcome {
                    path: crate::plugins::access::port_path(port),
                    outcome: "refused:unsupported".into(),
                    network: false,
                });
                continue;
            }
            let asked = st
                .access
                .request_port(&id, port, networked, st.port, reason.clone());
            match asked {
                Ok(m) => {
                    changed |= m.changed;
                    outcomes.push(m.value);
                }
                Err(e) => return store_err(e, "record the port request"),
            }
        }
    }
    if changed {
        // A link the plugin asked through is a new root: the runner's ACE for it lands now, not
        // at the next minute's converge.
        tokio::task::spawn_blocking(crate::plugins::converge_after_decision);
        emit(EventKind::PluginsChanged { id });
    }
    Json(
        outcomes
            .into_iter()
            .map(|o| AccessPathOutcome {
                path: o.path,
                outcome: o.outcome,
                network: o.network,
            })
            .collect::<Vec<_>>(),
    )
    .into_response()
}

/// List this plugin's own access rows
///
/// Grants, pending requests, and denials for the calling plugin only.
#[utoipa::path(
    get,
    path = "/plugin-access/requests",
    tag = "plugin-access",
    operation_id = "getPluginAccessRequests",
    responses(
        (status = OK, description = "The calling plugin's access state", body = crate::plugins::access::PluginAccessSnapshot),
        (status = FORBIDDEN, description = "The shared runner token has no plugin identity", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
    )
)]
pub(crate) async fn get_plugin_access_requests(
    State(st): State<Arc<MgmtState>>,
    who: Option<Extension<crate::mgmt::auth::PluginIdentity>>,
) -> Response {
    let Some(id) = caller_id(who) else {
        return no_identity();
    };
    match st.access.snapshot_for(&id) {
        Ok(snap) => Json(snap).into_response(),
        Err(e) => store_err(e, "read the access requests"),
    }
}

/// List every plugin's folder access
///
/// Admin lane only: grants, pending requests, and denials across all plugins.
#[utoipa::path(
    get,
    path = "/plugin-access",
    tag = "plugin-access",
    operation_id = "getPluginAccess",
    responses(
        (status = OK, description = "All plugins' access state", body = [crate::plugins::access::PluginAccessSnapshot]),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "Not reachable on the plugin or device lane", body = ApiError),
    )
)]
pub(crate) async fn get_plugin_access(State(st): State<Arc<MgmtState>>) -> Response {
    match st.access.snapshot() {
        Ok(snaps) => {
            let listed = move || snaps.into_iter().map(with_listeners).collect::<Vec<_>>();
            match blocking("plugin_access", move || Ok::<_, std::io::Error>(listed())).await {
                Ok(Ok(snaps)) => Json(snaps).into_response(),
                Ok(Err(e)) => store_err(e, "read the access requests"),
                Err(resp) => resp,
            }
        }
        Err(e) => console_store_err(
            e,
            (
                "plugin_access_not_read",
                "Couldn't read the plugin's access",
            ),
        ),
    }
}

/// Grant, deny, or forget an access request
///
/// `allow` turns a pending request into a grant (the platform ACL lands first, so a failed
/// grant stores nothing), or with `write` set grants a path the operator handed over, on
/// behalf of `form` when named; `deny` remembers the no; `forget` removes a grant or denial.
/// A folder that takes longer answers 202 and lists its walk until the record lands. On a seat
/// host the grant is for its own runner: a folder the seat's account can't list is refused, and
/// on Windows that account places the folder's access. On a person's own account only that person
/// decides, and an emulator or core install is refused, as it is to a Windows seat's person. A
/// network folder is checked as the person signed in on the host, and a share that stays silent
/// past the wait answers 503, never 202.
#[utoipa::path(
    post,
    path = "/plugin-access/{plugin}/decide",
    tag = "plugin-access",
    operation_id = "decidePluginAccess",
    params(("plugin" = String, Path, description = "The plugin id")),
    request_body = DecideRequest,
    responses(
        (status = OK, description = "The plugin's access state after the decision", body = crate::plugins::access::PluginAccessSnapshot),
        (status = ACCEPTED, description = "The folder's access is still changing; `walks` lists it", body = crate::plugins::access::PluginAccessSnapshot),
        (status = BAD_REQUEST, description = "Invalid path or a limit reached", body = ApiError),
        (status = NOT_FOUND, description = "No pending request for that path", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "Not reachable on the plugin or device lane, or an install on a person's own account", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "The decision could not be recorded", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "A network folder couldn't be checked: nobody is signed in on the host, or the share didn't answer", body = ApiError),
    )
)]
pub(crate) async fn decide_plugin_access(
    State(st): State<Arc<MgmtState>>,
    Extension(lane): Extension<super::auth::AuthLane>,
    Path(plugin): Path<String>,
    ApiJson(req): ApiJson<DecideRequest>,
) -> Response {
    let decision = match req.decision {
        DecisionInput::Allow => Decision::Allow,
        DecisionInput::Deny => Decision::Deny,
        DecisionInput::Forget => Decision::Forget,
    };
    if req.form.as_deref().is_some_and(|f| !valid_form(f)) {
        return api_error(StatusCode::BAD_REQUEST, FORM_INVALID);
    }
    // A store call may change a folder's ACL, which walks its whole tree on Windows.
    let store = |f: Box<dyn FnOnce(&MgmtState) -> std::io::Result<_> + Send>| {
        let st = Arc::clone(&st);
        blocking("plugin_access", move || f(&st))
    };
    let said = (
        "plugin_access_decision_not_recorded",
        "Couldn't change the plugin's access",
    );
    if let Some(port) = crate::plugins::access::port_of(&req.path) {
        let id = plugin.clone();
        let work = store(Box::new(move |st| {
            st.access.decide_port(&id, port, decision, st.port)
        }));
        return settle(&st, plugin, said, work).await;
    }
    let work = match (decision, req.write) {
        (Decision::Allow, Some(write)) => {
            let (plugin, path, form) = (plugin.clone(), req.path.clone(), req.form.clone());
            store(Box::new(move |st| {
                let path = std::path::Path::new(&path);
                // A network path is never stat'ed as this host; the grant probes it.
                let network = st.access.names_network(&plugin, &path.to_string_lossy());
                let dir = match path.parent() {
                    Some(parent) if !network && path.is_file() => parent,
                    _ => path,
                };
                match &form {
                    Some(form) => st.access.hand(&plugin, dir, write, form),
                    None => st.access.grant(&plugin, dir, write, "console"),
                }
                .and_then(|_| st.access.snapshot_for(&plugin))
                .map(|value| Mutation {
                    value,
                    changed: true,
                })
            }))
        }
        (Decision::Allow, None) => {
            // On a person's own account installs stay the box's: only a folder is theirs to grant.
            // A Windows seat host installs as SYSTEM, so its person gets the same answer.
            let installs = st.access.pending_emulator(&plugin, &req.path).is_some()
                || !st.access.pending_cores(&plugin, &req.path).is_empty();
            let windows_person = cfg!(windows)
                && pf_paths::seat::role().is_seat_host()
                && lane == super::auth::AuthLane::Person;
            if installs && (pf_paths::seat::own_account() || windows_person) {
                let (code, why) = super::own_account::EMULATORS_YET;
                return api_error_coded(StatusCode::FORBIDDEN, code, why);
            }
            let (id, path) = (plugin.clone(), req.path.clone());
            let grant = store(Box::new(move |st| {
                st.access.decide(&id, &path, Decision::Allow, "console")
            }));
            if !installs {
                grant
            } else {
                let work = install_then(&st, &plugin, &req.path, grant);
                return settle(&st, plugin, said, work).await;
            }
        }
        (decision, _) => {
            let (plugin, path) = (plugin.clone(), req.path.clone());
            store(Box::new(move |st| {
                st.access.decide(&plugin, &path, decision, "console")
            }))
        }
    };
    settle(&st, plugin, said, work).await
}

/// The install `plugin`'s row on `path` asks for, then `grant`: the folder exists by then, and a
/// failed download leaves the row for another try with its failure beside it. Listed as a walk
/// with its download until the grant is in, so a console that got the 202 can follow it.
/// Installs allowed together run one at a time.
fn install_then<G>(
    st: &MgmtState,
    plugin: &str,
    path: &str,
    grant: G,
) -> impl std::future::Future<Output = G::Output> + Send + 'static
where
    G: std::future::Future<
            Output = Result<std::io::Result<Mutation<PluginAccessSnapshot>>, Response>,
        > + Send
        + 'static,
{
    let emulator = st.access.pending_emulator(plugin, path);
    // Core rows share RetroArch's folder: one yes installs every core asked for there.
    let cores = st.access.pending_cores(plugin, path);
    let walk = crate::plugins::walks::install(plugin, path);
    let (plugin, path) = (plugin.to_string(), path.to_string());
    async move {
        let meter = walk.meter();
        let done = blocking("emulator_manager", move || {
            // hermir refuses a second install at once, so the next row waits for its turn here.
            static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(id) = &emulator {
                crate::emulators::install(id, &meter)?;
            }
            for core in &cores {
                crate::emulators::install_core(core, &meter)?;
            }
            Ok::<_, hermir::Error>((emulator, !cores.is_empty()))
        })
        .await?;
        match done {
            Ok((emulator, cores)) => {
                if let Some(id) = emulator {
                    emit(EventKind::EmulatorsChanged { id });
                }
                if cores {
                    let id = "retroarch".into();
                    emit(EventKind::EmulatorsChanged { id });
                }
            }
            Err(e) => {
                crate::plugins::walks::failed(&plugin, &path, e.to_string());
                let said = ("emulator_not_installed", "Couldn't install the emulator");
                return Err(super::emulators::hermir_err(&e, said));
            }
        }
        let granted = grant.await;
        drop(walk);
        granted
    }
}

/// Answer with `work`'s outcome, or with a 202 listing the walk once [`DECISION_WAIT`] is up.
/// `work` runs to its end either way, and what it changed reaches the runner and the console.
async fn settle<F>(st: &Arc<MgmtState>, plugin: String, said: Said, work: F) -> Response
where
    F: std::future::Future<
            Output = Result<std::io::Result<Mutation<PluginAccessSnapshot>>, Response>,
        > + Send
        + 'static,
{
    let (answer, answered) = tokio::sync::oneshot::channel();
    let id = plugin.clone();
    tokio::spawn(async move {
        let outcome = work.await;
        if matches!(&outcome, Ok(Ok(m)) if m.changed) {
            // Not awaited: a changed root restarts the runner, which this answer need not wait on.
            tokio::task::spawn_blocking(crate::plugins::converge_after_decision);
            emit(EventKind::PluginsChanged { id: id.clone() });
        }
        if let Err(Ok(Err(e))) = answer.send(outcome) {
            tracing::warn!(plugin = %id, error = %e, "folder decision not recorded");
        }
    });
    let Ok(outcome) = tokio::time::timeout(DECISION_WAIT, answered).await else {
        return match st.access.snapshot_for(&plugin) {
            Ok(snap) => (StatusCode::ACCEPTED, Json(snap)).into_response(),
            Err(e) => store_err(e, "read the access requests"),
        };
    };
    match outcome {
        Ok(Ok(Ok(m))) => Json(with_listeners(m.value)).into_response(),
        Ok(Ok(Err(e))) => console_store_err(e, said),
        Ok(Err(resp)) => resp,
        Err(_) => worker_stopped("plugin_access"),
    }
}

/// Let a plugin form go of the paths it no longer hands over
///
/// `keep` is every path the form still holds. Each grant the form holds outside it loses the
/// form, and a grant only forms made goes with its last one. The operator's own grants stay.
#[utoipa::path(
    post,
    path = "/plugin-access/{plugin}/release",
    tag = "plugin-access",
    operation_id = "releasePluginAccess",
    params(("plugin" = String, Path, description = "The plugin id")),
    request_body = ReleaseRequest,
    responses(
        (status = OK, description = "The plugin's access state after the release", body = crate::plugins::access::PluginAccessSnapshot),
        (status = ACCEPTED, description = "The folder's access is still changing; `walks` lists it", body = crate::plugins::access::PluginAccessSnapshot),
        (status = BAD_REQUEST, description = "Invalid form name", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "Not reachable on the plugin or device lane", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "The release could not be recorded", body = ApiError),
    )
)]
pub(crate) async fn release_plugin_access(
    State(st): State<Arc<MgmtState>>,
    Path(plugin): Path<String>,
    ApiJson(req): ApiJson<ReleaseRequest>,
) -> Response {
    if !valid_form(&req.form) {
        return api_error(StatusCode::BAD_REQUEST, FORM_INVALID);
    }
    // A grant only forms held goes with them, and its ACL with it: off the async workers.
    let work = {
        let (st, plugin) = (Arc::clone(&st), plugin.clone());
        blocking("plugin_access", move || {
            let changed = st.access.release(&plugin, &req.form, &req.keep)?.changed;
            let value = st.access.snapshot_for(&plugin)?;
            Ok(Mutation { value, changed })
        })
    };
    let said = (
        "plugin_access_release_not_recorded",
        "Couldn't remove the plugin's access to the folders it no longer uses",
    );
    settle(&st, plugin, said, work).await
}
