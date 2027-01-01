//! The host's side of the talk with the invite server, and the punch: every open invite stays
//! registered there, each knock it forwards gets an answer, and the host sends to a device that
//! was let in until both routers let the other end's packets in.
//!
//! Packets leave from the socket the host serves QUIC on, so the server sees the address a
//! friend's device can reach, and each Register keeps the router's mapping of it open. The host
//! resolves the server's name and sends to it only while an invite is open, or for a moment
//! after one closed.
//!
//! A seat's host makes no invites. The box's host asks it to open the path of one invited device:
//! the way through both routers to the port the seat's host listens on ([`Invites::open_path`]).

use super::knocks::Knocker;
use super::{backoff, parse_server, Contact, InviteState, Invites, State};
use pf_invite::seal::Answer;
use pf_invite::{Addrs, InviteId, Message, Outdated};
use punktfunk_core::transport::shared::InvitePackets;
use std::net::{SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, PoisonError};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// The gap between two Registers of an invite. A router may drop an idle mapping after 30 s,
/// and the server forgets an invite after 60 s.
pub(crate) const REGISTER_EVERY: Duration = Duration::from_secs(20);
/// Packets in a row without an answer before the console says the server does not answer: 7 s.
const SILENT_AFTER: u32 = 3;
/// How long after its Unregister a closed invite can still answer a new cookie with another.
const CLOSING: Duration = Duration::from_secs(2);
/// The gap between two punch packets to one address, and how long the host sends them.
const PUNCH_EVERY: Duration = Duration::from_millis(40);
pub(super) const PUNCH_FOR: Duration = Duration::from_secs(5);
/// Devices punched to at once. The next knock of one that found no room starts its punch.
pub(super) const MAX_PUNCHES: usize = 8;
/// The gap between two Hellos for one path, and how long the path waits for the Cookie.
const HELLO_EVERY: Duration = Duration::from_millis(250);
pub(super) const PATH_WITHIN: Duration = Duration::from_secs(2);

/// The packets that open this host's router for one device.
struct Punch {
    tag: [u8; 8],
    to: Vec<SocketAddr>,
    next: Instant,
    until: Instant,
}

struct Client {
    invites: Arc<Invites>,
    /// The host's listening socket. Non-blocking: a send that finds it full is lost, and the
    /// next one is due soon.
    socket: Arc<UdpSocket>,
    every: Duration,
    /// The setting `addr`, `cookie` and `lookup` belong to.
    server: Option<String>,
    addr: Option<SocketAddr>,
    cookie: Option<[u8; 16]>,
    lookup: Option<JoinHandle<Option<SocketAddr>>>,
    punches: Vec<Punch>,
}

/// Keeps `invites` registered until the endpoint behind `packets` is gone. While the host takes
/// no part in invites it contacts no server for the ones its file still holds.
pub(crate) async fn run(
    invites: Arc<Invites>,
    socket: Arc<UdpSocket>,
    mut packets: InvitePackets,
    every: Duration,
) {
    invites.state().port = socket.local_addr().map_or(0, |a| a.port());
    let (asks, mut asked) = mpsc::channel(MAX_PUNCHES);
    *invites.asks.lock().unwrap_or_else(PoisonError::into_inner) = Some(asks);
    let mut opener = Opener {
        socket: socket.clone(),
        asks: Vec::new(),
        punches: Vec::new(),
    };
    let mut client = Client {
        invites: invites.clone(),
        socket,
        every,
        server: None,
        addr: None,
        cookie: None,
        lookup: None,
        punches: Vec::new(),
    };
    loop {
        let wake = client.step().into_iter().chain(opener.step()).min();
        tokio::select! {
            packet = packets.recv() => match packet {
                Some((from, datagram)) => {
                    opener.receive(from, &datagram);
                    client.receive(from, &datagram);
                }
                None => return,
            },
            Some(ask) = asked.recv() => opener.open(ask),
            addr = finished(&mut client.lookup) => client.resolved(addr),
            _ = invites.changed.notified() => {}
            _ = until(wake) => {}
        }
    }
}

async fn finished(lookup: &mut Option<JoinHandle<Option<SocketAddr>>>) -> Option<SocketAddr> {
    let Some(running) = lookup else {
        return std::future::pending().await;
    };
    let addr = running.await.ok().flatten();
    *lookup = None;
    addr
}

