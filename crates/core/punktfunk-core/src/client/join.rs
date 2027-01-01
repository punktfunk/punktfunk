//! The join: how a device with an invite opens a path to a host it can't dial.
//!
//! On one IPv4 socket the device sends its knock through the invite server, waits for the
//! host's answer, then both ends punch. The routers' openings belong to that socket, so the
//! QUIC endpoint is built on it, and so is the one a redirect to a seat host needs. Every
//! connect joins again; the rejoin token of an earlier one spares the operator a second approval.
//!
//! The server sees both ends' addresses and a sealed knock it can't read. Whoever holds the
//! link can answer in the host's place, so nothing here proves the host: the pinned dial does.

use super::ConnectParams;
use crate::error::{InviteError, PunktfunkError, Result};
use crate::provenance::{is_cgnat, is_public_v4};
use crate::quic::endpoint;
use crate::reject::RejectReason;
use chacha20poly1305::aead::Generate;
use pf_invite::seal::{Answer, Denial, Keys, Knock};
use pf_invite::{Addrs, Message, Outdated};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::time::{timeout_at, Instant};

/// The UDP port of an invite server whose address names none.
const SERVER_PORT: u16 = 9770;
/// How long the invite server has to answer at all.
const SERVER_WAIT: Duration = Duration::from_secs(5);
/// Between two knocks until the host's first answer.
const KNOCK_EVERY: Duration = Duration::from_secs(1);
/// Between two knocks while the operator decides: often enough to keep the router's mapping
/// toward the server open.
const WAITING_KNOCK_EVERY: Duration = Duration::from_secs(15);
/// How long the operator has to decide.
const OPERATOR_WAIT: Duration = Duration::from_secs(600);
/// How long the server may not know the invite. One that restarted learns it when the host
/// registers again, every 20 s.
const GONE_FOR: Duration = Duration::from_secs(30);
/// How many refused sends in a row make a socket a dead one.
const MAX_REFUSED: u32 = 3;
const PUNCH_EVERY: Duration = Duration::from_millis(40);
const PUNCH_FOR: Duration = Duration::from_secs(5);
/// The host's public address, its four local ones, and room for the ports its router picked.
const MAX_TARGETS: usize = 8;
/// What an invite connect may take beyond its `timeout` for the join and the one for the dial.
/// Each step of a join ends itself, so this only ends a connect whose worker hangs.
pub(super) const LONGEST: Duration = Duration::from_secs(720);

/// The invite a connect joins its host through ([`ConnectParams::invite`]).
#[derive(Clone)]
pub struct Invite {
    /// The invite server, `host[:port]`; port 9770 when none is written.
    pub server: String,
    /// The code of the invite's link ([`pf_invite::parse_link_code`]). It holds the invite's
    /// secret: never log it.
    pub code: [u8; 20],
    /// [`Joined::rejoin`] of an earlier connect to this host.
    pub rejoin: Option<[u8; 16]>,
}

impl Invite {
    /// The invite of a link that names `server` and carries `code`, 32 characters. `None` for a
    /// code no link holds, or no server.
    pub fn from_link(server: &str, code: &str, rejoin: Option<[u8; 16]>) -> Option<Invite> {
        Some(Invite {
            server: Some(server).filter(|s| !s.is_empty())?.to_string(),
            code: pf_invite::parse_link_code(code)?,
            rejoin,
        })
    }
}

/// What the host told the device when it let it in ([`super::NativeClient::joined`]).
#[derive(Clone, PartialEq, Eq)]
pub struct Joined {
    /// Lets this device join again without the operator. It replaces the one before.
    pub rejoin: [u8; 16],
    /// The host's own name, for the saved host. May be empty.
    pub host_name: String,
}

/// Without the token, which lets its holder in.
impl std::fmt::Debug for Joined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Joined")
            .field("host_name", &self.host_name)
            .finish_non_exhaustive()
    }
}

/// The path a join opened: the socket it belongs to, and the host as that socket reaches it.
pub(super) struct Path {
    pub(super) socket: std::net::UdpSocket,
    pub(super) host: SocketAddr,
    pub(super) joined: Joined,
}

impl Path {
    /// The same path once more: both sockets are one, so only one of them may be read.
    pub(super) fn try_clone(&self) -> std::io::Result<Path> {
        Ok(Path {
            socket: self.socket.try_clone()?,
            host: self.host,
            joined: self.joined.clone(),
        })
    }
}

