//! The invite server's rules, as a state machine without I/O.
//!
//! The binary around it owns the sockets and the clock. It passes each datagram to
//! [`Relay::handle`], sends what comes back, and calls [`Relay::tick`] about once a second.
//! `now` is the time since any fixed moment, such as the process's start, and never goes back.
//!
//! A sender first proves that it receives at its address: only a message with the server's
//! cookie for that address, from this period or the one before, has an effect. The cookie is
//! computed from the address, so a forged sender leaves no state behind. An older cookie of the
//! last ten periods only gets its sender a new one, outside the limit that all unproven senders
//! share. So a flood of forged senders never keeps a registered host from renewing its cookie.
//! No answer is larger than the datagram that caused it.
//!
//! A host opens, moves, answers and ends an invite with the token whose hash is the invite's id
//! ([`invite_id`]). So the server keeps no token, and an id without a registration is as closed
//! to the holders of its link as one with a registration, right after a restart too.
//!
//! Everything lives in memory. Nothing here logs, because an address or an invite id must never
//! reach a log.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use crate::{
    hmac, invite_id, put_addr, Addrs, DecodeError, InviteId, Message, UNSUPPORTED, VERSION,
};

/// How long a registration lives after its last Register, and a knock after its last Knock.
const LAPSE: Duration = Duration::from_secs(60);
/// How long the server hands out one cookie for an address.
const COOKIE_PERIOD: Duration = Duration::from_secs(60);
/// The oldest cookie that has an effect, in periods.
const VALID_AGE: u64 = 1;
/// The oldest cookie that is renewed at its sender's own expense, in periods.
const RENEWABLE_AGE: u64 = 10;
/// The live knocks of one invite: twice what a host lists as waiting, so that the devices past
/// those hear from the host that too many wait.
const MAX_KNOCKS: usize = 16;

/// A token bucket: `burst` datagrams at once, then one per `every`.
#[derive(Clone, Copy, Debug)]
pub struct Limit {
    pub burst: u32,
    pub every: Duration,
}

impl Limit {
    /// Takes one token if there is one. `full_at` is the whole state of a bucket: the moment it
    /// is full again. A bucket whose moment has passed is the same as a new one.
    fn take(&self, full_at: &mut Duration, now: Duration) -> bool {
        let next = (*full_at).max(now).saturating_add(self.every);
        let allowed = next <= now.saturating_add(self.every.saturating_mul(self.burst));
        if allowed {
            *full_at = next;
        }
        allowed
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Open invites at once. One more is not registered.
    pub max_registrations: usize,
    /// Open invites at once of one IPv4 address or one IPv6 /48, the most one line is given.
    pub max_per_network: usize,
    /// What one IPv4 address or one IPv6 /64 may send with a cookie that is valid or renewable.
    pub per_source: Limit,
    /// Answers to senders whose cookie is missing, wrong or too old to renew, all together.
    pub unproven: Limit,
}

impl Default for Config {
    /// A host sends one Register in 20 s and a device at most one Knock a second, so 10 a second
    /// leaves room for a household or a carrier's shared address. 20,000 answers a second to
    /// unproven senders bound the server's own outbound traffic, about 11 Mbit/s of Cookies.
    /// 1,000 invites leave room for the hosts behind a carrier's shared address, and one network
    /// takes a hundredth of the table.
    fn default() -> Self {
        Config {
            max_registrations: 100_000,
            max_per_network: 1_000,
            per_source: Limit {
                burst: 40,
                every: Duration::from_millis(100),
            },
            unproven: Limit {
                burst: 20_000,
                every: Duration::from_micros(50),
            },
        }
    }
}

pub struct Relay {
    config: Config,
    secret: [u8; 32],
    registrations: HashMap<InviteId, Registration>,
    /// Registrations per [`network`]. Each tick counts them anew, so one that ended frees its
    /// place within a second.
    networks: HashMap<IpAddr, usize>,
    /// One bucket per source that has sent a cookie of its own lately, as [`Limit::take`] keeps it.
    sources: HashMap<IpAddr, Duration>,
    unproven: Duration,
}

struct Registration {
    host: Seen,
    /// By knock id.
    knocks: Vec<([u8; 16], Seen)>,
}

/// Where and when one end was last heard.
struct Seen {
    addrs: Addrs,
    newest: SocketAddr,
    at: Duration,
}

impl Seen {
    fn new(from: SocketAddr, now: Duration) -> Self {
        let mut addrs = Addrs::default();
        addrs.set(from);
        Seen {
            addrs,
            newest: from,
            at: now,
        }
    }

