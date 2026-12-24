//! The host's side of the talk with the invite server: every open invite stays registered there.
//!
//! Packets leave from the socket the host serves QUIC on, so the server sees the address a
//! friend's device can reach, and each Register keeps the router's mapping of it open. The host
//! resolves the server's name and sends to it only while an invite is open, or for a moment
//! after one closed.

use super::{backoff, parse_server, Contact, InviteState, Invites, State};
use pf_invite::{Addrs, Message};
use punktfunk_core::transport::shared::InvitePackets;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// The gap between two Registers of an invite. A router may drop an idle mapping after 30 s,
/// and the server forgets an invite after 60 s.
pub(crate) const REGISTER_EVERY: Duration = Duration::from_secs(20);
/// Packets in a row without an answer before the console says the server does not answer: 7 s.
const SILENT_AFTER: u32 = 3;
/// How long after its Unregister a closed invite can still answer a new cookie with another.
const CLOSING: Duration = Duration::from_secs(2);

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
}

/// Keeps `invites` registered until the endpoint behind `packets` is gone. A host that refuses
/// to make invites contacts no server for the ones its file still holds.
pub(crate) async fn run(
    invites: Arc<Invites>,
    socket: Arc<UdpSocket>,
    mut packets: InvitePackets,
    every: Duration,
) {
    if invites.refused.is_some() {
        return;
    }
    let mut client = Client {
        invites: invites.clone(),
        socket,
        every,
        server: None,
        addr: None,
        cookie: None,
        lookup: None,
    };
    loop {
        let wake = client.step();
        tokio::select! {
            packet = packets.recv() => match packet {
                Some((from, datagram)) => client.receive(from, &datagram),
                None => return,
            },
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

impl Client {
    /// Sends everything that is due and says when to look again. `None`: not before something
    /// changes.
    fn step(&mut self) -> Option<Instant> {
        let invites = self.invites.clone();
        let mut state = invites.state();
        let state = &mut *state;
        let now = Instant::now();
        let unix = crate::clock::unix_secs();

        if state.end(|i| i.expires_unix <= unix) {
            if let Err(e) = invites.save(state) {
                tracing::warn!(error = %e, "ended invites not removed from the file");
            }
        }
        let server = invites.server().filter(|s| parse_server(s).is_some());
        if server != self.server {
            self.leave(state);
            self.server = server;
        }
        self.unregister(state, now);
        if state.invites.is_empty() && state.closing.is_empty() {
            self.leave(state);
            return None;
        }
        if self.server.is_some() {
            self.register(state, now);
        }

        let ends = state.invites.iter().map(|i| {
            let left = u64::try_from(i.expires_unix - unix).unwrap_or(0);
            now + Duration::from_secs(left)
        });
        let sends = state.invites.iter().filter_map(|i| i.contact.due);
        let forgets = state.closing.iter().filter_map(|c| c.until);
        ends.chain(sends).chain(forgets).min()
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

    fn resolved(&mut self, addr: Option<SocketAddr>) {
        if addr.is_none() || addr == self.addr {
            return;
        }
        self.addr = addr;
        let mut state = self.invites.state();
        for invite in &mut state.invites {
            invite.contact.due = None;
            invite.contact.waiting = false;
        }
    }

    fn receive(&mut self, from: SocketAddr, datagram: &[u8]) {
        if Some(from) != self.addr {
            return;
        }
        let mut state = self.invites.state();
        match Message::decode(datagram) {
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
            // A friend's device asks to be let in; `sealed` opens with the invite's keys.
            Ok(Message::KnockFwd { .. }) => tracing::debug!("knock on an invite not answered"),
            _ => {}
        }
    }

    fn send_unregister(&self, invite_id: [u8; 16], token: [u8; 16]) {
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