/// Joins the host of `invite` as the device `p` describes. The host's first answer is due by
/// `deadline`; `on_waiting` runs once when that answer is that the operator decides, which has
/// [`OPERATOR_WAIT`] of its own. Setting `shutdown` ends the join with `Timeout`.
pub(super) async fn join(
    p: &ConnectParams,
    invite: &Invite,
    deadline: Instant,
    shutdown: &AtomicBool,
    on_waiting: impl Fn(),
) -> Result<Path> {
    tokio::select! {
        r = knock_and_punch(p, invite, deadline, on_waiting, any_port) => r,
        () = super::worker::cancelled(shutdown) => Err(PunktfunkError::Timeout),
    }
}

fn any_port() -> std::io::Result<UdpSocket> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_nonblocking(true)?;
    UdpSocket::from_std(socket)
}

/// This device's addresses on its own networks, as `socket` is reached at them.
fn local_addrs(socket: &UdpSocket) -> std::io::Result<Vec<SocketAddr>> {
    let port = socket.local_addr()?.port();
    let ips = crate::discovery::local_ipv4s_routed_first().into_iter();
    Ok(ips.map(|ip| (ip, port).into()).collect())
}

/// [`join`] on a socket from `bind`, and on another one when that stops working: a phone may
/// hand an app it suspended a dead socket.
async fn knock_and_punch(
    p: &ConnectParams,
    invite: &Invite,
    deadline: Instant,
    on_waiting: impl Fn(),
    bind: impl Fn() -> std::io::Result<UdpSocket>,
) -> Result<Path> {
    let Some(pq) = &p.pq else {
        return Err(PunktfunkError::InvalidArg("an invite needs an identity"));
    };
    let mut socket = bind()?;
    // The operator compares the code of this one certificate, so the dial presents it.
    let fingerprint = endpoint::fingerprint_of_pem(&pq.identity.0)
        .map_err(|_| PunktfunkError::InvalidArg("unreadable client certificate"))?;
    let keys = Keys::new(&invite.code);
    let mut knock = Knock {
        fingerprint,
        name: p.name.clone().unwrap_or_default(),
        platform: crate::quic::PLATFORM.into(),
        seen_at: Addrs::default(),
        local: local_addrs(&socket)?,
        rejoin_proof: None,
    };
    let knock_id = <[u8; 16]>::generate();

    let server_by = deadline.min(Instant::now() + SERVER_WAIT);
    let server = resolved(server_by, || server_addr(&invite.server)).await?;
    // What the join waits for now ends then, with this error.
    let mut wait = (server_by, InviteError::ServerUnreachable.into());
    let mut cookie = None;
    let mut waiting = false;
    // Since when the server has not known the invite.
    let mut gone = None;
    let mut refused_sends = 0;
    let mut next = Instant::now();
    let mut buf = [0; 1500];
    let (host_name, seen_at, local, rejoin) = loop {
        let now = Instant::now();
        if now >= wait.0 {
            return Err(wait.1);
        }
        if now >= next {
            let datagram = match cookie {
                None => Message::Hello.encode(),
                Some(cookie) => Message::Knock {
                    cookie,
                    invite_id: keys.invite_id,
                    knock_id,
                    sealed: &keys.seal_knock(&knock_id, &knock),
                }
                .encode(),
            };
            let sent = socket.send_to(&datagram, server).await;
            refused_sends = if sent.is_ok() { 0 } else { refused_sends + 1 };
            let settled = waiting && gone.is_none() && refused_sends == 0;
            next = now
                + if settled {
                    WAITING_KNOCK_EVERY
                } else {
                    KNOCK_EVERY
                };
            if refused_sends >= MAX_REFUSED {
                if let Ok(fresh) = bind() {
                    tracing::info!("the join's socket stopped working, going on with a new one");
                    knock.local = local_addrs(&fresh)?;
                    socket = fresh;
                    // The server's cookie is for the old socket's address.
                    cookie = None;
                    refused_sends = 0;
                    next = now;
                }
            }
        }
        let got = receive(&socket, &mut buf, next.min(wait.0)).await;
        let Some((datagram, _)) = got.filter(|(_, from)| *from == server) else {
            continue;
        };
        match Message::decode(datagram) {
            Ok(Message::Cookie {
                cookie: fresh,
                addr,
            }) => {
                // The server's first answer: now it is the host's turn.
                if knock.seen_at == Addrs::default() {
                    wait = (deadline, PunktfunkError::Timeout);
                }
                knock.seen_at.set(addr);
                let proof = |token| keys.rejoin_proof(&token, &fingerprint, &knock.seen_at);
                knock.rejoin_proof = invite.rejoin.map(proof);
                // The knock the server answered with a new cookie had no effect.
                if cookie.replace(fresh) != Some(fresh) {
                    next = Instant::now();
                }
            }
            Ok(Message::AnswerFwd {
                knock_id: to,
                sealed,
            }) if to == knock_id => {
                gone = None;
                match keys.open_answer(&knock_id, sealed) {
                    Some(Answer::Waiting) if !waiting => {
                        tracing::info!("the host is waiting for this device to be approved");
                        waiting = true;
                        let now = Instant::now();
                        next = now + WAITING_KNOCK_EVERY;
                        wait = (now + OPERATOR_WAIT, refused(RejectReason::ApprovalTimeout));
                        on_waiting();
                    }
                    Some(Answer::Go {
                        host_name,
                        seen_at,
                        local,
                        rejoin,
                    }) => break (host_name, seen_at, local, rejoin),
                    Some(Answer::Denied(denial)) => {
                        return Err(match denial {
                            Denial::Declined => refused(RejectReason::Denied),
                            Denial::Ended => InviteError::Ended.into(),
                            Denial::TooMany => InviteError::TooManyWaiting.into(),
                        })
                    }
                    _ => {}
                }
            }
            Ok(Message::Gone { invite_id }) if invite_id == keys.invite_id => {
                let now = Instant::now();
                let since = *gone.get_or_insert(now);
                if now >= since + GONE_FOR {
                    return Err(InviteError::Gone.into());
                }
                wait.0 = wait.0.max(since + GONE_FOR + SERVER_WAIT);
                next = next.min(now + KNOCK_EVERY);
            }
            answer => match Outdated::of(&answer) {
                Some(Outdated::Sender) => return Err(InviteError::AppOutdated.into()),
                Some(Outdated::Server) => return Err(InviteError::ServerOutdated.into()),
                None => {}
            },
        }
    };
    let targets = targets(&seen_at, &knock.seen_at, &local);
    tracing::info!(targets = targets.len(), "the host let this device in");
    let host = punch(&socket, keys.punch_tag(&knock_id), targets).await?;
    tracing::info!(%host, "the path to the host is open");
    Ok(Path {
        socket: socket.into_std()?,
        host,
        joined: Joined {
            rejoin,
            host_name: crate::quic::client_label(&host_name),
        },
    })
}

