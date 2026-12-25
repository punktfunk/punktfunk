//! GameStream nvhttp: plain HTTP on 47989 and mutual-TLS on 47984.
//!
//! Routes: `/serverinfo`, `/pair`, `/unpair`, `/applist`, `/appasset`, `/launch`, `/resume`,
//! `/cancel` ([`routes`]).
//! HTTPS is mTLS; `/serverinfo` reports `PairStatus=1` only for a pinned client cert.
//!
//! The PIN is out of band via bearer `POST /api/v1/pair/pin`. Do not add an nvhttp PIN
//! route — a client could submit the PIN it already displays and pin its own cert.
//!
//! Pairing and grants: `design/per-client-access.md`.

use super::tls::{LocalAddr, PeerAddr, PeerCertFingerprint};
use super::GsState;
use super::{serverinfo, LaunchSession, HTTPS_PORT, HTTP_PORT, RTSP_PORT};
use anyhow::{anyhow, Context, Result};
use axum::{
    extract::{Query, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, MethodRouter},
    Extension, Router,
};
use punktfunk_core::quic::{GRANT_ALL, GRANT_LAUNCH};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

/// HTTPS listener: the client presented a cert (mTLS). HTTP is never paired.
#[derive(Clone, Copy)]
struct Https(bool);

pub async fn run(state: Arc<GsState>) -> Result<()> {
    // Request and verify the client cert; Moonlight presents one after pairing.
    let tls = super::tls::server_config(&state.identity.cert_pem, &state.identity.key_pem)?;

    let http_addr = SocketAddr::from(([0, 0, 0, 0], HTTP_PORT));
    let https_addr = SocketAddr::from(([0, 0, 0, 0], HTTPS_PORT));
    tracing::info!(%http_addr, %https_addr, "nvhttp listening (serverinfo + pair + launch)");

    // HTTPS handshake attaches `PeerCertFingerprint`; post-pair routes gate on the allow-list.
    tokio::try_join!(
        super::tls::serve_plain(http_addr, router(state.clone(), false)),
        super::tls::serve_https(https_addr, router(state, true), tls),
    )?;
    Ok(())
}

/// Pinned SHA-256 of the HTTPS client cert. HTTP has no cert, so never paired.
fn peer_is_paired(peer: &Option<Extension<PeerCertFingerprint>>, st: &GsState) -> bool {
    let Some(Extension(PeerCertFingerprint(Some(fp)))) = peer else {
        return false;
    };
    st.paired
        .lock()
        .unwrap()
        .iter()
        .any(|der| hex::encode(punktfunk_core::quic::endpoint::cert_fingerprint(der)) == *fp)
}

/// Hex fingerprint as the 32-byte form [`LaunchSession::owner_fp`] stores.
fn peer_fp(peer: &Option<Extension<PeerCertFingerprint>>) -> Option<[u8; 32]> {
    match peer {
        Some(Extension(PeerCertFingerprint(Some(fp)))) => hex::decode(fp)
            .ok()
            .and_then(|v| <[u8; 32]>::try_from(v).ok()),
        _ => None,
    }
}

/// Effective grant mask for this HTTPS peer. `None` is expired — fail closed like unpaired.
/// No registry row is ungoverned (`GRANT_ALL`); a console-created row governs. Certless
/// peers also return `None` (they never pass [`peer_is_paired`]). See
/// `design/per-client-access.md`.
fn peer_grants(peer: &Option<Extension<PeerCertFingerprint>>, st: &GsState) -> Option<u32> {
    let Some(Extension(PeerCertFingerprint(Some(fp)))) = peer else {
        return None;
    };
    match st.access.get() {
        Some(np) => np.moonlight_effective(fp, crate::clock::unix_secs()),
        // No registry (tests / embedders that skip `serve`): pre-grants = full control.
        None => Some(GRANT_ALL),
    }
}

/// The refusal Moonlight shows when this peer may not open or resume app `appid`. An entry that
/// starts nothing on the host needs no `GRANT_LAUNCH`, like a native connect that names no title.
/// An app the catalog lacks needs it.
fn access_refusal(
    what: &'static str,
    peer: &Option<Extension<PeerCertFingerprint>>,
    st: &GsState,
    appid: Option<u32>,
) -> Option<&'static str> {
    let Some(grants) = peer_grants(peer, st) else {
        tracing::warn!("{what} rejected — this client's access has expired");
        return Some(EXPIRED);
    };
    let entry = || appid.and_then(super::apps::by_id);
    if grants & GRANT_LAUNCH == 0 && entry().is_none_or(|a| a.starts_something()) {
        tracing::warn!("{what} rejected — this client's access grants do not include Launch");
        return Some(NO_LAUNCH);
    }
    None
}

/// [`owner_opens`] for this peer.
fn opens_owner(peer: &Option<Extension<PeerCertFingerprint>>, st: &GsState) -> bool {
    let fp = match peer {
        Some(Extension(PeerCertFingerprint(Some(fp)))) => Some(fp.as_str()),
        _ => None,
    };
    owner_opens(st, fp)
}

/// Whether device `fp` may play the owner's profile, which a GameStream session plays as.
/// Moonlight has no profiles and no prompt: a locked owner opens only for a Moonlight device on
/// its list. No profile store, as in a test that skips `serve`, locks nothing.
pub(super) fn owner_opens(st: &GsState, fp: Option<&str>) -> bool {
    let Some(profiles) = st.profiles.get() else {
        return true;
    };
    let owner = profiles
        .owner_id()
        .unwrap_or_else(|| crate::profiles::OPERATOR_PROFILE_ID.to_string());
    profiles.opens(&owner, fp) == crate::profiles::Opens::Yes
}

/// Whether the client of certificate `fp` may still play here, asked for as long as a game it left
/// runs: paired, its time not up, and the owner's profile open to it. An access record it had at
/// launch has to stand. A client with no certificate read always may.
pub(super) fn owner_access(st: &Arc<GsState>, fp: Option<[u8; 32]>) -> crate::vdisplay::Access {
    let Some(fp) = fp else {
        return Default::default();
    };
    let (st, hex) = (Arc::clone(st), hex::encode(fp));
    let now = crate::clock::unix_secs();
    let governed = (st.access.get()).is_some_and(|np| np.effective(&hex, now).is_some());
    crate::vdisplay::Access::new(move || {
        let paired = st.paired.lock().unwrap_or_else(|e| e.into_inner());
        let listed = paired.iter().any(|der| crate::https::sha256(der) == fp);
        drop(paired);
        let in_time = st.access.get().is_none_or(|np| {
            let now = crate::clock::unix_secs();
            np.moonlight_effective(&hex, now).is_some() && (!governed || np.still_admits(&hex))
        });
        listed && in_time && owner_opens(&st, Some(&hex))
    })
}

/// The owner's profile as events and play time name it. `None` with no profile store or no owner
/// in it.
pub(super) fn owner_profile(st: &GsState) -> Option<crate::events::ProfileRef> {
    let profiles = st.profiles.get()?;
    let owner = profiles.pick(None, Some(&profiles.owner_id()?)).ok()?;
    Some(crate::events::ProfileRef {
        id: owner.id,
        display_name: owner.display_name,
    })
}

/// Resume/cancel: true if there is no session, fingerprints match, or either side is unknown.
/// Unknown fingerprints fail open so a same-client control is never locked out.
fn peer_may_control_session(peer: &Option<Extension<PeerCertFingerprint>>, st: &GsState) -> bool {
    match st.launch.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        None => true,
        Some(session) => match (session.owner_fp, peer_fp(peer)) {
            (Some(owner), Some(caller)) => owner == caller,
            // Unknown fp: pairing already passed; fail open.
            _ => true,
        },
    }
}

/// What a route demands of its caller. Every route is built from [`routes`], so one cannot
/// exist without a row here; the classification test drives each row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    /// Either listener, any peer: the answer is what pairing itself needs.
    Open,
    /// A pinned HTTPS client cert, else the nvhttp error XML.
    Paired,
    /// Same gate, refused with a bare 403: the body would be read as an image.
    PairedAsset,
}

/// The whole nvhttp surface, each route with its gate.
fn routes() -> [(&'static str, Gate, MethodRouter<Arc<GsState>>); 8] {
    [
        ("/serverinfo", Gate::Open, get(h_serverinfo)),
        ("/pair", Gate::Open, get(h_pair)),
        ("/unpair", Gate::Open, get(h_unpair)),
        ("/applist", Gate::Paired, get(h_applist)),
        ("/appasset", Gate::PairedAsset, get(h_appasset)),
        ("/launch", Gate::Paired, get(h_launch)),
        ("/resume", Gate::Paired, get(h_resume)),
        ("/cancel", Gate::Paired, get(h_cancel)),
    ]
}

fn gate_for(path: &str) -> Option<Gate> {
    routes()
        .iter()
        .find(|(p, _, _)| *p == path)
        .map(|(_, g, _)| *g)
}

/// The open routes plus the paired ones behind one [`require_paired`] layer.
fn router(state: Arc<GsState>, https: bool) -> Router {
    let mut open = Router::new();
    let mut paired = Router::new();
    for (path, gate, handler) in routes() {
        match gate {
            Gate::Open => open = open.route(path, handler),
            Gate::Paired | Gate::PairedAsset => paired = paired.route(path, handler),
        }
    }
    let paired = paired.route_layer(middleware::from_fn_with_state(
        state.clone(),
        require_paired,
    ));
    open.merge(paired)
        .layer(Extension(Https(https)))
        .with_state(state)
}

/// The paired gate, once, ahead of every [`Gate::Paired`] handler: a pinned HTTPS client cert
/// ([`peer_is_paired`]) or the route's rejection. Handlers behind it still read the
/// fingerprint for grants and ownership.
async fn require_paired(State(st): State<Arc<GsState>>, req: Request, next: Next) -> Response {
    let peer = req
        .extensions()
        .get::<PeerCertFingerprint>()
        .cloned()
        .map(Extension);
    if peer_is_paired(&peer, &st) {
        return next.run(req).await;
    }
    let path = req.uri().path();
    tracing::warn!(path, "nvhttp request rejected — client is not paired");
    if gate_for(path) == Some(Gate::PairedAsset) {
        StatusCode::FORBIDDEN.into_response()
    } else {
        xml(error_xml(NOT_PAIRED)).into_response()
    }
}

fn xml(body: String) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/xml")], body)
}