    fn update(&mut self, from: SocketAddr, now: Duration) {
        self.addrs.set(from);
        self.newest = from;
        self.at = now;
    }

    fn is_live(&self, now: Duration) -> bool {
        now.saturating_sub(self.at) < LAPSE
    }
}

impl Relay {
    /// `secret` is fresh random bytes at every start. It keys the cookies.
    pub fn new(config: Config, secret: [u8; 32]) -> Self {
        Relay {
            config,
            secret,
            registrations: HashMap::new(),
            networks: HashMap::new(),
            sources: HashMap::new(),
            unproven: Duration::ZERO,
        }
    }

    /// Takes one datagram and adds what it causes to `out`. An IPv4 sender on a dual-stack socket
    /// is handled as its plain IPv4 address, and `out` names it that way.
    pub fn handle(
        &mut self,
        now: Duration,
        from: SocketAddr,
        datagram: &[u8],
        out: &mut Vec<(SocketAddr, Vec<u8>)>,
    ) {
        let from = SocketAddr::new(from.ip().to_canonical(), from.port());
        let mut send = |to: SocketAddr, message: Message| {
            let bytes = message.encode();
            if bytes.len() <= datagram.len() {
                out.push((to, bytes));
            }
        };
        let message = match Message::decode(datagram) {
            Ok(message) => message,
            // An Unsupported gets no answer, or two servers could answer each other for ever.
            Err(DecodeError::Version(_)) if datagram[6] != UNSUPPORTED => {
                if self.config.unproven.take(&mut self.unproven, now) {
                    send(
                        from,
                        Message::Unsupported {
                            lowest: VERSION,
                            highest: VERSION,
                        },
                    );
                }
                return;
            }
            Err(_) => return,
        };
        let age = match message {
            Message::Hello => None,
            Message::Register { cookie, .. }
            | Message::Unregister { cookie, .. }
            | Message::Knock { cookie, .. }
            | Message::Answer { cookie, .. } => self.cookie_age(now, from, &cookie),
            // What only a server or the other end sends.
            _ => return,
        };
        let allowed = match age {
            Some(_) => {
                let bucket = self.sources.entry(source(from)).or_default();
                self.config.per_source.take(bucket, now)
            }
            None => self.config.unproven.take(&mut self.unproven, now),
        };
        if !allowed {
            return;
        }
        if age.is_none_or(|age| age > VALID_AGE) {
            let cookie = self.cookie(period(now), from);
            send(from, Message::Cookie { cookie, addr: from });
            return;
        }

        match message {
            // Not from the host of this invite.
            Message::Register {
                invite_id: id,
                token,
                ..
            }
            | Message::Unregister {
                invite_id: id,
                token,
                ..
            }
            | Message::Answer {
                invite_id: id,
                token,
                ..
            } if invite_id(&token) != id => {}
            Message::Register { invite_id, .. } => {
                let taken = self.networks.get(&network(from)).copied().unwrap_or(0);
                let has_room = self.registrations.len() < self.config.max_registrations
                    && taken < self.config.max_per_network;
                match self.live(&invite_id, now) {
                    Some(r) => r.host.update(from, now),
                    None if has_room => {
                        let registration = Registration {
                            host: Seen::new(from, now),
                            knocks: Vec::new(),
                        };
                        self.registrations.insert(invite_id, registration);
                        *self.networks.entry(network(from)).or_default() += 1;
                    }
                    None => return,
                }
                send(
                    from,
                    Message::Registered {
                        invite_id,
                        addr: from,
                    },
                );
            }
            Message::Unregister { invite_id, .. } => {
                self.registrations.remove(&invite_id);
            }
            Message::Knock {
                invite_id,
                knock_id,
                sealed,
                ..
            } => {
                let Some(r) = self.live(&invite_id, now) else {
                    send(from, Message::Gone { invite_id });
                    return;
                };
                r.knocks.retain(|(_, device)| device.is_live(now));
                let addrs = match r.knocks.iter().position(|(id, _)| *id == knock_id) {
                    Some(i) => {
                        let device = &mut r.knocks[i].1;
                        device.update(from, now);
                        device.addrs
                    }
                    None if r.knocks.len() < MAX_KNOCKS => {
                        let device = Seen::new(from, now);
                        let addrs = device.addrs;
                        r.knocks.push((knock_id, device));
                        addrs
                    }
                    None => return,
                };
                send(
                    r.host.newest,
                    Message::KnockFwd {
                        invite_id,
                        knock_id,
                        addrs,
                        sealed,
                    },
                );
            }
            Message::Answer {
                invite_id,
                knock_id,
                sealed,
                ..
            } => {
                let device = self
                    .live(&invite_id, now)
                    .and_then(|r| r.knocks.iter().find(|(id, _)| *id == knock_id));
                if let Some((_, device)) = device.filter(|(_, device)| device.is_live(now)) {
                    send(device.newest, Message::AnswerFwd { knock_id, sealed });
                }
            }
            _ => {}
        }
    }