/// A verdict of the host's operator, as a connect over QUIC reports it.
fn refused(reason: RejectReason) -> PunktfunkError {
    PunktfunkError::Rejected(reason, Default::default())
}

/// The first IPv4 address `look_up` finds until `by`. A device whose network just came up can't
/// resolve a name for a moment, so a lookup that failed is asked again.
async fn resolved<F>(by: Instant, look_up: impl Fn() -> F) -> Result<SocketAddr>
where
    F: std::future::Future<Output = Result<SocketAddr>>,
{
    let found = async {
        loop {
            match look_up().await {
                Ok(addr) if addr.is_ipv4() => return addr,
                _ => tokio::time::sleep(KNOCK_EVERY).await,
            }
        }
    };
    let found = timeout_at(by, found).await;
    found.map_err(|_| InviteError::ServerUnreachable.into())
}

/// The address of the invite server `host[:port]`.
async fn server_addr(server: &str) -> Result<SocketAddr> {
    let (host, port) = match server.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => (host, port.parse().ok()),
        _ => (server, Some(SERVER_PORT)),
    };
    let port = port.ok_or(PunktfunkError::InvalidArg("invite server port"))?;
    super::dial_addr(host, port).await
}

/// Where to punch, given the public addresses the server saw both ends at: the host's, and its
/// `local` ones when both ends sit behind one router. The answer that names them is only as
/// trusted as the link, so anything but a unicast address of its kind is left out.
fn targets(host: &Addrs, device: &Addrs, local: &[SocketAddr]) -> Vec<SocketAddr> {
    let ip = |addrs: &Addrs| addrs.v4.map(|a| *a.ip());
    let one_router = ip(host).is_some() && ip(host) == ip(device);
    let is_local = |a: &&SocketAddr| match a {
        SocketAddr::V4(a) => {
            let ip = *a.ip();
            ip.is_private() || ip.is_link_local() || ip.is_loopback() || is_cgnat(ip)
        }
        SocketAddr::V6(_) => false,
    };
    let public = host.v4.filter(|a| is_public_v4(*a.ip()));
    let local = local.iter().filter(|_| one_router).filter(is_local);
    public
        .map(SocketAddr::V4)
        .into_iter()
        .chain(local.copied())
        .filter(|a| a.port() != 0)
        .collect()
}

