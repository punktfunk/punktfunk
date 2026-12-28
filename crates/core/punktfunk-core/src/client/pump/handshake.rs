//! Connect + handshake: cert-pinned `pkf2` dial, `ClientHello`/`ServerHello`/`Ready` on the
//! control stream, wall-clock skew, and the [`Session`] over the connection's own socket, keyed from its exporter. A typed application
//! close from the host is [`PunktfunkError::Rejected`], not a transport error; a host that
//! answers no `pkf2` is the wire-version rejection. A host may answer with a `Redirect`
//! instead: the session runs on another host of the same box, and the dial repeats there, once.
//! A profile unlock rides the first dial only, right after its `ClientHello`. A client that
//! holds a host's ML-DSA-87 pin dials it on ML-DSA-87; until then its P-256 dials to the box
//! offer one with proof, and a dial of its own shows the host the ML-DSA-87 certificate as soon
//! as the host answers. Only a dial that offered takes an answer. A connect with an invite
//! joins first, once. Its dials, a redirect's too, run on the ML-DSA-87 certificates and the
//! socket that joined.

use super::*;
use crate::client::worker::cancelled;
use crate::client::PqPin;
use crate::crypto::MediaSuite;
use crate::quic::v2::msg::{ProfileUnlock, Redirect, Rollover};
use crate::reject::RejectReason;
use crate::transport::shared::ClientMedia;
use std::net::{Ipv4Addr, SocketAddr};

pub(super) struct HandshakeOut {
    pub(super) conn: ClientConn,
    /// Kept alive so [`super::run_pump`] can flush `CONNECTION_CLOSE` before the runtime
    /// drops. Without the driver, a deliberate quit is silence and the host lingers.
    pub(super) ep: quinn::Endpoint,
    pub(super) media: Media,
    pub(super) ctrl_send: CtlSend,
    pub(super) ctrl_recv: CtlRecv,
    pub(super) negotiated: Negotiated,
    /// The host and port that run the session: a seat's after a redirect. A lost session is
    /// kept under them, so the next dial's resume reaches the host that holds it.
    pub(super) landed_at: (String, u16),
}

/// What one dial came to: a session, the host's word that it runs elsewhere on the box, or
/// its word that it holds this device's ML-DSA-87 pin, with the fingerprint it shows there.
/// The task drains the answered connection's close.
enum Dialed {
    Session(Box<HandshakeOut>),
    Redirected(Redirect, tokio::task::JoinHandle<()>),
    Moved([u8; 32], tokio::task::JoinHandle<()>),
}

/// What a session receives media through. A pad session receives none: it holds the media
/// side of its socket, whose reader serves the connection too, and never reads from it.
pub(super) enum Media {
    Stream(Box<Session>),
    Pad(Box<ClientMedia>),
}

/// What a refused dial reports. A host that can't read a pad hello fails the frame, which
/// closes as a failed setup with no words before any answer. That host needs an update, and
/// is not dialed again as a host that is waking up is.
fn refusal(
    pad_unanswered: bool,
    reason: RejectReason,
    said: crate::quic::Refused,
) -> PunktfunkError {
    let wordless = said.reason.is_empty() && said.reason_id.is_empty();
    if pad_unanswered && wordless && reason == RejectReason::SetupFailed {
        return PunktfunkError::Rejected(RejectReason::HostNeedsUpdate, said);
    }
    PunktfunkError::Rejected(reason, said)
}

/// The handshake's end: a session, the host's `Redirect` with the media side of the dial's
/// socket, or its `Rollover`.
enum Step {
    Session(Box<(Media, CtlSend, CtlRecv, Negotiated)>),
    Redirected(Redirect, Box<ClientMedia>),
    Moved([u8; 32]),
}

/// The certificates one dial uses: the host's pin, and whether both ends show their ML-DSA-87
/// certificates. Otherwise both show P-256.
#[derive(Clone, Copy)]
struct Certs {
    pin: Option<[u8; 32]>,
    pq: bool,
}

/// What a connect's dials share: the unlock the first one the host answers sends, whether the
/// last one finished its TLS handshake, the dial that shows the box this device's ML-DSA-87
/// certificate once the host answered the offer, the first P-256 certificate seen, and the path
/// a join opened, for the dial a redirect sends.
struct Carried {
    unlock: Option<ProfileUnlock>,
    reached: bool,
    confirming: Option<tokio::task::JoinHandle<PqPin>>,
    named: Option<[u8; 32]>,
    path: Option<join::Path>,
}

/// The host's name a connect reports: `pin`, the certificate the caller named the host by, else
/// the first P-256 certificate it saw, else the one it landed on. The first is the box's; after a redirect the connect
/// lands on a seat's, which is no name to save for the box.
fn host_name(pin: Option<[u8; 32]>, first: Option<[u8; 32]>, landed: [u8; 32]) -> [u8; 32] {
    pin.or(first).unwrap_or(landed)
}

/// The management port a connect reports. A redirected connect lands on a seat, whose port is
/// no port to save for the box: it reports `0`, which every saver skips.
fn mgmt_port(redirected: bool, landed: u16) -> u16 {
    if redirected {
        0
    } else {
        landed
    }
}

/// How long a landed session waits for [`Carried::confirming`]. That dial started with the
/// host's answer, so it is usually done; it ends on its own either way.
const CONFIRM_GRACE: std::time::Duration = std::time::Duration::from_millis(150);

/// Show the box this device's ML-DSA-87 certificate on a dial of its own, so the host makes
/// the pin it just held the device's credential while the connect goes on.
fn confirm_beside(p: &ConnectParams, host_pq: [u8; 32]) -> Option<tokio::task::JoinHandle<PqPin>> {
    let pq = p.pq.clone()?;
    let (host, port, name) = (p.host.clone(), p.port, p.name.clone().unwrap_or_default());
    Some(tokio::spawn(async move {
        let identity = (pq.identity.0.as_str(), pq.identity.1.as_str());
        match dial_addr(&host, port).await {
            Ok(box_addr) => {
                crate::client::pairing::confirm(box_addr, identity, host_pq, &name).await
            }
            Err(_) => PqPin::Pending(host_pq),
        }
    }))
}

/// Whether a dial on the ML-DSA-87 certificates failed in a way the P-256 ones may answer.
/// A host that does not know this device's ML-DSA-87 certificate says pairing is not armed.
/// A pin that never finished a handshake (`unproven`) may be gone from the host, or the host
/// may be an older one again.
fn falls_back(e: &PunktfunkError, unproven: bool) -> bool {
    match e {
        PunktfunkError::Rejected(RejectReason::PairingNotArmed, _) => true,
        PunktfunkError::Rejected(RejectReason::HostNeedsUpdate, _) => unproven,
        PunktfunkError::Crypto | PunktfunkError::Io(_) => unproven,
        _ => false,
    }
}

/// Whether the box turned this device's P-256 certificate away with the wire-version close,
/// while the device holds a pin for the box and an ML-DSA-87 identity. A host that refuses
/// P-256 closes so before it reads the hello.
fn p256_turned_away(e: &PunktfunkError, p: &ConnectParams, certs: Certs) -> bool {
    let wire = RejectReason::WireVersionMismatch;
    let held = !certs.pq && p.pin.is_some() && p.pq.is_some();
    held && matches!(e, PunktfunkError::Rejected(r, _) if *r == wire)
}

/// What a connect [`p256_turned_away`] ends on. A host that shows an ML-DSA-87 certificate
/// moved to it without this device, which pairs again. Any other host, or no answer by
/// `deadline`, keeps the host's own answer.
async fn after_p256_turned_away(
    (host, port): (&str, u16),
    deadline: tokio::time::Instant,
    e: PunktfunkError,
) -> PunktfunkError {
    let read = async { endpoint::shows_mldsa87(dial_addr(host, port).await.ok()?).await };
    match tokio::time::timeout_at(deadline, read).await {
        Ok(Some(true)) => PunktfunkError::Rejected(RejectReason::PairAgain, Default::default()),
        _ => e,
    }
}

/// `unlock` goes to the first dial the host answers; the one a `Redirect` sends gets none.
/// A held ML-DSA-87 pin is dialed first; a redirect keeps the certificates the box was dialed
/// on. The box is dialed on the other certificates at most once each way: on P-256 when the
/// ML-DSA-87 dial [`falls_back`], on ML-DSA-87 when the host says it holds the offered pin.
/// A redirected session reports management port 0: its record is the box's, not the seat's.
/// A connect with an invite dials on the ML-DSA-87 certificates alone: the host's operator
/// approved that one of this device's. A pin learned before the connect failed goes to
/// [`ConnectParams::on_pq_pin`].
pub(super) async fn connect_and_handshake(
    args: &WorkerArgs,
    unlock: Option<ProfileUnlock>,
) -> Result<HandshakeOut> {
    let mut news = None;
    let out = dial_through(args, unlock, &mut news).await;
    keep_lost_pin(&out, news, args.params.on_pq_pin.as_ref());
    out
}

/// Hands the pin a failed connect learned to the embedder. A connect that landed carries its
/// pin in the session.
fn keep_lost_pin<T>(out: &Result<T>, news: Option<PqPin>, keep: Option<&crate::client::PqKeep>) {
    if let (Err(_), Some(pin), Some(keep)) = (out, news, keep) {
        keep(pin);
    }
}

/// [`connect_and_handshake`]'s dials. `news` is what they learned of the host's ML-DSA-87
/// pin, set as soon as it is known.
async fn dial_through(
    args: &WorkerArgs,
    unlock: Option<ProfileUnlock>,
    news: &mut Option<PqPin>,
) -> Result<HandshakeOut> {
    let p = &args.params;
    // One connect budget covers a redirect's second dial, unless an operator's answer spent it.
    let mut deadline = tokio::time::Instant::now() + p.timeout;
    let held =
        p.pq.as_ref()
            .and_then(|t| t.host_pin)
            .filter(|_| p.pin.is_some() || p.invite.is_some());
    let pq_pin = held.map(PqPin::fingerprint);
    // A join proves the host's ML-DSA-87 key alone, so that pin names the host: here, where
    // there is no address, and in what the connect reports. `p.pin` is not read.
    let (mut host, mut port, name) = match (&p.invite, pq_pin) {
        (None, _) => (p.host.clone(), p.port, p.pin),
        (Some(_), Some(pin)) => (crate::fp::hex(&pin), 0, Some(pin)),
        (Some(_), None) => {
            let why = "an invite needs the host's ML-DSA-87 pin";
            return Err(PunktfunkError::InvalidArg(why));
        }
    };
    let mut certs = Certs {
        pin: pq_pin.or(name),
        pq: pq_pin.is_some(),
    };
    let mut redirected = false;
    let (mut fell_back, mut moved) = (false, false);
    let mut carried = Carried {
        unlock,
        reached: false,
        confirming: None,
        named: None,
        path: None,
    };
    loop {
        let on_box_pq = certs.pq && !redirected;
        let unconfirmed = moved || matches!(held, Some(PqPin::Pending(_)));
        carried.reached = false;
        let at = (host.as_str(), port);
        let dialed = match dial(args, at, certs, redirected, deadline, &mut carried).await {
            Err(e)
                if on_box_pq
                    && p.invite.is_none()
                    && !fell_back
                    && !moved
                    && falls_back(&e, unconfirmed && !carried.reached) =>
            {
                tracing::info!(error = %e, "the host's ML-DSA-87 pin failed — dialing on P-256");
                fell_back = true;
                certs = Certs {
                    pin: p.pin,
                    pq: false,
                };
                continue;
            }
            Err(e) if !redirected && p256_turned_away(&e, p, certs) => {
                return Err(after_p256_turned_away((&host, port), deadline, e).await);
            }
            r => r?,
        };
        if on_box_pq && unconfirmed {
            *news = certs.pin.map(PqPin::Confirmed);
        }
        if args.shared.pending.load(Ordering::Relaxed) {
            deadline = deadline.max(tokio::time::Instant::now() + p.timeout);
        }
        match dialed {
            Dialed::Session(mut out) => {
                let n = &mut out.negotiated;
                n.host_fingerprint = host_name(name, carried.named, n.host_fingerprint);
                n.welcome.mgmt_port = mgmt_port(redirected, n.welcome.mgmt_port);
                n.pq_pin = news.or(n.pq_pin);
                // A redirect's answer is shown only now: a seat reads the box's records, and
                // one that saw the pin confirmed would turn this P-256 dial away.
                let shown = carried.confirming.take().or_else(|| match n.pq_pin {
                    Some(PqPin::Pending(pin)) if redirected => confirm_beside(p, pin),
                    _ => None,
                });
                if let Some(shown) = shown {
                    if let Ok(Ok(pin)) = tokio::time::timeout(CONFIRM_GRACE, shown).await {
                        n.pq_pin = Some(pin);
                    }
                }
                return Ok(*out);
            }
            // A redirect refused at once ends the connect before any await: wait out the
            // drain, or the runtime's drop takes the close with it.
            Dialed::Redirected(to, drain) => {
                *news = news.or(crate::fp::parse_hex32(&to.rollover).map(PqPin::Pending));
                let at = (&mut host, &mut port, &mut certs.pin);
                let followed = follow(&mut redirected, at, &to).and_then(|()| {
                    if let Some(path) = &mut carried.path {
                        path.host = seat_addr(path.host, &to)?;
                    }
                    Ok(())
                });
                // Behind an invite the next dial runs on the same socket. Two endpoints reading
                // one socket take each other's packets, so the first one stops reading here.
                if followed.is_err() || p.invite.is_some() {
                    let _ = drain.await;
                }
                followed?;
            }
            // The host holds this device's pin: the same dial again, on ML-DSA-87.
            Dialed::Moved(host_pq, drain) => {
                if std::mem::replace(&mut moved, true) || redirected {
                    let _ = drain.await;
                    return Err(PunktfunkError::InvalidArg("sent to ML-DSA-87 twice"));
                }
                tracing::info!("the host holds this device's ML-DSA-87 pin — dialing on it");
                certs = Certs {
                    pin: Some(host_pq),
                    pq: true,
                };
            }
        }
    }
}