async fn h_serverinfo(
    State(st): State<Arc<GsState>>,
    Extension(Https(https)): Extension<Https>,
    peer: Option<Extension<PeerCertFingerprint>>,
    local: Option<Extension<LocalAddr>>,
) -> impl IntoResponse {
    let paired = https && peer_is_paired(&peer, &st);
    // Owner-only `currentgame`: Moonlight uses it to show Resume/Quit.
    let current_game = if paired {
        owner_current_game(
            &st.launch.lock().unwrap_or_else(|e| e.into_inner()),
            peer_fp(&peer),
        )
    } else {
        0
    };
    let reached = local.map(|Extension(LocalAddr(a))| a.ip());
    xml_off_runtime(move || {
        serverinfo::serverinfo_xml(&st.host, https, paired, current_game, reached)
    })
    .await
}

/// The document `build` writes, on a blocking thread: it names what the GPU encodes, and the
/// first such question opens the driver.
async fn xml_off_runtime(build: impl FnOnce() -> String + Send + 'static) -> impl IntoResponse {
    let built = tokio::task::spawn_blocking(build).await;
    built
        .map(xml)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// `currentgame` for this caller: the live appid only when both fingerprints are known and
/// equal, else 0. Stricter than [`peer_may_control_session`]: unknown fps fail closed here
/// (advertisement) but open there (control).
fn owner_current_game(launch: &Option<LaunchSession>, caller: Option<[u8; 32]>) -> u32 {
    match (launch, caller) {
        (Some(s), Some(fp)) if s.owner_fp == Some(fp) => s.appid,
        _ => 0,
    }
}

async fn h_applist(peer: Option<Extension<PeerCertFingerprint>>) -> impl IntoResponse {
    let device = peer_fp(&peer);
    xml_off_runtime(move || super::apps::applist_xml(device)).await
}

/// Cover or mark tile for `appid`. Fetch is disk+network, so `spawn_blocking`. 404 (no art, no
/// known mark, or fetch failure) is Moonlight's title-only placeholder.
async fn h_appasset(Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(appid) = q.get("appid").and_then(|s| s.parse::<u32>().ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match tokio::task::spawn_blocking(move || super::apps::appasset_bytes(appid)).await {
        Ok(Some((bytes, ctype))) => ([(header::CONTENT_TYPE, ctype)], bytes).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn h_launch(
    State(st): State<Arc<GsState>>,
    peer: Option<Extension<PeerCertFingerprint>>,
    addr: Option<Extension<PeerAddr>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    // This device's own rule, else the host's. GameStream holds one session, so the default
    // `separate` steals it (`gamestream_admission`).
    let conflict = crate::vdisplay::admission::effective_conflict(peer_fp(&peer));
    launch_under(st, peer, addr, q, conflict).await
}

/// `/launch` under an explicit mode-conflict policy.
async fn launch_under(
    st: Arc<GsState>,
    peer: Option<Extension<PeerCertFingerprint>>,
    addr: Option<Extension<PeerAddr>>,
    q: HashMap<String, String>,
    conflict: crate::vdisplay::policy::ModeConflict,
) -> Response {
    // GameStream has no reject codes; the client shows the refusal's `status_message`.
    if let Some(why) = access_refusal("launch", &peer, &st, Some(asked_app(&q))) {
        return xml(error_xml(why)).into_response();
    }
    if !opens_owner(&peer, &st) {
        tracing::warn!("launch rejected — the owner's profile is locked to other devices");
        return xml(error_xml(LOCKED)).into_response();
    }
    let req_fp: Option<[u8; 32]> = peer_fp(&peer);

    // Snapshot owner + mode (Copy) so the launch lock is not held over admission.
    let mut steal = false;
    {
        let live = st
            .launch
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| (s.owner_fp, (s.width, s.height, s.fps)));
        match gamestream_admission(live, req_fp, conflict) {
            GsDecision::Serve => {}
            GsDecision::Steal => steal = true,
            GsDecision::Reject(why) => {
                tracing::warn!(
                    why,
                    "GameStream launch rejected — the session belongs to another client"
                );
                return (StatusCode::SERVICE_UNAVAILABLE, xml(error_xml(BUSY))).into_response();
            }
        }
    }

    let hdr = hdr_asked(&q);
    // Off the runtime: checking the mode asks what the GPU encodes, which may open the driver.
    let made = tokio::task::spawn_blocking(move || launch(&q, req_fp)).await;
    match made.context("launch task").and_then(|made| made) {
        Ok(mut session) => {
            let mode = (session.width, session.height, session.fps);
            // Before admission ends anybody's session. Held across the steal below, so a native
            // dial that waits for a slot does not take this one.
            let Some(slot) = st.session_slot() else {
                tracing::warn!("GameStream launch rejected — every session slot is taken");
                return (StatusCode::SERVICE_UNAVAILABLE, xml(error_xml(BUSY))).into_response();
            };
            let (reservation, joined) = match admit_native(&st, conflict, mode, hdr).await {
                Ok(admitted) => admitted,
                Err(busy) => return busy,
            };
            if steal {
                // A drop, not a quit — the same as a native steal victim. `launch` clears
                // first, so the control tick tells the old client while its media stop.
                tracing::info!("GameStream launch steals the session — ending the live one");
                let stolen = crate::events::SessionEndReason::Stolen;
                crate::session_status::end_on(crate::events::Plane::Gamestream, stolen);
                st.end_session("another client took the session");
            }
            // A previous session's media threads hold the fixed ports and finish with host-wide
            // teardown. A `/cancel` just before this lowered the flags long before they exit;
            // with a flag still up the session is live and its threads are not leaving.
            {
                use std::sync::atomic::Ordering::SeqCst;
                if !st.streaming.load(SeqCst) && !st.audio_streaming.load(SeqCst) {
                    wait_media_idle(&st).await;
                }
            }
            // Bind unauthenticated RTSP/UDP to this paired client's source IP.
            session.peer_ip = addr.map(|Extension(PeerAddr(a))| a.ip());
            // New session: last quit reason does not apply (`GsState::quit`).
            st.quit.store(false, std::sync::atomic::Ordering::SeqCst);
            // Mint ping before RTSP SETUP. Media planes use it to tell this client's first
            // datagram from others at the same address.
            st.mint_av_ping();
            *st.joined.lock().unwrap_or_else(|e| e.into_inner()) = joined;
            let_go_unplayed(&st, Some(reservation.id()), PLAY_WAIT);
            *st.hold.lock().unwrap_or_else(|e| e.into_inner()) = Some(reservation);
            {
                // Under `launch`, which a session's end clears first.
                let mut live = st.launch.lock().unwrap_or_else(|e| e.into_inner());
                *st.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(slot);
                *live = Some(session);
            }
            tracing::info!(
                w = session.width,
                h = session.height,
                fps = session.fps,
                rikeyid = session.rikeyid,
                "launch — session created; RTSP at rtsp://{}:{RTSP_PORT}",
                st.host.local_ip()
            );
            xml(session_url_xml(&st, "gamesession")).into_response()
        }
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "launch failed");
            xml(error_xml(LAUNCH_FAILED)).into_response()
        }
    }
}

/// One RTSP request's whole deadline: a client with no PLAY by then has stopped connecting.
const PLAY_WAIT: std::time::Duration = super::rtsp::RTSP_REQUEST_DEADLINE;

/// After `wait`, the launch's hold `id` on the display goes if no PLAY took it. The session slot
/// goes once nothing streams, asked every `wait` until a later launch or resume mints its own
/// ping. The launch itself stays, to resume or cancel.
fn let_go_unplayed(st: &Arc<GsState>, id: Option<u64>, wait: std::time::Duration) {
    let (st, ping) = (st.clone(), st.av_ping_payload());
    tokio::spawn(async move {
        tokio::time::sleep(wait).await;
        {
            let mut hold = st.hold.lock().unwrap_or_else(|e| e.into_inner());
            if id.is_some() && hold.as_ref().map(|r| r.id()) == id {
                tracing::info!("launch display hold released — no PLAY came");
                hold.take();
            }
        }
        loop {
            {
                let mut slot = st.slot.lock().unwrap_or_else(|e| e.into_inner());
                if st.av_ping_payload() != ping {
                    return;
                }
                if !st.streaming.load(std::sync::atomic::Ordering::SeqCst) {
                    slot.take();
                    return;
                }
            }
            tokio::time::sleep(wait).await;
        }
    });
}

/// The launch against the native sessions in the display table, under the same policy: a
/// refusal is the 503 to answer, a steal ends them first, a join returns the owner's display,
/// once a native connect still in bring-up streams. A join of an HDR display needs
/// `hdr_asked`. The reservation holds this launch's place until its stream registers the
/// display; this plane's own rows hold `gs.preempted`, so they never conflict.
async fn admit_native(
    st: &GsState,
    conflict: crate::vdisplay::policy::ModeConflict,
    mode: (u32, u32, u32),
    hdr_asked: bool,
) -> std::result::Result<
    (
        crate::vdisplay::admission::Reservation,
        Option<super::GsJoin>,
    ),
    Response,
> {
    use crate::vdisplay::admission::{admit_under, all_gone, joined_hdr, Admission};
    // `join` may wait out a native connect's bring-up: off the runtime's workers.
    let preempted = st.preempted.clone();
    let admitted =
        tokio::task::spawn_blocking(move || admit_under(conflict, None, mode, preempted));
    let Ok((native, reservation)) = admitted.await else {
        tracing::warn!("GameStream launch rejected — the admission task did not finish");
        return Err((StatusCode::SERVICE_UNAVAILABLE, xml(error_xml(BUSY))).into_response());
    };
    match native {
        Admission::Separate => {}
        Admission::Join(_, d)
            if d.isolation.is_none() && joined_hdr(d.stream_hdr(), hdr_asked).is_none() =>
        {
            tracing::warn!(
                "GameStream launch rejected — the display to share is HDR and this client asked for none"
            );
            let refusal = error_xml(crate::vdisplay::admission::JOIN_NEEDS_HDR);
            return Err((StatusCode::SERVICE_UNAVAILABLE, xml(refusal)).into_response());
        }
        // Moonlight input takes the shared injector, which an isolated owner does not read.
        Admission::Join(live, display) if display.isolation.is_none() => {
            tracing::info!(
                requested = %format_args!("{}x{}@{}", mode.0, mode.1, mode.2),
                live = %format_args!("{}x{}@{}", live.0, live.1, live.2),
                "GameStream launch joins the native session's display"
            );
            return Ok((reservation, Some((live, display))));
        }
        Admission::Steal(victims) => {
            tracing::info!(
                victims = victims.len(),
                "GameStream launch steals the display — ending the native session(s)"
            );
            crate::session_status::stolen(&victims);
            for v in &victims {
                v.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            // A native steal's own bound: a stuck teardown costs no more than this.
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1500);
            while !all_gone(&victims) && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
        Admission::Join(..) => {
            tracing::warn!(
                "GameStream launch rejected — the display to share is an isolated session"
            );
            return Err((StatusCode::SERVICE_UNAVAILABLE, xml(error_xml(BUSY))).into_response());
        }
        Admission::Reject(_) => {
            tracing::warn!("GameStream launch rejected — a native session holds the display");
            return Err((StatusCode::SERVICE_UNAVAILABLE, xml(error_xml(BUSY))).into_response());
        }
    }
    Ok((reservation, None))
}

async fn h_resume(
    State(st): State<Arc<GsState>>,
    peer: Option<Extension<PeerCertFingerprint>>,
    addr: Option<Extension<PeerAddr>>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    // Resume re-attaches input and media, so the same gate as `/launch`, for the running app.
    let app = (st.launch.lock().unwrap_or_else(|e| e.into_inner())).map(|s| s.appid);
    if let Some(why) = access_refusal("resume", &peer, &st, app) {
        return xml(error_xml(why));
    }
    if !opens_owner(&peer, &st) {
        tracing::warn!("resume rejected — the owner's profile is locked to other devices");
        return xml(error_xml(LOCKED));
    }
    if !peer_may_control_session(&peer, &st) {
        tracing::warn!("resume rejected — caller does not own the session");
        return xml(error_xml(NOT_OWNER));
    }
    // The session's own slot, or a free one if it streamed nothing and gave its slot back.
    let Some(slot) = st.session_slot() else {
        tracing::warn!("resume rejected — every session slot is taken");
        return xml(error_xml(BUSY));
    };
    // PLAY skips if `streaming` is still true, so clear the flags and wait for exit.
    st.streaming
        .store(false, std::sync::atomic::Ordering::SeqCst);
    st.audio_streaming
        .store(false, std::sync::atomic::Ordering::SeqCst);
    wait_media_idle(&st).await;
    // Resume mints new rikey; control-GCM and audio-CBC derive from it. Present → replace;
    // malformed → refuse (streaming on keys the client does not hold is worse); absent → keep.
    // Teardown during the wait can clear `launch`. ANNOUNCE re-negotiates audio — ignore
    // surroundAudioInfo here.
    {
        let mut launch = st.launch.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = launch.as_mut() else {
            return xml(error_xml(NO_SESSION));
        };
        // Again under the lock: during the wait another client's launch can have taken the
        // session, and its keys and address must not become this caller's.
        if let (Some(owner), Some(caller)) = (session.owner_fp, peer_fp(&peer)) {
            if owner != caller {
                tracing::warn!("resume rejected — the session changed hands while it stopped");
                return xml(error_xml(NOT_OWNER));
            }
        }
        if q.contains_key("rikey") {
            match parse_rikey(&q) {
                Ok((gcm_key, rikeyid)) => {
                    session.gcm_key = gcm_key;
                    session.rikeyid = rikeyid;
                    tracing::info!(
                        rikeyid,
                        "resume — session re-keyed with the client's fresh rikey"
                    );
                }
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "resume rejected — malformed rikey");
                    return xml(error_xml(RESUME_FAILED));
                }
            }
        }
        // Re-bind RTSP/media IP filters to the resume source; the client may have changed networks.
        if let Some(Extension(PeerAddr(a))) = addr {
            session.peer_ip = Some(a.ip());
        }
        if let Some(on) = host_audio(&q) {
            session.host_audio = on;
        }
        // New ping: RTSP is plaintext until `SS_ENC_CONTROL_V2`, so the previous payload may
        // already be on the wire. Before the slot, whose wait tells sessions apart by ping.
        st.mint_av_ping();
        *st.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(slot);
    }
    let_go_unplayed(&st, None, PLAY_WAIT);
    xml(session_url_xml(&st, "resume"))
}