/// Punches until the host answers a punch of ours, and returns where that answer came from. An
/// answer proves both directions. The host's own punch may come from a port its router picked
/// for this device, so its source is answered and punched too.
async fn punch(
    socket: &UdpSocket,
    tag: [u8; 8],
    mut targets: Vec<SocketAddr>,
) -> Result<SocketAddr> {
    let packet = |answers| Message::Punch { tag, answers }.encode();
    let end = Instant::now() + PUNCH_FOR;
    let mut next = Instant::now();
    let mut buf = [0; 1500];
    while Instant::now() < end {
        if Instant::now() >= next {
            for to in &targets {
                let _ = socket.send_to(&packet(false), to).await;
            }
            next = Instant::now() + PUNCH_EVERY;
        }
        let Some((datagram, from)) = receive(socket, &mut buf, next.min(end)).await else {
            continue;
        };
        match Message::decode(datagram) {
            Ok(Message::Punch { tag: t, answers }) if t == tag => {
                if answers {
                    return Ok(from);
                }
                let _ = socket.send_to(&packet(true), from).await;
                if !targets.contains(&from) && targets.len() < MAX_TARGETS {
                    targets.push(from);
                }
            }
            _ => {}
        }
    }
    Err(InviteError::NoPath.into())
}

/// The next datagram before `until`. A refused read waits a moment, so a socket that refuses
/// every read doesn't spin.
async fn receive<'a>(
    socket: &UdpSocket,
    buf: &'a mut [u8],
    until: Instant,
) -> Option<(&'a [u8], SocketAddr)> {
    match timeout_at(until, socket.recv_from(buf)).await {
        Ok(Ok((n, from))) => Some((&buf[..n], from)),
        Ok(Err(_)) => {
            tokio::time::sleep(PUNCH_EVERY).await;
            None
        }
        Err(_) => None,
    }
}

/// An invite server and a host behind it, on loopback, for the tests of a join and a connect.
#[cfg(test)]
pub(super) mod fake {
    use super::*;
    use pf_invite::relay::{Config, Relay};
    use std::net::UdpSocket;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::thread::JoinHandle;

    /// Opens the invite of [`code`].
    const REGISTRATION: [u8; 16] = [9; 16];

    pub(crate) fn code() -> [u8; 20] {
        Keys::code(&REGISTRATION, &[7; 10])
    }

    /// Threads that end with the test.
    #[derive(Default)]
    pub(crate) struct Running {
        stop: Arc<AtomicBool>,
        threads: Vec<JoinHandle<()>>,
    }

    impl Running {
        /// Calls `turn` until the test ends, with what `socket` read in the last 5 ms.
        fn serve(
            &mut self,
            socket: UdpSocket,
            mut turn: impl FnMut(&UdpSocket, Option<(&[u8], SocketAddr)>) + Send + 'static,
        ) {
            let stop = self.stop.clone();
            let wait = Duration::from_millis(5);
            socket.set_read_timeout(Some(wait)).unwrap();
            self.threads.push(std::thread::spawn(move || {
                let mut buf = [0; 65536];
                while !stop.load(Ordering::Relaxed) {
                    let got = socket.recv_from(&mut buf).ok();
                    turn(&socket, got.map(|(n, from)| (&buf[..n], from)));
                }
            }));
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            for t in self.threads.drain(..) {
                let _ = t.join();
            }
        }
    }

    fn bind() -> (UdpSocket, SocketAddr) {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        (socket, addr)
    }

    /// An invite server with the real rules, no host registered.
    pub(crate) fn server(run: &mut Running) -> SocketAddr {
        server_restarting(run, Arc::default())
    }

    /// [`server`], which restarts when `restart` is set: it forgets everything, and takes no
    /// registration before it has told a device that the invite is gone.
    pub(crate) fn server_restarting(run: &mut Running, restart: Arc<AtomicBool>) -> SocketAddr {
        let (socket, addr) = bind();
        let mut secret = [3; 32];
        let mut relay = Relay::new(Config::default(), secret);
        let mut owes_gone = false;
        let start = std::time::Instant::now();
        run.serve(socket, move |socket, got| {
            if restart.swap(false, Ordering::Relaxed) {
                secret[0] += 1;
                relay = Relay::new(Config::default(), secret);
                owes_gone = true;
            }
            let Some((datagram, from)) = got else { return };
            let registers = matches!(Message::decode(datagram), Ok(Message::Register { .. }));
            if owes_gone && registers {
                return;
            }
            let mut out = Vec::new();
            relay.handle(start.elapsed(), from, datagram, &mut out);
            for (to, bytes) in out {
                owes_gone &= !matches!(Message::decode(&bytes), Ok(Message::Gone { .. }));
                socket.send_to(&bytes, to).unwrap();
            }
        });
        addr
    }

    /// A server that answers every datagram with `reply`.
    pub(crate) fn server_saying(run: &mut Running, reply: Option<Vec<u8>>) -> SocketAddr {
        let (socket, addr) = bind();
        run.serve(socket, move |socket, got| {
            if let (Some((_, from)), Some(reply)) = (got, &reply) {
                socket.send_to(reply, from).unwrap();
            }
        });
        addr
    }