/// What this client offers. A format epoch and an HDR ask are the embedder's promise to
/// rebuild its decoder, screens its promise to show more than one picture, asked for at Hello
/// or later, studio range its report that the display mishandles full range, a profile unlock
/// its promise to prompt, and live caps its promise to read the host's capabilities again after a
/// change, so core offers each only when the embedder made it. PCM parts
/// need no promise: the datagram task joins them before any embedder sees a packet. The VR
/// offer needs none either: the client only reads it back. Nor does the frame report: what no
/// embedder tells core goes out as not measured, or not at all. Nor does leaving the rate to the
/// host: core's own controller is what stands down. Nor does the host's load: core's overlay
/// shows it. Nor does a pad session's sound: none comes until the embedder asks for it. Nor do
/// file sends: core reads the files. Nor does a drag out of the host: the host looks only
/// when the embedder asks. Nor does a pause of the video: core keeps every rule of it.
fn client_features(p: &ConnectParams) -> crate::quic::v2::features::FeatureSet {
    use crate::quic::v2::registry;
    let mut set = crate::quic::v2::features::FeatureSet::default()
        .with(registry::FEATURE_STREAM_CONFIG)
        .with(registry::FEATURE_PAD_WRITES)
        .with(registry::FEATURE_PROFILES)
        .with(registry::FEATURE_CLEAR_PLACEMENT)
        .with(registry::FEATURE_SCROLL_AXIS_UNITS)
        .with(registry::FEATURE_PCM_PARTS)
        .with(registry::FEATURE_VR_OFFER)
        .with(registry::FEATURE_FRAME_REPORT)
        .with(registry::FEATURE_HOST_DECIDES)
        .with(registry::FEATURE_HOST_LOAD)
        .with(registry::FEATURE_FILES)
        .with(registry::FEATURE_FILES_OPEN)
        .with(registry::FEATURE_FILE_DRAG)
        .with(registry::FEATURE_VIDEO_PAUSE)
        .with(registry::FEATURE_TAKEN_OVER);
    // Triage switch: `PUNKTFUNK_TOUCHPAD=0` keeps the whole touchpad plane off.
    if crate::env_on("PUNKTFUNK_TOUCHPAD") != Some(false) {
        set = set
            .with(registry::FEATURE_TOUCHPAD)
            .with(registry::FEATURE_TOUCHPAD_TAPS);
    }
    if p.rebuilds_decoder {
        set = set
            .with(registry::FEATURE_FORMAT_EPOCH)
            .with(registry::FEATURE_HDR_ASK);
    }
    if p.reopens_audio {
        set = set.with(registry::FEATURE_AUDIO_EPOCH);
    }
    if p.shows_screens || !p.screens.is_empty() {
        set = set.with(registry::FEATURE_SCREENS);
    }
    if p.studio_range {
        set = set.with(registry::FEATURE_STUDIO_RANGE);
    }
    if p.studio_range_hdr {
        set = set.with(registry::FEATURE_STUDIO_RANGE_HDR);
    }
    if p.prompts_unlock {
        set = set.with(registry::FEATURE_PROFILE_UNLOCK);
    }
    if p.follows_caps {
        set = set.with(registry::FEATURE_LIVE_CAPS);
    }
    if p.vr.is_some() {
        set = set.with(registry::FEATURE_VR);
    }
    if p.pad_only {
        set = set.with(registry::FEATURE_PAD_SESSION_AUDIO);
    }
    set
}

/// The VR answer this session runs on. A client that offered no headset runs plain, whatever
/// the host sets. One that did fails the dial when the host sets the VR bit with no readable
/// answer: that host appends trailers this client would not split.
fn vr_answer(
    p: &ConnectParams,
    server: &crate::quic::v2::hello::ServerHello,
) -> Result<Option<crate::quic::v2::vr::VrAnswer>> {
    use crate::quic::v2::{registry::FEATURE_VR, vr};
    match (&p.vr, vr::in_force(server)) {
        (None, _) => Ok(None),
        (Some(_), None) if server.features.has(FEATURE_VR) => {
            Err(PunktfunkError::Unsupported("unreadable VR answer"))
        }
        (Some(_), answer) => Ok(answer),
    }
}

/// The embedder's ask for AU prefixes, as this session takes it: never under VR, whose trailer
/// comes off a whole unit.
fn frame_parts(p: &ConnectParams, vr: Option<crate::quic::v2::vr::VrAnswer>) -> bool {
    p.frame_parts && vr.is_none()
}

/// Take a `Redirect` once: the next dial goes to its address and port with the same
/// `ClientHello`, pinned to the certificate it names; an empty pin keeps the one dialed with.
/// A second one on the same connect is a host that can't place this client, not a seat.
fn follow(
    redirected: &mut bool,
    (host, port, pin): (&mut String, &mut u16, &mut Option<[u8; 32]>),
    to: &Redirect,
) -> Result<()> {
    if std::mem::replace(redirected, true) {
        return Err(PunktfunkError::InvalidArg(
            "redirected twice on one connect",
        ));
    }
    tracing::info!(
        addr = %to.addr,
        port = to.port,
        seat = %to.seat_name,
        "redirected to another host of this box"
    );
    if !to.addr.is_empty() {
        *host = to.addr.clone();
    }
    *port = to.port;
    if !to.pin.is_empty() {
        // The message's own check admits only 64 hex characters.
        *pin = crate::fp::parse_hex32(&to.pin);
    }
    Ok(())
}

/// Where a `Redirect` behind an invite leads: the IPv4 address it names, else the one the join
/// `reached`. A name ends the connect: what it resolves to here need not be the address the seat
/// host opened its router from.
fn seat_addr(reached: SocketAddr, to: &Redirect) -> Result<SocketAddr> {
    if to.addr.is_empty() {
        return Ok((reached.ip(), to.port).into());
    }
    let why = "a redirect behind an invite names no IPv4 address";
    let ip = to.addr.parse::<Ipv4Addr>();
    ip.map(|ip| (ip, to.port).into())
        .map_err(|_| PunktfunkError::InvalidArg(why))
}