async fn h_cancel(
    State(st): State<Arc<GsState>>,
    peer: Option<Extension<PeerCertFingerprint>>,
) -> impl IntoResponse {
    // Expiry fails closed; GRANT_LAUNCH does not apply. Cancel is Quit App for the owner
    // (`peer_may_control_session`); denying it wedges the session they are ending.
    if peer_grants(&peer, &st).is_none() {
        tracing::warn!("cancel rejected — this client's access has expired");
        return xml(error_xml(EXPIRED));
    }
    if !peer_may_control_session(&peer, &st) {
        tracing::warn!("cancel rejected — caller does not own the session");
        return xml(error_xml(NOT_OWNER));
    }
    // `/cancel` is Quit App: the client's own stop, as a native client's quit code is. The
    // quit flag makes the virtual display skip keep-alive linger.
    let local = crate::events::SessionEndReason::Local;
    crate::session_status::end_on(crate::events::Plane::Gamestream, local);
    st.quit_session("client /cancel");
    xml("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"200\"><cancel>1</cancel></root>\n".to_string())
}

/// Moonlight sends this over plain HTTP whenever pairing fails, a wrong PIN included, and reads
/// any non-200 as a host fault. It carries no credential, so it only ends the caller's own
/// unfinished ceremony; a pinned cert stays pinned.
async fn h_unpair(
    State(st): State<Arc<GsState>>,
    addr: Option<Extension<PeerAddr>>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if let (Some(uniqueid), Some(Extension(PeerAddr(a)))) = (q.get("uniqueid"), addr) {
        if st.pairing.abandon(uniqueid, a.ip()) {
            tracing::info!(
                uniqueid,
                "pairing abandoned by the client (wrong PIN or cancelled)"
            );
        }
    }
    xml(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"200\"></root>\n"
            .to_string(),
    )
}

/// Until every media thread PLAY started has exited, at most 2 s, so the old session's ports
/// are free and its capturer and lease teardown done before a successor's PLAY. A timeout
/// proceeds, media-less at worst.
async fn wait_media_idle(st: &GsState) {
    let live = st.media.wait_idle(std::time::Duration::ZERO).await;
    if live == 0 {
        return;
    }
    tracing::info!(
        threads = live,
        "stopping the previous connection's media threads"
    );
    if st.media.wait_idle(std::time::Duration::from_secs(2)).await > 0 {
        tracing::warn!("previous media threads still exiting after 2 s; proceeding");
    }
}

/// `rikey` (16-byte AES hex) and `rikeyid`, the 32-bit IV seed. moonlight-common-c prints
/// it signed, moonlight-common-rust unsigned; both mean the same low 32 bits.
fn parse_rikey(q: &HashMap<String, String>) -> Result<([u8; 16], i32)> {
    let rikey = q.get("rikey").ok_or_else(|| anyhow!("missing rikey"))?;
    let key_bytes = hex::decode(rikey).context("rikey hex")?;
    if key_bytes.len() < 16 {
        return Err(anyhow!("rikey too short"));
    }
    let mut gcm_key = [0u8; 16];
    gcm_key.copy_from_slice(&key_bytes[..16]);
    let rikeyid = q
        .get("rikeyid")
        .and_then(|s| s.parse::<i64>().ok())
        .map_or(0, |v| v as u32 as i32);
    Ok((gcm_key, rikeyid))
}

#[cfg(test)]
mod rikey_tests {
    use super::*;

    /// A signed `-5` and an unsigned `4294967291` are the same IV seed.
    #[test]
    fn rikeyid_accepts_both_signed_and_unsigned_forms() {
        let q = |id: &str| {
            HashMap::from([
                ("rikey".to_string(), "11".repeat(16)),
                ("rikeyid".to_string(), id.to_string()),
            ])
        };
        assert_eq!(parse_rikey(&q("-5")).unwrap().1, -5);
        assert_eq!(parse_rikey(&q("4294967291")).unwrap().1, -5);
        assert_eq!(
            parse_rikey(&q("3000000000")).unwrap().1,
            3_000_000_000u32 as i32
        );
        assert_eq!(parse_rikey(&q("9")).unwrap().1, 9);
        assert_eq!(parse_rikey(&q("x")).unwrap().1, 0);
    }
}

/// The session `/launch` asks for, at the mode the cap of its `device`, then its game's overrides,
/// leave of the asked one, and with the controller those overrides name.
fn launch(q: &HashMap<String, String>, device: Option<[u8; 32]>) -> Result<LaunchSession> {
    let (gcm_key, rikeyid) = parse_rikey(q)?;
    let asked = q
        .get("mode")
        .and_then(|m| parse_mode(m))
        .unwrap_or((1920, 1080, 60));
    let fp = crate::vdisplay::policy::fp_hex(device);
    let capped = crate::vdisplay::policy::prefs().cap_mode(fp.as_deref(), asked);
    if capped != asked {
        tracing::info!(
            requested = %format_args!("{}x{}@{}", asked.0, asked.1, asked.2),
            granted = %format_args!("{}x{}@{}", capped.0, capped.1, capped.2),
            "per-device mode cap applied"
        );
    }
    let appid = asked_app(q);
    // A stale shortcut or cached tile must not quietly open the desktop instead.
    let app =
        super::apps::by_id(appid).ok_or_else(|| anyhow!("appid {appid} is not in the catalog"))?;
    let overrides = crate::library::Overrides::load(&crate::library::View::here());
    // ANNOUNCE names the codec, so its largest side is applied there.
    let (width, height, fps) = app.game_mode(&overrides, capped, u32::MAX);
    if (width, height, fps) != capped {
        tracing::info!(
            game = app.library_id.as_deref(),
            requested = %format_args!("{}x{}@{}", capped.0, capped.1, capped.2),
            granted = %format_args!("{width}x{height}@{fps}"),
            "game override applied"
        );
    }
    makeable((width, height, fps), &super::encoder_for(fp.as_deref()))
        .context("client-requested mode")?;
    Ok(LaunchSession {
        gcm_key,
        rikeyid,
        width,
        height,
        fps,
        appid,
        host_audio: host_audio(q).unwrap_or(false),
        peer_ip: None, // `h_launch` fills from the verified HTTPS peer
        owner_fp: device,
        gamepad: app.game_pad(&overrides),
    })
}

/// The host's checks of a client's mode on `encoder`, the launch's resolution, asked before
/// admission ends anybody's session. The size passes if any codec the host offers takes it: the
/// client names its codec at ANNOUNCE.
fn makeable(
    (width, height, fps): (u32, u32, u32),
    encoder: &crate::encode::Resolved,
) -> Result<()> {
    use super::{SCM_AV1_MAIN8, SCM_H264, SCM_HEVC, SCM_PYROWAVE};
    use crate::encode::{validate_refresh, Codec};
    validate_refresh(fps)?;
    let offered = serverinfo::codec_mode_support();
    let taken = [
        (SCM_H264, Codec::H264),
        (SCM_HEVC, Codec::H265),
        (SCM_AV1_MAIN8, Codec::Av1),
        (SCM_PYROWAVE, Codec::PyroWave),
    ]
    .iter()
    .any(|&(bit, codec)| {
        offered & bit != 0 && encoder.validate_dimensions(codec, width, height).is_ok()
    });
    anyhow::ensure!(taken, "no codec of this host takes {width}x{height}");
    Ok(())
}