    /// Frees what has lapsed. [`Relay::handle`] already ignores it.
    pub fn tick(&mut self, now: Duration) {
        self.registrations.retain(|_, r| {
            r.knocks.retain(|(_, device)| device.is_live(now));
            r.host.is_live(now)
        });
        self.networks.clear();
        for r in self.registrations.values() {
            *self.networks.entry(network(r.host.newest)).or_default() += 1;
        }
        self.sources.retain(|_, full_at| *full_at > now);
    }

    fn live(&mut self, invite_id: &InviteId, now: Duration) -> Option<&mut Registration> {
        self.registrations
            .get_mut(invite_id)
            .filter(|r| r.host.is_live(now))
    }

    /// The cookie of `addr` in one period: the period modulo 256, then 15 bytes of the MAC.
    fn cookie(&self, period: u64, addr: SocketAddr) -> [u8; 16] {
        let mut bytes = period.to_be_bytes().to_vec();
        put_addr(&mut bytes, addr);
        let mac = hmac(&self.secret, &[&bytes]);
        std::array::from_fn(|i| if i == 0 { period as u8 } else { mac[i - 1] })
    }

    /// How many periods ago the server made this cookie for `addr`. `None` when it did not, or
    /// when that was more than [`RENEWABLE_AGE`] periods ago.
    fn cookie_age(&self, now: Duration, addr: SocketAddr, cookie: &[u8; 16]) -> Option<u64> {
        let current = period(now);
        let age = u64::from((current as u8).wrapping_sub(cookie[0]));
        let made = current.checked_sub(age)?;
        (age <= RENEWABLE_AGE && same(&self.cookie(made, addr), cookie)).then_some(age)
    }
}

fn period(now: Duration) -> u64 {
    now.as_secs() / COOKIE_PERIOD.as_secs()
}

/// What one limit covers: an IPv4 address, or the /64 a single IPv6 line has to itself.
fn source(addr: SocketAddr) -> IpAddr {
    prefix(addr, 64)
}

/// What [`Config::max_per_network`] covers.
fn network(addr: SocketAddr) -> IpAddr {
    prefix(addr, 48)
}

/// An IPv4 address, or the first `bits` of an IPv6 one.
fn prefix(addr: SocketAddr, bits: u32) -> IpAddr {
    match addr.ip() {
        IpAddr::V6(ip) => Ipv6Addr::from_bits(ip.to_bits() & (u128::MAX << (128 - bits))).into(),
        v4 => v4,
    }
}

/// Compares a cookie in the same time whatever the first difference is.
fn same(a: &[u8; 16], b: &[u8; 16]) -> bool {
    a.iter().zip(b).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "198.51.100.1:9770";
    const DEVICE: &str = "203.0.113.7:50000";
    /// The hash of [`TOKEN`].
    const INVITE: InviteId = [0x85, 0xff, 0x55, 0x2c, 0x7f, 0x1f, 0xbc, 0xd8, 0xa4, 0xa3];
    const TOKEN: [u8; 16] = [0x70; 16];
    const KNOCK: [u8; 16] = [0x4b; 16];
    const SEALED: &[u8] = &[0x5e; 300];

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    fn at(addr: &str) -> SocketAddr {
        addr.parse().unwrap()
    }

    /// The server with a clock the test sets.
    struct Net {
        relay: Relay,
        now: Duration,
    }

    impl Net {
        fn new() -> Self {
            Net::with(Config::default())
        }

        fn with(config: Config) -> Self {
            Net {
                relay: Relay::new(config, [7; 32]),
                now: secs(1000),
            }
        }

        /// Sends raw bytes. Every reply in these tests passes the size rule here.
        fn send(&mut self, from: &str, datagram: &[u8]) -> Vec<(SocketAddr, Vec<u8>)> {
            let mut out = Vec::new();
            self.relay.handle(self.now, at(from), datagram, &mut out);
            for (_, reply) in &out {
                assert!(reply.len() <= datagram.len(), "a reply over its request");
            }
            out
        }

        fn cookie(&mut self, from: &str) -> [u8; 16] {
            let out = self.send(from, &Message::Hello.encode());
            let [(to, reply)] = &out[..] else {
                panic!("one cookie, not {out:?}");
            };
            assert_eq!(*to, at(from));
            match Message::decode(reply) {
                Ok(Message::Cookie { cookie, addr }) => {
                    assert_eq!(addr, at(from));
                    cookie
                }
                other => panic!("a cookie, not {other:?}"),
            }
        }

        fn register(&mut self, from: &str, token: [u8; 16]) -> Vec<(SocketAddr, Vec<u8>)> {
            let cookie = self.cookie(from);
            let register = Message::Register {
                cookie,
                invite_id: INVITE,
                token,
            };
            self.send(from, &register.encode())
        }

        fn knock(&mut self, from: &str, knock_id: [u8; 16]) -> Vec<(SocketAddr, Vec<u8>)> {
            let cookie = self.cookie(from);
            let knock = Message::Knock {
                cookie,
                invite_id: INVITE,
                knock_id,
                sealed: SEALED,
            };
            self.send(from, &knock.encode())
        }

        fn answer(&mut self, from: &str, token: [u8; 16]) -> Vec<(SocketAddr, Vec<u8>)> {
            let cookie = self.cookie(from);
            let answer = Message::Answer {
                cookie,
                invite_id: INVITE,
                token,
                knock_id: KNOCK,
                sealed: SEALED,
            };
            self.send(from, &answer.encode())
        }
    }

    fn one(to: &str, message: Message) -> Vec<(SocketAddr, Vec<u8>)> {
        vec![(at(to), message.encode())]
    }

    fn registered(host: &str) -> Vec<(SocketAddr, Vec<u8>)> {
        one(
            host,
            Message::Registered {
                invite_id: INVITE,
                addr: at(host),
            },
        )
    }

    fn forwarded(host: &str, knock_id: [u8; 16], device: &[&str]) -> Vec<(SocketAddr, Vec<u8>)> {
        let mut addrs = Addrs::default();
        device.iter().for_each(|a| addrs.set(at(a)));
        one(
            host,
            Message::KnockFwd {
                invite_id: INVITE,
                knock_id,
                addrs,
                sealed: SEALED,
            },
        )
    }

    fn answered(device: &str) -> Vec<(SocketAddr, Vec<u8>)> {
        one(
            device,
            Message::AnswerFwd {
                knock_id: KNOCK,
                sealed: SEALED,
            },
        )
    }

    fn gone(device: &str) -> Vec<(SocketAddr, Vec<u8>)> {
        one(device, Message::Gone { invite_id: INVITE })
    }

    #[test]
    fn a_full_exchange() {
        let mut net = Net::new();
        assert_eq!(net.register(HOST, TOKEN), registered(HOST));
        assert_eq!(net.knock(DEVICE, KNOCK), forwarded(HOST, KNOCK, &[DEVICE]));
        assert_eq!(net.answer(HOST, TOKEN), answered(DEVICE));
    }

    #[test]
    fn without_a_fresh_cookie_only_a_cookie_comes_back() {
        let mut net = Net::new();
        let mut cookie = [0; 16];
        let messages = |cookie| {
            [
                Message::Register {
                    cookie,
                    invite_id: INVITE,
                    token: TOKEN,
                },
                Message::Unregister {
                    cookie,
                    invite_id: INVITE,
                    token: TOKEN,
                },
                Message::Knock {
                    cookie,
                    invite_id: INVITE,
                    knock_id: KNOCK,
                    sealed: SEALED,
                },
                Message::Answer {
                    cookie,
                    invite_id: INVITE,
                    token: TOKEN,
                    knock_id: KNOCK,
                    sealed: SEALED,
                },
            ]
        };
        // None at all, another address's, another port's, and one too old to renew.
        for case in 0..4 {
            match case {
                0 => {}
                1 => cookie = net.cookie(DEVICE),
                2 => cookie = net.cookie("198.51.100.1:9771"),
                _ => {
                    cookie = net.cookie(HOST);
                    net.now += 11 * COOKIE_PERIOD;
                }
            }
            let fresh = net.cookie(HOST);
            for message in messages(cookie) {
                let out = net.send(HOST, &message.encode());
                let expected = Message::Cookie {
                    cookie: fresh,
                    addr: at(HOST),
                };
                assert_eq!(out, one(HOST, expected), "case {case}");
            }
            assert!(net.relay.registrations.is_empty());
            assert!(net.relay.sources.is_empty(), "a forged sender left state");
        }
    }

    #[test]
    fn a_cookie_is_valid_in_the_period_after_its_own() {
        let mut net = Net::new();
        let register = Message::Register {
            cookie: net.cookie(HOST),
            invite_id: INVITE,
            token: TOKEN,
        };
        net.now += COOKIE_PERIOD;
        assert_eq!(net.send(HOST, &register.encode()), registered(HOST));
    }

    /// Forged Hellos until the limit of all unproven senders is used up.
    fn flood(net: &mut Net) {
        let hello = Message::Hello.encode();
        while !net.send("192.0.2.66:6666", &hello).is_empty() {}
    }

    fn small_unproven_limit() -> Net {
        Net::with(Config {
            unproven: Limit {
                burst: 3,
                every: secs(1),
            },
            ..Config::default()
        })
    }

    fn register_with(cookie: [u8; 16]) -> Vec<u8> {
        Message::Register {
            cookie,
            invite_id: INVITE,
            token: TOKEN,
        }
        .encode()
    }

    #[test]
    fn a_registered_host_outlasts_a_flood_of_forged_senders() {
        let mut net = small_unproven_limit();
        let mut cookie = net.cookie(HOST);
        assert_eq!(net.send(HOST, &register_with(cookie)), registered(HOST));
        let mut renewed = 0;
        for _ in 0..30 {
            net.now += secs(20);
            flood(&mut net);
            let mut out = net.send(HOST, &register_with(cookie));
            if let Ok(Message::Cookie { cookie: fresh, .. }) = Message::decode(&out[0].1) {
                cookie = fresh;
                renewed += 1;
                out = net.send(HOST, &register_with(cookie));
            }
            assert_eq!(out, registered(HOST));
        }
        assert!(renewed >= 4, "ten minutes outlast several cookies");
        flood(&mut net);
        assert_eq!(net.send(DEVICE, &Message::Hello.encode()), []);
    }

    #[test]
    fn a_renewable_cookie_has_no_effect_of_its_own() {
        let mut net = small_unproven_limit();
        let old = register_with(net.cookie(HOST));
        for age in 2..=10 {
            net.now += COOKIE_PERIOD * if age == 2 { 2 } else { 1 };
            let cookie = net.cookie(HOST);
            let addr = at(HOST);
            flood(&mut net);
            let expected = one(HOST, Message::Cookie { cookie, addr });
            assert_eq!(net.send(HOST, &old), expected, "age {age}");
            assert!(net.relay.registrations.is_empty());
        }
        // The renewals come out of the sender's own limit.
        while !net.send(HOST, &old).is_empty() {}
        net.now += secs(1);
        assert_eq!(net.send(HOST, &old).len(), 1);
    }

    #[test]
    fn a_cookie_that_is_wrong_or_too_old_uses_the_shared_limit() {
        let mut net = small_unproven_limit();
        let old = net.cookie(HOST);
        net.now += 11 * COOKIE_PERIOD;
        let mut wrong = net.cookie(HOST);
        wrong[15] ^= 1;
        let mut other_period = net.cookie(HOST);
        other_period[0] = other_period[0].wrapping_sub(1);
        for cookie in [old, wrong, other_period] {
            net.now += secs(3);
            assert_eq!(net.send(HOST, &register_with(cookie)).len(), 1);
            flood(&mut net);
            assert_eq!(net.send(HOST, &register_with(cookie)), []);
        }
        assert!(net.relay.sources.is_empty());
    }

    #[test]
    fn a_cookies_age_survives_the_wrap_of_its_period_byte() {
        let mut net = small_unproven_limit();
        net.now = 255 * COOKIE_PERIOD;
        let cookie = net.cookie(HOST);
        assert_eq!(cookie[0], 255);
        let age = |net: &Net, periods| {
            net.relay
                .cookie_age(periods * COOKIE_PERIOD, at(HOST), &cookie)
        };
        assert_eq!(age(&net, 255), Some(0));
        assert_eq!(age(&net, 256), Some(1));
        assert_eq!(age(&net, 265), Some(10));
        assert_eq!(age(&net, 266), None);
        // The same byte one round later, and a period before the first.
        assert_eq!(age(&net, 511), None);
        assert_eq!(age(&net, 3), None);

        net.now = 256 * COOKIE_PERIOD;
        assert_eq!(net.send(HOST, &register_with(cookie)), registered(HOST));
    }

    /// Everyone with the link knows the id. A device that has only that can't take the invite,
    /// before the host's first Register, while it is open, once it lapsed or after the server
    /// started anew.
    #[test]
    fn only_the_token_opens_moves_or_ends_an_invite() {
        assert_eq!(invite_id(&TOKEN), INVITE);
        let mut net = Net::new();
        let thief = "198.51.100.99:1234";
        assert_eq!(net.register(thief, [1; 16]), [], "never opened");

        net.register(HOST, TOKEN);
        net.knock(DEVICE, KNOCK);
        assert_eq!(net.register(thief, [1; 16]), []);
        assert_eq!(net.answer(thief, [1; 16]), []);
        let cookie = net.cookie(thief);
        let unregister = Message::Unregister {
            cookie,
            invite_id: INVITE,
            token: [1; 16],
        };
        assert_eq!(net.send(thief, &unregister.encode()), []);
        assert_eq!(net.knock(DEVICE, KNOCK), forwarded(HOST, KNOCK, &[DEVICE]));

        let moved = thief;
        assert_eq!(net.register(moved, TOKEN), registered(moved));
        assert_eq!(net.knock(DEVICE, KNOCK), forwarded(moved, KNOCK, &[DEVICE]));

        net.now += LAPSE;
        assert_eq!(net.register(thief, [1; 16]), [], "lapsed");
        let mut restarted = Net::new();
        assert_eq!(restarted.register(thief, [1; 16]), [], "restarted");
        assert_eq!(restarted.knock(DEVICE, KNOCK), gone(DEVICE));
    }

    #[test]
    fn a_registration_lapses_60_s_after_its_last_register() {
        let mut net = Net::new();
        net.register(HOST, TOKEN);
        net.now += secs(40);
        net.register(HOST, TOKEN);
        net.now += secs(59);
        assert_eq!(net.knock(DEVICE, KNOCK), forwarded(HOST, KNOCK, &[DEVICE]));
        net.now += secs(1);
        assert_eq!(net.knock(DEVICE, KNOCK), gone(DEVICE));
        assert_eq!(net.answer(HOST, TOKEN), []);
        // The host opens it again, even before a tick and from a new address.
        assert_eq!(net.register(DEVICE, TOKEN), registered(DEVICE));
        net.now += secs(60);
        net.relay.tick(net.now);
        assert!(net.relay.registrations.is_empty());
        assert!(net.relay.sources.is_empty());
    }

    #[test]
    fn unregister_ends_an_invite_at_once() {
        let mut net = Net::new();
        assert_eq!(net.knock(DEVICE, KNOCK), gone(DEVICE));
        net.register(HOST, TOKEN);
        let cookie = net.cookie(HOST);
        let unregister = Message::Unregister {
            cookie,
            invite_id: INVITE,
            token: TOKEN,
        };
        assert_eq!(net.send(HOST, &unregister.encode()), []);
        assert_eq!(net.knock(DEVICE, KNOCK), gone(DEVICE));
    }

    #[test]
    fn an_invite_has_sixteen_live_knocks() {
        let mut net = Net::new();
        net.register(HOST, TOKEN);
        for id in 0..16 {
            assert_eq!(net.knock(DEVICE, [id; 16]).len(), 1);
        }
        assert_eq!(net.knock(DEVICE, [16; 16]), []);
        // A known knock still passes.
        assert_eq!(net.knock(DEVICE, [15; 16]).len(), 1);
        net.now += secs(30);
        net.register(HOST, TOKEN);
        net.knock(DEVICE, [0; 16]);
        net.now += secs(30);
        // Fifteen have lapsed.
        for id in 16..31 {
            assert_eq!(net.knock(DEVICE, [id; 16]).len(), 1);
        }
        assert_eq!(net.knock(DEVICE, [31; 16]), []);
    }

    #[test]
    fn a_lapsed_knock_gets_no_answer() {
        let mut net = Net::new();
        net.register(HOST, TOKEN);
        net.knock(DEVICE, KNOCK);
        net.now += secs(30);
        net.register(HOST, TOKEN);
        net.now += secs(30);
        assert_eq!(net.answer(HOST, TOKEN), []);
    }

    #[test]
    fn the_answer_goes_to_the_newest_address() {
        let mut net = Net::new();
        let (moved, v6) = ("192.0.2.5:40000", "[2001:db8::9]:41000");
        net.register(HOST, TOKEN);
        net.knock(DEVICE, KNOCK);
        // A new address of the same family replaces the old one, one of the other joins it.
        assert_eq!(net.knock(moved, KNOCK), forwarded(HOST, KNOCK, &[moved]));
        assert_eq!(net.answer(HOST, TOKEN), answered(moved));
        assert_eq!(net.knock(v6, KNOCK), forwarded(HOST, KNOCK, &[moved, v6]));
        assert_eq!(net.answer(HOST, TOKEN), answered(v6));
        assert_eq!(
            net.knock(moved, KNOCK),
            forwarded(HOST, KNOCK, &[moved, v6])
        );
        assert_eq!(net.answer(HOST, TOKEN), answered(moved));
    }

    #[test]
    fn a_source_sends_only_so_much() {
        let mut net = Net::with(Config {
            per_source: Limit {
                burst: 3,
                every: secs(1),
            },
            ..Config::default()
        });
        for port in 1..=3 {
            assert_eq!(
                net.register(&format!("198.51.100.1:{port}"), TOKEN).len(),
                1
            );
        }
        assert_eq!(net.register(HOST, TOKEN), []);
        assert_eq!(net.register(DEVICE, TOKEN).len(), 1);
        net.now += secs(1);
        assert_eq!(net.register(HOST, TOKEN).len(), 1);
        assert_eq!(net.register(HOST, TOKEN), []);

        // Every address of one /64 is one source.
        for host in 1..=3 {
            assert_eq!(
                net.register(&format!("[2001:db8::{host}]:1"), TOKEN).len(),
                1
            );
        }
        assert_eq!(net.register("[2001:db8::ffff:0:0:1]:1", TOKEN), []);
        assert_eq!(net.register("[2001:db8:0:1::1]:1", TOKEN).len(), 1);
    }

    #[test]
    fn answers_to_unproven_senders_have_one_limit() {
        let mut net = Net::with(Config {
            unproven: Limit {
                burst: 3,
                every: secs(1),
            },
            ..Config::default()
        });
        let hello = Message::Hello.encode();
        let mut other_version = hello.clone();
        other_version[5] = 1;
        for (port, datagram) in [&hello, &hello, &other_version].into_iter().enumerate() {
            assert_eq!(net.send(&format!("203.0.113.7:{port}"), datagram).len(), 1);
        }
        assert_eq!(net.send(HOST, &hello), []);
        assert_eq!(net.send(HOST, &other_version), []);
        net.now += secs(1);
        assert_eq!(net.send(HOST, &hello).len(), 1);
        assert_eq!(net.send(HOST, &hello), []);
    }

    #[test]
    fn registrations_have_a_cap() {
        let mut net = Net::with(Config {
            max_registrations: 1,
            ..Config::default()
        });
        assert_eq!(net.register(HOST, TOKEN), registered(HOST));
        let cookie = net.cookie(DEVICE);
        let second = Message::Register {
            cookie,
            invite_id: invite_id(&[2; 16]),
            token: [2; 16],
        };
        assert_eq!(net.send(DEVICE, &second.encode()), []);
        assert_eq!(net.register(HOST, TOKEN), registered(HOST));
    }

    /// One line may hold every /64 of a /48. A closed or lapsed invite frees its place.
    #[test]
    fn a_network_has_a_share_of_the_registrations() {
        let mut net = Net::with(Config {
            max_per_network: 2,
            ..Config::default()
        });
        let register = |net: &mut Net, from: &str, n: u8| {
            let cookie = net.cookie(from);
            let (invite_id, token) = (invite_id(&[n; 16]), [n; 16]);
            let register = Message::Register {
                cookie,
                invite_id,
                token,
            };
            !net.send(from, &register.encode()).is_empty()
        };
        assert!(register(&mut net, "[2001:db8:1:1::1]:9770", 1));
        assert!(register(&mut net, "[2001:db8:1:2::1]:9770", 2));
        assert!(!register(&mut net, "[2001:db8:1:3::1]:9770", 3));
        assert!(register(&mut net, "[2001:db8:1:1::1]:9770", 1), "it is in");
        assert!(register(&mut net, "[2001:db8:2:1::1]:9770", 3));
        assert!(register(&mut net, HOST, 4));

        net.now += LAPSE;
        net.relay.tick(net.now);
        assert!(register(&mut net, "[2001:db8:1:3::1]:9770", 5));
    }

    #[test]
    fn another_version_gets_unsupported() {
        let mut net = Net::new();
        let unsupported = Message::Unsupported {
            lowest: 2,
            highest: 2,
        };
        let mut datagram = Message::Hello.encode();
        for version in [0, 1, 255] {
            datagram[5] = version;
            assert_eq!(net.send(HOST, &datagram), one(HOST, unsupported));
        }
        // Too short for an answer of nine bytes, and a server's own Unsupported.
        assert_eq!(net.send(HOST, b"\x10PFIV\x01\x01"), []);
        assert_eq!(net.send(HOST, b"\x10PFIV\x01\x0b\x01\x01"), []);
    }

    #[test]
    fn what_the_server_never_receives_is_dropped() {
        let mut net = Net::new();
        let punch = Message::Punch {
            tag: [0; 8],
            answers: false,
        };
        assert_eq!(net.send(HOST, &punch.encode()), []);
        assert_eq!(net.send(HOST, &gone(HOST)[0].1), []);
        assert_eq!(net.send(HOST, b"\x40 something else"), []);
    }

    #[test]
    fn an_ipv4_sender_on_a_dual_stack_socket_keeps_its_ipv4_address() {
        let mut net = Net::new();
        let mut out = Vec::new();
        let mapped = at("[::ffff:198.51.100.1]:9770");
        let hello = Message::Hello.encode();
        net.relay.handle(net.now, mapped, &hello, &mut out);
        let cookie = net.cookie(HOST);
        let addr = at(HOST);
        assert_eq!(out, one(HOST, Message::Cookie { cookie, addr }));
    }
}