    /// The host's yes, with an address only its own router's devices reach.
    pub(crate) fn go(host: SocketAddr, rejoin: [u8; 16]) -> Answer {
        let mut seen_at = Addrs::default();
        seen_at.set(host);
        Answer::Go {
            host_name: "Tom\u{7}'s PC".into(),
            seen_at,
            local: vec![host],
            rejoin,
        }
    }

    /// A host registered at `server`, again every 500 ms. `answers` gets each knock forwarded to it and its own
    /// address, and returns what the host says, 200 ms apart. After a yes it punches until the
    /// test ends. What is no invite packet passes to and from `quic`, a QUIC host elsewhere, so
    /// a device meets both on one socket. Returns the host's address once it is registered.
    pub(crate) fn host(
        run: &mut Running,
        server: SocketAddr,
        quic: Option<SocketAddr>,
        mut answers: impl FnMut(&Knock, SocketAddr) -> Vec<Answer> + Send + 'static,
    ) -> SocketAddr {
        let (socket, addr) = bind();
        let keys = Keys::new(&code());
        let (invite_id, token) = (keys.invite_id, REGISTRATION);
        let mut cookie = [0; 16];
        let (registered, is_registered) = std::sync::mpsc::channel();
        socket.send_to(&Message::Hello.encode(), server).unwrap();
        let mut device = None;
        let mut punching: Option<([u8; 8], Vec<SocketAddr>)> = None;
        let mut joining = None;
        let mut register_at = std::time::Instant::now();
        run.serve(socket, move |socket, got| {
            if register_at.elapsed() >= Duration::from_millis(500) {
                register_at = std::time::Instant::now();
                let register = Message::Register {
                    cookie,
                    invite_id,
                    token,
                };
                socket.send_to(&register.encode(), server).unwrap();
            }
            if let Some((tag, targets)) = &punching {
                for to in targets {
                    let answers = false;
                    let punch = Message::Punch { tag: *tag, answers };
                    socket.send_to(&punch.encode(), to).unwrap();
                }
            }
            let Some((datagram, from)) = got else { return };
            if !pf_invite::is_invite(datagram) {
                let to = if Some(from) == quic { device } else { quic };
                if from != quic.unwrap_or(from) {
                    device = Some(from);
                }
                if let Some(to) = to {
                    socket.send_to(datagram, to).unwrap();
                }
                return;
            }
            match Message::decode(datagram).unwrap() {
                Message::Cookie { cookie: fresh, .. } => {
                    cookie = fresh;
                    let register = Message::Register {
                        cookie,
                        invite_id,
                        token,
                    };
                    socket.send_to(&register.encode(), server).unwrap();
                }
                Message::Registered { .. } => {
                    let _ = registered.send(());
                }
                Message::KnockFwd {
                    knock_id,
                    addrs,
                    sealed,
                    ..
                } => {
                    let knock = keys.open_knock(&knock_id, sealed).unwrap();
                    assert_eq!(knock.seen_at, addrs, "not a replay from elsewhere");
                    let first = *joining.get_or_insert(knock_id);
                    assert_eq!(first, knock_id, "one join, one knock id");
                    for (i, answer) in answers(&knock, addr).into_iter().enumerate() {
                        if i > 0 {
                            std::thread::sleep(Duration::from_millis(200));
                        }
                        let answer_with = Message::Answer {
                            cookie,
                            invite_id,
                            token,
                            knock_id,
                            sealed: &keys.seal_answer(&knock_id, &answer),
                        };
                        socket.send_to(&answer_with.encode(), server).unwrap();
                        if matches!(answer, Answer::Go { .. }) {
                            punching = Some((keys.punch_tag(&knock_id), addrs.iter().collect()));
                        }
                    }
                }
                Message::Punch { tag, answers } => {
                    let ours = punching.as_ref().is_some_and(|(t, _)| *t == tag);
                    if ours && !answers {
                        let answers = true;
                        let punch = Message::Punch { tag, answers };
                        socket.send_to(&punch.encode(), from).unwrap();
                    }
                }
                other => panic!("no host gets {other:?}"),
            }
        });
        is_registered.recv_timeout(Duration::from_secs(5)).unwrap();
        addr
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use crate::client::{PqPin, PqTrust};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const TOKEN: [u8; 16] = [5; 16];

    fn params(server: SocketAddr, rejoin: Option<[u8; 16]>) -> ConnectParams {
        let mode = crate::config::Mode::exact(1280, 720, 60_000);
        ConnectParams {
            invite: Some(Invite {
                server: server.to_string(),
                code: code(),
                rejoin,
            }),
            pq: Some(PqTrust {
                identity: endpoint::generate_identity_mldsa87().unwrap(),
                host_pin: Some(PqPin::Pending([7; 32])),
            }),
            name: Some("Tom's Deck".into()),
            ..ConnectParams::new("", 0, mode, Duration::from_secs(10))
        }
    }

    async fn join_as(p: &ConnectParams, on_waiting: impl Fn()) -> Result<Path> {
        let deadline = Instant::now() + p.timeout;
        let never = AtomicBool::new(false);
        join(p, p.invite.as_ref().unwrap(), deadline, &never, on_waiting).await
    }

    async fn error(server: SocketAddr) -> PunktfunkError {
        let joined = join_as(&params(server, None), || {}).await;
        joined.map(|path| path.host).unwrap_err()
    }

    /// `join` on a clock that runs 20 times as fast, so an answer has 50 ms per second.
    async fn hurried<T>(join: impl std::future::Future<Output = T>) -> T {
        let faster = async {
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                skip(Duration::from_secs(1)).await;
            }
        };
        tokio::select! {
            r = join => r,
            () = faster => unreachable!(),
        }
    }