/// `/launch`'s `appid`; Desktop when it names none.
fn asked_app(q: &HashMap<String, String>) -> u32 {
    q.get("appid").and_then(|s| s.parse().ok()).unwrap_or(1)
}

/// Moonlight's "Play audio on host" (`localAudioPlayMode`), when the request carries it.
fn host_audio(q: &HashMap<String, String>) -> Option<bool> {
    q.get("localAudioPlayMode")
        .and_then(|v| v.trim().parse::<i64>().ok())
        .map(|v| v != 0)
}

/// `/launch`'s `hdrMode`: the client streams HDR. ANNOUNCE's `dynamicRangeMode` confirms it.
fn hdr_asked(q: &HashMap<String, String>) -> bool {
    q.get("hdrMode")
        .and_then(|v| v.trim().parse::<i64>().ok())
        .is_some_and(|v| v != 0)
}

/// GameStream `mode`: `"WxHxFPS"`. A rate of 0 names none and is read as ANNOUNCE reads it.
fn parse_mode(mode: &str) -> Option<(u32, u32, u32)> {
    let mut it = mode.split('x');
    let w = it.next()?.parse().ok()?;
    let h = it.next()?.parse().ok()?;
    let fps = it.next()?.parse().ok()?;
    Some((w, h, if fps == 0 { 60 } else { fps }))
}

/// `(owner_fp, mode)` snapshot for [`gamestream_admission`].
type LiveGs = (Option<[u8; 32]>, (u32, u32, u32));

enum GsDecision {
    /// No session, or the same client again.
    Serve,
    /// End the live session, then serve (`steal`/`separate`: there is one session).
    Steal,
    /// 503, and why — the line an operator reads when a second client is turned away.
    Reject(&'static str),
}

/// Single-session mode-conflict. No session or same client → Serve. A different client
/// applies `policy`; GameStream has no `separate`, so `steal`/`separate` both Steal.
///
/// `join` cannot be honored here: this plane holds one launch on fixed media ports, so a
/// second Moonlight client cannot share the first one's display (a native session's it can,
/// [`admit_native`]). Refusing keeps the client that is already streaming, which is what
/// asking for `join` asked for — stealing its session would be the opposite.
fn gamestream_admission(
    live: Option<LiveGs>,
    req_fp: Option<[u8; 32]>,
    policy: crate::vdisplay::policy::ModeConflict,
) -> GsDecision {
    use crate::vdisplay::policy::ModeConflict;
    let Some((owner, _mode)) = live else {
        return GsDecision::Serve;
    };
    let different = match (owner, req_fp) {
        (Some(o), Some(r)) => o != r,
        _ => true, // unknown owner or anonymous requester: treat as a different client
    };
    if !different {
        return GsDecision::Serve;
    }
    match policy {
        ModeConflict::Reject => GsDecision::Reject("mode_conflict=reject"),
        ModeConflict::Join => {
            GsDecision::Reject("mode_conflict=join, which this plane cannot do — one session")
        }
        ModeConflict::Steal | ModeConflict::Separate => GsDecision::Steal,
    }
}

fn session_url_xml(st: &GsState, tag: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"200\">\n<sessionUrl0>rtsp://{}:{RTSP_PORT}</sessionUrl0>\n<{tag}>1</{tag}>\n</root>\n",
        st.host.local_ip()
    )
}

async fn h_pair(
    State(st): State<Arc<GsState>>,
    peer: Option<Extension<PeerCertFingerprint>>,
    addr: Option<Extension<PeerAddr>>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let uniqueid = q.get("uniqueid").cloned().unwrap_or_default();
    let phrase = q.get("phrase").map(String::as_str);

    let step = phrase
        .filter(|p| *p == "getservercert" || *p == "pairchallenge")
        .or_else(|| {
            [
                "clientchallenge",
                "serverchallengeresp",
                "clientpairingsecret",
            ]
            .into_iter()
            .find(|k| q.contains_key(*k))
        })
        .unwrap_or("?");
    tracing::info!(uniqueid, step, "pair request");

    // Every phase is bound to it: phase 1 parks the PIN under it, 2-4 check it.
    let peer_ip = addr
        .as_ref()
        .map_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), |a| {
            (a.0).0.ip()
        });
    let result = if phrase == Some("getservercert") {
        match (q.get("salt"), q.get("clientcert")) {
            (Some(salt), Some(cc)) => {
                st.pairing
                    .getservercert(&st.identity, &uniqueid, salt, cc, peer_ip)
                    .await
            }
            _ => Ok(pair_error_xml()),
        }
    } else if phrase == Some("pairchallenge") {
        // Last step is over TLS with the just-pinned cert. Only a pinned caller is told they
        // are paired; HTTP or an unpinned cert get the unpaired answer.
        if peer_is_paired(&peer, &st) {
            Ok(paired_ok_xml())
        } else {
            tracing::warn!("pairchallenge rejected — client is not paired");
            Ok(pair_error_xml())
        }
    } else if let Some(v) = q.get("clientchallenge") {
        st.pairing
            .clientchallenge(&st.identity, &uniqueid, v, peer_ip)
    } else if let Some(v) = q.get("serverchallengeresp") {
        st.pairing
            .serverchallengeresp(&st.identity, &uniqueid, v, peer_ip)
    } else if let Some(v) = q.get("clientpairingsecret") {
        let r = st
            .pairing
            .clientpairingsecret(&uniqueid, v, &st.paired, peer_ip);
        // First pairing: bring ENet control up now (idempotent). Moonlight connects control
        // before video; waiting would abort the session.
        if let Err(e) = super::sync_control(&st) {
            tracing::warn!(error = %format!("{e:#}"), "control port sync after pairing failed");
        }
        r
    } else {
        Ok(pair_error_xml())
    };

    let body = result.unwrap_or_else(|e| {
        tracing::warn!(error = %format!("{e:#}"), uniqueid, "pair handler error");
        pair_error_xml()
    });
    xml(body)
}

fn paired_ok_xml() -> String {
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"200\"><paired>1</paired></root>\n"
        .to_string()
}

fn pair_error_xml() -> String {
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"200\"><paired>0</paired></root>\n"
        .to_string()
}

/// Refusal XML. Moonlight puts `status_message` on screen after "Host PC returned error:".
fn error_xml(message: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"400\" status_message=\"{}\"></root>\n",
        super::apps::xml_escape(message)
    )
}

const NOT_PAIRED: &str = "This device isn't paired with the host. Pair it again from Moonlight.";
const NO_LAUNCH: &str = "This device isn't allowed to start games on this host";
const EXPIRED: &str =
    "This device's access to the host has expired. Ask the host's owner to renew it.";
const BUSY: &str = "Another device is streaming from this host. Try again when it finishes.";
const LAUNCH_FAILED: &str =
    "The host couldn't start this app. Refresh the app list, then try again.";
const NOT_OWNER: &str = "This session belongs to another device";
const LOCKED: &str =
    "The host's owner locked their profile to the devices they chose. Ask them to add this one.";
