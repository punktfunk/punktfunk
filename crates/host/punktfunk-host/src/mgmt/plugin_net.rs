//! `/plugin-access/net`: a plugin's files in its network folders, which only the host opens.
//!
//! On a Windows host a sandboxed plugin can't open a share, so the host opens it as the desk
//! user ([`crate::plugins::netfs`]) and carries files in chunks of at most [`MAX_CHUNK`]. Each
//! route takes a plugin's own token, as `POST /plugin-access/requests` does, and touches only
//! that plugin's network grants. The work runs off the runtime within a wait: past it the plugin
//! reads the share as offline while the work ends on its own. [`TURNS`] calls per plugin run at
//! once, and the next one waits its turn within the same wait. Off Windows every route answers
//! a bare 404, which the kit reads as a host without network folders.

use super::plugin_access::{caller_id, net_said, no_identity};
use super::shared::*;
use crate::mgmt::auth::PluginIdentity;
use crate::plugins::netfs::{self, NetError, NetTree, MAX_CHUNK};
use crate::plugins::netpath::NetRefusal;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, JsonRejection, QueryRejection};
use axum::http::{header, HeaderName};
use axum::Extension;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

/// Network folder calls one plugin runs at once.
const TURNS: usize = 4;
/// A listing or a change, past which a silent share answers offline.
const CHANGE_WAIT: Duration = Duration::from_secs(20);
/// One chunk read or written: 8 MiB at a slow link's pace.
const CHUNK_WAIT: Duration = Duration::from_secs(60);

/// Each plugin's turns, by plugin id. One entry per installed plugin that ever called.
static PLUGIN_TURNS: LazyLock<Mutex<HashMap<String, Arc<Semaphore>>>> =
    LazyLock::new(Mutex::default);

fn turns_of(id: &str) -> Arc<Semaphore> {
    let mut all = PLUGIN_TURNS.lock().unwrap_or_else(|e| e.into_inner());
    all.entry(id.to_string())
        .or_insert_with(|| Arc::new(Semaphore::new(TURNS)))
        .clone()
}

/// `work` off the runtime once one of `turns` is free, both within `wait`. Past it the answer
/// is [`NetError::Offline`], and `work` keeps its turn until it ends.
async fn bounded<T: Send + 'static>(
    turns: Arc<Semaphore>,
    wait: Duration,
    work: impl FnOnce() -> Result<T, NetError> + Send + 'static,
) -> Result<T, NetError> {
    let run = async move {
        let turn = turns.acquire_owned().await.map_err(|_| NetError::Offline)?;
        let done = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            work()
        });
        done.await
            .map_err(|e| NetError::Failed(std::io::Error::other(e)))?
    };
    tokio::time::timeout(wait, run)
        .await
        .unwrap_or(Err(NetError::Offline))
}

/// The answer to a call that did nothing. A 503 carries `params.reason`, which the kit reads.
fn refused(e: NetError) -> Response {
    let unreachable = |refusal: NetRefusal, reason: &str| {
        let (status, (code, text)) = net_said(refusal);
        ApiError::coded(code, text)
            .param("reason", reason)
            .respond(status)
    };
    match e {
        NetError::NotGranted => api_error_coded(
            StatusCode::FORBIDDEN,
            "net_not_granted",
            "The plugin isn't allowed to use that path",
        ),
        NetError::Denied => api_error_coded(
            StatusCode::FORBIDDEN,
            "net_denied",
            "The computer sharing the folder didn't allow access to that path",
        ),
        NetError::Missing => api_error_coded(
            StatusCode::NOT_FOUND,
            "net_missing",
            "There's no file or folder at that path",
        ),
        NetError::Offset => api_error_coded(
            StatusCode::CONFLICT,
            "net_offset",
            "The file changed size while it was being written. Write it again from the start.",
        ),
        NetError::SignedOut => unreachable(NetRefusal::SignedOut, "signed_out"),
        NetError::Offline => unreachable(NetRefusal::Offline, "offline"),
        NetError::Invalid(why) => api_error(StatusCode::BAD_REQUEST, why),
        NetError::Failed(e) => host_error("network folder call failed", &e),
    }
}