    async fn skip(time: Duration) {
        tokio::time::pause();
        tokio::time::advance(time).await;
        tokio::time::resume();
    }

    /// The error of a join the host answers with `answer`.
    async fn answered(answer: Answer) -> PunktfunkError {
        let mut run = Running::default();
        let at = server(&mut run);
        host(&mut run, at, None, move |_, _| vec![answer.clone()]);
        error(at).await
    }

    /// The host sees who knocks and from where. It is waiting at every knock, and the caller
    /// hears that once; the knock after the approval opens the path.
    #[tokio::test]
    async fn a_join_waits_for_the_operator_then_punches() {
        let mut run = Running::default();
        let at = server(&mut run);
        let p = params(at, None);
        let approved = Arc::new(AtomicBool::new(false));
        let (yes, seen) = (approved.clone(), Arc::new(std::sync::Mutex::default()));
        let sink = seen.clone();
        let host = host(&mut run, at, None, move |knock, me| {
            *sink.lock().unwrap() = Some(knock.clone());
            match yes.load(Ordering::Relaxed) {
                true => vec![go(me, TOKEN)],
                false => vec![Answer::Waiting, Answer::Waiting],
            }
        });
        let (waits, asked) = (AtomicUsize::new(0), tokio::sync::Notify::new());
        let on_waiting = || {
            waits.fetch_add(1, Ordering::Relaxed);
            asked.notify_one();
        };
        let approve = async {
            asked.notified().await;
            // Let the second "waiting" arrive.
            tokio::time::sleep(Duration::from_millis(400)).await;
            approved.store(true, Ordering::Relaxed);
            skip(WAITING_KNOCK_EVERY).await;
        };
        let (path, ()) = tokio::join!(join_as(&p, on_waiting), approve);
        let path = path.unwrap();
        assert_eq!(path.host, host);
        assert_eq!(waits.load(Ordering::Relaxed), 1);
        assert_eq!(path.joined.rejoin, TOKEN);
        assert_eq!(path.joined.host_name, "Tom's PC", "no control characters");

        let knock: Knock = seen.lock().unwrap().take().unwrap();
        let ours = endpoint::fingerprint_of_pem(&p.pq.as_ref().unwrap().identity.0);
        assert_eq!(knock.fingerprint, ours.unwrap());
        assert_eq!(knock.name, "Tom's Deck");
        assert_eq!(knock.platform, crate::quic::PLATFORM);
        assert_eq!(knock.rejoin_proof, None);
        let port = path.socket.local_addr().unwrap().port();
        assert_eq!(knock.seen_at.v4.map(|a| a.port()), Some(port));
        assert!(knock.local.iter().all(|a| a.port() == port));
    }

    /// The yes to the first knock is lost, so the second one gets it. The knock proves the token
    /// of the last join without carrying it, and the host's new one comes back.
    #[tokio::test]
    async fn a_lost_yes_costs_one_knock() {
        let mut run = Running::default();
        let at = server(&mut run);
        let mut knocks = 0;
        let host = host(&mut run, at, None, move |knock, me| {
            let keys = Keys::new(&code());
            let proof = keys.rejoin_proof(&[4; 16], &knock.fingerprint, &knock.seen_at);
            assert_eq!(knock.rejoin_proof, Some(proof));
            knocks += 1;
            match knocks {
                1 => vec![],
                _ => vec![go(me, TOKEN)],
            }
        });
        let waited = AtomicBool::new(false);
        let on_waiting = || waited.store(true, Ordering::Relaxed);
        let path = join_as(&params(at, Some([4; 16])), on_waiting).await;
        let path = path.unwrap();
        assert_eq!((path.host, path.joined.rejoin), (host, TOKEN));
        assert!(!waited.into_inner());
    }