async fn until(wake: Option<Instant>) {
    match wake {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// The server's IPv4 address: the host's IPv4 socket reaches no other.
async fn resolve(server: String) -> Option<SocketAddr> {
    let (host, port) = parse_server(&server)?;
    match tokio::net::lookup_host((host, port)).await {
        Ok(mut addrs) => addrs.find(SocketAddr::is_ipv4),
        Err(e) => {
            tracing::debug!(error = %e, "invite server name did not resolve");
            None
        }
    }
}

/// Sends each punch packet that is due, and drops the punches that are over.
fn punch(socket: &UdpSocket, punches: &mut Vec<Punch>, now: Instant) {
    punches.retain(|p| now < p.until);
    for punch in punches.iter_mut().filter(|p| p.next <= now) {
        punch.next = now + PUNCH_EVERY;
        let packet = Message::Punch {
            tag: punch.tag,
            answers: false,
        };
        for to in &punch.to {
            if let Err(e) = socket.send_to(&packet.encode(), to) {
                tracing::debug!(error = %e, "punch packet not sent");
            }
        }
    }
}

/// What the box's host asks of a seat's host for one device. An ask that is dropped gets no
/// answer.
pub(super) struct Ask {
    server: SocketAddr,
    device: SocketAddr,
    tag: [u8; 8],
    /// When the next Hello is due.
    next: Instant,
    until: Instant,
    answer: oneshot::Sender<SocketAddrV4>,
}

impl Invites {
    /// Punches to `device` from this host's QUIC socket for [`PUNCH_FOR`], and returns the address
    /// `server` sees that socket at. `None`: the server didn't answer within [`PATH_WITHIN`],
    /// [`MAX_PUNCHES`] other devices are punched to, or [`run`] has ended.
    pub(crate) async fn open_path(
        &self,
        server: SocketAddrV4,
        device: SocketAddrV4,
        tag: [u8; 8],
    ) -> Option<SocketAddrV4> {
        let asks = {
            let asks = self.asks.lock().unwrap_or_else(PoisonError::into_inner);
            asks.clone()?
        };
        let (answer, answered) = oneshot::channel();
        let now = Instant::now();
        let ask = Ask {
            server: server.into(),
            device: device.into(),
            tag,
            next: now,
            until: now + PATH_WITHIN,
            answer,
        };
        asks.send(ask).await.ok()?;
        answered.await.ok()
    }
}

/// Opens paths, whether or not this host takes part in invites. It registers nothing, and its
/// punches have no part in the count of [`Client`]'s.
struct Opener {
    socket: Arc<UdpSocket>,
    /// The asks whose server has not answered yet.
    asks: Vec<Ask>,
    punches: Vec<Punch>,
}

impl Opener {
    /// Starts the punch to the device of `ask`. One that runs already starts over.
    fn open(&mut self, ask: Ask) {
        let now = Instant::now();
        let punch = Punch {
            tag: ask.tag,
            to: vec![ask.device],
            next: now,
            until: now + PUNCH_FOR,
        };
        match self.punches.iter().position(|p| p.to == punch.to) {
            Some(running) => self.punches[running] = punch,
            None if self.punches.len() < MAX_PUNCHES => self.punches.push(punch),
            None => {
                tracing::debug!("path not opened while others are");
                return;
            }
        }
        self.asks.push(ask);
    }

    /// Sends everything that is due and says when to look again.
    fn step(&mut self) -> Option<Instant> {
        let now = Instant::now();
        self.asks.retain(|a| now < a.until);
        for ask in self.asks.iter_mut().filter(|a| a.next <= now) {
            ask.next = now + HELLO_EVERY;
            if let Err(e) = self.socket.send_to(&Message::Hello.encode(), ask.server) {
                tracing::debug!(error = %e, "packet to the invite server not sent");
            }
        }
        punch(&self.socket, &mut self.punches, now);
        let hellos = self.asks.iter().map(|a| a.next.min(a.until));
        hellos.chain(self.punches.iter().map(|p| p.next)).min()
    }

    /// Answers the asks that wait for a Cookie from `from`.
    fn receive(&mut self, from: SocketAddr, datagram: &[u8]) {
        let message = Message::decode(datagram);
        let Ok(Message::Cookie {
            addr: SocketAddr::V4(addr),
            ..
        }) = message
        else {
            return;
        };
        let asks = std::mem::take(&mut self.asks).into_iter();
        let (answered, waiting) = asks.partition(|a| a.server == from);
        self.asks = waiting;
        for ask in answered {
            let _ = ask.answer.send(addr);
        }
    }
}

impl Client {
    /// Sends everything that is due and says when to look again. `None`: not before something
    /// changes.
    fn step(&mut self) -> Option<Instant> {
        let invites = self.invites.clone();
        let mut state = invites.state();
        let state = &mut *state;
        let now = Instant::now();
        let unix = crate::clock::unix_secs();

        invites.sweep(state);
        // The reason can pass while the host runs, so an invite that is still open is looked
        // at again.
        if invites.unavailable().is_some() {
            self.leave(state);
            return (!state.invites.is_empty()).then(|| now + self.every);
        }
        let server = invites.server();
        if server != self.server {
            self.leave(state);
            self.server = server;
        }
        self.unregister(state, now);
        if state.invites.is_empty() && state.closing.is_empty() {
            self.leave(state);
            return None;
        }
        self.register(state, now);
        self.reply(state, now);
        punch(&self.socket, &mut self.punches, now);

        let ends = state.invites.iter().filter(|i| i.is_open()).map(|i| {
            let left = u64::try_from(i.expires_unix - unix).unwrap_or(0);
            now + Duration::from_secs(left)
        });
        let sends = state.invites.iter().filter_map(|i| i.contact.due);
        let forgets = state.closing.iter().filter_map(|c| c.until);
        let replies = state.replies.iter().map(|r| r.at);
        let punches = self.punches.iter().map(|p| p.next);
        let wakes = ends.chain(sends).chain(forgets);
        wakes.chain(replies).chain(punches).min()
    }

    /// Ends contact with the server in use: every invite is unregistered there, and what was
    /// learned from it is dropped.
    fn leave(&mut self, state: &mut State) {
        for invite in &mut state.invites {
            self.send_unregister(invite.wire_id(), invite.token);
            invite.contact = Contact::default();
        }
        for closing in state.closing.drain(..).filter(|c| c.owed) {
            self.send_unregister(closing.wire_id, closing.token);
        }
        state.seen_at = Addrs::default();
        state.server_addr = None;
        state.replies.clear();
        self.punches.clear();
        self.server = None;
        self.addr = None;
        self.cookie = None;
        self.lookup = None;
    }

    /// Tells the server about each invite that closed. Without a cookie none was registered
    /// since this start.
    fn unregister(&self, state: &mut State, now: Instant) {
        if self.cookie.is_none() {
            state.closing.clear();
        }
        for closing in state.closing.iter_mut().filter(|c| c.owed) {
            self.send_unregister(closing.wire_id, closing.token);
            closing.owed = false;
            closing.until.get_or_insert(now + CLOSING);
        }
        state.closing.retain(|c| c.until.is_some_and(|t| now < t));
    }

    /// Takes every invite that is due one packet further: name, cookie, registration.
    fn register(&mut self, state: &mut State, now: Instant) {
        let (mut hello, mut lookup) = (false, false);
        for invite in &mut state.invites {
            let wire_id = invite.wire_id();
            let contact = &mut invite.contact;
            if contact.due.is_some_and(|due| now < due) {
                continue;
            }
            if contact.waiting {
                contact.misses += 1;
                contact.renewed = false;
            }
            if contact.misses >= SILENT_AFTER {
                contact.state = InviteState::NoAnswer;
                // The server may have moved to another address.
                lookup = true;
            }
            contact.waiting = true;
            contact.due = Some(now + backoff(contact.misses, self.every));
            match self.cookie {
                _ if self.addr.is_none() => lookup = true,
                None => hello = true,
                Some(cookie) => self.send(&Message::Register {
                    cookie,
                    invite_id: wire_id,
                    token: invite.token,
                }),
            }
        }
        if hello {
            self.send(&Message::Hello);
        }
        if let Some(server) = self.server.clone().filter(|_| lookup) {
            self.lookup
                .get_or_insert_with(|| tokio::spawn(resolve(server)));
        }
    }

    /// Sends each answer that is due. One that lets a device in starts the punch.
    fn reply(&mut self, state: &mut State, now: Instant) {
        let owed = std::mem::take(&mut state.replies).into_iter();
        let (due, later): (Vec<_>, Vec<_>) = owed.partition(|r| r.at <= now);
        state.replies = later;
        let Some(cookie) = self.cookie else { return };
        for reply in due {
            let (invite_id, knock_id) = reply.knock;
            let invite = state.invites.iter().find(|i| i.wire_id() == invite_id);
            let Some(invite) = invite else { continue };
            self.send(&Message::Answer {
                cookie,
                invite_id,
                token: invite.token,
                knock_id,
                sealed: &invite.keys().seal_answer(&knock_id, &reply.answer),
            });
            if let Answer::Go { seen_at, .. } = &reply.answer {
                if let Some(knocker) = invite.knocks.iter().find(|k| k.id == knock_id) {
                    self.start_punch(knocker, seen_at, now);
                }
            }
        }
    }

    /// Begins to punch to a device. One that runs goes on, or starts again when the device's
    /// address changed.
    fn start_punch(&mut self, knocker: &Knocker, host: &Addrs, now: Instant) {
        let to = knocker.targets(host);
        let running = self.punches.iter().position(|p| p.tag == knocker.tag);
        if to.is_empty() || running.is_some_and(|at| self.punches[at].to == to) {
            return;
        }
        if let Some(at) = running {
            self.punches.remove(at);
        }
        if self.punches.len() >= MAX_PUNCHES {
            tracing::debug!("punch not started while others run");
            return;
        }
        self.punches.push(Punch {
            tag: knocker.tag,
            to,
            next: now,
            until: now + PUNCH_FOR,
        });
    }

    /// Answers the punch of a device that was let in, at the address it came from. An answer
    /// gets none, or the two ends would answer each other for ever.
    fn punched(&self, from: SocketAddr, tag: [u8; 8], answers: bool) {
        if self.invites.unavailable().is_some() {
            return;
        }
        let mut state = self.invites.state();
        let mut knocks = state.invites.iter().flat_map(|i| &i.knocks);
        let let_in = |k: &&Knocker| k.tag == tag && k.standing.rejoin().is_some();
        let Some(id) = knocks.find(let_in).map(|k| k.id) else {
            return;
        };
        // The device has its answer.
        state.replies.retain(|r| r.knock.1 != id);
        if !answers {
            let packet = Message::Punch { tag, answers: true };
            if let Err(e) = self.socket.send_to(&packet.encode(), from) {
                tracing::debug!(error = %e, "answer to a punch not sent");
            }
        }
    }

    fn resolved(&mut self, addr: Option<SocketAddr>) {
        if addr.is_none() || addr == self.addr {
            return;
        }
        self.addr = addr;
        let mut state = self.invites.state();
        state.server_addr = addr;
        for invite in &mut state.invites {
            invite.contact.due = None;
            invite.contact.waiting = false;
        }
    }

    fn receive(&mut self, from: SocketAddr, datagram: &[u8]) {
        let message = Message::decode(datagram);
        if let Ok(Message::Punch { tag, answers }) = message {
            return self.punched(from, tag, answers);
        }
        if Some(from) != self.addr {
            return;
        }
        let invites = self.invites.clone();
        let mut state = invites.state();
        match message {
            Ok(Message::Cookie { cookie, .. }) => {
                self.cookie = Some(cookie);
                for contact in state.invites.iter_mut().map(|i| &mut i.contact) {
                    if contact.waiting && !contact.renewed {
                        contact.renewed = true;
                        contact.waiting = false;
                        contact.due = None;
                    }
                }
                // The Unregister carried a cookie the server no longer takes.
                for closing in state.closing.iter_mut().filter(|c| !c.renewed) {
                    closing.owed = true;
                    closing.renewed = true;
                }
            }
            Ok(Message::Registered { invite_id, addr }) => {
                state.seen_at.set(addr);
                if let Some(invite) = state.invites.iter_mut().find(|i| i.wire_id() == invite_id) {
                    invite.contact = Contact {
                        state: InviteState::Registered,
                        due: Some(Instant::now() + self.every),
                        ..Contact::default()
                    };
                }
            }
            Ok(Message::KnockFwd {
                invite_id,
                knock_id,
                addrs,
                sealed,
            }) if invites.unavailable().is_none() => {
                let ids = (invite_id, knock_id);
                invites.knocked(&mut state, ids, addrs, sealed, Instant::now());
            }
            answer => {
                let state_of = |outdated| match outdated {
                    Outdated::Sender => InviteState::HostOutdated,
                    Outdated::Server => InviteState::ServerOutdated,
                };
                // The invites stay due as they are: either side may be updated any time.
                if let Some(outdated) = Outdated::of(&answer).map(state_of) {
                    for contact in state.invites.iter_mut().map(|i| &mut i.contact) {
                        contact.state = outdated;
                        contact.waiting = false;
                        contact.misses = 0;
                    }
                }
            }
        }
    }

    fn send_unregister(&self, invite_id: InviteId, token: [u8; 16]) {
        if let Some(cookie) = self.cookie {
            self.send(&Message::Unregister {
                cookie,
                invite_id,
                token,
            });
        }
    }

    fn send(&self, message: &Message) {
        let Some(addr) = self.addr else { return };
        if let Err(e) = self.socket.send_to(&message.encode(), addr) {
            tracing::debug!(error = %e, "packet to the invite server not sent");
        }
    }
}