/// The bare 404 of a host that serves no network folders: every host but Windows.
fn unserved() -> Option<Response> {
    (!cfg!(windows))
        .then(|| api_error(StatusCode::NOT_FOUND, "this host serves no network folders"))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct TreeQuery {
    /// The folder or file, absolute, in the plugin's own spelling (`Z:\roms` or UNC).
    path: String,
    /// Levels below `path`: 0 lists nothing, 1 what the folder holds, at most 32.
    #[serde(default = "one")]
    depth: u32,
}

fn one() -> u32 {
    1
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ReadQuery {
    /// The file, absolute, in the plugin's own spelling.
    path: String,
    /// Where the read starts.
    #[serde(default)]
    offset: u64,
    /// The most bytes it reads, at most and by default 8 MiB.
    #[serde(default = "chunk")]
    length: u64,
}

fn chunk() -> u64 {
    MAX_CHUNK as u64
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct WriteQuery {
    /// The file, absolute, in the plugin's own spelling.
    path: String,
    /// 0 creates the file or empties it; any other value is the file's size, and the body goes on
    /// its end.
    offset: u64,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct NetWritten {
    /// The file's size after the write.
    size: u64,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum NetChangeOp {
    Mkdir,
    Rename,
    Remove,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct NetChange {
    /// `mkdir` makes the parents too; `remove` takes a file or a folder with everything in it, and
    /// a missing path is fine; `rename` moves `path` to `to`, replacing a file there.
    op: NetChangeOp,
    /// Absolute, in the plugin's own spelling.
    path: String,
    /// Where `rename` moves `path`. Both ends need a write grant.
    #[serde(default)]
    to: Option<String>,
}

/// List a network folder for the calling plugin
///
/// `path` and what lies below it, depth first, as the person signed in on the host sees it.
/// Files and folders only: a link or reparse point is neither listed nor followed, and a folder
/// that can't be read lists nothing. At most 200 000 entries and 32 MiB of paths, then
/// `truncated`.
#[utoipa::path(
    get,
    path = "/plugin-access/net/tree",
    tag = "plugin-access",
    operation_id = "getPluginNetTree",
    params(TreeQuery),
    responses(
        (status = OK, description = "The path and what lies below it", body = NetTree),
        (status = BAD_REQUEST, description = "The path isn't absolute", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "The shared runner token, or a path outside the plugin's network grants (`net_not_granted`) or refused by the share (`net_denied`)", body = ApiError),
        (status = NOT_FOUND, description = "No such file or folder (`net_missing`); without a code, a host that serves no network folders", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "Nobody is signed in on the host, or the share didn't answer: `params.reason` is `signed_out` or `offline`", body = ApiError),
    )
)]
pub(crate) async fn get_net_tree(
    State(st): State<Arc<MgmtState>>,
    who: Option<Extension<PluginIdentity>>,
    query: Result<Query<TreeQuery>, QueryRejection>,
) -> Response {
    let Some(id) = caller_id(who) else {
        return no_identity();
    };
    let Query(q) = match query {
        Ok(q) => q,
        Err(e) => return api_error(e.status(), &e.body_text()),
    };
    if let Some(answer) = unserved() {
        return answer;
    }
    let access = Arc::clone(&st.access);
    let turns = turns_of(&id);
    let listed = bounded(turns, CHANGE_WAIT, move || {
        let target = netfs::target(&access, &id, &q.path, false)?;
        netfs::tree(&target, q.depth)
    });
    match listed.await {
        Ok(tree) => Json(tree).into_response(),
        Err(e) => refused(e),
    }
}

/// Read a chunk of a file in a network folder
///
/// At most 8 MiB from `offset`. `x-pf-size` carries the file's size on every answer; from the end
/// on, or with `length` 0, the body is empty.
#[utoipa::path(
    get,
    path = "/plugin-access/net/file",
    tag = "plugin-access",
    operation_id = "readPluginNetFile",
    params(ReadQuery),
    responses(
        (status = OK, description = "The bytes read", content_type = "application/octet-stream",
            headers(("x-pf-size" = u64, description = "The file's size in bytes"))),
        (status = BAD_REQUEST, description = "The path isn't absolute, or names a folder", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "The shared runner token, or a path outside the plugin's network grants (`net_not_granted`) or refused by the share (`net_denied`)", body = ApiError),
        (status = NOT_FOUND, description = "No such file (`net_missing`); without a code, a host that serves no network folders", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "Nobody is signed in on the host, or the share didn't answer: `params.reason` is `signed_out` or `offline`", body = ApiError),
    )
)]
pub(crate) async fn read_net_file(
    State(st): State<Arc<MgmtState>>,
    who: Option<Extension<PluginIdentity>>,
    query: Result<Query<ReadQuery>, QueryRejection>,
) -> Response {
    let Some(id) = caller_id(who) else {
        return no_identity();
    };
    let Query(q) = match query {
        Ok(q) => q,
        Err(e) => return api_error(e.status(), &e.body_text()),
    };
    if let Some(answer) = unserved() {
        return answer;
    }
    let access = Arc::clone(&st.access);
    let turns = turns_of(&id);
    let read = bounded(turns, CHUNK_WAIT, move || {
        let target = netfs::target(&access, &id, &q.path, false)?;
        netfs::read(&target, q.offset, q.length)
    });
    match read.await {
        Ok((bytes, size)) => {
            let headers = [
                (header::CONTENT_TYPE, "application/octet-stream".to_string()),
                (HeaderName::from_static("x-pf-size"), size.to_string()),
            ];
            (headers, bytes).into_response()
        }
        Err(e) => refused(e),
    }
}

/// Write a chunk of a file in a network folder
///
/// A body of at most 8 MiB. `offset` 0 creates the file or empties it first, an empty body
/// included; any other offset must equal the file's size. A caller owns atomicity: write
/// `x.part`, then rename it.
#[utoipa::path(
    put,
    path = "/plugin-access/net/file",
    tag = "plugin-access",
    operation_id = "writePluginNetFile",
    params(WriteQuery),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses(
        (status = OK, description = "The file's size after the write", body = NetWritten),
        (status = BAD_REQUEST, description = "The path isn't absolute, or `offset` is missing", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "The shared runner token, or a path outside the plugin's writable network grants (`net_not_granted`) or refused by the share (`net_denied`)", body = ApiError),
        (status = NOT_FOUND, description = "No such folder, or no such file for a later chunk (`net_missing`); without a code, a host that serves no network folders", body = ApiError),
        (status = CONFLICT, description = "`offset` isn't the file's size (`net_offset`)", body = ApiError),
        (status = PAYLOAD_TOO_LARGE, description = "The body is over 8 MiB", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "Nobody is signed in on the host, or the share didn't answer: `params.reason` is `signed_out` or `offline`", body = ApiError),
    )
)]
pub(crate) async fn write_net_file(
    State(st): State<Arc<MgmtState>>,
    who: Option<Extension<PluginIdentity>>,
    query: Result<Query<WriteQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Some(id) = caller_id(who) else {
        return no_identity();
    };
    let (Query(q), body) = match (query, body) {
        (Ok(q), Ok(body)) => (q, body),
        (Err(e), _) => return api_error(e.status(), &e.body_text()),
        (_, Err(e)) => return api_error(e.status(), &e.body_text()),
    };
    if let Some(answer) = unserved() {
        return answer;
    }
    let access = Arc::clone(&st.access);
    let turns = turns_of(&id);
    let written = bounded(turns, CHUNK_WAIT, move || {
        let target = netfs::target(&access, &id, &q.path, true)?;
        netfs::write(&target, q.offset, &body)
    });
    match written.await {
        Ok(size) => Json(NetWritten { size }).into_response(),
        Err(e) => refused(e),
    }
}