    #[tokio::test]
    async fn each_refusal_is_its_own_error() {
        use InviteError::*;
        use PunktfunkError::{Invite, Rejected};
        let declined = answered(Answer::Denied(Denial::Declined)).await;
        assert!(
            matches!(declined, Rejected(RejectReason::Denied, _)),
            "{declined:?}"
        );
        let ended = answered(Answer::Denied(Denial::Ended)).await;
        assert!(matches!(ended, Invite(Ended)), "{ended:?}");
        let many = answered(Answer::Denied(Denial::TooMany)).await;
        assert!(matches!(many, Invite(TooManyWaiting)), "{many:?}");

        let mut run = Running::default();
        let at = server(&mut run);
        let started = Instant::now();
        let gone = hurried(error(at)).await;
        assert!(matches!(gone, Invite(Gone)), "{gone:?}");
        assert!(started.elapsed() >= GONE_FOR);

        let versions = |header: u8, lowest, highest| {
            let mut d = Message::Unsupported { lowest, highest }.encode();
            d[5] = header;
            d
        };
        for (reply, expected) in [
            (versions(3, 3, 3), AppOutdated),
            (versions(1, 1, 1), ServerOutdated),
        ] {
            let at = server_saying(&mut run, Some(reply));
            let e = error(at).await;
            assert!(matches!(e, Invite(got) if got == expected), "{e:?}");
        }
    }