/// One connection's handshake. With an invite the first dial joins, and a `redirected` one runs
/// on the path that join opened: `host` and `port` then only name the host, and each dial has a
/// full budget of its own. The unlock is taken once the host answers, follows the
/// `ClientHello`, which announces it, and is wiped when the dial ends; a dial the host sends to
/// ML-DSA-87 hands it on. An unlock without a pin is `InvalidArg` before anything is dialed. A
/// P-256 dial to the box offers the ML-DSA-87 identity; a `redirected` one reaches a seat,
/// which holds nothing, so it neither offers nor takes an answer. A `ServerHello` outside this
/// client's offer (`ServerHello::within_offer`) ends the dial as a wire-version refusal.
async fn dial(
    args: &WorkerArgs,
    (host, port): (&str, u16),
    certs: Certs,
    redirected: bool,
    deadline: tokio::time::Instant,
    carried: &mut Carried,
) -> Result<Dialed> {
    let pin = certs.pin;
    // A password or key proof goes only to a host whose identity this client already pinned.
    if carried.unlock.is_some() && pin.is_none() {
        return Err(PunktfunkError::InvalidArg(
            "a profile unlock needs a pinned host",
        ));
    }
    let p = &args.params;
    let shutdown = &args.shared.shutdown;
    let (remote, socket, joined, deadline) = match &p.invite {
        None => (dial_addr(host, port).await?, None, None, deadline),
        Some(invite) => {
            let on_waiting = || {
                args.shared
                    .pending
                    .store(true, std::sync::atomic::Ordering::Relaxed)
            };
            let path = match carried.path.take() {
                Some(path) => path,
                None => {
                    let path = join::join(p, invite, deadline, shutdown, on_waiting).await?;
                    carried.path = Some(path.try_clone()?);
                    path
                }
            };
            let deadline = tokio::time::Instant::now() + p.timeout;
            (path.host, Some(path.socket), Some(path.joined), deadline)
        }
    };
    let pq = p.pq.as_ref().filter(|_| certs.pq).map(|t| &t.identity);
    let identity = pq
        .or(p.identity.as_ref())
        .map(|(c, k)| (c.as_str(), k.as_str()));
    // A P-256 dial that presents this client's name offers its ML-DSA-87 certificate.
    let offering = !certs.pq && !redirected;
    let offer = match (&p.pq, &p.identity) {
        (Some(t), Some(id)) if offering => {
            let pq = (t.identity.0.as_str(), t.identity.1.as_str());
            crate::client::pairing::rollover_offer(pq, &id.0)
        }
        _ => None,
    };
    let io_err = |e: endpoint::anyhow_result::Error| {
        PunktfunkError::Io(std::io::Error::other(e.to_string()))
    };
    let alpns = [crate::quic::v2::registry::ALPN];
    let (r, observed) = match socket {
        None => endpoint::client_shared(pin, identity, &alpns, remote.ip(), true),
        Some(s) => endpoint::client_shared_on(Ok(s), pin, identity, &alpns, remote.ip(), true),
    };
    let (ep, media) = r.map_err(io_err)?;
    // Retry silence across the connect budget. One quinn dial dies after the ~8 s idle
    // window, shorter than a suspend-to-RAM resume, and per-attempt retransmits back
    // off. A host that answers (pin/ALPN/typed close) must surface; shutdown stops us.
    const DIAL_ATTEMPT: std::time::Duration = std::time::Duration::from_secs(3);
    // Leave Hello/Welcome/clock-sync room after a late dial, still inside the budget.
    const CONTROL_HEADROOM: std::time::Duration = std::time::Duration::from_secs(2);
    let redial_until = deadline.checked_sub(CONTROL_HEADROOM).unwrap_or(deadline);
    let conn = loop {
        let connecting = ep
            .connect(remote, "punktfunk")
            .map_err(|_| PunktfunkError::InvalidArg("connect"))?;
        // Remaining budget only: a late success must not land after `ready_rx` gave up.
        let now = tokio::time::Instant::now();
        let attempt = DIAL_ATTEMPT.min(deadline.saturating_duration_since(now));
        let gave_up = || {
            tokio::time::Instant::now() >= redial_until
                || shutdown.load(std::sync::atomic::Ordering::SeqCst)
        };
        match tokio::time::timeout(attempt, connecting).await {
            Ok(Ok(conn)) => break conn,
            Ok(Err(e)) => {
                // Pin mismatch arrives as TLS failure; Crypto, not Io, so identity is distinct.
                let fp_mismatch = pin.is_some()
                    && observed.lock().unwrap().map(|fp| Some(fp) != pin) == Some(true);
                if fp_mismatch {
                    return Err(PunktfunkError::Crypto);
                }
                if endpoint::refused_alpn(&e) {
                    return Err(PunktfunkError::Rejected(
                        crate::reject::RejectReason::WireVersionMismatch,
                        Default::default(),
                    ));
                }
                // This dial offered only ML-DSA-87, and the host has no such certificate.
                if certs.pq && endpoint::no_shared_certificate(&e) {
                    let older = crate::reject::RejectReason::HostNeedsUpdate;
                    return Err(PunktfunkError::Rejected(older, Default::default()));
                }
                // Only TimedOut (host never answered) is retryable.
                let host_silent = matches!(e, quinn::ConnectionError::TimedOut);
                if !host_silent {
                    return Err(PunktfunkError::Io(std::io::Error::other(e.to_string())));
                }
                if gave_up() {
                    return Err(PunktfunkError::Timeout);
                }
            }
            // Attempt window elapsed, host still silent. Drop `connecting` and redial.
            Err(_) => {
                if gave_up() {
                    return Err(PunktfunkError::Timeout);
                }
            }
        }
        tracing::debug!(%remote, "host silent — re-dialing (wake/resume tolerant connect)");
    };
    let seen = *observed.lock().unwrap();
    let fingerprint = seen.unwrap_or([0u8; 32]);
    if !certs.pq {
        carried.named = carried.named.or(seen);
    }
    tracing::info!(pq = certs.pq, "connected");
    carried.reached = true;
    let unlock = carried.unlock.take();
    // A pad session resumes nothing, and leaves a lost stream's entry for the stream's dial.
    let resume = match p.pad_only {
        true => None,
        false => crate::client::resume::peek(host, port),
    };
    let confirming = &mut carried.confirming;
    // Whether the host answered the hello. Read after the handshake, by `refusal`.
    let greeted = std::sync::atomic::AtomicBool::new(false);
    // The host streams as soon as it has `Start`, so its address is whitelisted for media
    // before the handshake. Later is the opening IDR.
    media.set_host(conn.remote_address());
    // Weak: the session's state holds the reconnector, which holds the socket's stats, which
    // hold this nudge. A strong reference back would keep all three alive.
    let session = Arc::downgrade(&args.shared);
    let reconnect = media.reconnector(move || {
        if let Some(shared) = session.upgrade() {
            let fb = shared.feedback.lock().unwrap().again();
            shared.send_feedback(&fb);
        }
    });
    *args.shared.reconnect.lock().unwrap() = Some(Box::new(reconnect));
    *args.shared.pump_wake.lock().unwrap() = Some(Box::new(media.waker()));
    // Inner future so a failure can read `conn.close_reason()`: a typed application
    // close is `Rejected`, not the generic transport error the failed read produces.
    let handshake = async {
        let (mut send, recv) = conn
            .open_bi()
            .await
            .map_err(|e| PunktfunkError::Io(std::io::Error::other(e.to_string())))?;
        // Every dial says what its OS knows about this end of the path.
        let link = conn
            .local_ip()
            .map(crate::transport::ifinfo::link_facts)
            .unwrap_or_default();
        use crate::quic::v2::hello::{ClientHello, PadHello, Ready, ServerHello};
        use crate::quic::v2::{io as v2io, msg::V2Message, registry};
        v2io::write_stream_type(&mut send, registry::STREAM_CONTROL).await?;
        let wants_chacha = p.video_caps & crate::quic::VIDEO_CAP_CHACHA20 != 0;
        // Resumable reader: `select!` and the clock-sync timeout can both interrupt a
        // read; a lost partial frame would misalign the stream for the session.
        let mut recv = CtlRecv::new(recv);

        let hello = ClientHello {
            rollover: offer.clone(),
            vr: p.vr.clone(),
            stamp_error_us: Some(
                p.stamp_error_us
                    .unwrap_or(crate::transport::shared::STAMP_ERROR_US),
            ),
            hello: Hello {
                mode: p.mode,
                compositor: p.compositor,
                gamepad: p.gamepad,
                bitrate_kbps: p.bitrate_kbps,
                // Host pending-approval / paired-devices label. `None` → fingerprint "device abcd…".
                name: p.name.clone(),
                launch: p.launch.clone(),
                // HOST_TIMING / PROBE_SEQ / STREAMED_AU are OR'd in: every NativeClient
                // demuxes 0xCF, isolates probe seqs, and accepts streamed AUs. MULTI_SLICE
                // is decoder truth — only the embedder may set it.
                video_caps: p.video_caps
                    | crate::quic::VIDEO_CAP_HOST_TIMING
                    | crate::quic::VIDEO_CAP_PROBE_SEQ
                    | crate::quic::VIDEO_CAP_STREAMED_AU,
                audio_channels: p.audio_channels,
                video_codecs: p.video_codecs,
                preferred_codec: p.preferred_codec,
                // Client panel HDR volume for the host virtual-display EDID. `None` = unknown/SDR.
                display_hdr: p.display_hdr,
                // Pass-through. CLIENT_CAP_CURSOR stops host pointer compositing — only
                // an embedder that draws the cursor locally may set it.
                client_caps: p.client_caps,
                // Unconditional: receive buffers are `MAX_DATAGRAM_BYTES`, so every
                // embedder accepts a mid-session shard grow (design/shard-payload-reneg.md).
                max_shard_payload: crate::config::max_shard_payload() as u16,
                // Asked-for format; `0` reads back as `SAMPLE_RATE_HZ` / `BITS_16`. Non-zero
                // travels with CLIENT_CAP_AUDIO_HIRES — the bit is the opt-in, these are
                // its parameters.
                audio_rate_hz: p.audio_rate_hz,
                audio_bits: p.audio_bits,
                // The coupling asked for; `0` is the legacy coupling.
                audio_layout: p.audio_layout.wire(),
                // How this client fills its view; a host framing for another device reframes to it.
                video_fit: p.video_fit.wire(),
                audio_bitstreams: p.audio_bitstreams,
            },
            client_label: Some(super::super::client_label()),
            platform: Some(crate::quic::PLATFORM.into()),
            // Core decides the ABR byte for every embedder: the controller that reads the ack's
            // reason is this crate's, so no client app can leave it clear and make one host
            // answer two ways.
            abr_features: crate::quic::EXT_ABR_ACK_REASON,
            preset: p.preset.clone(),
            link,
            probe_only: p.probe_only,
            pyrowave_bpp_x100: p.pyrowave_bpp_x100,
            slices: p.slices,
            resume,
            suites: if wants_chacha {
                vec![MediaSuite::ChaCha20Poly1305, MediaSuite::Aes128Gcm]
            } else {
                vec![MediaSuite::Aes128Gcm]
            },
            features: match &unlock {
                Some(_) => client_features(p).with(registry::FEATURE_UNLOCK_FOLLOWS),
                None => client_features(p),
            },
            profile: p.profile.clone(),
            access_only: false,
            take_over: p.take_over,
            screens: p.screens.clone(),
            view: p.view,
            screen_wish: p.screen_wish.clone(),
            display_mm: p.display_mm,
            monitor_mm: p.monitor_mm,
        }
        .within_cap();
        // The frame type is the ask: a host that predates pad sessions can't read this one,
        // so it never answers with a stream.
        match p.pad_only {
            true => v2io::send(&mut send, &PadHello(hello)).await?,
            false => v2io::send(&mut send, &hello).await?,
        }
        if let Some(unlock) = &unlock {
            // quinn's send buffer holds an unwiped copy until the host acks it; wiping that
            // one needs a hook in quinn.
            v2io::write_frame(&mut send, &unlock.encode()).await?;
        }
        // The hello carried the resume id, so the entry is spent now, not by a dial that died.
        if resume.is_some() {
            crate::client::resume::take(host, port);
        }
        // `Pending` repeats while the host asks its console about this device.
        let mut waiting = false;
        let server = loop {
            let (ty, body) = recv.read_frame().await?;
            match ty {
                ServerHello::TYPE => break ServerHello::from_body(&body)?,
                Redirect::TYPE => {
                    let mut to = Redirect::from_body(&body)?;
                    if offer.is_none() {
                        to.rollover.clear();
                    }
                    return Ok(Step::Redirected(to, Box::new(media)));
                }
                // Only a hello that offered a pin is answered with the host's.
                Rollover::TYPE if offer.is_some() => {
                    return Ok(Step::Moved(Rollover::from_body(&body)?.pin));
                }
                registry::MSG_PENDING if !std::mem::replace(&mut waiting, true) => {
                    tracing::info!("the host is waiting for this device to be approved");
                    args.shared
                        .pending
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                _ => {}
            }
        };
        greeted.store(true, std::sync::atomic::Ordering::Relaxed);
        // The host says which kind of session it answered with. The other kind ends the dial.
        if server.features.has(registry::FEATURE_PAD_SESSION) != p.pad_only {
            tracing::warn!(
                pad = p.pad_only,
                "host answered with the other kind of session"
            );
            return Err(PunktfunkError::Rejected(
                RejectReason::WireVersionMismatch,
                Default::default(),
            ));
        }
        // Every embedder sizes its decoder from this answer, so one outside the offer ends the
        // dial before any pin is confirmed. A pad session's answer names no picture.
        if !p.pad_only && !server.within_offer(p.video_codecs) {
            let w = &server.welcome;
            tracing::warn!(
                mode = ?w.mode,
                picture = ?server.picture,
                codec = w.codec.bit(),
                offered = p.video_codecs,
                "host answer outside this client's offer"
            );
            return Err(PunktfunkError::Rejected(
                RejectReason::WireVersionMismatch,
                Default::default(),
            ));
        }
        // The host admitted this dial and holds the offered pin: show it the ML-DSA-87
        // certificate now, beside the rest of the handshake.
        let answered = server.rollover.filter(|_| offer.is_some());
        if let Some(host_pq) = answered {
            *confirming = confirm_beside(p, host_pq);
        }
        let welcome = server.welcome;
        if welcome.compositor != CompositorPref::Auto {
            tracing::info!(
                compositor = welcome.compositor.as_str(),
                "host resolved compositor"
            );
        }
        if welcome.gamepad != GamepadPref::Auto {
            tracing::info!(
                gamepad = welcome.gamepad.as_str(),
                "host resolved gamepad backend"
            );
        }

        v2io::send(&mut send, &Ready {}).await?;

        // Skew handshake before the control task takes the stream. 0 ⇒ old host did
        // not answer (shared-clock). Embedder present times are in the host capture clock.
        let (clock_offset_ns, clock_rtt_ns) =
            match crate::quic::clock_sync(&mut send, &mut recv).await {
                Some(skew) => {
                    tracing::info!(
                        offset_ns = skew.offset_ns,
                        rtt_us = skew.rtt_ns / 1000,
                        rounds = skew.rounds,
                        "clock skew estimated (host-client)"
                    );
                    (skew.offset_ns, Some(skew.rtt_ns))
                }
                None => (0, None),
            };

        let negotiated = |frame_parts, vr| Negotiated {
            welcome,
            host_fingerprint: fingerprint,
            pq_pin: answered.map(PqPin::Pending),
            joined: joined.clone(),
            clock_offset_ns,
            clock_rtt_ns,
            profile: server.profile.clone(),
            screen: server.screen.clone(),
            role: server.role,
            scroll_axis_units: server.features.has(registry::FEATURE_SCROLL_AXIS_UNITS),
            features: server.features,
            picture: server.picture,
            vr,
            frame_parts,
        };
        if p.pad_only {
            *args.shared.local_ip.lock().unwrap() = conn.local_ip();
            *args.shared.client_link.lock().unwrap() = link;
            let media = Media::Pad(Box::new(media));
            let landed = (media, send, recv, negotiated(false, None));
            return Ok(Step::Session(Box::new(landed)));
        }
        let suite = server
            .suite
            .ok_or(PunktfunkError::Unsupported("unsealed native media"))?;
        let keys =
            endpoint::media_keys(&conn, &server.session_id, suite).ok_or(PunktfunkError::Crypto)?;
        if let Ok(sock) = media.try_clone_socket() {
            *args.shared.data_sock.lock().unwrap() = Some(sock);
        }
        *args.shared.demux.lock().unwrap() = Some(media.stats().clone());
        *args.shared.local_ip.lock().unwrap() = conn.local_ip();
        *args.shared.client_link.lock().unwrap() = link;
        *args.shared.wifi_scan.lock().unwrap() = (link.kind == crate::transport::IFACE_KIND_WIFI)
            .then(|| {
                conn.local_ip()
                    .and_then(crate::transport::ifinfo::iface_for)
            })
            .flatten()
            .and_then(|iface| crate::transport::wifi_scan::ScanWatch::start(&iface));
        tracing::info!(kind = link.kind, mbps = link.mbps, "this end's link facts");
        *args.shared.v2_session.lock().unwrap() = Some(server.session_id);
        {
            let mut anchor = args.shared.anchor.lock().unwrap();
            anchor.on = server.features.has(registry::FEATURE_STREAM_CONFIG);
            anchor.formats = anchor.on && server.features.has(registry::FEATURE_FORMAT_EPOCH);
            anchor.book(0, crate::quic::VideoFormat::of_welcome(&welcome));
        }
        *args.shared.video_format.lock().unwrap() = crate::quic::VideoFormat::of_welcome(&welcome);
        {
            let mut audio = args.shared.audio_anchor.lock().unwrap();
            audio.on = server.features.has(registry::FEATURE_AUDIO_EPOCH);
            audio.live = Some(crate::audio::plane::PlaneFormat::from_welcome(
                welcome.audio_codec,
                welcome.audio_rate_hz,
                welcome.audio_bits,
                welcome.audio_channels,
                u32::from(welcome.audio_frame_us),
                welcome.audio_layout,
            ));
        }
        let cfg = welcome.session_config(Role::Client);
        let media_v2 = crate::session::MediaV2 {
            clock_origin_ns: server.clock_origin_ns,
            keys: Some(keys),
            clock: None,
            clear_placement: server.features.has(registry::FEATURE_CLEAR_PLACEMENT),
        };
        let mut session = Session::new(cfg, media_v2, Box::new(media))?;
        // PyroWave: aged-out lossy frames as blocks-with-holes. All-intra renders
        // localized blur, better than a freeze.
        if welcome.codec == crate::quic::Codec::PyroWave {
            session.set_deliver_partial_frames(true);
        }
        let vr = vr_answer(p, &server)?;
        let frame_parts = frame_parts(p, vr);
        // Embedder opt-in: AU prefixes as `Frame::part` while the tail is still on the wire.
        // Never on PyroWave — newest-wins per queue entry shreds a mid-AU (`FrameChannel::pop`).
        // Unrelated to `VIDEO_CAP_STREAMED_AU` (whole Frame).
        if frame_parts && welcome.codec != crate::quic::Codec::PyroWave {
            session.set_deliver_frame_parts(true);
        }
        let screens = server.features.has(registry::FEATURE_SCREENS);
        args.shared.screens.set_on(screens);
        session.set_screens(screens);
        session.set_note_arrivals(server.features.has(registry::FEATURE_FRAME_REPORT));
        session.set_measure_train(server.features.host_decides());
        let terms = negotiated(frame_parts, vr);
        let media = Media::Stream(Box::new(session));
        Ok::<_, PunktfunkError>(Step::Session(Box::new((media, send, recv, terms))))
    };
    // Cancel and the connect deadline (both `shutdown`) reach a parked handshake too: the host
    // withdraws a request-access knock only when the connection closes. The connect deadline
    // leaves an invite room for the operator's decision, which is behind this dial.
    let outcome = tokio::select! {
        r = handshake => Some(r),
        () = cancelled(shutdown) => None,
        () = tokio::time::sleep_until(deadline), if p.invite.is_some() => None,
    };
    let Some(outcome) = outcome else {
        conn.close(crate::quic::QUIT_CLOSE_CODE.into(), b"client cancelled");
        let _ = tokio::time::timeout(std::time::Duration::from_millis(300), ep.wait_idle()).await;
        return Err(PunktfunkError::Timeout);
    };
    match outcome {
        Ok(Step::Session(landed)) => {
            let (media, send, recv, negotiated) = *landed;
            Ok(Dialed::Session(Box::new(HandshakeOut {
                conn: ClientConn::new(conn),
                ep,
                media,
                ctrl_send: send,
                ctrl_recv: recv,
                negotiated,
                landed_at: (host.to_string(), port),
            })))
        }
        // Nothing of this connection carries over; the next dial is a fresh handshake. A task
        // holds the old endpoint while its close drains, so the next dial does not wait on it.
        Ok(Step::Redirected(to, media)) => {
            conn.close(crate::quic::QUIT_CLOSE_CODE.into(), b"redirected");
            // Only a join's socket carries the next dial too.
            let media = p.invite.as_ref().map(|_| media);
            Ok(Dialed::Redirected(to, drained(ep, media)))
        }
        // The host read only the hello: the next dial sends the unlock and the resume id again.
        Ok(Step::Moved(host_pq)) => {
            conn.close(crate::quic::QUIT_CLOSE_CODE.into(), b"moved");
            carried.unlock = unlock;
            if let Some(id) = resume {
                crate::client::resume::note_lost(host, port, id);
            }
            Ok(Dialed::Moved(host_pq, drained(ep, None)))
        }
        Err(e) => {
            // Typed close can land after the stream error (reset/FIN vs CONNECTION_CLOSE).
            // Brief wait so a host setup failure is `Rejected`, not mid-frame EOF.
            if conn.close_reason().is_none() {
                let _ = tokio::time::timeout(std::time::Duration::from_millis(300), conn.closed())
                    .await;
            }
            let pad_unanswered = p.pad_only && !greeted.load(std::sync::atomic::Ordering::Relaxed);
            Err(match reject_from_close(&conn).await {
                Some((r, said)) => refusal(pad_unanswered, r, said),
                None => e,
            })
        }
    }
}

/// Holds an answered connection's endpoint while its close drains, so the next dial does not
/// wait on it. A next dial on the same socket does wait: given the endpoint's `media`, the task
/// ends once the socket is free ([`ClientMedia::release`]). The drain alone is no proof of
/// that, since quinn holds the endpoint past the 300 ms on a slow path.
fn drained(ep: quinn::Endpoint, media: Option<Box<ClientMedia>>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let _ = tokio::time::timeout(std::time::Duration::from_millis(300), ep.wait_idle()).await;
        if let Some(media) = media {
            let _ = tokio::task::spawn_blocking(move || media.release()).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::join::fake;
    use crate::quic::v2::{field::Fields, hello::ServerHello};

    /// A host from before pad sessions is told apart by one answer: a pad hello that fails as
    /// a setup with no words before the host said anything.
    #[test]
    fn only_a_wordless_failed_setup_of_a_pad_hello_is_an_old_host() {
        use crate::quic::Refused;
        let read = |pad_unanswered, reason, said| match refusal(pad_unanswered, reason, said) {
            PunktfunkError::Rejected(r, _) => r,
            other => panic!("a refusal is a rejection, got {other:?}"),
        };
        let (failed, busy) = (RejectReason::SetupFailed, RejectReason::Busy);
        let silent = Refused::default;
        assert_eq!(read(true, failed, silent()), RejectReason::HostNeedsUpdate);
        assert_eq!(read(false, failed, silent()), failed, "a stream's dial");
        assert_eq!(read(true, busy, silent()), busy, "another code");
        let worded = Refused {
            reason: "The host can't start its controller service.".into(),
            ..Default::default()
        };
        assert_eq!(
            read(true, failed, worded),
            failed,
            "this host's own failure"
        );
    }

    /// A failed connect hands over the pin it learned; one that landed keeps it in the session.
    #[test]
    fn only_a_failed_connect_hands_its_pin_to_the_keep_hook() {
        use std::sync::{Arc, Mutex};
        let kept = Arc::new(Mutex::new(Vec::new()));
        let sink = kept.clone();
        let keep: crate::client::PqKeep = Arc::new(move |pin| sink.lock().unwrap().push(pin));
        let pin = PqPin::Confirmed([7; 32]);
        keep_lost_pin(&Ok(()), Some(pin), Some(&keep));
        keep_lost_pin::<()>(&Err(PunktfunkError::Timeout), None, Some(&keep));
        keep_lost_pin::<()>(&Err(PunktfunkError::Timeout), Some(pin), None);
        assert!(kept.lock().unwrap().is_empty());
        keep_lost_pin::<()>(&Err(PunktfunkError::Timeout), Some(pin), Some(&keep));
        assert_eq!(*kept.lock().unwrap(), [pin]);
    }

    /// Only the host's "not armed" sends a confirmed pin's dial back to P-256; a pin that
    /// never finished a handshake goes back on a transport or certificate failure too.
    #[test]
    fn an_ml_dsa_dial_falls_back_on_the_hosts_word() {
        let not_armed = PunktfunkError::Rejected(RejectReason::PairingNotArmed, Default::default());
        let locked = PunktfunkError::Rejected(RejectReason::ProfileLocked, Default::default());
        let older = PunktfunkError::Rejected(RejectReason::HostNeedsUpdate, Default::default());
        let io = || PunktfunkError::Io(std::io::Error::other("reset"));
        for unproven in [false, true] {
            assert!(falls_back(&not_armed, unproven));
            assert_eq!(falls_back(&older, unproven), unproven);
            assert!(!falls_back(&locked, unproven));
            assert!(!falls_back(&PunktfunkError::Timeout, unproven));
            assert_eq!(falls_back(&io(), unproven), unproven);
            assert_eq!(falls_back(&PunktfunkError::Crypto, unproven), unproven);
        }
    }

    /// A device that holds a host's confirmed ML-DSA-87 pin is told to update a host that
    /// has no such certificate. The P-256 certificate is not dialed.
    #[test]
    fn a_confirmed_pin_reads_an_older_host() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let (host, name) = endpoint::host_without_mldsa87();
        let port = host.local_addr().unwrap().port();
        let accept = host.clone();
        rt.spawn(async move {
            while let Some(incoming) = accept.accept().await {
                let _ = incoming.await;
            }
        });
        let params = ConnectParams {
            pin: Some(name),
            identity: Some(endpoint::generate_identity().unwrap()),
            pq: Some(crate::client::PqTrust {
                identity: endpoint::generate_identity_mldsa87().unwrap(),
                host_pin: Some(PqPin::Confirmed([7; 32])),
            }),
            ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
        };
        match crate::client::NativeClient::connect(params).map(|_| ()) {
            Err(PunktfunkError::Rejected(RejectReason::HostNeedsUpdate, _)) => {}
            other => panic!("{other:?}"),
        }
    }

    /// An unpinned connect that a redirect lands on a seat reports the box's certificate.
    #[test]
    fn a_redirected_connect_is_named_by_the_box() {
        let (pin, door, seat) = ([1; 32], [2; 32], [3; 32]);
        assert_eq!(host_name(None, Some(door), seat), door);
        assert_eq!(host_name(Some(pin), Some(door), seat), pin);
        assert_eq!(host_name(None, None, seat), seat);
    }

    /// A connect a redirect lands on a seat reports no management port for the box.
    #[test]
    fn a_redirected_connect_reports_no_mgmt_port() {
        assert_eq!(mgmt_port(false, 47990), 47990);
        assert_eq!(mgmt_port(true, 47990), 0);
    }

    /// The first redirect moves the dial, an empty address keeps the host, and a second
    /// redirect on the same connect is refused with the dial left where the first put it.
    #[test]
    fn one_redirect_per_connect() {
        let (mut redirected, mut host, mut port, mut pin) =
            (false, "couch-pc".to_string(), 9777, Some([1; 32]));
        let same_box = Redirect {
            port: 9778,
            ..Redirect::default()
        };
        follow(&mut redirected, (&mut host, &mut port, &mut pin), &same_box).unwrap();
        assert_eq!(
            (host.as_str(), port, pin),
            ("couch-pc", 9778, Some([1; 32]))
        );
        let elsewhere = Redirect {
            addr: "10.0.0.5".into(),
            port: 9779,
            pin: "ab".repeat(32),
            ..Redirect::default()
        };
        let second = follow(
            &mut redirected,
            (&mut host, &mut port, &mut pin),
            &elsewhere,
        );
        assert!(second.is_err());
        assert_eq!(
            (host.as_str(), port, pin),
            ("couch-pc", 9778, Some([1; 32]))
        );

        let (mut redirected, mut host, mut port, mut pin) =
            (false, "couch-pc".to_string(), 9777, Some([1; 32]));
        follow(
            &mut redirected,
            (&mut host, &mut port, &mut pin),
            &elsewhere,
        )
        .unwrap();
        assert_eq!(
            (host.as_str(), port, pin),
            ("10.0.0.5", 9779, Some([0xab; 32]))
        );
    }

    /// Every dial says this build names a `TakenOver` close, whatever the app asked for.
    #[test]
    fn every_client_offers_to_name_a_takeover() {
        use crate::quic::v2::registry::FEATURE_TAKEN_OVER;
        let p = ConnectParams::new("couch-pc", 9777, mode(), Duration::from_secs(1));
        assert!(client_features(&p).has(FEATURE_TAKEN_OVER));
    }

    /// Screens are offered on the embedder's promise or its Hello ask, never without either.
    #[test]
    fn screens_are_offered_on_the_promise() {
        use crate::quic::v2::registry::FEATURE_SCREENS;
        let mode = Mode {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let mut p = ConnectParams::new("couch-pc", 9777, mode, Duration::from_secs(1));
        assert!(!client_features(&p).has(FEATURE_SCREENS));
        p.shows_screens = true;
        assert!(
            client_features(&p).has(FEATURE_SCREENS),
            "a promise with no ask"
        );
        p.shows_screens = false;
        p.screens = vec![crate::quic::v2::msg::Screen {
            mode,
            ..Default::default()
        }];
        assert!(client_features(&p).has(FEATURE_SCREENS), "an ask");
    }

    /// An HDR ask moves the format at an epoch, so it is offered beside format epochs only.
    #[test]
    fn hdr_asks_are_offered_with_format_epochs() {
        use crate::quic::v2::registry::{FEATURE_FORMAT_EPOCH, FEATURE_HDR_ASK};
        let mode = Mode::exact(1920, 1080, 60_000);
        let mut p = ConnectParams::new("couch-pc", 9777, mode, Duration::from_secs(1));
        p.rebuilds_decoder = false;
        assert!(!client_features(&p).has(FEATURE_HDR_ASK));
        p.rebuilds_decoder = true;
        let offered = client_features(&p);
        assert!(offered.has(FEATURE_HDR_ASK) && offered.has(FEATURE_FORMAT_EPOCH));
    }

    /// The host's sound on request is a pad session's, so a stream never offers it.
    #[test]
    fn a_pad_session_alone_offers_to_ask_for_sound() {
        use crate::quic::v2::registry::FEATURE_PAD_SESSION_AUDIO;
        let mut p = ConnectParams::new("couch-pc", 9777, mode(), Duration::from_secs(1));
        assert!(!client_features(&p).has(FEATURE_PAD_SESSION_AUDIO));
        p.pad_only = true;
        assert!(client_features(&p).has(FEATURE_PAD_SESSION_AUDIO));
    }

    /// A pad session's ask reaches a host that answered the bit, and its sound arrives as a
    /// stream's does. Toward a host that did not, the ask is refused here and nothing is sent.
    #[test]
    fn a_pad_session_asks_for_the_hosts_sound() {
        use crate::quic::v2::{
            dgram,
            msg::{decode, AudioWanted},
            registry::{FEATURE_PAD_SESSION, FEATURE_PAD_SESSION_AUDIO},
        };
        use crate::quic::{ClockEcho, ClockProbe};
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        for answered in [false, true] {
            let (door, _media, pin) = media_box();
            let port = door.local_addr().unwrap().port();
            let mut hello_out = vr_hello(None);
            hello_out.suite = None;
            hello_out.features =
                crate::quic::v2::features::FeatureSet::default().with(FEATURE_PAD_SESSION);
            if answered {
                hello_out.features = hello_out.features.with(FEATURE_PAD_SESSION_AUDIO);
            }
            let (heard, asks) = std::sync::mpsc::channel();
            rt.spawn(async move {
                use crate::quic::v2::io;
                let conn = door.accept().await.unwrap().await.unwrap();
                let (mut tx, mut rx) = conn.accept_bi().await.unwrap();
                io::read_stream_type(&mut rx).await.unwrap();
                let mut r = io::FrameReader::new(rx);
                let (ty, _) = r.read_frame().await.unwrap();
                assert_eq!(ty, crate::quic::v2::registry::MSG_PAD_HELLO);
                io::send(&mut tx, &hello_out).await.unwrap();
                while let Ok((ty, body)) = r.read_frame().await {
                    if let Ok(p) = decode::<ClockProbe>(ty, &body) {
                        let t = crate::quic::wall_clock_ns();
                        let echo = ClockEcho {
                            t1_ns: p.t1_ns,
                            t2_ns: t,
                            t3_ns: t,
                        };
                        io::send(&mut tx, &echo).await.unwrap();
                    } else if let Ok(ask) = decode::<AudioWanted>(ty, &body) {
                        let packet = crate::quic::encode_audio_datagram(7, 99, &[1, 2, 3]);
                        let packet = dgram::wrap(&packet).expect("audio has a kind");
                        conn.send_datagram(packet.into()).unwrap();
                        heard.send(ask.wanted).unwrap();
                    }
                }
            });
            let client = crate::client::NativeClient::connect(ConnectParams {
                pin: Some(pin),
                pad_only: true,
                ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
            })
            .unwrap();
            assert_eq!(client.takes_audio_asks(), answered);
            let asked = client.request_audio(true);
            if !answered {
                assert!(matches!(asked, Err(PunktfunkError::Unsupported(_))));
                continue;
            }
            asked.unwrap();
            let five = Duration::from_secs(5);
            assert!(asks.recv_timeout(five).unwrap());
            let packet = client.next_audio(five).unwrap();
            assert_eq!((packet.seq, packet.data), (7, vec![1, 2, 3]));
            client.request_audio(false).unwrap();
            assert!(!asks.recv_timeout(five).unwrap());
        }
    }

    /// A pause goes only to a host that answered the bit. Toward any other it is refused here, so
    /// the embedder drains the video as before, and nothing is sent.
    #[test]
    fn a_pause_goes_only_to_a_host_that_takes_one() {
        use crate::quic::v2::msg::{decode, VideoPause};
        use crate::quic::v2::registry::FEATURE_VIDEO_PAUSE;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        for answered in [false, true] {
            let (door, _media, pin) = media_box();
            let port = door.local_addr().unwrap().port();
            let mut hello_out = vr_hello(None);
            hello_out.features = Default::default();
            if answered {
                hello_out.features = hello_out.features.with(FEATURE_VIDEO_PAUSE);
            }
            let (heard, asks) = std::sync::mpsc::channel();
            rt.spawn(async move {
                use crate::quic::v2::io;
                let conn = door.accept().await.unwrap().await.unwrap();
                let (mut tx, mut rx) = conn.accept_bi().await.unwrap();
                io::read_stream_type(&mut rx).await.unwrap();
                let mut r = io::FrameReader::new(rx);
                r.read_frame().await.unwrap();
                io::send(&mut tx, &hello_out).await.unwrap();
                while let Ok((ty, body)) = r.read_frame().await {
                    if let Ok(ask) = decode::<VideoPause>(ty, &body) {
                        heard.send(ask.paused).unwrap();
                    }
                }
            });
            let client = crate::client::NativeClient::connect(ConnectParams {
                pin: Some(pin),
                ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
            })
            .unwrap();
            let paused = client.set_video_paused(true);
            if !answered {
                assert!(matches!(paused, Err(PunktfunkError::Unsupported(_))));
                assert!(asks.recv_timeout(Duration::from_millis(200)).is_err());
                continue;
            }
            paused.unwrap();
            let five = Duration::from_secs(5);
            assert!(asks.recv_timeout(five).unwrap());
            client.set_video_paused(false).unwrap();
            assert!(!asks.recv_timeout(five).unwrap());
        }
    }

    /// The unlock feature is offered on the embedder's promise to prompt, never by default.
    #[test]
    fn an_unlock_is_offered_on_the_promise() {
        use crate::quic::v2::registry::FEATURE_PROFILE_UNLOCK;
        let mode = Mode {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let mut p = ConnectParams::new("couch-pc", 9777, mode, Duration::from_secs(1));
        assert!(!client_features(&p).has(FEATURE_PROFILE_UNLOCK));
        p.prompts_unlock = true;
        assert!(client_features(&p).has(FEATURE_PROFILE_UNLOCK));
    }

    fn mode() -> Mode {
        Mode {
            width: 1280,
            height: 720,
            refresh_hz: 60,
            refresh_mhz: 0,
        }
    }

    fn password() -> ProfileUnlock {
        use crate::quic::v2::msg::{ENROLL_NONE, UNLOCK_PASSWORD};
        let secret = zeroize::Zeroizing::new(b" open sesame ".to_vec());
        ProfileUnlock::new(UNLOCK_PASSWORD, secret, false, ENROLL_NONE, vec![]).unwrap()
    }

    fn one_box() -> ([quinn::Endpoint; 2], [u8; 32]) {
        one_box_on(std::net::Ipv4Addr::LOCALHOST.into())
    }

    /// Two hosts of one box on `ip`, and its pin: one identity, so the door's pin holds at the
    /// seat.
    fn one_box_on(ip: std::net::IpAddr) -> ([quinn::Endpoint; 2], [u8; 32]) {
        let (cert, key) = endpoint::generate_identity().unwrap();
        let certs = endpoint::host_certs_minting_mldsa87(&cert, &key).unwrap();
        let host = || {
            let addr = (ip, 0).into();
            let alpns = [crate::quic::v2::registry::ALPN];
            endpoint::server_shared(addr, certs.clone(), Duration::from_secs(10), &alpns)
                .unwrap()
                .0
        };
        (
            [host(), host()],
            endpoint::fingerprint_of_pem(&cert).unwrap(),
        )
    }

    /// One dial's control stream and its `ClientHello`, host side.
    async fn hello(
        ep: &quinn::Endpoint,
    ) -> (
        quinn::Connection,
        quinn::SendStream,
        crate::quic::v2::io::FrameReader<quinn::RecvStream>,
        crate::quic::v2::hello::ClientHello,
    ) {
        use crate::quic::v2::io::{read_stream_type, FrameReader};
        let conn = ep.accept().await.unwrap().await.unwrap();
        let (tx, mut rx) = conn.accept_bi().await.unwrap();
        let control = crate::quic::v2::registry::STREAM_CONTROL;
        assert_eq!(read_stream_type(&mut rx).await.unwrap(), control);
        let mut r = FrameReader::new(rx);
        let (ty, body) = r.read_frame().await.unwrap();
        let h = crate::quic::v2::msg::decode(ty, &body).unwrap();
        (conn, tx, r, h)
    }

    /// The first dial announces the unlock in its hello and sends it right after; the dial a
    /// `Redirect` sends announces and carries none. Both offer the feature. The seat's
    /// `ProfileLocked` close reaches the caller with its sentence.
    #[test]
    fn the_unlock_rides_the_first_dial_only() {
        use crate::quic::v2::registry::FEATURE_PROFILE_UNLOCK;
        let soon = |ms| tokio::time::Instant::now() + Duration::from_millis(ms);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let ([door, seat], pin) = one_box();
        let door_port = door.local_addr().unwrap().port();
        let seat_port = seat.local_addr().unwrap().port();
        let door_side = rt.spawn(async move {
            let (conn, mut tx, mut r, h) = hello(&door).await;
            let unlock = r.read_profile_unlock(soon(1000)).await.unwrap();
            let to = Redirect {
                port: seat_port,
                ..Redirect::default()
            };
            crate::quic::v2::io::send(&mut tx, &to).await.unwrap();
            conn.closed().await;
            let offered = h.features.has(FEATURE_PROFILE_UNLOCK);
            (offered, h.unlock_follows(), unlock.secret.to_vec())
        });
        let seat_side = rt.spawn(async move {
            let (conn, _tx, mut r, h) = hello(&seat).await;
            let more = r.read_profile_unlock(soon(300)).await.map(|_| ());
            let locked = crate::reject::PROFILE_LOCKED_CLOSE_CODE;
            conn.close(locked.into(), b"Wrong password. Try again.");
            let _ = tokio::time::timeout(Duration::from_secs(1), seat.wait_idle()).await;
            let offered = h.features.has(FEATURE_PROFILE_UNLOCK);
            (offered, h.unlock_follows(), more)
        });

        let params = ConnectParams {
            unlock: Some(password()),
            pin: Some(pin),
            ..ConnectParams::new("127.0.0.1", door_port, mode(), Duration::from_secs(5))
        };
        let got = crate::client::NativeClient::connect(params).map(|_| ());
        let five = Duration::from_secs(5);
        let door_got = rt.block_on(tokio::time::timeout(five, door_side));
        let (door_offered, door_promised, secret) = door_got.unwrap().unwrap();
        let seat_got = rt.block_on(tokio::time::timeout(five, seat_side));
        let (seat_offered, seat_promised, seat_heard) = seat_got.unwrap().unwrap();
        assert!(
            door_offered && seat_offered,
            "an unlock in hand offers the feature"
        );
        assert!(door_promised, "the first dial's hello announces its unlock");
        assert_eq!(secret.as_slice(), &b" open sesame "[..]);
        assert!(!seat_promised, "the redirected dial announced an unlock");
        let heard = seat_heard.map_err(|e| e.kind());
        assert_eq!(
            heard,
            Err(std::io::ErrorKind::TimedOut),
            "the redirected dial sent one"
        );
        match got {
            Err(PunktfunkError::Rejected(r, said)) => {
                assert_eq!(r, crate::reject::RejectReason::ProfileLocked);
                assert_eq!(said.reason, "Wrong password. Try again.");
            }
            other => panic!("{other:?}"),
        }
    }

    /// An operator who takes longer than the connect budget leaves the dial to the seat a whole
    /// budget of its own.
    #[test]
    fn a_redirect_after_a_long_approval_still_reaches_the_seat() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let ([door, seat], pin) = one_box();
        let door_port = door.local_addr().unwrap().port();
        let seat_port = seat.local_addr().unwrap().port();
        let budget = Duration::from_secs(1);
        rt.spawn(async move {
            let (conn, mut tx, _r, _) = hello(&door).await;
            let pending = crate::quic::v2::msg::Pending {};
            crate::quic::v2::io::send(&mut tx, &pending).await.unwrap();
            tokio::time::sleep(budget + Duration::from_millis(500)).await;
            let to = Redirect {
                port: seat_port,
                ..Redirect::default()
            };
            crate::quic::v2::io::send(&mut tx, &to).await.unwrap();
            conn.closed().await;
        });
        rt.spawn(async move {
            let (conn, _tx, _r, _) = hello(&seat).await;
            let locked = crate::reject::PROFILE_LOCKED_CLOSE_CODE;
            conn.close(locked.into(), b"locked");
            let _ = tokio::time::timeout(Duration::from_secs(1), seat.wait_idle()).await;
        });
        let params = ConnectParams {
            pin: Some(pin),
            on_pending: Some(Arc::new(|| {})),
            ..ConnectParams::new("127.0.0.1", door_port, mode(), budget)
        };
        match crate::client::NativeClient::connect(params).map(|_| ()) {
            Err(PunktfunkError::Rejected(r, _)) => {
                assert_eq!(r, crate::reject::RejectReason::ProfileLocked)
            }
            other => panic!("the seat never answered: {other:?}"),
        }
    }

    /// The box's dial offers the ML-DSA-87 certificate with a proof that names this device; the
    /// dial a `Redirect` sends offers nothing, and a seat's `Rollover` moves nothing.
    #[test]
    fn a_redirected_dial_offers_nothing_and_takes_no_answer() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let ([door, seat], pin) = one_box();
        let door_port = door.local_addr().unwrap().port();
        let seat_port = seat.local_addr().unwrap().port();
        let p256 = endpoint::generate_identity().unwrap();
        let pq = endpoint::generate_identity_mldsa87().unwrap();
        let name = endpoint::fingerprint_of_pem(&p256.0).unwrap();
        let door_side = rt.spawn(async move {
            let (conn, mut tx, _r, h) = hello(&door).await;
            let to = Redirect {
                port: seat_port,
                ..Redirect::default()
            };
            crate::quic::v2::io::send(&mut tx, &to).await.unwrap();
            conn.closed().await;
            h.rollover
        });
        let seat_side = rt.spawn(async move {
            let (conn, mut tx, _r, h) = hello(&seat).await;
            let rollover = Rollover { pin: [9; 32] };
            crate::quic::v2::io::send(&mut tx, &rollover).await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            let locked = crate::reject::PROFILE_LOCKED_CLOSE_CODE;
            conn.close(locked.into(), b"locked");
            let _ = tokio::time::timeout(Duration::from_secs(1), seat.wait_idle()).await;
            h.rollover
        });

        let params = ConnectParams {
            pin: Some(pin),
            identity: Some(p256.clone()),
            pq: Some(crate::client::PqTrust {
                identity: pq.clone(),
                host_pin: None,
            }),
            ..ConnectParams::new("127.0.0.1", door_port, mode(), Duration::from_secs(5))
        };
        let got = crate::client::NativeClient::connect(params).map(|_| ());
        let five = Duration::from_secs(5);
        let offer = rt.block_on(tokio::time::timeout(five, door_side));
        let offer = offer.unwrap().unwrap().expect("the box's dial offers");
        let proven = crate::tls::verify_device_rollover(&offer.cert, &offer.sig, &name);
        assert_eq!(proven.ok(), Some(offer.pin));
        assert_eq!(offer.pin, endpoint::fingerprint_of_pem(&pq.0).unwrap());
        let seat_got = rt.block_on(tokio::time::timeout(five, seat_side));
        assert_eq!(
            seat_got.unwrap().unwrap(),
            None,
            "the redirected dial offered"
        );
        match got {
            Err(PunktfunkError::Rejected(r, _)) => {
                assert_eq!(r, crate::reject::RejectReason::ProfileLocked)
            }
            other => panic!("the seat's Rollover moved the dial: {other:?}"),
        }
    }

    /// An unlock goes only to a pinned host: without a pin the connect fails and nothing is
    /// dialed. A pinned dial with no unlock announces none.
    #[test]
    fn an_unlock_needs_a_pinned_host() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let ([door, _], pin) = one_box();
        let port = door.local_addr().unwrap().port();
        let new = || ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5));
        let unpinned = ConnectParams {
            unlock: Some(password()),
            ..new()
        };
        match crate::client::NativeClient::connect(unpinned).map(|_| ()) {
            Err(PunktfunkError::InvalidArg(_)) => {}
            other => panic!("{other:?}"),
        }
        let dialed = rt.block_on(tokio::time::timeout(
            Duration::from_millis(300),
            door.accept(),
        ));
        assert!(dialed.is_err(), "an unpinned unlock dialed");

        let door_side = rt.spawn(async move {
            let (conn, _tx, _r, h) = hello(&door).await;
            conn.close(0u32.into(), b"");
            h.unlock_follows()
        });
        let plain = ConnectParams {
            pin: Some(pin),
            ..new()
        };
        let _ = crate::client::NativeClient::connect(plain);
        let promised = rt.block_on(tokio::time::timeout(Duration::from_secs(5), door_side));
        assert!(
            !promised.unwrap().unwrap(),
            "a dial with no unlock announced one"
        );
    }

    /// A connect to an IPv6 host reaches its `ClientHello` from an IPv6 address.
    #[test]
    fn a_connect_reaches_an_ipv6_host() {
        let Some(v6) = crate::quic::test_util::loopback_v6("a_connect_reaches_an_ipv6_host") else {
            return;
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let ([door, _], pin) = one_box_on(v6);
        let port = door.local_addr().unwrap().port();
        let door_side = rt.spawn(async move {
            let (conn, _tx, _r, _h) = hello(&door).await;
            let from = conn.remote_address();
            conn.close(0u32.into(), b"");
            from
        });
        let params = ConnectParams {
            pin: Some(pin),
            ..ConnectParams::new("::1", port, mode(), Duration::from_secs(5))
        };
        let _ = crate::client::NativeClient::connect(params);
        let from = rt.block_on(tokio::time::timeout(Duration::from_secs(5), door_side));
        assert!(from.unwrap().unwrap().is_ipv6());
    }

    /// The dial's picture size and its monitor's reach the host's `ClientHello`.
    #[test]
    fn a_dial_carries_its_display_size() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let ([door, _], pin) = one_box();
        let port = door.local_addr().unwrap().port();
        let door_side = rt.spawn(async move {
            let (conn, _tx, _r, h) = hello(&door).await;
            conn.close(0u32.into(), b"");
            (h.display_mm, h.monitor_mm)
        });
        let params = ConnectParams {
            pin: Some(pin),
            display_mm: Some((600, 340)),
            monitor_mm: Some((929, 392)),
            ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
        };
        let _ = crate::client::NativeClient::connect(params);
        let got = rt.block_on(tokio::time::timeout(Duration::from_secs(5), door_side));
        assert_eq!(got.unwrap().unwrap(), (Some((600, 340)), Some((929, 392))));
    }

    /// A dial offers VR and describes its headset only when the embedder gave one; a plain
    /// dial's hello carries neither.
    #[test]
    fn a_dial_offers_vr_only_with_a_headset() {
        use crate::quic::v2::registry::FEATURE_VR;
        let headset = crate::quic::v2::vr::VrHeadset {
            projection: [[-1.2, 1.0, -1.1, 1.1], [-1.0, 1.2, -1.1, 1.1]],
            eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
            refresh_mhz: vec![90_000, 120_000],
            peak_over_sdr_white: 1.0,
            gaze: true,
            strongest_shape: [1.0, 0.8],
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        for vr in [None, Some(headset)] {
            let ([door, _], pin) = one_box();
            let port = door.local_addr().unwrap().port();
            let door_side = rt.spawn(async move {
                let (conn, _tx, _r, h) = hello(&door).await;
                conn.close(0u32.into(), b"");
                (h.features.has(FEATURE_VR), h.vr)
            });
            let params = ConnectParams {
                pin: Some(pin),
                vr: vr.clone(),
                ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
            };
            let _ = crate::client::NativeClient::connect(params);
            let got = rt.block_on(tokio::time::timeout(Duration::from_secs(5), door_side));
            assert_eq!(got.unwrap().unwrap(), (vr.is_some(), vr));
        }
    }

    fn headset() -> crate::quic::v2::vr::VrHeadset {
        crate::quic::v2::vr::VrHeadset {
            projection: [[-1.2, 1.0, -1.1, 1.1], [-1.0, 1.2, -1.1, 1.1]],
            eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
            refresh_mhz: vec![90_000],
            peak_over_sdr_white: 1.0,
            gaze: false,
            strongest_shape: crate::quic::v2::vr::FLAT,
        }
    }

    /// An H.265 offer at [`mode`] whose 32 KiB unit is one block of 32 data and 8 parity shards.
    fn welcome() -> crate::quic::Welcome {
        use crate::config::{FecConfig, FecScheme};
        crate::quic::Welcome {
            mode: mode(),
            fec: FecConfig {
                scheme: FecScheme::Gf16,
                fec_percent: 25,
                max_data_per_block: 32,
            },
            shard_payload: 1024,
            frames: 0,
            compositor: CompositorPref::Auto,
            gamepad: GamepadPref::Auto,
            bitrate_kbps: 0,
            bit_depth: 8,
            color: crate::quic::ColorInfo::SDR_BT709,
            chroma_format: crate::quic::CHROMA_IDC_420,
            audio_channels: 2,
            codec: crate::quic::Codec::H265,
            host_caps: 0,
            mgmt_port: 0,
            grants: crate::quic::GRANT_ALL,
            expires_in_secs: 0,
            audio_codec: crate::quic::AUDIO_CODEC_OPUS,
            audio_rate_hz: crate::audio::SAMPLE_RATE_HZ,
            audio_bits: crate::audio::pcm::BITS_16,
            audio_frame_us: 0,
            host_caps2: 0,
            audio_layout: 0,
        }
    }

    /// A host's answer with the VR bit set, and `answer` as its VR answer.
    fn vr_hello(answer: Option<crate::quic::v2::vr::VrAnswer>) -> ServerHello {
        use crate::quic::v2::{features::FeatureSet, registry::FEATURE_VR};
        ServerHello {
            welcome: welcome(),
            session_id: [3; 16],
            clock_origin_ns: crate::quic::wall_clock_ns(),
            suite: Some(MediaSuite::Aes128Gcm),
            features: FeatureSet::default().with(FEATURE_VR),
            profile: None,
            screen: None,
            picture: None,
            role: None,
            rollover: None,
            vr: answer,
        }
    }

    /// The session's VR answer takes both ends' word. A dial that offered a headset fails on a
    /// host that sets the VR bit with no answer it can read; one that offered none runs plain.
    #[test]
    fn a_vr_answer_needs_the_offer_and_a_readable_answer() {
        use crate::quic::v2::msg::V2Message;
        use crate::quic::v2::vr::VrAnswer;
        let answer = VrAnswer::new(2000, 2040);
        let plain = ConnectParams::new("couch-pc", 9777, mode(), Duration::from_secs(1));
        let offered = ConnectParams {
            vr: Some(headset()),
            ..ConnectParams::new("couch-pc", 9777, mode(), Duration::from_secs(1))
        };
        assert_eq!(vr_answer(&offered, &vr_hello(answer)).unwrap(), answer);
        assert_eq!(vr_answer(&plain, &vr_hello(answer)).unwrap(), None);
        let no_bit = ServerHello {
            features: Default::default(),
            ..vr_hello(answer)
        };
        assert_eq!(vr_answer(&offered, &no_bit).unwrap(), None);
        assert!(matches!(
            vr_answer(&offered, &vr_hello(None)),
            Err(PunktfunkError::Unsupported(_))
        ));
        let zero_side = [0u8, 0, 0, 0, 0xF8, 7, 0, 0];
        let unreadable = vr_hello(None)
            .fields()
            .fields(33, Fields::new().bytes(1, &zero_side));
        let unreadable = ServerHello::from_body(&unreadable.into_body()).unwrap();
        assert!(vr_answer(&offered, &unreadable).is_err());
        assert_eq!(vr_answer(&plain, &unreadable).unwrap(), None);
        // Frame parts stay off under VR, so a short frame asks for its shards.
        let parts = ConnectParams {
            frame_parts: true,
            ..offered
        };
        assert!(!frame_parts(&parts, answer));
        assert!(frame_parts(&parts, None));
    }

    /// One box's door with its media socket, and its pin.
    fn media_box() -> (quinn::Endpoint, std::net::UdpSocket, [u8; 32]) {
        let (door, media, pin, _) = media_box_pins();
        (door, media, pin)
    }

    /// [`media_box`], with the host's ML-DSA-87 pin beside the P-256 one.
    fn media_box_pins() -> (quinn::Endpoint, std::net::UdpSocket, [u8; 32], [u8; 32]) {
        let (cert, key) = endpoint::generate_identity().unwrap();
        let (pq, pq_key) = endpoint::generate_identity_mldsa87().unwrap();
        let certs = crate::tls::HostCerts::from_pem((&cert, &key), (&pq, &pq_key)).unwrap();
        let addr = (std::net::Ipv4Addr::LOCALHOST, 0).into();
        let alpns = [crate::quic::v2::registry::ALPN];
        let ten = Duration::from_secs(10);
        let (door, media) = endpoint::server_shared(addr, Arc::new(certs), ten, &alpns).unwrap();
        let fp = |cert: &str| endpoint::fingerprint_of_pem(cert).unwrap();
        (door, media, fp(&cert), fp(&pq))
    }

    /// Answers one dial at `door` with `hello_out` and echoes its clock probes.
    async fn answer(door: &quinn::Endpoint, hello_out: &ServerHello) -> quinn::Connection {
        let (_, nothing) = tokio::sync::mpsc::unbounded_channel::<crate::quic::SessionCaps>();
        answer_then(door, hello_out, nothing).await
    }

    /// [`answer`], then sends each of `told` on the control stream as it comes.
    async fn answer_then<M: crate::quic::v2::msg::V2Message + Send + Sync + 'static>(
        door: &quinn::Endpoint,
        hello_out: &ServerHello,
        mut told: tokio::sync::mpsc::UnboundedReceiver<M>,
    ) -> quinn::Connection {
        use crate::quic::v2::{io, msg::decode};
        use crate::quic::{ClockEcho, ClockProbe};
        let (conn, mut tx, mut r, _) = hello(door).await;
        io::send(&mut tx, hello_out).await.unwrap();
        tokio::spawn(async move {
            loop {
                let (ty, body) = tokio::select! {
                    Some(m) = told.recv() => {
                        let _ = io::send(&mut tx, &m).await;
                        continue;
                    }
                    frame = r.read_frame() => match frame {
                        Ok(frame) => frame,
                        Err(_) => break,
                    },
                };
                if let Ok(p) = decode::<ClockProbe>(ty, &body) {
                    let t = crate::quic::wall_clock_ns();
                    let (t1_ns, t2_ns, t3_ns) = (p.t1_ns, t, t);
                    let _ = io::send(
                        &mut tx,
                        &ClockEcho {
                            t1_ns,
                            t2_ns,
                            t3_ns,
                        },
                    )
                    .await;
                }
            }
        });
        conn
    }

    /// A host that answers every dial with `hello`, echoes the clock probes, then seals `units`
    /// onto the media path. A unit marked short leaves without its first 16 data shards, past
    /// its parity; `nacked` gets whether the client asked for them. It returns at the close, with
    /// the client's address.
    async fn host_session(
        door: quinn::Endpoint,
        media: std::net::UdpSocket,
        hello_out: ServerHello,
        units: Vec<(Vec<u8>, bool)>,
        nacked: std::sync::mpsc::Sender<bool>,
    ) -> SocketAddr {
        use crate::quic::v2::dgram;
        let conn = answer(&door, &hello_out).await;
        let from = conn.remote_address();
        let suite = MediaSuite::Aes128Gcm;
        let Some(keys) = endpoint::media_keys(&conn, &hello_out.session_id, suite) else {
            conn.closed().await;
            return from;
        };
        let media_v2 = crate::session::MediaV2 {
            clock_origin_ns: hello_out.clock_origin_ns,
            keys: Some(keys),
            clock: None,
            clear_placement: false,
        };
        let cfg = hello_out.welcome.session_config(crate::config::Role::Host);
        let (spare, _) = crate::transport::loopback_pair(0, 0);
        let mut host = crate::session::Session::new(cfg, media_v2, Box::new(spare)).unwrap();
        // The client's media path opens once its handshake is through.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let to = conn.remote_address();
        let mut short = None;
        for (i, (unit, cut)) in units.iter().enumerate() {
            let flags = u32::from(crate::packet::FLAG_PIC | crate::packet::FLAG_SOF);
            let wires = host
                .seal_frame(unit, crate::quic::wall_clock_ns(), flags)
                .unwrap();
            for (k, w) in wires.iter().enumerate() {
                if !(*cut && k < 16) {
                    media.send_to(w, to).unwrap();
                }
            }
            short = short.or(cut.then_some(i as u32));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if let Some(index) = short {
            let asked = async {
                while let Ok(d) = conn.read_datagram().await {
                    if let Some(dgram::Dgram::Feedback(fb)) = dgram::decode(&d) {
                        if fb.nack.is_some_and(|n| n.frame == index) {
                            return true;
                        }
                    }
                }
                false
            };
            let asked = tokio::time::timeout(Duration::from_secs(3), asked).await;
            let _ = nacked.send(asked.unwrap_or(false));
        }
        conn.closed().await;
        from
    }

    /// A unit of 32 KiB: `body` then a trailer holding `pose`.
    fn vr_unit(pose: &crate::quic::v2::vr::FrameTrailer) -> (Vec<u8>, Vec<u8>) {
        let body = vec![7u8; 32 * 1024 - crate::quic::v2::vr::TRAILER_LEN];
        let mut unit = body.clone();
        crate::quic::v2::vr::append_trailer(&mut unit, pose);
        (body, unit)
    }

    fn pose() -> crate::quic::v2::vr::FrameTrailer {
        crate::quic::v2::vr::FrameTrailer {
            position: [0.1, 1.6, -0.2],
            orientation: [0.92, 0.0, 0.38, 0.0],
            predicted_ns: 1_234_567,
            range: crate::quic::v2::vr::DynamicRange::Sdr,
            gaze_wanted: true,
            shape: [0.487, 0.565],
        }
    }

    /// In a VR session the decoder gets each unit without its trailer and `render_pose` the
    /// pose it carried. Frame parts the embedder asked for stay off, and a unit short past its
    /// parity asks for its missing shards.
    #[test]
    fn a_vr_session_hands_out_the_body_and_its_pose() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let (door, media, pin) = media_box();
        let port = door.local_addr().unwrap().port();
        let (body, unit) = vr_unit(&pose());
        let answer = crate::quic::v2::vr::VrAnswer::new(2000, 2040);
        let (nack_tx, nack_rx) = std::sync::mpsc::channel();
        let units = vec![(unit.clone(), false), (unit, true)];
        let host = rt.spawn(host_session(door, media, vr_hello(answer), units, nack_tx));
        let params = ConnectParams {
            pin: Some(pin),
            vr: Some(headset()),
            frame_parts: true,
            ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
        };
        let client = crate::client::NativeClient::connect(params).unwrap();
        assert_eq!(client.vr(), answer);
        let f = client.next_frame(Duration::from_secs(5)).unwrap();
        assert!(f.part.is_none(), "frame parts stay off under VR");
        assert_eq!(f.data.len(), body.len(), "the decoder gets the body alone");
        assert!(f.data[..] == body[..]);
        assert_eq!(client.render_pose(f.frame_index), Some(pose()));
        let five = Duration::from_secs(5);
        assert_eq!(
            nack_rx.recv_timeout(five),
            Ok(true),
            "a short unit asks for its shards"
        );
        drop(client);
        rt.block_on(tokio::time::timeout(five, host))
            .unwrap()
            .unwrap();
    }

    /// The same host, to a client that offered no headset: the unit reaches the decoder whole
    /// and there is no VR.
    #[test]
    fn a_vr_answer_to_no_offer_leaves_the_session_plain() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let (door, media, pin) = media_box();
        let port = door.local_addr().unwrap().port();
        let (_, unit) = vr_unit(&pose());
        let answer = crate::quic::v2::vr::VrAnswer::new(2000, 2040);
        let (nack_tx, _nack_rx) = std::sync::mpsc::channel();
        let units = vec![(unit.clone(), false)];
        let host = rt.spawn(host_session(door, media, vr_hello(answer), units, nack_tx));
        let params = ConnectParams {
            pin: Some(pin),
            ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
        };
        let client = crate::client::NativeClient::connect(params).unwrap();
        assert_eq!(client.vr(), None);
        let f = client.next_frame(Duration::from_secs(5)).unwrap();
        assert!(f.data[..] == unit[..], "the unit reaches the decoder whole");
        assert_eq!(client.render_pose(f.frame_index), None);
        drop(client);
        let five = Duration::from_secs(5);
        rt.block_on(tokio::time::timeout(five, host))
            .unwrap()
            .unwrap();
    }

    /// `p` as a connect through the invite of [`fake`], held from an earlier join, to a host
    /// whose ML-DSA-87 pin is `pq_pin`.
    fn by_invite(
        server: std::net::SocketAddr,
        pq_pin: Option<PqPin>,
        p: ConnectParams,
    ) -> ConnectParams {
        ConnectParams {
            invite: Some(crate::client::Invite {
                server: server.to_string(),
                code: fake::code(),
                rejoin: Some([1; 16]),
            }),
            identity: Some(endpoint::generate_identity().unwrap()),
            pq: Some(crate::client::PqTrust {
                identity: endpoint::generate_identity_mldsa87().unwrap(),
                host_pin: pq_pin,
            }),
            ..p
        }
    }

    /// A connect with an invite tells its caller that the operator decides, streams on the
    /// socket that joined, and returns the host's new token. The host punches on through the
    /// session: its packets are neither media nor foreign. `host` and `port` are not dialed.
    #[test]
    fn a_connect_with_an_invite_streams_on_the_joined_socket() {
        use pf_invite::seal::Answer;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let (door, media, _, pq_pin) = media_box_pins();
        let mut run = fake::Running::default();
        let server = fake::server(&mut run);
        let quic = Some(door.local_addr().unwrap());
        fake::host(&mut run, server, quic, |_, me| {
            vec![Answer::Waiting, fake::go(me, [8; 16])]
        });
        let (_, unit) = vr_unit(&pose());
        let (nack_tx, _nack_rx) = std::sync::mpsc::channel();
        let mut hello_out = vr_hello(None);
        hello_out.features = Default::default();
        let units = vec![(unit.clone(), false); 10];
        let host = rt.spawn(host_session(door, media, hello_out, units, nack_tx));
        let decoy = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let decoy_port = decoy.local_addr().unwrap().port();
        let asked = Arc::new(AtomicU32::new(0));
        let count = asked.clone();
        let five = Duration::from_secs(5);
        let client = crate::client::NativeClient::connect(by_invite(
            server,
            Some(PqPin::Confirmed(pq_pin)),
            ConnectParams {
                on_pending: Some(Arc::new(move || {
                    count.fetch_add(1, Ordering::Relaxed);
                })),
                ..ConnectParams::new("127.0.0.1", decoy_port, mode(), five)
            },
        ))
        .unwrap();
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        let joined = client.joined.clone().unwrap();
        assert_eq!(joined.rejoin, [8; 16]);
        assert_eq!(joined.host_name, "Tom's PC");
        for _ in 0..10 {
            assert!(client.next_frame(five).unwrap().data[..] == unit[..]);
        }
        let stats = client.shared.demux.lock().unwrap().clone().unwrap();
        assert_eq!(stats.foreign.load(Ordering::Relaxed), 0);
        decoy.set_nonblocking(true).unwrap();
        assert!(decoy.recv_from(&mut [0; 1500]).is_err(), "a dial elsewhere");
        drop(client);
        rt.block_on(tokio::time::timeout(five, host))
            .unwrap()
            .unwrap();
    }

    /// The connection runs on the certificate whose fingerprint the knock names, so an approval
    /// of the knock admits no other. A pending host pin is confirmed by it and names the host,
    /// whatever P-256 pin the caller gave: nothing in a join proves that one.
    #[test]
    fn an_invite_connect_presents_the_certificate_it_knocked_with() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let (door, _media, _, pq_pin) = media_box_pins();
        let mut run = fake::Running::default();
        let server = fake::server(&mut run);
        let quic = Some(door.local_addr().unwrap());
        let (knocked, named) = std::sync::mpsc::channel();
        fake::host(&mut run, server, quic, move |knock, me| {
            knocked.send(knock.fingerprint).unwrap();
            vec![fake::go(me, [8; 16])]
        });
        let mut hello_out = vr_hello(None);
        hello_out.features = Default::default();
        let host = rt.spawn(async move {
            let conn = answer(&door, &hello_out).await;
            let proven = endpoint::peer_fingerprint(&conn);
            conn.closed().await;
            proven
        });
        let five = Duration::from_secs(5);
        let mut p = ConnectParams::new("", 0, mode(), five);
        p.pin = Some([0xaa; 32]);
        let p = by_invite(server, Some(PqPin::Pending(pq_pin)), p);
        let client = crate::client::NativeClient::connect(p).unwrap();
        assert_eq!(client.host_fingerprint, pq_pin, "the proven pin");
        assert_eq!(client.pq_pin, Some(PqPin::Confirmed(pq_pin)));
        drop(client);
        let proven = rt.block_on(tokio::time::timeout(five, host));
        assert_eq!(proven.unwrap().unwrap(), Some(named.recv().unwrap()));
    }

    /// A host that does not prove its pending ML-DSA-87 pin ends an invite connect: one join,
    /// no dial on P-256, nothing to `host` and `port`.
    #[test]
    fn an_invite_connect_never_falls_back() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let (door, _media, pin, _) = media_box_pins();
        let mut run = fake::Running::default();
        let server = fake::server(&mut run);
        let quic = Some(door.local_addr().unwrap());
        let knocks = Arc::new(AtomicU32::new(0));
        let count = knocks.clone();
        fake::host(&mut run, server, quic, move |_, me| {
            count.fetch_add(1, Ordering::Relaxed);
            vec![fake::go(me, [8; 16])]
        });
        let host = rt.spawn(async move {
            assert!(door.accept().await.unwrap().await.is_err());
            door.accept().await.is_some()
        });
        let decoy = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = decoy.local_addr().unwrap().port();
        let mut p = ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5));
        p.pin = Some(pin);
        let p = by_invite(server, Some(PqPin::Pending([7; 32])), p);
        let got = crate::client::NativeClient::connect(p).map(|_| ());
        assert!(matches!(got, Err(PunktfunkError::Crypto)), "{got:?}");
        assert_eq!(knocks.load(Ordering::Relaxed), 1);
        assert!(!host.is_finished(), "one dial");
        decoy.set_nonblocking(true).unwrap();
        assert!(decoy.recv_from(&mut [0; 1500]).is_err(), "a dial elsewhere");
        host.abort();
    }

    /// Sends the next dial at `host` to `to`.
    async fn redirect(host: quinn::Endpoint, to: Redirect) {
        let (conn, mut tx, _r, _) = hello(&host).await;
        crate::quic::v2::io::send(&mut tx, &to).await.unwrap();
        conn.closed().await;
    }

    /// The box host sends a joined device to a seat host with a certificate of its own, at an
    /// address or at the one the join reached. The session streams there from the port the
    /// invite server saw, after one knock, and reports the join and the box's pin.
    #[test]
    fn an_invite_connect_follows_a_redirect_on_the_joined_socket() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        for addr in ["127.0.0.1", ""] {
            let (door, _media, _, box_pin) = media_box_pins();
            let (seat, media, _, seat_pin) = media_box_pins();
            let to = Redirect {
                addr: addr.into(),
                port: seat.local_addr().unwrap().port(),
                pin: crate::fp::hex(&seat_pin),
                ..Redirect::default()
            };
            let mut run = fake::Running::default();
            let server = fake::server(&mut run);
            let quic = Some(door.local_addr().unwrap());
            let (knocked, seen) = std::sync::mpsc::channel();
            fake::host(&mut run, server, quic, move |knock, me| {
                knocked.send(knock.seen_at.v4.unwrap().port()).unwrap();
                vec![fake::go(me, [8; 16])]
            });
            rt.spawn(redirect(door, to));
            let (_, unit) = vr_unit(&pose());
            let (nack_tx, _nack_rx) = std::sync::mpsc::channel();
            let mut hello_out = vr_hello(None);
            hello_out.features = Default::default();
            let units = vec![(unit.clone(), false); 10];
            let landed = rt.spawn(host_session(seat, media, hello_out, units, nack_tx));
            let five = Duration::from_secs(5);
            let p = ConnectParams::new("", 0, mode(), five);
            let p = by_invite(server, Some(PqPin::Pending(box_pin)), p);
            let client = crate::client::NativeClient::connect(p).unwrap();
            let joined = client.joined.clone().unwrap();
            assert_eq!((joined.rejoin, &*joined.host_name), ([8; 16], "Tom's PC"));
            assert_eq!(client.host_fingerprint, box_pin);
            assert_eq!(client.pq_pin, Some(PqPin::Confirmed(box_pin)));
            for _ in 0..10 {
                assert!(client.next_frame(five).unwrap().data[..] == unit[..]);
            }
            let stats = client.shared.demux.lock().unwrap().clone().unwrap();
            assert_eq!(stats.foreign.load(Ordering::Relaxed), 0);
            drop(client);
            let from = rt.block_on(tokio::time::timeout(five, landed));
            let ports: Vec<u16> = seen.try_iter().collect();
            assert_eq!(
                ports,
                [from.unwrap().unwrap().port()],
                "one knock, one port"
            );
        }
    }

    /// A name behind an invite is not looked up: the connect ends and the seat host is not
    /// dialed. A second redirect ends an invite connect as it ends any other.
    #[test]
    fn an_invite_connect_refuses_a_name_and_a_second_redirect() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let connect = |to_seat: &str| {
            let (door, _media, _, box_pin) = media_box_pins();
            let (seat, _seat_media, _, seat_pin) = media_box_pins();
            let to = Redirect {
                addr: to_seat.into(),
                port: seat.local_addr().unwrap().port(),
                pin: crate::fp::hex(&seat_pin),
                ..Redirect::default()
            };
            let mut run = fake::Running::default();
            let server = fake::server(&mut run);
            let quic = Some(door.local_addr().unwrap());
            fake::host(&mut run, server, quic, |_, me| vec![fake::go(me, [8; 16])]);
            rt.spawn(redirect(door, to.clone()));
            let dialed = rt.spawn(redirect(seat, to));
            let p = ConnectParams::new("", 0, mode(), Duration::from_secs(5));
            let p = by_invite(server, Some(PqPin::Confirmed(box_pin)), p);
            let got = crate::client::NativeClient::connect(p).map(|_| ());
            let second = Duration::from_secs(1);
            let dialed = rt.block_on(tokio::time::timeout(second, dialed));
            (got, dialed.is_ok())
        };
        let (named, dialed) = connect("localhost");
        let why = "a redirect behind an invite names no IPv4 address";
        assert!(matches!(named, Err(PunktfunkError::InvalidArg(w)) if w == why));
        assert!(!dialed, "a name was dialed");
        let (twice, dialed) = connect("127.0.0.1");
        let why = "redirected twice on one connect";
        assert!(matches!(twice, Err(PunktfunkError::InvalidArg(w)) if w == why));
        assert!(dialed);
    }

    /// The address of a `Redirect` behind an invite wins over the one the join reached, and
    /// only an IPv4 literal is one.
    #[test]
    fn a_redirect_behind_an_invite_names_an_ipv4_address_or_none() {
        let reached: SocketAddr = "9.9.9.9:1000".parse().unwrap();
        let at = |addr: &str| {
            let to = Redirect {
                addr: addr.into(),
                port: 9779,
                ..Redirect::default()
            };
            seat_addr(reached, &to).ok().map(|a| a.to_string())
        };
        assert_eq!(at("").as_deref(), Some("9.9.9.9:9779"));
        assert_eq!(at("8.8.8.8").as_deref(), Some("8.8.8.8:9779"));
        for other in ["couch-pc", "8.8.8.8:9779", "::1", "::ffff:8.8.8.8", " "] {
            assert_eq!(at(other), None, "{other:?}");
        }
    }

    /// An invite without the host's ML-DSA-87 pin is refused before a packet leaves, with a
    /// P-256 pin beside it or not.
    #[test]
    fn an_invite_needs_the_hosts_mldsa87_pin() {
        let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let at = server.local_addr().unwrap();
        for pin in [Some([1; 32]), None] {
            let mut p = ConnectParams::new("", 0, mode(), Duration::from_secs(5));
            p.pin = pin;
            let p = by_invite(at, None, p);
            let got = crate::client::NativeClient::connect(p).map(|_| ());
            assert!(matches!(got, Err(PunktfunkError::InvalidArg(_))), "{got:?}");
        }
        server.set_nonblocking(true).unwrap();
        assert!(server.recv_from(&mut [0; 1500]).is_err());
    }

    /// A dial that offered a headset fails on a host that sets the VR bit with no answer.
    #[test]
    fn a_vr_bit_without_an_answer_fails_the_dial() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let (door, media, pin) = media_box();
        let port = door.local_addr().unwrap().port();
        let (nack_tx, _nack_rx) = std::sync::mpsc::channel();
        let host = rt.spawn(host_session(door, media, vr_hello(None), vec![], nack_tx));
        let params = ConnectParams {
            pin: Some(pin),
            vr: Some(headset()),
            ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
        };
        let got = crate::client::NativeClient::connect(params).map(|_| ());
        assert!(
            matches!(got, Err(PunktfunkError::Unsupported(_))),
            "{got:?}"
        );
        host.abort();
    }

    /// Under the mask the host gets controllers at rest, touchpads lifted and nothing else,
    /// whichever sender an input takes. Once it lifts, the next press goes out.
    #[test]
    fn a_masked_client_sends_no_press() {
        use crate::input::{gamepad, GamepadSnapshot, InputEvent, InputKind as K};
        use crate::quic::v2::{dgram, features::FeatureSet, registry::FEATURE_TOUCHPAD};
        use crate::quic::{PenSample, RichInput, TouchpadContact, TouchpadFrame, HID_REPORT_MAX};
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let (door, _media, pin) = media_box();
        let port = door.local_addr().unwrap().port();
        let mut hello_out = vr_hello(None);
        hello_out.features = FeatureSet::default().with(FEATURE_TOUCHPAD);
        hello_out.welcome.host_caps =
            crate::quic::HOST_CAP_GAMEPAD_STATE | crate::quic::HOST_CAP_PEN;
        let (seen_tx, seen) = std::sync::mpsc::channel();
        let host = rt.spawn(async move {
            let conn = answer(&door, &hello_out).await;
            while let Ok(d) = conn.read_datagram().await {
                if let Some(dgram::Dgram::InputState(p)) = dgram::decode(&d) {
                    let _ = seen_tx.send(p.to_vec());
                }
            }
        });
        let five = Duration::from_secs(5);
        let client = crate::client::NativeClient::connect(ConnectParams {
            pin: Some(pin),
            ..ConnectParams::new("127.0.0.1", port, mode(), five)
        })
        .unwrap();
        let ev = |kind: K, code: u32, x: i32| InputEvent {
            kind,
            _pad: [0; 3],
            code,
            x,
            y: 0,
            flags: 0,
        };
        let touch = |finger: u8| RichInput::Touchpad {
            pad: 0,
            finger,
            active: true,
            x: 1,
            y: 1,
        };
        let tip = |id: u8| TouchpadContact {
            id,
            tip: true,
            confident: true,
            ..Default::default()
        };
        // A Steam Controller 2's state report with A held.
        let mut raw = [0u8; HID_REPORT_MAX];
        (raw[0], raw[2]) = (0x42, 1);
        client.set_input_masked(true);
        for e in [
            ev(K::GamepadButton, gamepad::BTN_A, 1),
            ev(K::GamepadAxis, gamepad::AXIS_LS_X, 900),
            ev(K::KeyDown, 0x57, 0),
            ev(K::MouseMove, 0, 5),
            ev(K::MouseButtonDown, 2, 0),
            ev(K::TouchDown, 1, 9),
            ev(K::TextInput, 0x61, 0),
        ] {
            client.send_input(&e).unwrap();
        }
        client.send_rich_input(touch(0)).unwrap();
        client
            .send_rich_input(RichInput::Motion {
                pad: 0,
                gyro: [900; 3],
                accel: [0; 3],
            })
            .unwrap();
        client.send_pen(&[PenSample::default()]).unwrap();
        client
            .send_rich_input(RichInput::HidReport {
                pad: 1,
                len: 54,
                data: raw,
            })
            .unwrap();
        client.send_touchpad(true, 0, 0, &[tip(3)]).unwrap();
        client.set_input_masked(false);
        let press = ev(K::KeyDown, 0x42, 0);
        client.send_input(&press).unwrap();
        client.send_rich_input(touch(1)).unwrap();
        client.send_touchpad(true, 0, 0, &[tip(4)]).unwrap();

        let (mut rested, mut key, mut finger) = (false, false, false);
        let (mut report, mut surface) = (false, false);
        while !(rested && key && finger && report && surface) {
            let p = seen.recv_timeout(five).expect("every press after it lifts");
            if let Some(e) = InputEvent::decode(&p) {
                if let Some(s) = GamepadSnapshot::from_event(&e) {
                    assert_eq!((s.buttons, s.ls_x), (0, 0), "a controller at rest");
                    rested = true;
                } else {
                    assert_eq!(e, press);
                    key = true;
                }
            } else if let Some(f) = TouchpadFrame::decode(&p) {
                assert!(f.contacts().iter().all(|c| c.id == 4), "{f:?}");
                surface |= f.is_active();
            } else {
                match RichInput::decode(&p) {
                    Some(RichInput::HidReport { data, .. }) => {
                        assert_eq!((data[0], data[2]), (0x42, 0), "a raw report at rest");
                        report = true;
                    }
                    rich if rich == touch(0).masked() => {}
                    rich => {
                        assert_eq!(rich, Some(touch(1)), "{p:02x?}");
                        finger = true;
                    }
                }
            }
        }
        drop(client);
        rt.block_on(tokio::time::timeout(five, host))
            .unwrap()
            .unwrap();
    }

    /// The report flows only to a host that set the bit; every client offers it.
    #[test]
    fn a_frame_report_goes_only_to_a_host_that_reads_it() {
        use crate::quic::v2::report::{decode, Entry};
        use crate::quic::v2::{dgram, features::FeatureSet, registry::FEATURE_FRAME_REPORT};
        let plain = ConnectParams::new("couch-pc", 9777, mode(), Duration::from_secs(1));
        assert!(client_features(&plain).has(FEATURE_FRAME_REPORT));

        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        for reads in [true, false] {
            let (door, _media, pin) = media_box();
            let port = door.local_addr().unwrap().port();
            let mut hello_out = vr_hello(None);
            hello_out.features = FeatureSet::default();
            if reads {
                hello_out.features = hello_out.features.with(FEATURE_FRAME_REPORT);
            }
            let host = rt.spawn(async move {
                let conn = answer(&door, &hello_out).await;
                let report = async {
                    while let Ok(d) = conn.read_datagram().await {
                        if let Some(dgram::Dgram::FrameReport(p)) = dgram::decode(&d) {
                            return decode(p).unwrap();
                        }
                    }
                    Vec::new()
                };
                let wait = Duration::from_millis(if reads { 5_000 } else { 500 });
                tokio::time::timeout(wait, report).await.unwrap_or_default()
            });
            let client = crate::client::NativeClient::connect(ConnectParams {
                pin: Some(pin),
                ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
            })
            .unwrap();
            let now = crate::quic::wall_clock_ns();
            client.report_picture_out(6, now - 2_000_000_000);
            client.report_picture_out(7, now);
            let got = rt.block_on(host).unwrap();
            if reads {
                assert!(
                    matches!(got[..], [Entry::PictureOut(t)] if t.index == 7 && t.at_us.is_some()),
                    "{got:?}"
                );
            } else {
                assert_eq!(got, []);
            }
        }
    }

    /// What the host heard from one client: each control frame but the clock's, each report entry.
    #[derive(Default)]
    struct Heard {
        frames: Vec<(u64, Vec<u8>)>,
        entries: Vec<crate::quic::v2::report::Entry>,
        windows: u32,
    }

    /// A host whose answer holds `features`: it takes one Automatic session, declines every
    /// probe, sends the opening train, then 100 frames that lose a third of their packets, and
    /// names a rate. The answers to what it heard come at the client's close.
    async fn lossy_host(
        door: quinn::Endpoint,
        media: std::net::UdpSocket,
        features: crate::quic::v2::features::FeatureSet,
    ) -> Heard {
        use crate::quic::v2::{dgram, io, msg::decode, registry};
        use crate::quic::{ClockEcho, ClockProbe, ProbeResult, RateLine, RateReason};
        use crate::transport::Transport;
        let mut hello_out = vr_hello(None);
        hello_out.features = features;
        hello_out.welcome.bitrate_kbps = 20_000;
        hello_out.welcome.host_caps2 = crate::quic::HOST_CAP2_RAMP;
        let (conn, mut tx, mut r, _) = hello(&door).await;
        io::send(&mut tx, &hello_out).await.unwrap();
        let keys = endpoint::media_keys(&conn, &hello_out.session_id, MediaSuite::Aes128Gcm);
        let media_v2 = crate::session::MediaV2 {
            clock_origin_ns: hello_out.clock_origin_ns,
            keys: Some(keys.unwrap()),
            clock: None,
            clear_placement: false,
        };
        let cfg = hello_out.welcome.session_config(crate::config::Role::Host);
        let (near, far) = crate::transport::loopback_pair(0, 0);
        let mut host = crate::session::Session::new(cfg, media_v2, Box::new(near)).unwrap();
        let to = conn.remote_address();
        let sealed = move |lose: bool| {
            let mut n = 0;
            while let Some(wire) = far.recv().unwrap() {
                n += 1;
                if !lose || n % 3 != 0 {
                    media.send_to(&wire, to).unwrap();
                }
            }
        };
        let mut heard = Heard::default();
        // The client's media path opens once its handshake is through.
        let start = tokio::time::Instant::now() + Duration::from_millis(300);
        let mut beat = tokio::time::interval_at(start, Duration::from_millis(16));
        let mut beats = 0;
        loop {
            tokio::select! {
                _ = beat.tick(), if beats <= 100 => {
                    let now = crate::quic::wall_clock_ns();
                    if beats == 0 {
                        assert_eq!(host.submit_train(now).unwrap(), (32, 0));
                        sealed(false);
                        let line = RateLine {
                            code: RateReason::Link as u8,
                            bitrate_kbps: 94_000,
                            loss_ppm: 0,
                        };
                        io::send(&mut tx, &line).await.unwrap();
                    } else {
                        let flags = u32::from(crate::packet::FLAG_PIC | crate::packet::FLAG_SOF);
                        host.submit_frame(&[7; 20_000], now, flags).unwrap();
                        sealed(beats > 1);
                    }
                    beats += 1;
                }
                frame = r.read_frame() => {
                    let Ok((ty, body)) = frame else { break };
                    if let Ok(p) = decode::<ClockProbe>(ty, &body) {
                        let t = crate::quic::wall_clock_ns();
                        let echo = ClockEcho { t1_ns: p.t1_ns, t2_ns: t, t3_ns: t };
                        io::send(&mut tx, &echo).await.unwrap();
                        continue;
                    }
                    if ty == registry::MSG_PROBE_REQUEST {
                        let declined = ProbeResult {
                            bytes_sent: 0,
                            packets_sent: 0,
                            duration_ms: 0,
                            wire_packets_sent: 0,
                            send_dropped: 0,
                        };
                        io::send(&mut tx, &declined).await.unwrap();
                    }
                    heard.frames.push((ty, body));
                }
                d = conn.read_datagram() => {
                    let Ok(d) = d else { break };
                    match dgram::decode(&d) {
                        Some(dgram::Dgram::FrameReport(p)) => {
                            heard.entries.extend(crate::quic::v2::report::decode(p).unwrap());
                        }
                        Some(dgram::Dgram::Feedback(fb)) => {
                            heard.windows = heard.windows.max(fb.window);
                        }
                        _ => {}
                    }
                }
            }
        }
        heard
    }

    /// The controller runs exactly when not both ends set both bits. Where they do, a whole
    /// session over a bad link asks for no rate and no probe, reports the opening train in
    /// three datagrams, shows the rate the host names, and passes the user's own choice on.
    #[test]
    fn a_host_that_decides_gets_no_ask_from_the_client() {
        use crate::quic::v2::registry::{
            FEATURE_FRAME_REPORT, FEATURE_HOST_DECIDES, MSG_PROBE_REQUEST, MSG_SET_BITRATE,
        };
        use crate::quic::v2::{features::FeatureSet, msg::decode, report::Entry};
        use crate::quic::SetBitrate;
        let plain = ConnectParams::new("couch-pc", 9777, mode(), Duration::from_secs(1));
        assert!(
            client_features(&plain).host_decides(),
            "every client offers both"
        );

        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let bits = |on: &[u32]| on.iter().fold(FeatureSet::default(), |f, &b| f.with(b));
        for (features, decides) in [
            (bits(&[]), false),
            (bits(&[FEATURE_FRAME_REPORT]), false),
            (bits(&[FEATURE_HOST_DECIDES]), false),
            (bits(&[FEATURE_FRAME_REPORT, FEATURE_HOST_DECIDES]), true),
        ] {
            let (door, media, pin) = media_box();
            let port = door.local_addr().unwrap().port();
            let host = rt.spawn(lossy_host(door, media, features));
            let client = crate::client::NativeClient::connect(ConnectParams {
                pin: Some(pin),
                ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
            })
            .unwrap();
            let until = Instant::now() + Duration::from_millis(2_500);
            while Instant::now() < until {
                let _ = client.next_frame(Duration::from_millis(20));
            }
            let shown = client.current_bitrate_kbps();
            let windows = client.take_abr_windows().len();
            let chosen = client.set_bitrate(50_000);
            std::thread::sleep(Duration::from_millis(200));
            drop(client);
            let heard = rt.block_on(host).unwrap();
            let sent = |ty| {
                let of_type = heard.frames.iter().filter(move |f| f.0 == ty);
                of_type.map(|f| f.1.as_slice()).collect::<Vec<_>>()
            };
            let trains = heard.entries.iter().filter_map(|e| match e {
                Entry::Train(a) => Some(a.packets),
                _ => None,
            });
            let asks: Vec<SetBitrate> = sent(MSG_SET_BITRATE)
                .into_iter()
                .map(|body| decode(MSG_SET_BITRATE, body).unwrap())
                .collect();
            assert!(heard.windows > 0, "the loss report goes out either way");
            if decides {
                assert_eq!(sent(MSG_PROBE_REQUEST).len(), 0);
                assert_eq!((windows, shown), (0, 94_000));
                assert_eq!(trains.collect::<Vec<_>>(), [Some(32); 3]);
                chosen.unwrap();
                let choice = SetBitrate {
                    bitrate_kbps: 50_000,
                    by_user: Some(true),
                };
                assert_eq!(asks, [choice], "the user's choice and nothing else");
            } else {
                assert!(!sent(MSG_PROBE_REQUEST).is_empty() && windows > 0);
                assert!(!asks.is_empty() && asks.iter().all(|a| a.by_user.is_none()));
                assert_ne!(shown, 94_000);
                assert_eq!(trains.count(), 0);
                assert!(matches!(chosen, Err(PunktfunkError::Unsupported(_))));
            }
        }
    }

    /// The overlay shows the host's newest report and nothing of the one before it. Until a report
    /// comes it has no figure, and every client offers to take one.
    #[test]
    fn the_overlay_shows_the_hosts_newest_load() {
        use crate::quic::{v2::registry::FEATURE_HOST_LOAD, HostLoad};
        let plain = ConnectParams::new("couch-pc", 9777, mode(), Duration::from_secs(1));
        assert!(client_features(&plain).has(FEATURE_HOST_LOAD));

        let rt = tokio::runtime::Runtime::new().unwrap();
        let _in_rt = rt.enter();
        let (door, _media, pin) = media_box();
        let port = door.local_addr().unwrap().port();
        let (host, told) = tokio::sync::mpsc::unbounded_channel();
        rt.spawn(async move {
            let conn = answer_then(&door, &vr_hello(None), told).await;
            conn.closed().await;
        });
        let client = crate::client::NativeClient::connect(ConnectParams {
            pin: Some(pin),
            ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
        })
        .unwrap();
        assert_eq!(client.hud_snapshot().host_load, HostLoad::default());
        for (cpu_pct, gpu_pct) in [(Some(43), Some(97)), (Some(44), None), (None, None)] {
            let load = HostLoad { cpu_pct, gpu_pct };
            host.send(load).unwrap();
            let until = Instant::now() + Duration::from_secs(5);
            while client.hud_snapshot().host_load != load {
                assert!(Instant::now() < until, "{load:?} never showed");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// A session connected on gamescope with `follows_caps` as given, to a host that grants
    /// live caps. The sender hands the host's control stream each `SessionCaps`.
    fn live_caps_session(
        rt: &tokio::runtime::Runtime,
        follows_caps: bool,
    ) -> (
        crate::client::NativeClient,
        tokio::sync::mpsc::UnboundedSender<crate::quic::SessionCaps>,
    ) {
        use crate::quic::v2::{features::FeatureSet, registry::FEATURE_LIVE_CAPS};
        let _in_rt = rt.enter();
        let (door, _media, pin) = media_box();
        let port = door.local_addr().unwrap().port();
        let mut hello_out = vr_hello(None);
        hello_out.features = FeatureSet::default().with(FEATURE_LIVE_CAPS);
        hello_out.welcome.compositor = CompositorPref::Gamescope;
        hello_out.welcome.host_caps = crate::quic::HOST_CAP_TEXT_INPUT;
        let (caps_tx, caps_rx) = tokio::sync::mpsc::unbounded_channel();
        rt.spawn(async move {
            let conn = answer_then(&door, &hello_out, caps_rx).await;
            conn.closed().await;
        });
        let client = crate::client::NativeClient::connect(ConnectParams {
            pin: Some(pin),
            follows_caps,
            ..ConnectParams::new("127.0.0.1", port, mode(), Duration::from_secs(5))
        })
        .unwrap();
        (client, caps_tx)
    }

    /// The desktop's answer, with bits beside it that no `SessionCaps` may move.
    fn on_kwin() -> crate::quic::SessionCaps {
        use crate::quic::v2::{features::FeatureSet, registry};
        crate::quic::SessionCaps {
            compositor: CompositorPref::Kwin,
            host_caps: crate::quic::HOST_CAP_PEN
                | crate::quic::HOST_CAP_CURSOR
                | crate::quic::HOST_CAP_CLIPBOARD,
            host_caps2: crate::quic::HOST_CAP2_TOUCH | crate::quic::HOST_CAP2_SCROLL,
            features: FeatureSet::default()
                .with(registry::FEATURE_TOUCHPAD)
                .with(registry::FEATURE_TOUCHPAD_TAPS)
                .with(registry::FEATURE_HDR_ASK),
        }
    }

    /// A client that follows takes the compositor and the live bits from Game Mode to a desktop
    /// and back, wakes its waiter each time, and keeps every other bit as the Welcome said.
    #[test]
    fn a_following_client_takes_the_hosts_live_caps() {
        use crate::quic::{PenSample, HOST_CAP2_TOUCH, HOST_CAP_CURSOR, HOST_CAP_PEN};
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (client, caps) = live_caps_session(&rt, true);
        let five = Duration::from_secs(5);
        let pen = [PenSample::default()];
        assert_eq!(client.caps_seq(), 0);
        assert_eq!(client.resolved_compositor(), CompositorPref::Gamescope);
        assert!(client.send_pen(&pen).is_err() && !client.host_presents_touchpad());

        caps.send(on_kwin()).unwrap();
        assert_eq!(client.next_caps_update(five).unwrap(), 1);
        assert_eq!(client.caps_seq(), 1);
        assert_eq!(client.resolved_compositor(), CompositorPref::Kwin);
        assert_eq!(client.host_caps(), HOST_CAP_PEN | HOST_CAP_CURSOR);
        assert_eq!(client.host_caps2(), HOST_CAP2_TOUCH);
        assert!(client.host_presents_touchpad() && client.host_taps_click());
        assert!(!client.takes_hdr_asks(), "not a live feature");
        client.send_pen(&pen).unwrap();

        caps.send(crate::quic::SessionCaps {
            compositor: CompositorPref::Gamescope,
            host_caps: crate::quic::HOST_CAP_TEXT_INPUT,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(client.next_caps_update(five).unwrap(), 2);
        assert_eq!(client.resolved_compositor(), CompositorPref::Gamescope);
        assert_eq!(client.host_caps(), crate::quic::HOST_CAP_TEXT_INPUT);
        assert!(client.send_pen(&pen).is_err() && !client.host_presents_touchpad());
        let none = client.next_caps_update(Duration::ZERO);
        assert!(matches!(none, Err(PunktfunkError::NoFrame)), "{none:?}");
    }

    /// Without the promise the client offers no bit, and a `SessionCaps` moves nothing.
    #[test]
    fn a_client_that_does_not_follow_ignores_live_caps() {
        use crate::quic::v2::registry::FEATURE_LIVE_CAPS;
        let mut p = ConnectParams::new("couch-pc", 9777, mode(), Duration::from_secs(1));
        assert!(!client_features(&p).has(FEATURE_LIVE_CAPS));
        p.follows_caps = true;
        assert!(client_features(&p).has(FEATURE_LIVE_CAPS));

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (client, caps) = live_caps_session(&rt, false);
        caps.send(on_kwin()).unwrap();
        let update = client.next_caps_update(Duration::from_millis(500));
        assert!(matches!(update, Err(PunktfunkError::NoFrame)), "{update:?}");
        assert_eq!(client.caps_seq(), 0);
        assert_eq!(client.resolved_compositor(), CompositorPref::Gamescope);
        assert_eq!(client.host_caps(), crate::quic::HOST_CAP_TEXT_INPUT);
    }

    /// Studio range is asked for only on the embedder's report, SDR and HDR each on its own.
    #[test]
    fn studio_range_is_asked_on_the_report() {
        use crate::quic::v2::registry::{FEATURE_STUDIO_RANGE, FEATURE_STUDIO_RANGE_HDR};
        let mode = Mode {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let mut p = ConnectParams::new("couch-pc", 9777, mode, Duration::from_secs(1));
        assert!(!client_features(&p).has(FEATURE_STUDIO_RANGE));
        assert!(!client_features(&p).has(FEATURE_STUDIO_RANGE_HDR));
        p.studio_range = true;
        assert!(client_features(&p).has(FEATURE_STUDIO_RANGE));
        assert!(!client_features(&p).has(FEATURE_STUDIO_RANGE_HDR));
        p.studio_range_hdr = true;
        assert!(client_features(&p).has(FEATURE_STUDIO_RANGE_HDR));
    }
}