/// Make, move or remove in a network folder
///
/// `mkdir` makes the parents too. `remove` takes a file, or a folder with everything in it; a
/// missing path is fine. `rename` needs both ends in write grants. The grant's own folder is
/// never moved or removed.
#[utoipa::path(
    post,
    path = "/plugin-access/net/change",
    tag = "plugin-access",
    operation_id = "changePluginNet",
    request_body = NetChange,
    responses(
        (status = NO_CONTENT, description = "Done"),
        (status = BAD_REQUEST, description = "An unknown `op`, a `rename` without `to`, or a path that isn't absolute", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "The shared runner token, or a path outside the plugin's writable network grants (`net_not_granted`) or refused by the share (`net_denied`)", body = ApiError),
        (status = NOT_FOUND, description = "Nothing to rename (`net_missing`); without a code, a host that serves no network folders", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "Nobody is signed in on the host, or the share didn't answer: `params.reason` is `signed_out` or `offline`", body = ApiError),
    )
)]
pub(crate) async fn change_net(
    State(st): State<Arc<MgmtState>>,
    who: Option<Extension<PluginIdentity>>,
    body: Result<Json<NetChange>, JsonRejection>,
) -> Response {
    let Some(id) = caller_id(who) else {
        return no_identity();
    };
    let change = match body {
        Ok(Json(change)) => change,
        Err(e) => return api_error(StatusCode::BAD_REQUEST, &e.body_text()),
    };
    let to = match (&change.op, change.to) {
        (NetChangeOp::Rename, None) => {
            return api_error(StatusCode::BAD_REQUEST, "`rename` needs `to`");
        }
        (_, to) => to,
    };
    if let Some(answer) = unserved() {
        return answer;
    }
    let access = Arc::clone(&st.access);
    let turns = turns_of(&id);
    let done = bounded(turns, CHANGE_WAIT, move || {
        let target = netfs::target(&access, &id, &change.path, true)?;
        match (change.op, to) {
            (NetChangeOp::Mkdir, _) => netfs::mkdir(&target),
            (NetChangeOp::Remove, _) => netfs::remove(&target),
            (NetChangeOp::Rename, to) => {
                let to = netfs::target(&access, &id, to.as_deref().unwrap_or_default(), true)?;
                netfs::rename(&target, &to)
            }
        }
    });
    match done.await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => refused(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt as _;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn answer(e: NetError) -> (StatusCode, serde_json::Value) {
        let res = refused(e);
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    /// Each refusal has the status and the code the kit reads, and a 503 says why.
    #[tokio::test]
    async fn each_refusal_answers_its_status_and_code() {
        for (e, status, code) in [
            (
                NetError::NotGranted,
                StatusCode::FORBIDDEN,
                "net_not_granted",
            ),
            (NetError::Denied, StatusCode::FORBIDDEN, "net_denied"),
            (NetError::Missing, StatusCode::NOT_FOUND, "net_missing"),
            (NetError::Offset, StatusCode::CONFLICT, "net_offset"),
        ] {
            let (got, body) = answer(e).await;
            assert_eq!((got, body["code"].as_str()), (status, Some(code)));
        }
        for (e, code, reason) in [
            (NetError::SignedOut, "net_signed_out", "signed_out"),
            (NetError::Offline, "net_unreachable", "offline"),
        ] {
            let (got, body) = answer(e).await;
            assert_eq!(got, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["code"], code);
            assert_eq!(body["params"]["reason"], reason);
        }
        let (got, body) = answer(NetError::Invalid("the path must be absolute")).await;
        assert_eq!((got, body.get("code")), (StatusCode::BAD_REQUEST, None));
        let failed = NetError::Failed(std::io::Error::other("disk full"));
        assert_eq!(answer(failed).await.0, StatusCode::INTERNAL_SERVER_ERROR);
    }

    /// A fifth call waits for a turn and runs once one ends; none is refused.
    #[tokio::test]
    async fn a_fifth_call_waits_its_turn() {
        let turns = Arc::new(Semaphore::new(TURNS));
        let running = Arc::new(AtomicUsize::new(0));
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Arc::new(Mutex::new(held));
        let mut calls = Vec::new();
        for _ in 0..TURNS {
            let (running, held) = (running.clone(), held.clone());
            calls.push(tokio::spawn(bounded(
                turns.clone(),
                CHUNK_WAIT,
                move || {
                    running.fetch_add(1, Ordering::SeqCst);
                    held.lock().unwrap().recv().unwrap();
                    Ok(())
                },
            )));
        }
        while running.load(Ordering::SeqCst) < TURNS {
            tokio::task::yield_now().await;
        }
        let fifth = {
            let running = running.clone();
            tokio::spawn(bounded(turns.clone(), CHUNK_WAIT, move || {
                Ok(running.fetch_add(1, Ordering::SeqCst))
            }))
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(running.load(Ordering::SeqCst), TURNS, "the fifth waits");
        release.send(()).unwrap();
        assert_eq!(fifth.await.unwrap().unwrap(), TURNS);
        for _ in 1..TURNS {
            release.send(()).unwrap();
        }
        for call in calls {
            call.await.unwrap().unwrap();
        }
    }

    /// A call past its wait answers offline and keeps its turn until its work ends.
    #[tokio::test]
    async fn a_silent_share_answers_offline_in_time() {
        let turns = Arc::new(Semaphore::new(1));
        let (release, held) = std::sync::mpsc::channel::<()>();
        let wait = Duration::from_millis(100);
        let silent = bounded(turns.clone(), wait, move || {
            held.recv().unwrap();
            Ok(())
        });
        assert!(matches!(silent.await, Err(NetError::Offline)));
        assert_eq!(
            turns.available_permits(),
            0,
            "the work still holds its turn"
        );
        let queued = bounded(turns.clone(), wait, || Ok(()));
        assert!(matches!(queued.await, Err(NetError::Offline)));
        release.send(()).unwrap();
        let next = bounded(turns.clone(), CHUNK_WAIT, || Ok(7));
        assert_eq!(next.await.unwrap(), 7);
    }
}