    /// The server restarts twice, 40 s apart, while the operator decides. Each time it says
    /// the invite is gone until the host registers again, and the wait goes on.
    #[tokio::test]
    async fn a_restarted_server_does_not_end_the_wait() {
        let mut run = Running::default();
        let restart = Arc::new(AtomicBool::new(false));
        let at = server_restarting(&mut run, restart.clone());
        let knocks = Arc::new(AtomicUsize::new(0));
        let count = knocks.clone();
        let host = host(&mut run, at, None, move |_, me| {
            match count.fetch_add(1, Ordering::Relaxed) {
                0 | 1 => vec![Answer::Waiting],
                _ => vec![go(me, TOKEN)],
            }
        });
        let restarts = async {
            for knocked in 1..=2 {
                while knocks.load(Ordering::Relaxed) < knocked {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                // Let the host's answer arrive.
                tokio::time::sleep(Duration::from_millis(200)).await;
                restart.store(true, Ordering::Relaxed);
                skip(Duration::from_secs(40)).await;
            }
        };
        let p = params(at, None);
        let (path, ()) = tokio::join!(join_as(&p, || {}), restarts);
        assert_eq!(path.unwrap().host, host);
    }

    /// The socket dies while the operator decides. The knock goes on from another one, whose
    /// port it names. A connected socket stands for a dead one: macOS refuses a send elsewhere.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_dead_socket_is_replaced() {
        let mut run = Running::default();
        let at = server(&mut run);
        let mut answered = false;
        let host = host(&mut run, at, None, move |knock, me| {
            let port = knock.seen_at.v4.unwrap().port();
            assert!(knock.local.iter().all(|a| a.port() == port));
            match std::mem::replace(&mut answered, true) {
                false => vec![Answer::Waiting],
                true => vec![go(me, TOKEN)],
            }
        });
        let bound = std::sync::Mutex::new(Vec::new());
        let bind = || {
            let socket = std::net::UdpSocket::bind("0.0.0.0:0")?;
            bound.lock().unwrap().push(socket.try_clone()?);
            socket.set_nonblocking(true)?;
            UdpSocket::from_std(socket)
        };
        let asked = tokio::sync::Notify::new();
        let dies = async {
            asked.notified().await;
            bound.lock().unwrap()[0].connect("127.0.0.1:9").unwrap();
            skip(WAITING_KNOCK_EVERY).await;
        };
        let p = params(at, None);
        let (invite, deadline) = (p.invite.as_ref().unwrap(), Instant::now() + p.timeout);
        let join = knock_and_punch(&p, invite, deadline, || asked.notify_one(), bind);
        let (path, ()) = tokio::join!(join, dies);
        let path = path.unwrap();
        assert_eq!(path.host, host);
        let ports = bound.into_inner().unwrap();
        let ports: Vec<_> = ports
            .iter()
            .map(|s| s.local_addr().unwrap().port())
            .collect();
        assert_eq!(ports.len(), 2);
        assert_eq!(path.socket.local_addr().unwrap().port(), ports[1]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_server_or_an_unknown_name_is_unreachable() {
        let mut run = Running::default();
        let at = server_saying(&mut run, None);
        let mut p = params(at, None);
        for server in [at.to_string(), "127.0.0.1:port".into(), "[::1]:9770".into()] {
            p.invite.as_mut().unwrap().server = server;
            let e = join_as(&p, || {}).await.map(|path| path.host).unwrap_err();
            let unreachable = InviteError::ServerUnreachable;
            assert!(
                matches!(e, PunktfunkError::Invite(got) if got == unreachable),
                "{e:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_name_that_resolves_a_moment_later_is_found() {
        let server = SocketAddr::from(([192, 0, 2, 1], SERVER_PORT));
        let asked = std::cell::Cell::new(0);
        let late = || async {
            asked.set(asked.get() + 1);
            match asked.get() {
                1 => Err(std::io::Error::other("no network").into()),
                _ => Ok(server),
            }
        };
        let by = Instant::now() + SERVER_WAIT;
        assert_eq!(resolved(by, late).await.unwrap(), server);
    }

    /// The operator never decides: the paused clock runs through the 10 minutes.
    #[tokio::test]
    async fn an_operator_who_never_decides_times_out() {
        let mut run = Running::default();
        let at = server(&mut run);
        host(&mut run, at, None, |_, _| vec![Answer::Waiting]);
        let started = Instant::now();
        let e = join_as(&params(at, None), tokio::time::pause).await;
        let e = e.map(|path| path.host).unwrap_err();
        assert!(
            matches!(
                e,
                PunktfunkError::Rejected(RejectReason::ApprovalTimeout, _)
            ),
            "{e:?}"
        );
        assert!(started.elapsed() >= OPERATOR_WAIT);
    }

    #[tokio::test]
    async fn a_shutdown_ends_the_wait() {
        let mut run = Running::default();
        let at = server(&mut run);
        host(&mut run, at, None, |_, _| vec![Answer::Waiting]);
        let p = params(at, None);
        let (shutdown, started) = (AtomicBool::new(false), Instant::now());
        let on_waiting = || shutdown.store(true, Ordering::SeqCst);
        let invite = p.invite.as_ref().unwrap();
        let e = join(&p, invite, started + p.timeout, &shutdown, on_waiting).await;
        assert!(matches!(e, Err(PunktfunkError::Timeout)));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    /// Nobody answers the punches, and another knock's tag is no answer.
    #[tokio::test(start_paused = true)]
    async fn an_unanswered_punch_is_no_path() {
        let mut run = Running::default();
        let tag = [2; 8];
        let answers = true;
        let other = Message::Punch { tag, answers }.encode();
        let host = server_saying(&mut run, Some(other));
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let e = punch(&socket, [1; 8], vec![host]).await.unwrap_err();
        let no_path = InviteError::NoPath;
        assert!(
            matches!(e, PunktfunkError::Invite(got) if got == no_path),
            "{e:?}"
        );
    }

    /// The host's router gave this device another port than the server saw: the host's punch
    /// shows it, and a punch to it is answered.
    #[tokio::test]
    async fn a_punch_from_another_port_is_punched_back() {
        let tag = [1; 8];
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let host = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let device = socket.local_addr().unwrap();
        let host_side = async {
            let punch = |answers| Message::Punch { tag, answers }.encode();
            host.send_to(&punch(false), device).await.unwrap();
            let mut buf = [0; 64];
            loop {
                let (n, from) = host.recv_from(&mut buf).await.unwrap();
                if buf[..n] == punch(false) {
                    return host.send_to(&punch(true), from).await.unwrap();
                }
            }
        };
        let (found, _) = tokio::join!(punch(&socket, tag, Vec::new()), host_side);
        assert_eq!(found.unwrap(), host.local_addr().unwrap());
    }

    #[test]
    fn only_public_or_shared_router_addresses_are_punched() {
        let addrs = |a: &str| {
            let mut addrs = Addrs::default();
            addrs.set(a.parse().unwrap());
            addrs
        };
        let at = |list: &[&str]| -> Vec<SocketAddr> {
            list.iter().map(|a| a.parse().unwrap()).collect()
        };
        let (host, device) = (addrs("9.9.9.9:1000"), addrs("8.8.8.8:2000"));
        let offered = [
            "192.168.1.5:9777",
            "1.1.1.1:53",
            "224.0.0.1:9777",
            "255.255.255.255:9777",
            "10.0.0.2:0",
            "[fe80::1]:9777",
            "100.64.0.1:9777",
        ];
        let local = at(&offered);
        assert_eq!(targets(&host, &device, &local), at(&["9.9.9.9:1000"]));
        let neighbour = addrs("9.9.9.9:3000");
        assert_eq!(
            targets(&host, &neighbour, &local),
            at(&["9.9.9.9:1000", "192.168.1.5:9777", "100.64.0.1:9777"])
        );
        for not_public in ["192.168.1.5:1", "100.64.0.1:1", "239.1.1.1:1", "0.0.0.0:1"] {
            assert_eq!(targets(&addrs(not_public), &device, &local), []);
        }
        assert_eq!(targets(&Addrs::default(), &Addrs::default(), &local), []);
    }
}