const NO_SESSION: &str = "There's no session to resume. Start the app again.";
const RESUME_FAILED: &str = "The host couldn't resume this session. Start the app again.";

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> Arc<GsState> {
        super::super::test_state()
    }

    fn fp_of(der: &[u8]) -> String {
        hex::encode(punktfunk_core::quic::endpoint::cert_fingerprint(der))
    }

    async fn body_of(resp: Response) -> String {
        let b = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        String::from_utf8(b.to_vec()).unwrap()
    }

    /// One request through the router as the TLS layer would deliver it.
    async fn drive(
        st: &Arc<GsState>,
        path: &str,
        peer: Option<PeerCertFingerprint>,
    ) -> (StatusCode, String) {
        use tower::ServiceExt;
        let mut req = axum::http::Request::builder()
            .uri(path)
            .body(axum::body::Body::empty())
            .unwrap();
        if let Some(p) = peer {
            req.extensions_mut().insert(p);
        }
        let resp = router(st.clone(), true).oneshot(req).await.unwrap();
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    /// Every route has a gate row, and the layer enforces it: an unpaired peer gets each
    /// paired route's own rejection and every open route's answer, while a pinned cert
    /// passes the layer. A route added without a row cannot compile (`routes` is the router).
    #[tokio::test]
    async fn every_nvhttp_route_is_classified_and_the_gate_enforces_it() {
        let st = test_state();
        let der = b"a-client-cert-der".to_vec();
        st.paired.lock().unwrap().push(der.clone());
        let pinned = PeerCertFingerprint(Some(fp_of(&der)));
        let stranger = PeerCertFingerprint(Some(fp_of(b"someone-else")));

        let table = routes();
        let mut seen = std::collections::HashSet::new();
        for (path, _, _) in &table {
            assert!(seen.insert(*path), "{path} is routed twice");
        }
        for (path, gate, _) in &table {
            assert_eq!(gate_for(path), Some(*gate));
            let (status, body) = drive(&st, path, Some(stranger.clone())).await;
            let (certless, _) = drive(&st, path, None).await;
            match gate {
                Gate::Open => {
                    assert_eq!(status, StatusCode::OK, "{path} is open to a stranger");
                    assert_eq!(certless, StatusCode::OK, "{path} is open without a cert");
                }
                Gate::Paired => {
                    assert_eq!(status, StatusCode::OK, "{path}: the nvhttp error is a 200");
                    assert_eq!(
                        body,
                        error_xml(NOT_PAIRED),
                        "{path} must answer a stranger with the error XML"
                    );
                }
                Gate::PairedAsset => {
                    assert_eq!(status, StatusCode::FORBIDDEN, "{path} must 403 a stranger");
                    assert_eq!(certless, StatusCode::FORBIDDEN);
                }
            }
        }
        // The pinned cert passes the layer: `/applist` answers, `/appasset` reaches its own
        // argument check (400, not the gate's 403).
        let (status, body) = drive(&st, "/applist", Some(pinned.clone())).await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(
            body,
            error_xml(NOT_PAIRED),
            "a pinned cert must not be rejected"
        );
        let (status, _) = drive(&st, "/appasset", Some(pinned)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn launch_gate_requires_a_pinned_client_cert() {
        let st = test_state();
        let der = b"a-client-cert-der".to_vec();
        let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(&der)))));

        assert!(!peer_is_paired(&peer, &st), "unknown cert must be rejected");
        assert!(
            !peer_is_paired(&None, &st),
            "no client cert must be rejected"
        );
        assert!(
            !peer_is_paired(&Some(Extension(PeerCertFingerprint(None))), &st),
            "certless HTTPS peer must be rejected"
        );

        st.paired.lock().unwrap().push(der);
        assert!(peer_is_paired(&peer, &st), "pinned cert must be accepted");
        let other = Some(Extension(PeerCertFingerprint(Some(fp_of(
            b"different-der",
        )))));
        assert!(
            !peer_is_paired(&other, &st),
            "a non-pinned cert stays rejected"
        );
    }

    /// A locked owner's profile refuses a Moonlight launch and resume from a device off its list,
    /// with the sentence Moonlight shows, and lets one on it through to the launch itself.
    #[tokio::test]
    async fn a_locked_owner_refuses_moonlight_off_its_list() {
        let st = test_state();
        let (listed, other) = (b"listed-moonlight".to_vec(), b"other-moonlight".to_vec());
        st.paired
            .lock()
            .unwrap()
            .extend([listed.clone(), other.clone()]);
        let path = crate::test_support::scratch().join("profiles.json");
        let profiles = crate::profiles::Profiles::load_with(Some(path), None);
        profiles.ensure_owner("box").unwrap();
        let owner = profiles.owner_id().unwrap();
        let profiles = Arc::new(profiles);
        assert!(st.profiles.set(profiles.clone()).is_ok());
        let launch = |der: &[u8]| {
            let peer = PeerCertFingerprint(Some(fp_of(der)));
            let st = st.clone();
            async move { drive(&st, "/launch", Some(peer)).await.1 }
        };
        assert_eq!(launch(&other).await, error_xml(LAUNCH_FAILED), "open");
        let device = pf_seats::ipc::Device {
            fingerprint: fp_of(&listed),
            name: "Moonlight".into(),
        };
        let locked = profiles.locks().edit(&owner, |lock, now| {
            lock.locked = true;
            lock.admit(&device, now, true)
        });
        assert!(locked.unwrap());
        assert_eq!(launch(&other).await, error_xml(LOCKED));
        assert_eq!(launch(&listed).await, error_xml(LAUNCH_FAILED));
        let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(&other)))));
        let resumed = h_resume(State(st.clone()), peer, None, Query(HashMap::new())).await;
        let body = axum::body::to_bytes(resumed.into_response().into_body(), 1 << 20)
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&body), error_xml(LOCKED));
    }

    /// A Moonlight device's game may outlive none of what ends its live session: its pairing, an
    /// access record it had at launch, the owner's profile.
    #[test]
    fn a_left_game_asks_for_its_moonlight_devices_access() {
        use crate::native_pairing::Access;
        let st = test_state();
        let der = b"left-game-client".to_vec();
        let (hex, fp) = (fp_of(&der), crate::https::sha256(&der));
        st.paired.lock().unwrap().push(der);
        let (np, _) = test_registry("left-game");
        assert!(st.access.set(np.clone()).is_ok());
        let profiles = crate::profiles::Profiles::load_with(
            Some(crate::test_support::scratch().join("profiles.json")),
            None,
        );
        profiles.ensure_owner("box").unwrap();
        let owner = profiles.owner_id().unwrap();
        let profiles = Arc::new(profiles);
        assert!(st.profiles.set(profiles.clone()).is_ok());

        let ungoverned = owner_access(&st, Some(fp));
        assert!(ungoverned.open(), "its certificate is all it needs");
        let until = |expires_unix| Access {
            grants: 0,
            expires_unix,
            until_disconnect: false,
        };
        let now = crate::clock::unix_secs();
        let limited = Some(until(Some(now + 3600)));
        np.add_with_access("Guest", &hex, limited).unwrap();
        let governed = owner_access(&st, Some(fp));
        assert!(governed.open());
        np.set_access(&hex, until(Some(now - 1))).unwrap();
        assert!(!governed.open() && !ungoverned.open(), "its time is up");
        np.remove(&hex).unwrap();
        assert!(!governed.open() && ungoverned.open(), "its record is gone");

        let locked = profiles.locks().edit(&owner, |lock, _| lock.locked = true);
        locked.unwrap();
        assert!(!ungoverned.open(), "the owner's profile is locked to it");
        let locked = profiles.locks().edit(&owner, |lock, _| lock.locked = false);
        locked.unwrap();
        assert!(ungoverned.open());
        st.paired.lock().unwrap().clear();
        assert!(!ungoverned.open(), "unpaired");
        assert!(owner_access(&st, None).open(), "no certificate to ask for");
    }

    #[test]
    fn launch_reads_play_audio_on_host() {
        let mut q = HashMap::from([("rikey".to_string(), "11".repeat(16))]);
        assert!(!launch(&q, None).unwrap().host_audio, "absent means off");
        q.insert("localAudioPlayMode".into(), "1".into());
        assert!(launch(&q, None).unwrap().host_audio);
    }

    #[test]
    fn launch_refuses_an_app_the_catalog_lacks() {
        let mut q = HashMap::from([("rikey".to_string(), "11".repeat(16))]);
        q.insert("appid".into(), "987654321".into());
        assert!(launch(&q, None).is_err());
    }

    #[tokio::test]
    async fn pairchallenge_answers_only_a_pinned_client() {
        async fn challenge(
            st: &Arc<GsState>,
            peer: Option<Extension<PeerCertFingerprint>>,
        ) -> String {
            let q = HashMap::from([("phrase".to_string(), "pairchallenge".to_string())]);
            let resp = h_pair(State(st.clone()), peer, None, Query(q))
                .await
                .into_response();
            let b = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .unwrap();
            String::from_utf8(b.to_vec()).unwrap()
        }

        let st = test_state();
        let der = b"pairchallenge-client-der".to_vec();
        let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(&der)))));

        let plain = challenge(&st, None).await;
        assert!(plain.contains("<paired>0</paired>"), "plain HTTP: {plain}");
        let unpinned = challenge(&st, peer.clone()).await;
        assert!(
            unpinned.contains("<paired>0</paired>"),
            "unpinned cert: {unpinned}"
        );

        st.paired.lock().unwrap().push(der);
        let pinned = challenge(&st, peer).await;
        assert!(pinned.contains("<paired>1</paired>"), "pinned: {pinned}");
    }

    #[test]
    fn gamestream_admission_policy_matrix() {
        use crate::vdisplay::policy::ModeConflict;
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let live = Some((Some(a), (2560, 1440, 120)));
        assert!(matches!(
            gamestream_admission(None, Some(b), ModeConflict::Reject),
            GsDecision::Serve
        ));
        assert!(matches!(
            gamestream_admission(live, Some(a), ModeConflict::Reject),
            GsDecision::Serve
        ));
        assert!(matches!(
            gamestream_admission(live, Some(b), ModeConflict::Reject),
            GsDecision::Reject(_)
        ));
        // Sharing is what `join` asks for and what this plane cannot do, so the client that
        // is streaming keeps its session rather than losing it to the newcomer.
        assert!(matches!(
            gamestream_admission(live, Some(b), ModeConflict::Join),
            GsDecision::Reject(_)
        ));
        assert!(matches!(
            gamestream_admission(live, Some(b), ModeConflict::Steal),
            GsDecision::Steal
        ));
        assert!(matches!(
            gamestream_admission(live, Some(b), ModeConflict::Separate),
            GsDecision::Steal
        ));
        // No cert: treat as a different client.
        assert!(matches!(
            gamestream_admission(live, None, ModeConflict::Reject),
            GsDecision::Reject(_)
        ));
    }

    fn test_registry(
        tag: &str,
    ) -> (
        Arc<crate::native_pairing::NativePairing>,
        std::path::PathBuf,
    ) {
        let p = crate::test_support::scratch().join(format!("pf-nvhttp-access-{tag}.json"));
        let np = Arc::new(
            crate::native_pairing::NativePairing::load_with(Some(p.clone()), None, false).unwrap(),
        );
        (np, p)
    }

    #[test]
    fn peer_grants_resolution_rule() {
        use crate::native_pairing::Access;
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let st = test_state();
        let der = b"grants-client-der".to_vec();
        let fp_hex = fp_of(&der);
        let peer = Some(Extension(PeerCertFingerprint(Some(fp_hex.clone()))));

        assert_eq!(peer_grants(&peer, &st), Some(GRANT_ALL));

        let (np, store) = test_registry("rule");
        assert!(st.access.set(np.clone()).is_ok());
        assert_eq!(peer_grants(&peer, &st), Some(GRANT_ALL));
        np.add_with_access(
            "Guest",
            &fp_hex,
            Some(Access {
                grants: GRANT_GAMEPAD,
                expires_unix: None,
                until_disconnect: false,
            }),
        )
        .unwrap();
        assert_eq!(peer_grants(&peer, &st), Some(GRANT_GAMEPAD));
        assert_eq!(peer_grants(&peer, &st).unwrap() & GRANT_LAUNCH, 0);
        np.set_access(
            &fp_hex,
            Access {
                grants: GRANT_ALL,
                expires_unix: Some(crate::clock::unix_secs() - 5),
                until_disconnect: false,
            },
        )
        .unwrap();
        assert_eq!(peer_grants(&peer, &st), None);
        assert_eq!(peer_grants(&None, &st), None);
        assert_eq!(
            peer_grants(&Some(Extension(PeerCertFingerprint(None))), &st),
            None
        );
        let _ = std::fs::remove_file(&store);
    }

    /// A device without the launch grant opens and resumes Desktop, as a native connect that
    /// names no title does. An entry that starts something needs the grant on both routes.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn desktop_needs_no_launch_grant() {
        use crate::session_launch::launch_rows;
        if !launch_rows::in_scratch_child(module_path!(), "desktop_needs_no_launch_grant") {
            return;
        }
        let apps = r#"[{"id":1,"title":"Desktop"}, {"id":7,"title":"Game","cmd":"true"},
            {"id":8,"title":"Big Picture","prep":[{"do":"true"}]}]"#;
        std::fs::write(pf_paths::config_dir().join("apps.json"), apps).unwrap();
        let st = test_state();
        let der = b"no-launch-client".to_vec();
        let peer = PeerCertFingerprint(Some(fp_of(&der)));
        st.paired.lock().unwrap().push(der.clone());
        let (np, _store) = test_registry("desktop");
        let access = crate::native_pairing::Access {
            grants: GRANT_ALL & !GRANT_LAUNCH,
            expires_unix: None,
            until_disconnect: false,
        };
        np.add_with_access("Guest", &fp_of(&der), Some(access))
            .unwrap();
        assert!(st.access.set(np).is_ok());

        let refused = error_xml(NO_LAUNCH);
        let rikey = "22".repeat(16);
        let launch = |appid: u32| format!("/launch?appid={appid}&rikey={rikey}&rikeyid=9");
        for title in [7, 8] {
            let (_, body) = drive(&st, &launch(title), Some(peer.clone())).await;
            assert_eq!(body, refused, "app {title} starts something");
            *st.launch.lock().unwrap() = Some(LaunchSession {
                appid: title,
                ..owned_session(&der)
            });
            let (_, body) = drive(&st, "/resume", Some(peer.clone())).await;
            assert_eq!(body, refused, "resume of app {title}");
            *st.launch.lock().unwrap() = None;
        }
        let (_, body) = drive(&st, &launch(1), Some(peer.clone())).await;
        assert!(body.contains("<gamesession>1</gamesession>"), "{body}");
        let (_, body) = drive(&st, "/resume", Some(peer)).await;
        assert!(body.contains("<resume>1</resume>"), "{body}");
    }

    #[tokio::test]
    async fn resume_and_cancel_honor_grants_and_expiry() {
        use crate::native_pairing::Access;
        use punktfunk_core::quic::GRANT_GAMEPAD;

        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let (_row, life) = crate::session_status::tests::fake_compat();
        let st = test_state();
        let der = b"resume-grants-client".to_vec();
        let fp_hex = fp_of(&der);
        let owner_fp = punktfunk_core::quic::endpoint::cert_fingerprint(&der);
        st.paired.lock().unwrap().push(der);
        let peer = Some(Extension(PeerCertFingerprint(Some(fp_hex.clone()))));
        let (np, store) = test_registry("resume");
        assert!(st.access.set(np.clone()).is_ok());
        let session = LaunchSession {
            gcm_key: [0; 16],
            rikeyid: 0,
            width: 1920,
            height: 1080,
            fps: 60,
            appid: 987654321, // no catalog entry, so resuming it takes the launch grant
            host_audio: false,
            peer_ip: None,
            owner_fp: Some(owner_fp),
            gamepad: Default::default(),
        };
        *st.launch.lock().unwrap() = Some(session);

        let ok = body_of(
            h_resume(State(st.clone()), peer.clone(), None, Query(HashMap::new()))
                .await
                .into_response(),
        )
        .await;
        assert!(ok.contains("<resume>1</resume>"), "ungoverned resume: {ok}");

        let now = crate::clock::unix_secs();
        np.add_with_access(
            "Guest",
            &fp_hex,
            Some(Access {
                grants: GRANT_GAMEPAD,
                expires_unix: Some(now + 3600),
                until_disconnect: false,
            }),
        )
        .unwrap();
        let no = body_of(
            h_resume(State(st.clone()), peer.clone(), None, Query(HashMap::new()))
                .await
                .into_response(),
        )
        .await;
        assert!(!no.contains("<resume>1</resume>"), "no-LAUNCH resume: {no}");

        np.set_access(
            &fp_hex,
            Access {
                grants: GRANT_ALL,
                expires_unix: Some(now - 5),
                until_disconnect: false,
            },
        )
        .unwrap();
        let no = body_of(
            h_resume(State(st.clone()), peer.clone(), None, Query(HashMap::new()))
                .await
                .into_response(),
        )
        .await;
        assert!(!no.contains("<resume>1</resume>"), "expired resume: {no}");
        let no = body_of(
            h_cancel(State(st.clone()), peer.clone())
                .await
                .into_response(),
        )
        .await;
        assert!(!no.contains("<cancel>1</cancel>"), "expired cancel: {no}");
        assert!(
            st.launch.lock().unwrap().is_some(),
            "a refused cancel must not tear the session down"
        );
        assert!(!life.stopping());

        // Owner cancel is not GRANT_LAUNCH-gated: a limited client can still quit.
        np.set_access(
            &fp_hex,
            Access {
                grants: GRANT_GAMEPAD,
                expires_unix: Some(now + 3600),
                until_disconnect: false,
            },
        )
        .unwrap();
        let ok = body_of(
            h_cancel(State(st.clone()), peer.clone())
                .await
                .into_response(),
        )
        .await;
        assert!(ok.contains("<cancel>1</cancel>"), "owner cancel: {ok}");
        assert!(st.launch.lock().unwrap().is_none(), "cancel tears down");
        // Quit App is the client's own stop, as a native client's quit code is.
        let local = Some(crate::events::SessionEndReason::Local);
        assert_eq!(life.reason(), local);
        let _ = std::fs::remove_file(&store);
    }

    /// Non-owner / unknown fp sees `currentgame=0`, so Moonlight stays on `/launch` (admission)
    /// instead of owner-only `/resume`.
    #[test]
    fn current_game_is_owner_scoped() {
        let owner = [7u8; 32];
        let other = [9u8; 32];
        let session = |owner_fp: Option<[u8; 32]>| {
            Some(LaunchSession {
                gcm_key: [0; 16],
                rikeyid: 0,
                width: 1920,
                height: 1080,
                fps: 60,
                appid: 4242,
                host_audio: false,
                peer_ip: None,
                owner_fp,
                gamepad: Default::default(),
            })
        };
        assert_eq!(owner_current_game(&session(Some(owner)), Some(owner)), 4242);
        assert_eq!(owner_current_game(&session(Some(owner)), Some(other)), 0);
        // Unknown fps fail closed here (unlike the control gate).
        assert_eq!(owner_current_game(&session(None), Some(owner)), 0);
        assert_eq!(owner_current_game(&session(Some(owner)), None), 0);
        assert_eq!(owner_current_game(&None, Some(owner)), 0);
    }

    #[tokio::test]
    async fn resume_rekeys_the_session() {
        let st = test_state();
        let der = b"resume-rekey-client".to_vec();
        let fp_hex = fp_of(&der);
        let owner_fp = punktfunk_core::quic::endpoint::cert_fingerprint(&der);
        st.paired.lock().unwrap().push(der);
        let peer = Some(Extension(PeerCertFingerprint(Some(fp_hex))));
        *st.launch.lock().unwrap() = Some(LaunchSession {
            gcm_key: [0x11; 16],
            rikeyid: 1,
            width: 1920,
            height: 1080,
            fps: 60,
            appid: 1,
            host_audio: false,
            peer_ip: None,
            owner_fp: Some(owner_fp),
            gamepad: punktfunk_core::config::GamepadPref::DualSense,
        });

        let mut q = HashMap::new();
        q.insert("rikey".to_string(), "22".repeat(16));
        q.insert("rikeyid".to_string(), "-5".to_string());
        q.insert("localAudioPlayMode".to_string(), "1".to_string());
        let ok = body_of(
            h_resume(State(st.clone()), peer.clone(), None, Query(q))
                .await
                .into_response(),
        )
        .await;
        assert!(ok.contains("<resume>1</resume>"), "re-keyed resume: {ok}");
        {
            let launch = st.launch.lock().unwrap();
            let s = launch.as_ref().unwrap();
            assert_eq!(s.gcm_key, [0x22; 16]);
            assert_eq!(s.rikeyid, -5);
            assert!(s.host_audio, "resume carries the host-audio choice");
            let game = punktfunk_core::config::GamepadPref::DualSense;
            assert_eq!(s.gamepad, game, "resume keeps the game's controller");
        }

        let mut bad = HashMap::new();
        bad.insert("rikey".to_string(), "zz".to_string());
        let no = body_of(
            h_resume(State(st.clone()), peer.clone(), None, Query(bad))
                .await
                .into_response(),
        )
        .await;
        assert!(!no.contains("<resume>1</resume>"), "malformed rikey: {no}");
        assert_eq!(
            st.launch.lock().unwrap().as_ref().unwrap().gcm_key,
            [0x22; 16]
        );

        let ok = body_of(
            h_resume(State(st.clone()), peer.clone(), None, Query(HashMap::new()))
                .await
                .into_response(),
        )
        .await;
        assert!(ok.contains("<resume>1</resume>"), "keyless resume: {ok}");
        assert_eq!(st.launch.lock().unwrap().as_ref().unwrap().rikeyid, -5);
    }

    fn owned_session(der: &[u8]) -> LaunchSession {
        LaunchSession {
            gcm_key: [0x11; 16],
            rikeyid: 1,
            width: 2560,
            height: 1440,
            fps: 120,
            appid: 1,
            host_audio: false,
            peer_ip: None,
            owner_fp: Some(punktfunk_core::quic::endpoint::cert_fingerprint(der)),
            gamepad: Default::default(),
        }
    }

    async fn resumes(st: &Arc<GsState>, der: &[u8]) -> bool {
        let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(der)))));
        let resp = h_resume(State(st.clone()), peer, None, Query(HashMap::new()))
            .await
            .into_response();
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        String::from_utf8_lossy(&body).contains("<resume>1</resume>")
    }

    /// A `/launch` steal stops the owner's media and hands the session over as a drop, not a
    /// quit. Only the new owner may resume.
    #[tokio::test]
    async fn a_launch_steal_ends_the_live_session_and_hands_resume_over() {
        use crate::vdisplay::policy::ModeConflict;
        use std::sync::atomic::Ordering::SeqCst;
        // A steal also reaches native sessions in the display table: none of another test's.
        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let (_row, life) = crate::session_status::tests::fake_compat();
        let st = test_state();
        let (owner, thief) = (b"steal-owner".to_vec(), b"steal-thief".to_vec());
        *st.launch.lock().unwrap() = Some(owned_session(&owner));
        st.streaming.store(true, SeqCst);
        st.audio_streaming.store(true, SeqCst);
        // Stand-in for the two media threads: they exit once their flags drop.
        for _ in 0..2 {
            let flags = st.clone();
            st.media.track(std::thread::spawn(move || {
                while flags.streaming.load(SeqCst) || flags.audio_streaming.load(SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }));
        }

        let q = HashMap::from([
            ("rikey".to_string(), "22".repeat(16)),
            ("rikeyid".to_string(), "9".to_string()),
            ("mode".to_string(), "1920x1080x60".to_string()),
        ]);
        let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(&thief)))));
        let resp = launch_under(st.clone(), peer, None, q, ModeConflict::Steal).await;
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("<gamesession>1</gamesession>"));
        assert!(
            !st.streaming.load(SeqCst) && !st.audio_streaming.load(SeqCst),
            "the owner's media must stop"
        );
        assert_eq!(
            st.media.wait_idle(std::time::Duration::from_secs(2)).await,
            0,
            "the owner's media threads are gone"
        );
        assert!(!st.quit.load(SeqCst), "a steal is a drop, not a quit");
        let stolen = Some(crate::events::SessionEndReason::Stolen);
        assert_eq!(life.reason(), stolen, "the owner's summary says why");
        assert_eq!(
            st.launch.lock().unwrap().as_ref().unwrap().owner_fp,
            Some(punktfunk_core::quic::endpoint::cert_fingerprint(&thief))
        );
        assert!(!resumes(&st, &owner).await, "the victim cannot resume");
        assert!(resumes(&st, &thief).await);
    }

    /// `/launch` answers a second device by that device's own row, as a native connect does: one
    /// set to `reject` leaves a live Moonlight or native session alone. A device with no row
    /// follows the host, whose `separate` takes the session over.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_launch_obeys_its_devices_takeover_rule() {
        use crate::session_launch::launch_rows;
        use crate::vdisplay::admission::{register, LiveDisplay};
        use crate::vdisplay::policy::{prefs, ClientOverlay, ModeConflict};
        if !launch_rows::in_scratch_child(
            module_path!(),
            "a_launch_obeys_its_devices_takeover_rule",
        ) {
            return;
        }
        let (polite, plain) = (b"polite-client".to_vec(), b"plain-client".to_vec());
        let mut row = ClientOverlay::default();
        row.mode_conflict = Some(ModeConflict::Reject);
        let stored = prefs().update(|p| {
            p.clients.insert(fp_of(&polite), row.clone());
            true
        });
        stored.expect("the console's write");
        let st = test_state();
        st.paired
            .lock()
            .unwrap()
            .extend([polite.clone(), plain.clone()]);
        let path = format!("/launch?appid=1&rikey={}&rikeyid=9", "22".repeat(16));
        let launch = |der: &[u8]| {
            let peer = PeerCertFingerprint(Some(fp_of(der)));
            let (st, path) = (st.clone(), path.clone());
            async move { drive(&st, &path, Some(peer)).await }
        };
        let busy = (StatusCode::SERVICE_UNAVAILABLE, error_xml(BUSY));

        let owner = owned_session(b"live-owner");
        *st.launch.lock().unwrap() = Some(owner);
        assert_eq!(launch(&polite).await, busy, "a Moonlight session streams");
        let live = st.launch.lock().unwrap().map(|s| s.owner_fp);
        assert_eq!(live, Some(owner.owner_fp), "the live session stays");
        let (_, body) = launch(&plain).await;
        assert!(body.contains("<gamesession>1</gamesession>"), "{body}");
        st.quit_session("test");

        let stop = Arc::<std::sync::atomic::AtomicBool>::default();
        let display = LiveDisplay::default();
        let mode = (2560, 1440, 120);
        let _native = register(Some([0x4e; 32]), mode, stop, "native".into(), display, None);
        assert_eq!(launch(&polite).await, busy, "a native session streams");
        let (_, body) = launch(&plain).await;
        assert!(body.contains("<gamesession>1</gamesession>"), "{body}");
    }

    /// A capped device launches at the mode its cap leaves of what it asked, as a native connect
    /// does; a device with no cap launches as it asked.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_launch_obeys_its_devices_mode_cap() {
        use crate::vdisplay::policy::{prefs, ClientOverlay};
        const TEST: &str = "a_launch_obeys_its_devices_mode_cap";
        if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), TEST) {
            return;
        }
        let (capped, plain) = (b"capped-client".to_vec(), b"plain-client".to_vec());
        let mut row = ClientOverlay::default();
        row.max_mode = Some("1920x1080@60".into());
        let stored = prefs().update(|p| {
            p.clients.insert(fp_of(&capped), row.clone());
            true
        });
        stored.expect("the console's write");
        let st = test_state();
        for (der, granted) in [(capped, (1920, 1080, 60)), (plain, (3840, 2160, 120))] {
            st.paired.lock().unwrap().push(der.clone());
            let rikey = "22".repeat(16);
            let path = format!("/launch?appid=1&mode=3840x2160x120&rikey={rikey}");
            let (_, body) = drive(&st, &path, Some(PeerCertFingerprint(Some(fp_of(&der))))).await;
            assert!(body.contains("<gamesession>1</gamesession>"), "{body}");
            let mode = st
                .launch
                .lock()
                .unwrap()
                .map(|s| (s.width, s.height, s.fps));
            assert_eq!(mode, Some(granted));
        }
    }

    /// A game's lines and rate lower the mode its launch asks for, as a native connect's, and
    /// raise none. An app with no game launches as asked.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_launch_obeys_its_games_mode() {
        use crate::session_launch::launch_rows;
        if !launch_rows::in_scratch_child(module_path!(), "a_launch_obeys_its_games_mode") {
            return;
        }
        let game = launch_rows::add_title("Couch", false, "true", &[]);
        let set = serde_json::from_value(serde_json::json!({"lines": 1080, "hz": 60})).unwrap();
        crate::library::set_game_overrides(&crate::library::View::here(), &game, set).unwrap();
        let catalog = crate::gamestream::apps::catalog();
        let entry = |a: &&crate::gamestream::apps::AppEntry| a.library_id.as_ref() == Some(&game);
        let app = catalog.iter().find(entry).expect("the title is listed").id;
        for (app, asked, granted) in [
            (app, "3840x2160x120", (1920, 1080, 60)),
            (app, "1280x720x30", (1280, 720, 30)),
            (1, "3840x2160x120", (3840, 2160, 120)),
        ] {
            let q = HashMap::from([
                ("rikey".to_string(), "11".repeat(16)),
                ("appid".to_string(), app.to_string()),
                ("mode".to_string(), asked.to_string()),
            ]);
            let s = launch(&q, None).unwrap();
            assert_eq!((s.width, s.height, s.fps), granted, "{asked}");
        }
    }

    /// A launch carries the controller its game's override names, one of a shared override too,
    /// and none for a game or an app that names none.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_launch_carries_its_games_controller() {
        use crate::session_launch::launch_rows;
        use punktfunk_core::config::GamepadPref;
        if !launch_rows::in_scratch_child(module_path!(), "a_launch_carries_its_games_controller") {
            return;
        }
        let games = ["Couch", "Plain"].map(|t| launch_rows::add_title(t, false, "true", &[]));
        for (game, set) in games.iter().zip([
            serde_json::json!({"gamepad": "steamdeck"}),
            serde_json::json!({"hz": 60}),
        ]) {
            let set = serde_json::from_value(set).unwrap();
            crate::library::set_game_overrides(&crate::library::View::here(), game, set).unwrap();
        }
        let catalog = crate::gamestream::apps::catalog();
        let app = |game: &String| {
            let entry = catalog.iter().find(|a| a.library_id.as_ref() == Some(game));
            entry.expect("the title is listed").id
        };
        for (app, want) in [
            (app(&games[0]), GamepadPref::SteamDeck),
            (app(&games[1]), GamepadPref::Auto),
            (1, GamepadPref::Auto),
        ] {
            let q = HashMap::from([
                ("rikey".to_string(), "11".repeat(16)),
                ("appid".to_string(), app.to_string()),
            ]);
            assert_eq!(launch(&q, None).unwrap().gamepad, want, "app {app}");
        }
    }

    /// A mode this host can't make is refused before the launch ends the live Moonlight session
    /// or a native one. A rate of 0 names none, as in ANNOUNCE.
    #[tokio::test]
    async fn a_launch_of_an_impossible_mode_ends_nobodys_session() {
        use crate::vdisplay::admission::{register, LiveDisplay};
        use crate::vdisplay::policy::ModeConflict;
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let st = test_state();
        let owner = owned_session(b"mode-owner");
        *st.launch.lock().unwrap() = Some(owner);
        let stop = Arc::new(AtomicBool::new(false));
        let (mode, display) = ((2560, 1440, 120), LiveDisplay::default());
        let _native = register(
            Some([0x4e; 32]),
            mode,
            stop.clone(),
            "n".into(),
            display,
            None,
        );
        let launch = |mode: &str| {
            let q = HashMap::from([
                ("rikey".to_string(), "22".repeat(16)),
                ("mode".to_string(), mode.to_string()),
            ]);
            let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(b"mode-asker")))));
            launch_under(st.clone(), peer, None, q, ModeConflict::Steal)
        };
        for mode in ["1920x1080x2000", "1921x1080x60", "0x0x60", "16384x8192x60"] {
            let body = body_of(launch(mode).await).await;
            assert_eq!(body, error_xml(LAUNCH_FAILED), "{mode}");
            assert!(!stop.load(SeqCst), "{mode}: the native session streams on");
            let live = st.launch.lock().unwrap().map(|s| s.owner_fp);
            assert_eq!(live, Some(owner.owner_fp), "{mode}: the live session stays");
        }
        let body = body_of(launch("1920x1080x0").await).await;
        assert!(body.contains("<gamesession>1</gamesession>"), "{body}");
        assert_eq!(st.launch.lock().unwrap().map(|s| s.fps), Some(60));
    }

    /// Native sessions share the display table: under `reject`, a launch while one streams is
    /// refused, that session keeps streaming, and the refused launch leaves no row behind.
    #[tokio::test]
    async fn a_launch_under_reject_is_refused_while_a_native_client_streams() {
        use crate::vdisplay::admission::{all_gone, register, LiveDisplay};
        use crate::vdisplay::policy::ModeConflict;
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let st = test_state();
        let stop = Arc::new(AtomicBool::new(false));
        let display = LiveDisplay::default();
        let _native = register(
            Some([0x4e; 32]),
            (2560, 1440, 120),
            stop.clone(),
            "native".into(),
            display,
            None,
        );
        let q = HashMap::from([
            ("rikey".to_string(), "22".repeat(16)),
            ("rikeyid".to_string(), "9".to_string()),
            ("mode".to_string(), "1920x1080x60".to_string()),
        ]);
        let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(b"gs-newcomer")))));
        let resp = launch_under(st.clone(), peer, None, q, ModeConflict::Reject).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            st.launch.lock().unwrap().is_none(),
            "no session was created"
        );
        assert!(!stop.load(SeqCst), "the native session keeps streaming");
        let plane = std::slice::from_ref(&st.preempted);
        assert!(all_gone(plane), "no row of this plane");
    }

    /// A launch holds the display until its stream registers, as a native connect holds it
    /// through bring-up: under `reject`, a native connect before PLAY is refused. An ended
    /// launch holds nothing.
    #[tokio::test]
    async fn a_launch_holds_the_display_until_play() {
        use crate::vdisplay::admission::{admit_under, all_gone, Admission};
        use crate::vdisplay::policy::ModeConflict;
        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let st = test_state();
        let q = HashMap::from([
            ("rikey".to_string(), "22".repeat(16)),
            ("rikeyid".to_string(), "9".to_string()),
            ("mode".to_string(), "1920x1080x60".to_string()),
        ]);
        let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(b"gs-holder")))));
        let resp = launch_under(st.clone(), peer, None, q, ModeConflict::Reject).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let native = || {
            let mode = (2560, 1440, 120);
            admit_under(ModeConflict::Reject, Some([0x4e; 32]), mode, Arc::default()).0
        };
        let before_play = native();
        assert!(
            matches!(before_play, Admission::Reject(_)),
            "{before_play:?}"
        );
        st.quit_session("test");
        assert!(all_gone(std::slice::from_ref(&st.preempted)));
    }

    /// A hold no PLAY takes goes after its wait, and the launch stays. The wait of an earlier
    /// launch leaves a later launch's hold.
    #[tokio::test]
    async fn a_launch_lets_go_of_the_display_when_no_play_comes() {
        use crate::vdisplay::admission::all_gone;
        use crate::vdisplay::policy::ModeConflict;
        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let st = test_state();
        let launch = || {
            let q = HashMap::from([
                ("rikey".to_string(), "22".repeat(16)),
                ("rikeyid".to_string(), "9".to_string()),
                ("mode".to_string(), "1920x1080x60".to_string()),
            ]);
            let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(b"gs-no-play")))));
            launch_under(st.clone(), peer, None, q, ModeConflict::Reject)
        };
        let held = || st.hold.lock().unwrap().as_ref().map(|r| r.id());
        let short = std::time::Duration::from_millis(50);
        assert_eq!(launch().await.status(), StatusCode::OK);
        let_go_unplayed(&st, held(), short);
        assert_eq!(launch().await.status(), StatusCode::OK);
        let later = held();
        tokio::time::sleep(short * 4).await;
        assert_eq!(held(), later, "an earlier launch's wait took a later hold");
        let_go_unplayed(&st, later, short);
        tokio::time::sleep(short * 4).await;
        let plane = std::slice::from_ref(&st.preempted);
        assert!(all_gone(plane), "the hold outlives its wait");
        assert!(st.launch.lock().unwrap().is_some(), "the launch stays");
    }

    fn query() -> HashMap<String, String> {
        HashMap::from([
            ("rikey".to_string(), "22".repeat(16)),
            ("rikeyid".to_string(), "9".to_string()),
        ])
    }

    /// `/launch` from `der` where a second Moonlight device takes the session over.
    async fn launch_from(st: &Arc<GsState>, der: &[u8]) -> StatusCode {
        use crate::vdisplay::policy::ModeConflict;
        let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(der)))));
        let resp = launch_under(st.clone(), peer, None, query(), ModeConflict::Separate).await;
        resp.status()
    }

    /// Both planes take from one limit. A full host refuses a launch, while a native dial waits.
    /// A Moonlight session holds one slot through a relaunch, a resume and a takeover, and its
    /// end frees it.
    #[tokio::test]
    async fn a_moonlight_session_holds_one_of_the_hosts_slots() {
        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let st = test_state();
        let slots = crate::session_slots::pool(2);
        st.slots.set(slots.clone()).unwrap();
        let native = || slots.clone().try_acquire_owned();
        let (first, second) = (native().unwrap(), native().unwrap());
        let full = launch_from(&st, b"slot-owner").await;
        assert_eq!(full, StatusCode::SERVICE_UNAVAILABLE, "the host is full");
        assert!(st.launch.lock().unwrap().is_none(), "no session");

        drop(second);
        assert_eq!(launch_from(&st, b"slot-owner").await, StatusCode::OK);
        assert!(native().is_err(), "one native session fewer");
        // A native dial that waits takes a slot the moment one is free, so none may be.
        let mut dial = tokio::spawn(slots.clone().acquire_owned());
        tokio::task::yield_now().await;
        assert_eq!(launch_from(&st, b"slot-owner").await, StatusCode::OK);
        assert!(resumes(&st, b"slot-owner").await);
        assert_eq!(launch_from(&st, b"slot-thief").await, StatusCode::OK);
        let short = std::time::Duration::from_millis(50);
        let waited = tokio::time::timeout(short, &mut dial).await;
        assert!(waited.is_err(), "the dial waits while both slots are held");

        st.quit_session("test");
        let wait = std::time::Duration::from_secs(5);
        let dialed = tokio::time::timeout(wait, dial).await;
        let dialed = dialed.expect("the session's end frees its slot");
        drop((first, dialed));
        assert_eq!(slots.available_permits(), 2);
    }

    /// A launch or a resume that streams nothing gives its slot back after the wait, and the
    /// next resume takes one again. A stream keeps its slot past the wait and frees it when it
    /// stops on its own.
    #[tokio::test]
    async fn a_session_that_streams_nothing_gives_its_slot_back() {
        use std::sync::atomic::Ordering::SeqCst;
        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let st = test_state();
        let slots = crate::session_slots::pool(1);
        st.slots.set(slots.clone()).unwrap();
        let short = std::time::Duration::from_millis(50);
        assert_eq!(launch_from(&st, b"slot-idle").await, StatusCode::OK);
        let_go_unplayed(&st, None, short);
        tokio::time::sleep(short * 4).await;
        let native = slots.clone().try_acquire_owned();
        assert!(native.is_ok(), "the slot outlives its wait");
        assert!(!resumes(&st, b"slot-idle").await, "the host is full");
        drop(native);

        assert!(resumes(&st, b"slot-idle").await);
        st.streaming.store(true, SeqCst);
        let_go_unplayed(&st, None, short);
        tokio::time::sleep(short * 4).await;
        assert_eq!(slots.available_permits(), 0, "a stream keeps its slot");
        st.streaming.store(false, SeqCst);
        tokio::time::sleep(short * 4).await;
        assert_eq!(slots.available_permits(), 1);
    }

    /// Under `join` a launch shares a native session's display: it is served, that session
    /// keeps streaming, and PLAY gets the owner's mode. An isolated owner refuses it.
    #[tokio::test]
    async fn a_launch_under_join_shares_a_native_clients_display() {
        use crate::vdisplay::admission::{register, LiveDisplay};
        use crate::vdisplay::policy::ModeConflict;
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let launch = |st: Arc<GsState>| {
            let q = HashMap::from([
                ("rikey".to_string(), "22".repeat(16)),
                ("rikeyid".to_string(), "9".to_string()),
                ("mode".to_string(), "1920x1080x60".to_string()),
            ]);
            let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(b"gs-joiner")))));
            launch_under(st, peer, None, q, ModeConflict::Join)
        };
        let stop = Arc::new(AtomicBool::new(false));
        let native = |display| {
            let mode = (2560, 1440, 120);
            register(
                Some([0x4e; 32]),
                mode,
                stop.clone(),
                "native".into(),
                display,
                None,
            )
        };

        let isolation = crate::vdisplay::SessionIsolation {
            id: "anon1".into(),
            ei_relay: Default::default(),
            sink: None,
            mic_source: None,
            audio: None,
        };
        let isolated = native(LiveDisplay {
            isolation: Some(isolation),
            ..LiveDisplay::default()
        });
        let st = test_state();
        let resp = launch(st.clone()).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            st.launch.lock().unwrap().is_none(),
            "no session was created"
        );
        drop(isolated);

        let _shared = native(LiveDisplay::default());
        let st = test_state();
        assert_eq!(launch(st.clone()).await.status(), StatusCode::OK);
        assert!(!stop.load(SeqCst), "the native session keeps streaming");
        let joined = st.joined.lock().unwrap().clone();
        assert_eq!(joined.map(|(mode, _)| mode), Some((2560, 1440, 120)));
    }

    /// An HDR display is shared only with a launch that asked for HDR.
    #[tokio::test]
    async fn a_launch_without_hdr_is_refused_an_hdr_display() {
        use crate::vdisplay::admission::{register, LiveDisplay};
        use crate::vdisplay::policy::ModeConflict;
        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let launch = |st: Arc<GsState>, hdr: &str| {
            let q = HashMap::from([
                ("rikey".to_string(), "22".repeat(16)),
                ("rikeyid".to_string(), "9".to_string()),
                ("mode".to_string(), "1920x1080x60".to_string()),
                ("hdrMode".to_string(), hdr.to_string()),
            ]);
            let peer = Some(Extension(PeerCertFingerprint(Some(fp_of(b"gs-joiner")))));
            launch_under(st, peer, None, q, ModeConflict::Join)
        };
        let hdr = LiveDisplay {
            hdr: true,
            ..LiveDisplay::default()
        };
        let _native = register(
            Some([0x4f; 32]),
            (2560, 1440, 120),
            Arc::default(),
            "native".into(),
            hdr,
            None,
        );
        let st = test_state();
        let resp = launch(st.clone(), "0").await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            st.launch.lock().unwrap().is_none(),
            "no session was created"
        );
        let st = test_state();
        assert_eq!(launch(st.clone(), "1").await.status(), StatusCode::OK);
        assert!(st.joined.lock().unwrap().is_some());
    }

    /// A display stolen through admission ends the session on the control tick, as a drop,
    /// once. The victim then has nothing to resume.
    #[tokio::test]
    async fn a_stolen_display_ends_the_session_and_refuses_resume() {
        use std::sync::atomic::Ordering::SeqCst;
        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let (_row, life) = crate::session_status::tests::fake_compat();
        let st = test_state();
        let owner = b"stolen-display-owner".to_vec();
        *st.launch.lock().unwrap() = Some(owned_session(&owner));
        st.streaming.store(true, SeqCst);
        st.audio_streaming.store(true, SeqCst);
        assert!(!st.end_if_preempted(), "nothing stole it");
        assert!(st.streaming.load(SeqCst));

        st.preempted.store(true, SeqCst); // what `Admission::Steal` does to each victim
        assert!(st.end_if_preempted());
        assert!(!st.streaming.load(SeqCst) && !st.audio_streaming.load(SeqCst));
        assert!(st.launch.lock().unwrap().is_none());
        assert!(!st.quit.load(SeqCst), "a steal is a drop, not a quit");
        let stolen = Some(crate::events::SessionEndReason::Stolen);
        assert_eq!(life.reason(), stolen);
        assert!(!st.end_if_preempted(), "handled once");
        assert!(!resumes(&st, &owner).await);
    }
}
