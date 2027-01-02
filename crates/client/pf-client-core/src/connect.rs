//! The connect decisions every front-end shares, with no process, session pump or cache
//! behind them (`design/client-architecture-split.md`): the key a host's card goes by
//! ([`CardKey`]), the dial target ([`HostTarget`]), what the player asked for and what one dial
//! adds to it ([`ConnectRequest`], [`WhoPlays`]), one connect from its click to its exit
//! ([`Connect`]), the trust gate before a dial ([`trust_route`]), the route after an exit
//! ([`exit_route`]), how a session exit reads
//! ([`ConnectOutcome`]), the wait for a waking host ([`wake_and_wait_with`]), its cadence
//! ([`WakeWait`]) and where the host is asked and dialed ([`wake_asks`], [`woken_at`], pinned by
//! `clients/shared/wake-vectors.json`).
//!
//! Portable, so these tables run on every target, the Mac included. `orchestrate` builds the
//! plans, spawns the session and re-exports every item here.

use crate::deeplink::DeepLink;
use crate::trust::{same_pin, HostInvite, KnownHost, KnownHosts};
use punktfunk_core::discovery::DiscoveredHost;
use punktfunk_core::error::InviteError;
use punktfunk_core::quic::v2::msg::ProfileUnlock;
use std::time::Duration;

/// The key a host's card, its presence and its connect go by: the pin, else `addr:port`, so
/// unpinned records at two addresses never share one. A pinned-preset card's key is its host's
/// key, a NUL, then the preset id, as `clients/shared/console-vectors.json` holds it. Only the
/// constructors here build one: the console writes [`CardKey::as_str`] into its rows and takes
/// a command's key back with [`CardKey::parse`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CardKey(String);

impl CardKey {
    fn by(pin: &str, addr: &str, port: u16) -> CardKey {
        match pin.is_empty() {
            true => CardKey(format!("{addr}:{port}")),
            false => CardKey(pin.to_string()),
        }
    }

    /// A saved record's key.
    pub fn of(h: &KnownHost) -> CardKey {
        CardKey::by(&h.fp_hex, &h.addr, h.port)
    }

    /// The key of the card a dial target came from.
    pub fn of_target(t: &HostTarget) -> CardKey {
        CardKey::by(t.pin_or_empty(), &t.addr, t.port)
    }

    /// The key of an advert's card, while no saved host matches it.
    pub fn of_advert(d: &DiscoveredHost) -> CardKey {
        CardKey::by(&d.fp_hex, &d.addr, d.port)
    }

    /// The key of this host's card for the preset `preset_id`.
    pub fn pinned(&self, preset_id: &str) -> CardKey {
        CardKey(format!("{}\u{0}{preset_id}", self.0))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A key as a console row or command carries it.
    pub fn parse(s: &str) -> CardKey {
        CardKey(s.to_string())
    }
}

impl KnownHosts {
    /// Index of the record a card key names: the record pinned to it ([`same_pin`]), else the
    /// placeholder at its `addr:port`, never a record pinned at that address. A pinned-preset
    /// card's key names its host.
    pub fn index_of_key(&self, key: &CardKey) -> Option<usize> {
        let host = key.0.split('\0').next().unwrap_or_default();
        (self.hosts.iter())
            .position(|h| same_pin(&h.fp_hex, host) == Some(true))
            .or_else(|| {
                let (addr, port) = host.rsplit_once(':')?;
                self.placeholder_at(addr, port.parse().ok()?)
            })
    }
}

/// Dial target as values. A plan-holder has no [`KnownHost`] in hand. Where the target came
/// from sets what it asks of the trust gate ([`HostTarget::asked`]), and only a pin dials
/// ([`HostTarget::pin`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostTarget {
    pub name: String,
    pub addr: String,
    pub port: u16,
    asked: Asked,
    /// The host's ML-DSA-87 fingerprint, from its record or, for a host with none, from its
    /// advert. A dial reads the record itself ([`crate::trust::pq_trust`]).
    pub pq: Option<[u8; 32]>,
    pub mac: Vec<String>,
    pub id: Option<String>,
    /// Management-API port (library), distinct from `port` (QUIC). Carried like `mac`:
    /// a plan-holder has no [`KnownHost`]. `None` = unknown, fall back to
    /// [`crate::library::DEFAULT_MGMT_PORT`].
    pub mgmt_port: Option<u16>,
    /// The connect joins the host through this and dials no address.
    pub invite: Option<Box<HostInvite>>,
}

/// What a target asks of the trust gate, by where it came from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Asked {
    /// A typed address, with no record of its own: it takes the record pinned there.
    #[default]
    Typed,
    /// A card saved without a pin: its placeholder, never the pin saved at its address.
    Card,
    /// A stored or advertised pin.
    Pin(String),
}

impl Asked {
    /// `fp_hex` as a record or an advert spells it, where empty is no pin: else `none`.
    fn pin_or(fp_hex: &str, none: Asked) -> Asked {
        match fp_hex.is_empty() {
            true => none,
            false => Asked::Pin(fp_hex.to_string()),
        }
    }
}

impl HostTarget {
    /// An address typed in, with no record of its own.
    pub fn typed(name: String, addr: String, port: u16) -> HostTarget {
        HostTarget {
            name,
            addr,
            port,
            ..HostTarget::default()
        }
    }

    /// The host an advert names, with its fingerprints, MACs and management port.
    pub fn advert(d: &DiscoveredHost) -> HostTarget {
        HostTarget {
            name: d.name.clone(),
            addr: d.addr.clone(),
            port: d.port,
            asked: Asked::pin_or(&d.fp_hex, Asked::Typed),
            pq: crate::trust::parse_hex32(&d.pq_hex),
            mac: d.mac.clone(),
            id: None,
            mgmt_port: d.mgmt_port,
            invite: None,
        }
    }

    /// The host an invite link leads to, `None` for any other link. It goes by the name in the
    /// link, else by the start of its pin, and never by a saved host's: the link is text from
    /// whoever sent it. A saved host that holds the link's ML-DSA-87 pin
    /// ([`KnownHosts::invited`]) lends its record. It lends its rejoin token only to the invite
    /// the token came with: a proof of it shown to another server could be shown again to the
    /// host's own. Through any other link the device asks as if for the first time.
    pub fn invited(link: &DeepLink, known: &KnownHosts) -> Option<HostTarget> {
        let invite = link.invite.as_ref()?;
        let saved = known.invited(invite).map(|i| &known.hosts[i]);
        let held = saved.and_then(|h| h.invite.as_ref());
        let new = || {
            let port = crate::deeplink::DEFAULT_PORT;
            HostTarget::typed(String::new(), String::new(), port).dialing(&invite.key())
        };
        let pin_start = || crate::trust::hex(&invite.pq)[..8].to_string();
        Some(HostTarget {
            name: link.name.clone().unwrap_or_else(pin_start),
            invite: Some(Box::new(HostInvite {
                rejoin: held
                    .filter(|i| i.same_invite(invite))
                    .and_then(|i| i.rejoin),
                ..invite.clone()
            })),
            ..saved.map_or_else(new, HostTarget::from)
        })
    }

    /// The host a link claims: its name as claimed, else its address, and the two pins the link
    /// expects. A claim is never trusted on its own.
    #[cfg(desktop)]
    pub fn claimed(u: &crate::orchestrate::UnknownHost) -> HostTarget {
        let name = u.name.clone().unwrap_or_else(|| u.addr.clone());
        HostTarget {
            asked: u
                .fp
                .as_deref()
                .map_or(Asked::Typed, |fp| Asked::pin_or(fp, Asked::Card)),
            pq: u.pq.as_deref().and_then(crate::trust::parse_hex32),
            ..HostTarget::typed(name, u.addr.clone(), u.port)
        }
    }

    /// This target dialing `fp_hex`, the pin its trust gate settled on.
    pub fn dialing(&self, fp_hex: &str) -> HostTarget {
        HostTarget {
            asked: Asked::pin_or(fp_hex, Asked::Card),
            ..self.clone()
        }
    }

    /// What [`trust_route`] and [`KnownHosts::resolve`] take: `None` for a typed address,
    /// `Some("")` for a card saved without a pin, else the pin.
    pub fn asked(&self) -> Option<&str> {
        match &self.asked {
            Asked::Typed => None,
            Asked::Card => Some(""),
            Asked::Pin(fp) => Some(fp),
        }
    }

    /// The pin to dial with. The session refuses to dial without one. For a host only ever
    /// joined it is the key of its record ([`KnownHost::fp_hex`]), and its invite has the pin.
    pub fn pin(&self) -> Option<&str> {
        match &self.asked {
            Asked::Pin(fp) => Some(fp),
            Asked::Typed | Asked::Card => None,
        }
    }

    /// [`HostTarget::pin`] as the stored hosts spell a pin, for the calls keyed that way: empty
    /// when there is none, which a management call reads as no pin to check.
    pub fn pin_or_empty(&self) -> &str {
        self.pin().unwrap_or_default()
    }

    /// The fingerprint a person compares with the one the host shows: that of the certificate a
    /// connect holds this host to, its ML-DSA-87 one, else the P-256 one that names it. An advert
    /// can carry another host's name beside its own pin, so the name proves nothing.
    pub fn shown_fp(&self) -> String {
        match &self.pq {
            Some(pq) => crate::trust::hex(pq),
            None => self.pin_or_empty().to_string(),
        }
    }

    /// This host's management API as `identity`.
    #[cfg(fetch)]
    pub fn api(&self, identity: &(String, String)) -> crate::library::HostApi {
        crate::library::HostApi::new(
            &self.addr,
            self.mgmt_port.unwrap_or(crate::library::DEFAULT_MGMT_PORT),
            self.port,
            identity,
            self.pin().and_then(crate::trust::parse_hex32),
        )
    }

    /// The saved record this names. Reads the store.
    pub fn record(&self) -> Option<KnownHost> {
        KnownHosts::read()
            .resolve(self.asked(), &self.addr, self.port)
            .cloned()
    }
}

/// A saved card is never a typed address: an unpinned record asks as a card, so
/// [`trust_route`] asks for pairing rather than borrowing the pin saved at its address.
impl From<&KnownHost> for HostTarget {
    fn from(h: &KnownHost) -> HostTarget {
        HostTarget {
            name: h.name.clone(),
            addr: h.addr.clone(),
            port: h.port,
            asked: Asked::pin_or(&h.fp_hex, Asked::Card),
            pq: crate::trust::parse_hex32(&h.pq_pin),
            mac: h.mac.clone(),
            id: h.id.clone(),
            mgmt_port: h.mgmt_port,
            invite: h.invite.clone(),
        }
    }
}

/// What the player asked to connect to: the host, plus this connect's own asks. One value from
/// the click to the session's exit, so a detour gets the whole request back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConnectRequest {
    /// A card's host as core's host list built it. A found host's carries the advertised pin,
    /// which the trust gate reads before the dial.
    pub host: HostTarget,
    /// The advert said `pair=optional`, the one case where first-use trust may be offered.
    /// Every other host pairs by PIN.
    pub pair_optional: bool,
    /// A library title id to launch on connect.
    pub launch: Option<String>,
    /// A one-off settings preset for this connect: `Some(id)` overrides the host's binding,
    /// `Some("")` forces the global defaults on a bound host, `None` honours the binding. It
    /// never rebinds anything (`design/client-settings-profiles.md` §5.2).
    pub preset: Option<String>,
    /// A link's `as=`, an id or a name: the profile this connect asks for, which wins over the
    /// saved pick for this connect only.
    pub profile: Option<String>,
    /// Opened by a link: a pairing on its way continues into this connect.
    pub from_link: bool,
    /// A pad session: this device's controllers play on the host, and no picture is asked for.
    pub controller: bool,
}

impl ConnectRequest {
    /// The key of the card this connect came from, which an in-flight connect is tracked by.
    pub fn card_key(&self) -> CardKey {
        CardKey::of_target(&self.host)
    }
}

/// What one dial adds to its request: who plays, and the proof.
#[derive(Debug, Default)]
pub struct WhoPlays {
    /// Who plays, in place of the saved pick: `Some(None)` sends no profile, `None` leaves the
    /// saved pick in force.
    pub profile: Option<Option<String>>,
    /// This dial is the one retry after the host refused the profile as unknown.
    pub redial: bool,
    /// The profile's unlock, for the session's stdin only. It wipes on drop and prints lengths.
    pub unlock: Option<ProfileUnlock>,
}

/// Where a connect goes before it dials. Each front-end opens its own surface per arm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrustRoute {
    /// A stored pin: dial silently.
    Pinned(String),
    /// A new fingerprint where another is pinned: PIN only, even under `pair=optional`.
    /// It may be an impostor; the other OS of a dual-boot box pairs once with a PIN.
    FingerprintChanged,
    /// A new host advertising `pair=optional`: this fingerprint may be trusted on first use.
    OfferTofu(String),
    /// PIN or delegated approval.
    NeedsPairing,
}

impl TrustRoute {
    /// Whether a pairing surface on this route may send a request for access beside the PIN.
    /// A request holds the host to its ML-DSA-87 fingerprint and saves it under its P-256 one,
    /// so a host missing either pairs by PIN. A changed fingerprint may be an impostor and
    /// pairs by PIN alone.
    pub fn offers_request(&self, host: &HostTarget) -> bool {
        let named = host.pin().and_then(punktfunk_core::fp::parse_hex32);
        *self != TrustRoute::FingerprintChanged && named.is_some() && host.pq.is_some()
    }
}

/// The connect trust gate. `advertised_fp` is [`HostTarget::asked`] and follows
/// [`KnownHosts::resolve_index`]: `None` is a typed address and takes the record pinned
/// there; `Some("")` is a saved card without a pin ([`HostTarget::from`] a placeholder) and
/// has none. A placeholder is no pin, so a fingerprint arriving at one is a new host, not a
/// changed one.
pub fn trust_route(
    known: &KnownHosts,
    advertised_fp: Option<&str>,
    addr: &str,
    port: u16,
    pair_optional: bool,
) -> TrustRoute {
    // `find_by_addr` prefers a pinned record, so this misses only when none is pinned here.
    let pinned_here = || {
        known
            .find_by_addr(addr, port)
            .filter(|h| !h.fp_hex.is_empty())
    };
    match advertised_fp {
        None => pinned_here().map_or(TrustRoute::NeedsPairing, |h| {
            TrustRoute::Pinned(h.fp_hex.clone())
        }),
        Some("") => TrustRoute::NeedsPairing,
        Some(fp) if known.find_by_fp(fp).is_some() => TrustRoute::Pinned(fp.to_string()),
        Some(_) if pinned_here().is_some() => TrustRoute::FingerprintChanged,
        Some(fp) if pair_optional => TrustRoute::OfferTofu(fp.to_string()),
        Some(_) => TrustRoute::NeedsPairing,
    }
}

/// Where a finished connect goes. Each front-end draws its own surface per arm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitRoute {
    /// A clean end, or our own kill: back to the hosts with nothing to say.
    Silent,
    /// Back to the hosts with this sentence.
    Banner(String),
    /// A join did not get in, and `msg` says why on its own. The host may have no card yet, so
    /// a surface of its own says it. `again`: the same invite may still get in.
    NotJoined { msg: String, again: bool },
    /// Pairing is the only way past a rejected pin: the pair screen or dialog, with this sentence.
    Repair(String),
    /// The host refused profile `id` as unknown. A seat host says so for a stale seat too, so
    /// its list is read again: one more dial while it lists `id`, else
    /// [`ExitRoute::ForgetProfileThen`] with `msg`.
    RedialProfile { id: String, msg: String },
    /// Drop the host's saved profile pick, then this banner.
    ForgetProfileThen(String),
    /// The host wants profile `id`'s password or a fresh key proof. `sent`: the refused dial
    /// carried an unlock. [`crate::unlock::after_refusal`] picks the prompt, `error` under its
    /// field, or the device key. Never a redial on its own.
    Unlock {
        id: String,
        error: Option<String>,
        sent: bool,
    },
    /// The dial-first attempt to a quiet host failed: wake-and-wait.
    Wake,
}

/// The post-dial half of [`trust_route`]: where a session exit leads. `tofu` = the dial
/// pinned an advertised fingerprint. `profile` = the profile the dial named; `retried` = the
/// dial was already the retry after an unknown-profile refusal; `unlock_sent` = the refused
/// dial carried an unlock. `wake_armed` = a dial-first wake armed for this dial, with
/// auto-wake read once when it armed, and no ready since. `log` is the path of this shell's log
/// for a session that died silently; `None` for a shell that writes none.
pub fn exit_route(
    outcome: &ConnectOutcome,
    tofu: bool,
    profile: Option<&str>,
    retried: bool,
    unlock_sent: bool,
    wake_armed: bool,
    log: Option<&str>,
) -> ExitRoute {
    use punktfunk_core::reject::RejectReason;
    match outcome {
        ConnectOutcome::Ended(None) | ConnectOutcome::Cancelled => ExitRoute::Silent,
        ConnectOutcome::Ended(Some(reason)) => ExitRoute::Banner(reason.clone()),
        // The host answered and refused: never a wake.
        ConnectOutcome::Refused { msg, reason } if *reason == RejectReason::ProfileUnknown => {
            match profile.filter(|_| !retried) {
                Some(id) => ExitRoute::RedialProfile {
                    id: id.to_string(),
                    msg: msg.clone(),
                },
                None => ExitRoute::ForgetProfileThen(msg.clone()),
            }
        }
        ConnectOutcome::Refused { msg, reason } if *reason == RejectReason::ProfileLocked => {
            match profile {
                Some(id) => ExitRoute::Unlock {
                    id: id.to_string(),
                    error: crate::unlock::refusal_line(msg),
                    sent: unlock_sent,
                },
                None => ExitRoute::Banner(msg.clone()),
            }
        }
        // The host's own sentence, on the screen where the PIN is entered.
        ConnectOutcome::Refused { msg, reason } if *reason == RejectReason::PairAgain => {
            ExitRoute::Repair(msg.clone())
        }
        ConnectOutcome::Refused { msg, .. } => ExitRoute::Banner(msg.clone()),
        o if wake_armed && o.warrants_wake() => ExitRoute::Wake,
        ConnectOutcome::TrustRejected(msg) if tofu => ExitRoute::Repair(msg.clone()),
        ConnectOutcome::TrustRejected(_) => {
            ExitRoute::Repair(pf_l10n::client::dial_fingerprint_changed().into())
        }
        ConnectOutcome::JoinFailed { msg, .. } => ExitRoute::Banner(msg.clone()),
        ConnectOutcome::ConnectFailed(msg) => {
            ExitRoute::Banner(pf_l10n::client::dial_connect_failed(msg))
        }
        ConnectOutcome::RendererFailed { code: -1 } => {
            ExitRoute::Banner(pf_l10n::client::dial_session_killed().into())
        }
        ConnectOutcome::RendererFailed { code } => {
            ExitRoute::Banner(ConnectOutcome::died_banner(*code, log))
        }
    }
}

/// The facts [`exit_route`] reads for one dial: an armed wake and what the dial named. A
/// [`Connect`] holds one; the console holds its own, with no wake. Our own kill reaches
/// [`ConnectAttempt::on_exit`] inside the outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConnectAttempt {
    /// The host a dial-first wake went out to, until a session is ready or exits.
    wake: Option<HostTarget>,
    /// The dial pins an advertised fingerprint, which a ready session proves.
    tofu: bool,
    /// The profile the dial names.
    profile: Option<String>,
    /// The dial is the one retry after an unknown-profile refusal.
    retried: bool,
    /// The dial carries a profile unlock, which only the session's first dial sends.
    unlock: bool,
    /// The session presented, so a later refusal met a redial that carried no unlock.
    ready: bool,
}

impl ConnectAttempt {
    /// A dial-first wake went out to `host`: only its failed dial falls into wake-and-wait.
    fn arm_wake(&mut self, host: &HostTarget) {
        self.wake = Some(host.clone());
    }

    /// A session is about to dial. `tofu`: it pins an advertised fingerprint. `profile` is
    /// the one it names. `redial` marks the one retry after a `PROFILE_UNKNOWN` refusal.
    /// `unlock`: the dial carries a profile unlock.
    pub fn dial(&mut self, tofu: bool, profile: Option<&str>, redial: bool, unlock: bool) {
        self.tofu = tofu;
        self.profile = profile.map(str::to_string);
        self.retried = redial;
        self.unlock = unlock;
    }

    /// The session is streaming, so the host answered and no later exit is the asleep case.
    /// `true`: the dial trusted its pin on first use, and the caller saves it now.
    pub fn on_ready(&mut self) -> bool {
        self.wake = None;
        self.ready = true;
        self.tofu
    }

    /// What the host holding this dial with `Pending` means ([`crate::unlock::pending`]).
    pub fn on_pending(&self) -> crate::unlock::Pending {
        crate::unlock::pending(self.unlock && !self.ready)
    }

    /// The session that dialed `host` is gone: where its exit leads. Every exit ends the
    /// attempt. An armed wake counts only for the host it went out to, matched by pin, or by
    /// address when either side has none.
    pub fn on_exit(
        &mut self,
        host: &HostTarget,
        outcome: &ConnectOutcome,
        log: Option<&str>,
    ) -> ExitRoute {
        let was = std::mem::take(self);
        let wake_armed = was.wake.is_some_and(|w| match (w.pin(), host.pin()) {
            (Some(a), Some(b)) => a == b,
            _ => w.addr == host.addr && w.port == host.port,
        });
        let (profile, sent) = (was.profile.as_deref(), was.unlock && !was.ready);
        exit_route(
            outcome,
            was.tofu,
            profile,
            was.retried,
            sent,
            wake_armed,
            log,
        )
    }
}

/// Where a connect goes before it dials. Each front-end opens its own surface per arm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gate {
    /// Dial this pin.
    Dial { fp_hex: String },
    /// Offer to trust this advertised pin on first use.
    Tofu { fp_hex: String },
    /// Pair first. `changed`: another pin is saved at this address. `request`: the surface may
    /// offer a request for access beside the PIN ([`TrustRoute::offers_request`]).
    Pair { changed: bool, request: bool },
    /// Paired from a card: back to the hosts, with nothing to dial.
    Home,
}

/// One dial of a [`Connect`], which the session's plan is built from. Only [`Connect::dial`]
/// makes one, so a front-end has no plan without a connect.
#[derive(Debug)]
#[non_exhaustive]
pub struct DialSpec {
    pub req: ConnectRequest,
    /// The pin the dial names.
    pub fp_hex: String,
    /// `fp_hex` is an advertised pin, saved once a ready session proves it.
    pub tofu: bool,
    pub who: WhoPlays,
    /// The player said yes to taking the profile over ([`Connect::take_over`]).
    pub take_over: bool,
}

/// One connect, from its click to its session's exit: the request, and the facts its exit is
/// read against. Both are private, so a detour gets the request back from here alone, and a
/// front-end dials only through [`Connect::dial`].
#[derive(Debug)]
pub struct Connect {
    req: ConnectRequest,
    attempt: ConnectAttempt,
    /// The request's host with the pin the last dial named.
    dialed: HostTarget,
    /// Every dial takes the profile over, until a session is ready.
    take_over: bool,
}

impl Connect {
    /// A click. `asleep`: the caller reads the host as asleep. `auto_wake` is the setting, read
    /// now. Asleep with a MAC and auto-wake on, the packet goes first and a failed dial wakes
    /// the host. A host with no MAC has no packet to send, so its failed dial ends as one, and
    /// so does the join of a host with an invite.
    pub fn start(req: ConnectRequest, asleep: bool, auto_wake: bool) -> Connect {
        let mut attempt = ConnectAttempt::default();
        if asleep && auto_wake && !req.host.mac.is_empty() && req.host.invite.is_none() {
            attempt.arm_wake(&req.host);
        }
        let dialed = req.host.clone();
        Connect {
            req,
            attempt,
            dialed,
            take_over: false,
        }
    }

    /// The body of the question this connect asks before it dials or wakes `row`'s seat
    /// ([`crate::profiles::takeover`]). `None` after a yes, and for a pad session, which
    /// holds no screen.
    pub fn take_over_question(&self, row: &crate::profiles::ListedProfile) -> Option<String> {
        (!self.take_over && !self.req.controller)
            .then(|| crate::profiles::takeover(row).ask)
            .flatten()
    }

    /// The player said yes.
    pub fn take_over(&mut self) {
        self.take_over = true;
    }

    /// The click's wake is armed: the caller sends the magic packet, then runs the gate. It
    /// stays armed until a session is ready or exits.
    pub fn wakes_first(&self) -> bool {
        self.attempt.wake.is_some()
    }

    pub fn request(&self) -> &ConnectRequest {
        &self.req
    }

    /// The trust gate: [`trust_route`], and what its pairing surface may offer. An invite brings
    /// the host's ML-DSA-87 pin, and the host's operator decides, so its host needs no pairing here.
    pub fn gate(&self, known: &KnownHosts) -> Gate {
        let (host, optional) = (&self.req.host, self.req.pair_optional);
        if let (Some(_), Some(fp)) = (&host.invite, host.pin()) {
            return Gate::Dial { fp_hex: fp.into() };
        }
        match trust_route(known, host.asked(), &host.addr, host.port, optional) {
            TrustRoute::Pinned(fp_hex) => Gate::Dial { fp_hex },
            TrustRoute::OfferTofu(fp_hex) => Gate::Tofu { fp_hex },
            route => Gate::Pair {
                changed: route == TrustRoute::FingerprintChanged,
                request: route.offers_request(host),
            },
        }
    }

    /// A pairing held as `fp_hex`: a link's connect dials it, a card's goes back to the hosts.
    pub fn paired(&self, fp_hex: &str) -> Gate {
        match self.req.from_link {
            true => Gate::Dial {
                fp_hex: fp_hex.to_string(),
            },
            false => Gate::Home,
        }
    }

    /// A dial of `fp_hex`, the pin the gate settled on. `tofu`: it is an advertised pin, which
    /// a join has none of.
    pub fn dial(&mut self, fp_hex: &str, tofu: bool, who: WhoPlays) -> DialSpec {
        let tofu = tofu && self.req.host.invite.is_none();
        let profile = who.profile.as_ref().and_then(|p| p.as_deref());
        self.attempt
            .dial(tofu, profile, who.redial, who.unlock.is_some());
        self.dialed = self.req.host.dialing(fp_hex);
        DialSpec {
            req: self.req.clone(),
            fp_hex: fp_hex.to_string(),
            tofu,
            who,
            take_over: self.take_over,
        }
    }

    /// What the host holding this dial with `Pending` means.
    pub fn on_pending(&self) -> crate::unlock::Pending {
        self.attempt.on_pending()
    }

    /// The session is streaming. `Some`: the dial trusted its pin on first use, and the caller
    /// saves this host, pinned, unpaired.
    pub fn on_ready(&mut self) -> Option<HostTarget> {
        self.take_over = false;
        self.attempt.on_ready().then(|| self.dialed.clone())
    }

    /// The session is gone: where its exit leads. The dial's facts and the wake go with it. A
    /// join has no PIN to pair with, so where another connect pairs again it needs a new invite.
    /// One that ended before its first picture is [`ExitRoute::NotJoined`].
    pub fn on_exit(&mut self, outcome: &ConnectOutcome, log: Option<&str>) -> ExitRoute {
        let ready = self.attempt.ready;
        let route = self.attempt.on_exit(&self.dialed, outcome, log);
        if self.req.host.invite.is_none() || matches!(outcome, ConnectOutcome::Ended(_)) {
            return route;
        }
        let msg = match (route, outcome) {
            (ExitRoute::Repair(_), _) => pf_l10n::client::join_identity_changed().into(),
            // A friend has no web console to approve this device in.
            (
                _,
                ConnectOutcome::Refused {
                    reason: punktfunk_core::reject::RejectReason::ApprovalTimeout,
                    ..
                },
            ) => pf_l10n::client::join_not_approved().into(),
            // The host lists its profiles only at an address: no second look, no prompt.
            (ExitRoute::RedialProfile { msg, .. }, _) => return ExitRoute::ForgetProfileThen(msg),
            (ExitRoute::Unlock { .. }, ConnectOutcome::Refused { msg, .. }) => msg.clone(),
            (ExitRoute::Banner(msg), _) => msg,
            (route, _) => return route,
        };
        match ready {
            true => ExitRoute::Banner(msg),
            false => ExitRoute::NotJoined {
                msg,
                again: outcome.joins_again(),
            },
        }
    }

    /// The wake wait found the host at `at`: the next dial goes there, the request intact.
    pub fn woken(&mut self, at: HostTarget) {
        self.req.host = at;
    }
}

/// Save the pin a ready session proved: request access saves it `paired`, a TOFU dial
/// unpaired. The target's MACs ride along, so a host first reached by TOFU keeps Wake-on-LAN.
pub fn persist_on_ready(target: &HostTarget, fp: &str, paired: bool) -> anyhow::Result<()> {
    crate::trust::persist_host(
        &target.name,
        &target.addr,
        target.port,
        fp,
        paired,
        &target.mac,
    )
}

/// Bound on the wake wait. A cold boot plus service start is routinely a minute-plus.
pub const WAKE_TIMEOUT_SECS: u64 = 90;
/// Magic-packet re-send while waiting. A single packet is missed, and some NICs
/// only wake on a fresh packet after dropping into a deeper sleep.
pub const WAKE_RESEND_SECS: u64 = 6;
/// How long one tick of a wait stands still for its probe.
#[cfg(not(target_family = "wasm"))]
const WAKE_TICK_ASK: Duration = Duration::from_millis(900);

/// The cadence of [`wake_and_wait_with`], a tick per probe: at most one a second, and fewer when
/// a probe takes longer. It holds no clock, so it is testable without waiting out
/// [`WAKE_TIMEOUT_SECS`].
#[derive(Clone, Debug)]
pub struct WakeWait {
    elapsed_secs: u64,
    timeout_secs: u64,
    resend_secs: u64,
    /// The second the next packet is due.
    packet_due: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeTick {
    pub send_packet: bool,
    pub seconds: u64,
    /// `None` = keep waiting (sleep [`WakeWait::rest`], tick again).
    pub outcome: Option<WakeOutcome>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeOutcome {
    Online,
    /// Budget ran out. The UI PARKS (Retry / Cancel); it does not error out —
    /// "didn't wake in time" is often "give it 10 more".
    TimedOut,
}

/// The waiting screen's line for what the host waits on before the first picture. `None` for a
/// stage with no words of its own: the screen keeps its line.
pub fn start_line(status: punktfunk_core::quic::StartStatus) -> Option<String> {
    use pf_l10n::client as m;
    use punktfunk_core::quic::StartStage;
    Some(match (status.stage, status.percent) {
        (StartStage::Starting, _) => return None,
        (StartStage::ClosingSteam, _) => m::dial_start_closing_steam().into(),
        (StartStage::StartingSteam, _) => m::dial_start_steam().into(),
        (StartStage::UpdatingSteam, Some(percent)) => m::dial_start_steam_updating_percent(percent),
        (StartStage::UpdatingSteam, None) => m::dial_start_steam_updating().into(),
        (StartStage::InstallingSteamUpdate, _) => m::dial_start_steam_installing().into(),
    })
}

/// The parked headline on [`WakeOutcome::TimedOut`]: `Desk didn't wake`, above
/// `dial_wake_parked_hint` and Retry / Cancel. The console's wake card (`pf-console-ui`)
/// reads the same two messages itself.
pub fn wake_parked_line(name: &str) -> String {
    pf_l10n::client::dial_wake_parked(name)
}

impl Default for WakeWait {
    fn default() -> WakeWait {
        WakeWait {
            elapsed_secs: 0,
            timeout_secs: WAKE_TIMEOUT_SECS,
            resend_secs: WAKE_RESEND_SECS,
            packet_due: 0,
        }
    }
}

impl WakeWait {
    pub fn new() -> WakeWait {
        WakeWait::default()
    }

    /// One second of the wait. `online` is this tick's presence reading (mDNS or
    /// a reachability probe). Packet before presence so an already-awake host
    /// costs one wasted packet, not a lost second; timeout after, so a host that
    /// appears on the last tick still wins.
    pub fn tick(&mut self, online: bool) -> WakeTick {
        let send_packet = self.elapsed_secs >= self.packet_due;
        if send_packet {
            self.packet_due = (self.elapsed_secs / self.resend_secs + 1) * self.resend_secs;
        }
        let seconds = self.elapsed_secs;
        let outcome = if online {
            Some(WakeOutcome::Online)
        } else if self.elapsed_secs >= self.timeout_secs {
            Some(WakeOutcome::TimedOut)
        } else {
            self.elapsed_secs += 1;
            None
        };
        WakeTick {
            send_packet,
            seconds,
            outcome,
        }
    }

    /// How long to sleep before the next tick, `elapsed` into the wait. A probe that took more
    /// than its second skips the seconds it took, so the wait ends at [`WAKE_TIMEOUT_SECS`]
    /// however long a probe is.
    pub fn rest(&mut self, elapsed: Duration) -> Duration {
        self.elapsed_secs = (self.elapsed_secs.max(elapsed.as_secs())).min(self.timeout_secs);
        Duration::from_secs(self.elapsed_secs).saturating_sub(elapsed)
    }

    /// Replay the same wait: Retry after a timeout.
    pub fn restart(&mut self) {
        (self.elapsed_secs, self.packet_due) = (0, 0);
    }

    pub fn seconds(&self) -> u64 {
        self.elapsed_secs
    }
}

/// Where a waking host is asked this second: its saved address, then the address its own
/// advert names, then the others its `record` knows ([`KnownHost::elsewhere`]), each once. A
/// card that keeps its address is asked there alone.
pub fn wake_asks(
    host: &HostTarget,
    record: Option<&KnownHost>,
    advert: Option<(String, u16)>,
) -> Vec<(String, u16)> {
    let mut asks = vec![(host.addr.clone(), host.port)];
    if record.is_some_and(|r| r.keep_addr) {
        return asks;
    }
    let known = record.map(KnownHost::elsewhere).unwrap_or_default();
    for at in advert.into_iter().chain(known) {
        if !asks.contains(&at) {
            asks.push(at);
        }
    }
    asks
}

/// Where a woken host is dialed: the first address in `asked` where it answered as itself.
/// `answered` holds one reading per asked address.
pub fn woken_at(asked: &[(String, u16)], answered: &[bool]) -> Option<(String, u16)> {
    asked
        .iter()
        .zip(answered)
        .find_map(|(at, &hit)| hit.then(|| at.clone()))
}

/// How a wake wait ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Woken {
    /// The host is up: dial this target.
    At(HostTarget),
    /// The budget ran out. The caller parks with Retry and Cancel.
    TimedOut,
    /// `each` stopped the wait.
    Stopped,
}

/// Wake `host` and wait for it on this thread: packets on [`WakeWait`]'s cadence, and each tick
/// every address [`wake_asks`] names asked at once, for up to `probe`. A probe slower than
/// [`WAKE_TICK_ASK`] goes on into the next ticks, so the seconds count on beside it. The wait ends
/// at the first answer of the host as itself ([`woken_at`]). `advert` says where the host advertised from
/// since the last tick, which only names another address to ask. `record` is the saved host.
/// `each` sees every tick before its packet goes out and returns `false` to stop.
#[cfg(not(target_family = "wasm"))]
pub fn wake_and_wait_with(
    host: &HostTarget,
    record: Option<&KnownHost>,
    probe: Duration,
    mut advert: impl FnMut() -> Option<(String, u16)>,
    mut each: impl FnMut(&WakeTick) -> bool,
) -> Woken {
    let last_ip = host.addr.parse().ok();
    let started = std::time::Instant::now();
    let (tx, answers) = std::sync::mpsc::channel();
    let mut asking: Vec<(String, u16, String)> = Vec::new();
    let io = WakeIo {
        advert: &mut advert,
        probe: &mut |at| {
            let until = std::time::Instant::now() + WAKE_TICK_ASK;
            for ask in &at {
                if !asking.contains(ask) {
                    asking.push(ask.clone());
                    let (tx, ask) = (tx.clone(), ask.clone());
                    std::thread::spawn(move || {
                        let up = crate::trust::probe_one(&ask.0, ask.1, &ask.2, probe);
                        let _ = tx.send((ask, up));
                    });
                }
            }
            while !asking.is_empty() {
                let left = until.saturating_duration_since(std::time::Instant::now());
                let Ok((asked, up)) = answers.recv_timeout(left) else {
                    break;
                };
                asking.retain(|a| *a != asked);
                if up {
                    return at.iter().map(|a| *a == asked).collect();
                }
            }
            vec![false; at.len()]
        },
        packet: &mut || crate::wol::wake(&host.mac, last_ip),
        elapsed: &|| started.elapsed(),
        sleep: &mut std::thread::sleep,
    };
    wake_on(host, record, io, &mut each)
}

/// What a wake wait reaches outside itself: the host, the magic packet and the clock.
/// [`wake_and_wait_with`] hands in the real ones; the test of its timing hands in a script.
#[cfg(not(target_family = "wasm"))]
struct WakeIo<'o> {
    advert: &'o mut dyn FnMut() -> Option<(String, u16)>,
    /// Whether the host of this pin answers at each `(addr, port, pin)`.
    probe: &'o mut dyn FnMut(Vec<(String, u16, String)>) -> Vec<bool>,
    packet: &'o mut dyn FnMut(),
    /// How long the wait has run.
    elapsed: &'o dyn Fn() -> Duration,
    sleep: &'o mut dyn FnMut(Duration),
}

/// [`wake_and_wait_with`] over `io`.
#[cfg(not(target_family = "wasm"))]
fn wake_on(
    host: &HostTarget,
    record: Option<&KnownHost>,
    io: WakeIo<'_>,
    each: &mut dyn FnMut(&WakeTick) -> bool,
) -> Woken {
    let fp = host.pin_or_empty();
    let mut advert = None;
    let mut wait = WakeWait::new();
    loop {
        advert = (io.advert)().or(advert);
        let asks = wake_asks(host, record, advert.clone());
        let probes = asks
            .iter()
            .map(|(a, p)| (a.clone(), *p, fp.to_string()))
            .collect();
        let at = woken_at(&asks, &(io.probe)(probes));
        let tick = wait.tick(at.is_some());
        if !each(&tick) {
            return Woken::Stopped;
        }
        if tick.send_packet {
            (io.packet)();
        }
        if let Some((addr, port)) = at {
            let mut at = host.clone();
            (at.addr, at.port) = (addr, port);
            return Woken::At(at);
        }
        if tick.outcome == Some(WakeOutcome::TimedOut) {
            return Woken::TimedOut;
        }
        (io.sleep)(wait.rest((io.elapsed)()));
    }
}

/// How a connect finished. Front-ends map this onto their own surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectOutcome {
    /// Stream ended cleanly. `Some` is the host's stated reason.
    Ended(Option<String>),
    ConnectFailed(String),
    /// The host answered and refused, saying why. Never a wake.
    Refused {
        msg: String,
        reason: punktfunk_core::reject::RejectReason,
    },
    /// The invite led to no host. `msg` says what to do, so it stands alone.
    JoinFailed {
        msg: String,
        why: InviteError,
    },
    /// No pin, or the pin no longer matches. Never retried silently.
    TrustRejected(String),
    /// The session died without a contract line. `-1` = no exit code (a Unix signal).
    RendererFailed {
        code: i32,
    },
    /// Our own kill: Disconnect or a cancelled request.
    Cancelled,
}

impl ConnectOutcome {
    /// Classify a session exit: its code, the `error`/`ended` lines it spoke, and whether
    /// we killed it. A contract line says more than a code. `cancelled` covers whatever
    /// code our kill leaves: `-1` from a Unix signal, `1` from Windows' TerminateProcess.
    pub fn from_exit(
        code: i32,
        error: Option<SessionError>,
        ended: Option<String>,
        cancelled: bool,
    ) -> ConnectOutcome {
        match (code, error) {
            (
                _,
                Some(SessionError {
                    msg,
                    invite: Some(why),
                    ..
                }),
            ) => ConnectOutcome::JoinFailed { msg, why },
            (_, Some(e)) if e.trust_rejected => ConnectOutcome::TrustRejected(e.msg),
            (
                _,
                Some(SessionError {
                    msg,
                    refused: Some(reason),
                    ..
                }),
            ) => ConnectOutcome::Refused { msg, reason },
            (_, Some(e)) => ConnectOutcome::ConnectFailed(e.msg),
            (0, None) => ConnectOutcome::Ended(ended),
            _ if cancelled => ConnectOutcome::Cancelled,
            (code, None) => ConnectOutcome::RendererFailed { code },
        }
    }

    /// Whether another join with the same invite, app and server can end differently.
    fn joins_again(&self) -> bool {
        use punktfunk_core::reject::RejectReason as R;
        match self {
            ConnectOutcome::JoinFailed { why, .. } => !matches!(
                why,
                InviteError::Ended | InviteError::AppOutdated | InviteError::ServerOutdated
            ),
            // A host remembers for the whole invite that it declined this device.
            ConnectOutcome::Refused { reason, .. } => !matches!(
                reason,
                R::Denied
                    | R::WireVersionMismatch
                    | R::HostNeedsUpdate
                    | R::AccessExpired
                    | R::PairAgain
            ),
            ConnectOutcome::TrustRejected(_) => false,
            _ => true,
        }
    }

    /// Whether the dial-first wake fallback runs: the dial failed, or the session died
    /// without a word. A trust rejection means the host answered; `-1` is a system kill.
    pub fn warrants_wake(&self) -> bool {
        match self {
            ConnectOutcome::ConnectFailed(_) => true,
            ConnectOutcome::RendererFailed { code } => *code != -1,
            _ => false,
        }
    }

    /// What a controller-interface exit shows on the host list. `None` after a quit or our own
    /// kill, else the line it ended on. One that said nothing shows a plain line that points at
    /// `log`, the client log's path; its exit code goes to the log, not to the screen.
    pub fn console_banner(&self, log: Option<&str>) -> Option<String> {
        use pf_l10n::client as m;
        match self {
            ConnectOutcome::Ended(None) | ConnectOutcome::Cancelled => None,
            ConnectOutcome::TrustRejected(msg)
            | ConnectOutcome::ConnectFailed(msg)
            | ConnectOutcome::JoinFailed { msg, .. }
            | ConnectOutcome::Refused { msg, .. }
            | ConnectOutcome::Ended(Some(msg)) => Some(msg.clone()),
            ConnectOutcome::RendererFailed { code: -1 } => {
                Some(pf_l10n::client::dial_console_killed().into())
            }
            ConnectOutcome::RendererFailed { code } => {
                tracing::warn!(code, how = ?ExitHow::of(*code), "controller interface did not start");
                Some(match log {
                    Some(log) => m::dial_console_not_started_log(log),
                    None => m::dial_console_not_started().into(),
                })
            }
        }
    }

    /// The banner for a session that died without a contract line: a missing runtime, a
    /// crash, or the wrong binary. `log` is the path of the log that holds the cause, `None`
    /// for a shell that writes none.
    pub fn died_banner(code: i32, log: Option<&str>) -> String {
        use pf_l10n::client as m;
        match (ExitHow::of(code), log) {
            (ExitHow::AccessViolation, Some(log)) => m::dial_session_access_violation(log),
            (ExitHow::AccessViolation, None) => m::dial_session_access_violation_no_path().into(),
            (ExitHow::Exception(hex), Some(log)) => m::dial_session_exception(hex, log),
            (ExitHow::Exception(hex), None) => m::dial_session_exception_no_path(hex),
            (ExitHow::Code, Some(log)) => m::dial_session_exit_code(code, log),
            (ExitHow::Code, None) => m::dial_session_exit_code_no_path(code),
        }
    }
}

/// How a session that died silently went, for a banner. An NTSTATUS crash reads in hex, the
/// form the Event Log and the crash filter use.
#[derive(Debug, PartialEq, Eq)]
enum ExitHow {
    AccessViolation,
    Exception(String),
    Code,
}

impl ExitHow {
    fn of(code: i32) -> ExitHow {
        match code as u32 {
            0xC000_0005 => ExitHow::AccessViolation,
            c if code < 0 => ExitHow::Exception(format!("0x{c:08X}")),
            _ => ExitHow::Code,
        }
    }
}

/// The session's terminal `{"error": …}` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionError {
    pub msg: String,
    /// No pin, or the pin no longer matches.
    pub trust_rejected: bool,
    /// The host's typed refusal (`"refused": "<token>"`). A token this build doesn't know
    /// reads as `None`, an untyped failure.
    pub refused: Option<punktfunk_core::reject::RejectReason>,
    /// Why the invite led to no host (`"invite": "<token>"`), read as `refused` is.
    pub invite: Option<InviteError>,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn host(name: &str, addr: &str, id: &str, fp: &str) -> KnownHost {
        KnownHost {
            name: name.into(),
            addr: addr.into(),
            port: 9777,
            fp_hex: fp.into(),
            paired: true,
            mac: vec!["aa:bb:cc:dd:ee:ff".into()],
            id: Some(id.into()),
            ..Default::default()
        }
    }

    /// The key a host's card, its presence and its connect go by, for every shape a host comes
    /// in: the pin, else `addr:port`, and a pinned-preset card's preset past a NUL
    /// (`clients/shared/console-vectors.json`). A key a console command carries back names its
    /// record: the pin, else the placeholder at that address, never another pin saved there
    /// (2baeaf8, 75accd5, a2f891e).
    #[test]
    fn card_key_table() {
        use punktfunk_core::discovery::DiscoveredHost;
        let (pin, other) = ("ab".repeat(32), "cd".repeat(32));
        let desk = host("Desk", "10.0.0.2", "1", &pin);
        let typed = host("Typed", "10.0.0.2", "2", "");
        let known = KnownHosts {
            hosts: vec![
                desk.clone(),
                typed.clone(),
                host("Den", "10.0.0.3", "3", &other),
            ],
        };
        let advert = |fp: &str| DiscoveredHost {
            fp_hex: fp.into(),
            ..crate::host_list::tests::host("den", "den.local.", "10.0.0.5")
        };
        let card = |h: &KnownHost| CardKey::of_target(&HostTarget::from(h));
        let of_target = |t: HostTarget| CardKey::of_target(&t);
        let night = format!("{pin}\u{0}night");
        for (shape, got, want) in [
            ("pinned record", desk.card_key(), pin.as_str()),
            ("unpinned record", typed.card_key(), "10.0.0.2:9777"),
            ("saved card", card(&desk), pin.as_str()),
            ("unpinned card", card(&typed), "10.0.0.2:9777"),
            ("advert", of_target(HostTarget::advert(&advert(&pin))), &pin),
            (
                "advert, no pin",
                of_target(HostTarget::advert(&advert(""))),
                "10.0.0.5:9777",
            ),
            (
                "typed",
                of_target(HostTarget::typed("".into(), "10.0.0.9".into(), 9777)),
                "10.0.0.9:9777",
            ),
            (
                "advert's own",
                CardKey::of_advert(&advert(&pin)),
                pin.as_str(),
            ),
            (
                "advert's own, no pin",
                CardKey::of_advert(&advert("")),
                "10.0.0.5:9777",
            ),
            (
                "pinned-preset card",
                desk.card_key().pinned("night"),
                &night,
            ),
        ] {
            assert_eq!(got.as_str(), want, "{shape}");
        }
        let raw = include_str!("../../../../clients/shared/console-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        for case in file["pinned_key"].as_array().expect("pinned_key cases") {
            let s = |k: &str| case[k].as_str().expect("a string");
            assert_eq!(
                CardKey::parse(s("host")).pinned(s("preset")).as_str(),
                s("key")
            );
        }

        for (key, want) in [
            (desk.card_key(), Some(0)),
            (typed.card_key(), Some(1)),
            (CardKey::parse(&other).pinned("night"), Some(2)),
            (CardKey::parse("10.0.0.3:9777"), None), // a pin is saved there, no placeholder
            (CardKey::parse(&"ef".repeat(32)), None),
        ] {
            let back = CardKey::parse(key.as_str());
            assert_eq!(known.index_of_key(&back), want, "{key:?}");
        }
    }

    /// `clients/shared/trust-route-vectors.json`, which the Android client replays too.
    #[test]
    fn trust_route_follows_the_shared_vectors() {
        let raw = include_str!("../../../../clients/shared/trust-route-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).unwrap();
        let s = |v: &serde_json::Value| v.as_str().unwrap().to_string();
        let known = KnownHosts {
            hosts: (file["saved"].as_array().unwrap().iter().enumerate())
                .map(|(i, h)| host(&s(&h["name"]), &s(&h["addr"]), &i.to_string(), &s(&h["fp"])))
                .collect(),
        };
        for case in file["cases"].as_array().unwrap() {
            let fp = case["fp"].as_str().map(str::to_string);
            let want = match case["route"].as_str().unwrap() {
                "pinned" => TrustRoute::Pinned(fp.unwrap()),
                "changed" => TrustRoute::FingerprintChanged,
                "offer_tofu" => TrustRoute::OfferTofu(fp.unwrap()),
                "needs_pairing" => TrustRoute::NeedsPairing,
                other => panic!("unknown route {other}"),
            };
            let optional = case["pair_optional"].as_bool().unwrap();
            let got = trust_route(
                &known,
                case["advert"].as_str(),
                &s(&case["addr"]),
                9777,
                optional,
            );
            assert_eq!(got, want, "{}", case["name"]);
        }
    }

    /// Whether a pairing surface may send a request for access, by route and host
    /// ([`TrustRoute::offers_request`]): a host without a pin that parses pairs by PIN
    /// (120f6dd188), so does one without an ML-DSA-87 fingerprint, which a request would end in
    /// a refusal at, and a changed fingerprint pairs by PIN alone (ddb45b6380). The GTK shell
    /// reads the rule in its dialog for a host that needs pairing, the only one with a request.
    /// The WinUI pair page reads it where its opener hands it on (`connect_steps_table`). The
    /// console's pair screen offers one for any pin, after a changed fingerprint too.
    #[test]
    fn pairing_offer_table() {
        use TrustRoute::*;
        let pin = "ab".repeat(32);
        let on_mldsa87 = |h: KnownHost| HostTarget {
            pq: Some([7; 32]),
            ..HostTarget::from(&h)
        };
        let desk = on_mldsa87(host("Desk", "10.0.0.2", "1", &pin));
        let odd = on_mldsa87(host("Odd", "10.0.0.4", "4", "zz"));
        let older = HostTarget::from(&host("Older", "10.0.0.5", "5", &pin));
        let typed = HostTarget::typed("".into(), "10.0.0.2".into(), 9777);
        // The rule, then the formula each surface reads: GTK, WinUI, the console.
        let offers: [fn(&TrustRoute, &HostTarget) -> bool; 4] = [
            |r, t| r.offers_request(t),
            |r, t| *r == NeedsPairing && r.offers_request(t),
            |r, t| r.offers_request(t),
            |_, t| !t.pin_or_empty().is_empty(),
        ];
        const T: bool = true;
        const F: bool = false;
        let (pinned, tofu) = (Pinned(pin.clone()), OfferTofu(pin.clone()));
        for (case, route, target, want) in [
            ("paired again", pinned.clone(), &desk, [T, F, T, T]),
            ("changed", FingerprintChanged, &desk, [F, F, F, T]),
            ("first-use trust", tofu, &desk, [T, F, T, T]),
            ("needs pairing", NeedsPairing, &desk, [T, T, T, T]),
            ("typed", NeedsPairing, &typed, [F, F, F, F]),
            ("typed, pinned there", pinned, &typed, [F, F, F, F]),
            ("unparseable pin", NeedsPairing, &odd, [F, F, F, T]),
            ("no ML-DSA-87 pin", NeedsPairing, &older, [F, F, F, T]),
        ] {
            let got = offers.map(|offers| offers(&route, target));
            assert_eq!(got, want, "{case}: rule, GTK, WinUI, console");
        }
    }

    /// Every exit routes one way on every shell: a rejected pin always repairs, a profile
    /// refusal redials once, a locked profile prompts, and only an armed dial that failed wakes.
    #[test]
    fn exit_route_decides_once_for_every_shell() {
        use punktfunk_core::reject::RejectReason as R;
        use ConnectOutcome as O;
        use ExitRoute::*;
        let refused = |reason| O::Refused {
            msg: "no".into(),
            reason,
        };
        let banner = |s: &str| Banner(s.into());
        let died = Banner(O::died_banner(1, Some("the client log")));
        let changed = Repair(pf_l10n::client::dial_fingerprint_changed().into());
        let redial = RedialProfile {
            id: "kid".into(),
            msg: "no".into(),
        };
        let unlock = Unlock {
            id: "kid".into(),
            error: Some("no".into()),
            sent: false,
        };
        for (outcome, tofu, retry, armed, want) in [
            (O::Ended(None), false, None, true, Silent),
            (O::Cancelled, false, None, true, Silent),
            (
                O::Ended(Some("bye".into())),
                false,
                None,
                false,
                banner("bye"),
            ),
            (
                O::TrustRejected("pin".into()),
                true,
                None,
                false,
                Repair("pin".into()),
            ),
            (O::TrustRejected("pin".into()), false, None, true, changed),
            (
                refused(R::PairAgain),
                false,
                None,
                true,
                Repair("no".into()),
            ),
            (refused(R::ProfileUnknown), false, Some("kid"), true, redial),
            (
                refused(R::ProfileUnknown),
                false,
                None,
                false,
                ForgetProfileThen("no".into()),
            ),
            (refused(R::Busy), false, Some("kid"), true, banner("no")),
            (
                refused(R::ProfileLocked),
                false,
                Some("kid"),
                true,
                unlock.clone(),
            ),
            (refused(R::ProfileLocked), false, None, false, banner("no")),
            (O::ConnectFailed("gone".into()), false, None, true, Wake),
            (
                O::ConnectFailed("gone".into()),
                false,
                None,
                false,
                banner("Couldn't connect — gone"),
            ),
            (O::RendererFailed { code: 1 }, false, None, true, Wake),
            (O::RendererFailed { code: 1 }, false, None, false, died),
            (
                O::RendererFailed { code: -1 },
                false,
                None,
                true,
                banner("The system ended the stream — this device may be low on memory"),
            ),
        ] {
            let got = exit_route(
                &outcome,
                tofu,
                retry,
                false,
                false,
                armed,
                Some("the client log"),
            );
            assert_eq!(
                got, want,
                "{outcome:?}, tofu {tofu}, retry {retry:?}, armed {armed}"
            );
        }
        assert_eq!(
            O::died_banner(1, Some("C:\\logs\\client.log")),
            "The stream didn't start \u{2014} punktfunk-session exited with code 1. Check C:\\logs\\client.log."
        );
    }

    /// An armed wake counts for the host it went out to, until a session answers or any
    /// session exits. What a dial named is read at its own exit and at no later one.
    #[test]
    fn a_connect_attempt_reads_its_own_exit() {
        use punktfunk_core::reject::RejectReason as R;
        use ExitRoute::*;
        let at = |fp: &str, addr: &str| HostTarget::typed("".into(), addr.into(), 9777).dialing(fp);
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let (desk, typed) = (at(&a, "10.0.0.2"), at("", "10.0.0.2"));
        let failed = ConnectOutcome::ConnectFailed("gone".into());
        let banner = Banner("Couldn't connect — gone".into());
        for (armed, ready, exiting, want) in [
            (Some(&desk), false, at(&a, "10.0.0.2"), Wake),
            (Some(&desk), false, at(&a, "10.0.0.9"), Wake), // its pin, on a new lease
            (Some(&desk), false, at(&b, "10.0.0.2"), banner.clone()), // another host there
            (Some(&desk), false, at("", "10.0.0.2"), Wake), // one side has no pin: the address
            (Some(&typed), false, at(&a, "10.0.0.2"), Wake),
            (Some(&desk), false, at("", "10.0.0.9"), banner.clone()),
            (Some(&desk), true, at(&a, "10.0.0.2"), banner.clone()), // it answered
            (None, false, at(&a, "10.0.0.2"), banner.clone()),
        ] {
            let mut attempt = ConnectAttempt::default();
            if let Some(host) = armed {
                attempt.arm_wake(host);
            }
            attempt.dial(false, None, false, false);
            if ready {
                assert!(!attempt.on_ready());
            }
            let got = attempt.on_exit(&exiting, &failed, Some("the client log"));
            assert_eq!(got, want, "armed {armed:?}, ready {ready}, {exiting:?}");
            // The wake is spent on any exit, another host's included.
            assert_eq!(attempt, ConnectAttempt::default());
        }

        let refused = ConnectOutcome::Refused {
            msg: "no".into(),
            reason: R::ProfileUnknown,
        };
        let rejected = ConnectOutcome::TrustRejected("pin".into());
        let again = RedialProfile {
            id: "kid".into(),
            msg: "no".into(),
        };
        let (changed, forget) = (
            Repair(pf_l10n::client::dial_fingerprint_changed().into()),
            ForgetProfileThen("no".into()),
        );
        // A locked profile prompts again on the retry too, and the stand-in line says nothing.
        let locked = ConnectOutcome::Refused {
            msg: crate::trust::connect_reject_message(R::ProfileLocked),
            reason: R::ProfileLocked,
        };
        let prompt = Unlock {
            id: "kid".into(),
            error: None,
            sent: false,
        };
        for (tofu, profile, redial, outcome, want) in [
            (true, None, false, &rejected, Repair("pin".into())),
            (false, None, false, &rejected, changed),
            (false, Some("kid"), false, &refused, again),
            (false, Some("kid"), true, &refused, forget),
            (false, Some("kid"), true, &locked, prompt),
        ] {
            let mut attempt = ConnectAttempt::default();
            attempt.dial(tofu, profile, redial, false);
            assert_eq!(attempt.on_ready(), tofu);
            let got = attempt.on_exit(&desk, outcome, Some("the client log"));
            assert_eq!(got, want, "tofu {tofu}, {profile:?}, redial {redial}");
            assert_eq!(attempt, ConnectAttempt::default());
        }
    }

    /// An unlock dial's `Pending` is its desktop starting. A refusal before the stream came
    /// up refused that unlock; after it, it met a redial that carried none.
    #[test]
    fn an_unlock_dial_waits_for_its_desktop_and_knows_what_was_refused() {
        use crate::unlock::Pending;
        use punktfunk_core::reject::RejectReason as R;
        let locked = ConnectOutcome::Refused {
            msg: "Wrong password.".into(),
            reason: R::ProfileLocked,
        };
        let host = HostTarget::default();
        for (unlock, ready, pending, sent) in [
            (true, false, Pending::Starting, true),
            (true, true, Pending::Approval, false),
            (false, false, Pending::Approval, false),
        ] {
            let mut attempt = ConnectAttempt::default();
            attempt.dial(false, Some("kid"), false, unlock);
            if ready {
                attempt.on_ready();
            }
            assert_eq!(
                attempt.on_pending(),
                pending,
                "unlock {unlock}, ready {ready}"
            );
            let want = ExitRoute::Unlock {
                id: "kid".into(),
                error: Some("Wrong password.".into()),
                sent,
            };
            assert_eq!(attempt.on_exit(&host, &locked, Some("log")), want);
        }
    }

    /// The fingerprint to compare is that of the certificate the dial holds the host to. A forged
    /// advert with a genuine host's name shows its own.
    #[test]
    fn the_shown_fingerprint_is_the_held_one() {
        let (name, pq) = ("ab".repeat(32), "09".repeat(32));
        let advert = |pq: &str| {
            HostTarget::advert(&DiscoveredHost {
                fp_hex: name.clone(),
                pq_hex: pq.into(),
                ..crate::host_list::tests::host("den", "den.local.", "10.0.0.9")
            })
        };
        assert_eq!(advert(&pq).shown_fp(), pq);
        assert_eq!(advert("").shown_fp(), name);
        let mut saved = host("Desk", "10.0.0.2", "1", &name);
        assert_eq!(HostTarget::from(&saved).shown_fp(), name);
        saved.pq_pin = "07".repeat(32);
        assert_eq!(HostTarget::from(&saved).shown_fp(), saved.pq_pin);
    }

    /// One connect from its click to its exit: a row per start, gate, pairing, exit and
    /// re-entry. Where the shells compose a step differently, a row holds each shell's answer:
    /// GTK, then WinUI.
    #[test]
    fn connect_steps_table() {
        use punktfunk_core::reject::RejectReason as R;
        use ExitRoute::*;
        let (pin, other) = ("ab".repeat(32), "cd".repeat(32));
        let mut desk = host("Desk", "10.0.0.2", "1", &pin);
        desk.pq_pin = "07".repeat(32);
        let known = KnownHosts {
            hosts: vec![desk.clone(), host("Bare", "10.0.0.3", "2", "")],
        };
        let advert = |fp: &str, addr: &str| {
            HostTarget::advert(&DiscoveredHost {
                fp_hex: fp.into(),
                pq_hex: "09".repeat(32),
                ..crate::host_list::tests::host("den", "den.local.", addr)
            })
        };
        let card = || ConnectRequest {
            host: HostTarget::from(&desk),
            ..ConnectRequest::default()
        };
        let titled = ConnectRequest {
            launch: Some("steam:570".into()),
            preset: Some("night".into()),
            profile: Some("kid".into()),
            ..card()
        };
        let link = ConnectRequest {
            host: advert(&other, "10.0.0.9"),
            from_link: true,
            ..titled.clone()
        };
        let failed = ConnectOutcome::ConnectFailed("gone".into());
        let banner = Banner("Couldn't connect — gone".into());
        let fail = |c: &mut Connect| {
            c.dial(&pin, false, WhoPlays::default());
            c.on_exit(&failed, None)
        };

        // A click wakes first only a host its caller reads as asleep, with a MAC and auto-wake
        // on. The start screen and a shelf read every host as asleep, so the MAC decides here.
        for (case, asleep, auto_wake, mac, wakes, exit) in [
            ("asleep", true, true, true, true, Wake),
            ("auto-wake off", true, false, true, false, banner.clone()),
            ("awake", false, true, true, false, banner.clone()),
            ("no MAC", true, true, false, false, banner.clone()),
        ] {
            let mut req = card();
            if !mac {
                req.host.mac.clear();
            }
            let mut c = Connect::start(req, asleep, auto_wake);
            assert_eq!((c.wakes_first(), fail(&mut c)), (wakes, exit), "{case}");
        }

        // The gate: a stored pin dials, a new fingerprint where another is pinned pairs by PIN
        // alone (ddb45b6380), and a host without a pin that parses is offered no request
        // (120f6dd188).
        let typed = |addr: &str| HostTarget::typed("".into(), addr.into(), 9777);
        let bare = HostTarget::from(&known.hosts[1]);
        let pair = |changed, request| Gate::Pair { changed, request };
        let dial = |fp: &str| Gate::Dial { fp_hex: fp.into() };
        let tofu = Gate::Tofu {
            fp_hex: other.clone(),
        };
        for (case, host, optional, want) in [
            ("saved", HostTarget::from(&desk), false, dial(&pin)),
            (
                "changed",
                advert(&other, "10.0.0.2"),
                true,
                pair(true, false),
            ),
            ("first-use trust", advert(&other, "10.0.0.9"), true, tofu),
            (
                "needs pairing",
                advert(&other, "10.0.0.9"),
                false,
                pair(false, true),
            ),
            ("saved without a pin", bare, true, pair(false, false)),
            ("typed, pinned there", typed("10.0.0.2"), false, dial(&pin)),
            ("typed", typed("10.0.0.9"), false, pair(false, false)),
        ] {
            let req = ConnectRequest {
                host,
                pair_optional: optional,
                ..ConnectRequest::default()
            };
            assert_eq!(
                Connect::start(req, false, true).gate(&known),
                want,
                "{case}"
            );
        }

        // A pairing that held: a link's connect dials with its title, preset and profile
        // (91e161e6af, 82dbfe9b66), a card's goes back to the hosts. Both shells ask who plays
        // before that dial, as before the gate's own.
        #[derive(Debug, PartialEq)]
        enum Then {
            Ask,
            Hosts,
        }
        let shells: [fn(&Gate, &ConnectRequest) -> Then; 2] = [
            |g, _| match g {
                Gate::Dial { .. } => Then::Ask,
                _ => Then::Hosts,
            },
            |g, _| match g {
                Gate::Dial { .. } => Then::Ask,
                _ => Then::Hosts,
            },
        ];
        for (case, req, want, then) in [
            (
                "a link's",
                link.clone(),
                dial(&other),
                [Then::Ask, Then::Ask],
            ),
            (
                "a card's",
                titled.clone(),
                Gate::Home,
                [Then::Hosts, Then::Hosts],
            ),
        ] {
            let mut c = Connect::start(req.clone(), false, true);
            let got = c.paired(&other);
            assert_eq!(shells.map(|s| s(&got, c.request())), then, "{case}");
            assert_eq!(got, want, "{case}");
            let spec = c.dial(&other, false, WhoPlays::default());
            assert_eq!(spec.req, req, "{case}: the request rides the pairing");
        }

        // A refusal never wakes (76994d2b9c). A rejected pin repairs, a first-use one with the
        // session's own line (2ddc1f3c74). A ready session answered, so it never wakes after.
        let refused = |reason| ConnectOutcome::Refused {
            msg: "no".into(),
            reason,
        };
        let rejected = ConnectOutcome::TrustRejected("pin".into());
        for (case, tofu, ready, outcome, want) in [
            (
                "refused",
                false,
                false,
                refused(R::Busy),
                Banner("no".into()),
            ),
            (
                "first-use pin rejected",
                true,
                false,
                rejected,
                Repair("pin".into()),
            ),
            ("answered", false, true, failed.clone(), banner.clone()),
        ] {
            let mut c = Connect::start(card(), true, true);
            c.dial(&pin, tofu, WhoPlays::default());
            if ready {
                assert_eq!(c.on_ready(), None, "{case}: a stored pin is saved already");
            }
            assert_eq!(c.on_exit(&outcome, None), want, "{case}");
        }
        let mut c = Connect::start(link.clone(), false, true);
        c.dial(&other, true, WhoPlays::default());
        assert_eq!(
            c.on_ready(),
            Some(link.host.dialing(&other)),
            "saved once ready"
        );

        // A woken host dials at the address it answered at, with the title, preset and profile
        // intact (74e310100f), and the wake is spent.
        let mut c = Connect::start(titled.clone(), true, true);
        assert_eq!(fail(&mut c), Wake);
        let at = HostTarget {
            addr: "10.0.0.9".into(),
            ..titled.host.clone()
        };
        c.woken(at.clone());
        let woken = ConnectRequest {
            host: at,
            ..titled.clone()
        };
        assert_eq!(c.request(), &woken);
        assert_eq!(c.gate(&known), dial(&pin));
        assert_eq!(fail(&mut c), banner, "one wake per click");

        // A profile refused as unknown redials once; our own kill of that redial ends it
        // (1b06f57).
        let mut c = Connect::start(card(), false, true);
        let kid = || Some(Some("kid".to_string()));
        c.dial(
            &pin,
            false,
            WhoPlays {
                profile: kid(),
                ..WhoPlays::default()
            },
        );
        let again = RedialProfile {
            id: "kid".into(),
            msg: "no".into(),
        };
        assert_eq!(c.on_exit(&refused(R::ProfileUnknown), None), again);
        let redial = WhoPlays {
            profile: kid(),
            redial: true,
            ..WhoPlays::default()
        };
        c.dial(&pin, false, redial);
        assert_eq!(c.on_exit(&ConnectOutcome::Cancelled, None), Silent);

        // A click armed a wake and its dialog was cancelled. In both shells the card's next
        // click starts a connect of its own, so its failed dial wakes nothing.
        let next_click: [fn(Connect, ConnectRequest) -> Connect; 2] = [
            |_, req| Connect::start(req, false, true),
            |_, req| Connect::start(req, false, true),
        ];
        let got = next_click.map(|click| {
            let earlier = Connect::start(card(), true, true);
            fail(&mut click(earlier, card()))
        });
        assert_eq!(got, [banner.clone(), banner.clone()], "GTK, WinUI");

        // What a pairing surface offers beside the PIN where it opens outside the gate. GTK
        // offers a PIN alone. The WinUI pair page offers what its opener hands it: the route's
        // offer on the stored hosts, or none after a refused fingerprint and from Pair with PIN.
        let route = |r: &ConnectRequest| {
            let (h, optional) = (&r.host, r.pair_optional);
            trust_route(&known, h.asked(), &h.addr, h.port, optional).offers_request(h)
        };
        let found = ConnectRequest {
            host: advert(&other, "10.0.0.9"),
            pair_optional: true,
            ..ConnectRequest::default()
        };
        for (case, req, hands_route, want) in [
            ("a refused fingerprint", card(), false, [false, false]),
            ("a host's Pair with PIN", card(), false, [false, false]),
            ("a shelf's Pair again", card(), true, [false, true]),
            ("the Trust page's Use PIN", found, true, [false, true]),
            ("a link", link.clone(), true, [false, true]),
        ] {
            let winui = hands_route && route(&req);
            assert_eq!([false, winui], want, "{case}: GTK, WinUI");
        }
    }

    /// Packet at 0 and every 6 s, presence each second, 90 s of budget, park (not
    /// an error) at the end.
    #[test]
    fn wake_wait_matches_the_reference_cadence() {
        let mut w = WakeWait::new();
        let t = w.tick(false);
        assert!(t.send_packet);
        assert_eq!(t.seconds, 0);
        assert_eq!(t.outcome, None);
        for s in 1..6 {
            let t = w.tick(false);
            assert!(!t.send_packet, "no packet at {s}s");
            assert_eq!(t.seconds, s);
        }
        assert!(w.tick(false).send_packet);
        assert_eq!(w.seconds(), 7);

        let mut w = WakeWait::new();
        w.tick(false);
        let t = w.tick(true);
        assert_eq!(t.outcome, Some(WakeOutcome::Online));

        let mut w = WakeWait::new();
        for _ in 0..WAKE_TIMEOUT_SECS {
            assert_eq!(w.tick(false).outcome, None);
        }
        assert_eq!(w.seconds(), WAKE_TIMEOUT_SECS);
        let t = w.tick(false);
        assert_eq!(t.outcome, Some(WakeOutcome::TimedOut));
        // Parked, not advanced. A host that appears while parked still wins.
        assert_eq!(w.tick(false).outcome, Some(WakeOutcome::TimedOut));
        assert_eq!(w.tick(true).outcome, Some(WakeOutcome::Online));
        w.restart();
        assert_eq!(w.seconds(), 0);
        assert!(w.tick(false).send_packet);
    }

    /// A wait for a host that never answers, on a clock of its own, with each probe `probe` long:
    /// the second every tick shows, when each packet went out and when the wait gave up.
    fn wait_out(probe: Duration) -> (Vec<u64>, Vec<Duration>, Duration) {
        let clock = std::cell::Cell::new(Duration::ZERO);
        let pass = |d| clock.set(clock.get() + d);
        let (mut ticks, mut packets) = (Vec::new(), Vec::new());
        let io = WakeIo {
            advert: &mut || None,
            probe: &mut |at| {
                pass(probe);
                vec![false; at.len()]
            },
            packet: &mut || packets.push(clock.get()),
            elapsed: &|| clock.get(),
            sleep: &mut |d| pass(d),
        };
        let host = HostTarget::typed("".into(), "10.0.0.2".into(), 9777);
        let ended = wake_on(&host, None, io, &mut |tick| {
            ticks.push(tick.seconds);
            true
        });
        assert_eq!(ended, Woken::TimedOut);
        (ticks, packets, clock.get())
    }

    /// A tick stands still for its probe for 900 ms of every second, 91 times, with a packet after
    /// every sixth. Ticks that take 3 s keep the same budget and the same packets, in 31.
    #[test]
    fn a_wake_wait_keeps_its_budget_however_long_a_probe_is() {
        let ms = Duration::from_millis;
        let every_6_s = |from: u64| (0..=15).map(|n| ms(6_000 * n + from)).collect::<Vec<_>>();
        assert_eq!(WAKE_TICK_ASK, ms(900));
        let (ticks, packets, end) = wait_out(WAKE_TICK_ASK);
        assert_eq!(ticks, (0..=90).collect::<Vec<u64>>());
        assert_eq!((packets, end), (every_6_s(900), ms(90_900)));

        let (ticks, packets, end) = wait_out(ms(3_000));
        assert_eq!(ticks, (0..=90).step_by(3).collect::<Vec<u64>>());
        assert_eq!((packets, end), (every_6_s(3_000), ms(93_000)));

        // These ticks miss most seconds a packet is due, and the next tick sends it.
        let (_, packets, _) = wait_out(ms(3_100));
        assert!(packets.windows(2).all(|p| p[1] - p[0] <= ms(9_300)));
    }

    /// `clients/shared/wake-vectors.json`: where a waking host is asked, and where the wait
    /// dials it once it answered as itself.
    #[test]
    fn woken_at_table() {
        let raw = include_str!("../../../../clients/shared/wake-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        let at = |s: &str| -> (String, u16) {
            let (addr, port) = s.rsplit_once(':').expect("addr:port");
            (addr.into(), port.parse().expect("port"))
        };
        let list = |v: &serde_json::Value| -> Vec<(String, u16)> {
            let items = v.as_array().expect("address list");
            items.iter().map(|s| at(s.as_str().unwrap())).collect()
        };
        let cases = file["cases"].as_array().expect("cases");
        assert!(cases.len() >= 6, "the vector file is the contract");
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let (addr, port) = at(case["saved"].as_str().unwrap());
            let host = HostTarget::typed("".into(), addr, port).dialing(&"a".repeat(64));
            let known = case.get("known").map(list).unwrap_or_default();
            let given = |(addr, port)| crate::trust::AddedAddr { addr, port };
            let record = KnownHost {
                fp_hex: "a".repeat(64),
                keep_addr: case["keeps_addr"].as_bool().unwrap(),
                added_addrs: known.into_iter().map(given).collect(),
                ..Default::default()
            };
            let asks = wake_asks(&host, Some(&record), case["advert"].as_str().map(at));
            assert_eq!(asks, list(&case["expect"]["asks"]), "{name} asks");
            let answered = list(&case["answered"]);
            let hits: Vec<bool> = asks.iter().map(|a| answered.contains(a)).collect();
            let dial = case["expect"]["dial"].as_str().map(at);
            assert_eq!(woken_at(&asks, &hits), dial, "{name} dial");
        }
    }

    #[test]
    fn session_exits_classify_once() {
        use ConnectOutcome as O;
        // A contract line says more than a code.
        use punktfunk_core::reject::RejectReason as R;
        let err = |msg: &str, trust_rejected, refused| SessionError {
            msg: msg.into(),
            trust_rejected,
            refused,
            invite: None,
        };
        let trust = O::from_exit(3, Some(err("pin", true, None)), None, false);
        assert_eq!(trust, O::TrustRejected("pin".into()));
        assert!(!trust.warrants_wake(), "the host answered");
        let failed = O::from_exit(2, Some(err("no route", false, None)), None, false);
        assert_eq!(failed, O::ConnectFailed("no route".into()));
        let ended = SessionError {
            invite: Some(InviteError::Ended),
            ..err("Ask for a new one.", false, None)
        };
        let joined = O::from_exit(2, Some(ended), None, false);
        let why = InviteError::Ended;
        let msg = "Ask for a new one.".into();
        assert_eq!(joined, O::JoinFailed { msg, why });
        assert!(!joined.warrants_wake(), "a join has no address to wake");
        assert!(failed.warrants_wake());
        let busy = O::from_exit(2, Some(err("busy", false, Some(R::Busy))), None, false);
        assert_eq!(
            busy,
            O::Refused {
                msg: "busy".into(),
                reason: R::Busy
            }
        );
        assert!(!busy.warrants_wake(), "the host answered");
        assert_eq!(O::from_exit(0, None, None, false), O::Ended(None));
        assert_eq!(
            O::from_exit(0, None, Some("Host ended".into()), false),
            O::Ended(Some("Host ended".into()))
        );
        // Our own kill is silent whatever code it leaves: a Unix signal, or TerminateProcess's 1.
        assert_eq!(O::from_exit(-1, None, None, true), O::Cancelled);
        assert_eq!(O::from_exit(1, None, None, true), O::Cancelled);
        // Anything else that died silently is a failure, never a blank return.
        let crashed = O::from_exit(1, None, None, false);
        assert_eq!(crashed, O::RendererFailed { code: 1 });
        assert!(crashed.warrants_wake());
        assert!(
            !O::RendererFailed { code: -1 }.warrants_wake(),
            "a system kill"
        );
    }

    #[test]
    fn a_silent_death_names_an_ntstatus_in_hex() {
        assert_eq!(ExitHow::of(2), ExitHow::Code);
        assert_eq!(ExitHow::of(-1073741819), ExitHow::AccessViolation);
        let av = ConnectOutcome::died_banner(-1073741819, Some("the log"));
        assert!(av.contains("access violation (0xC0000005)"), "{av}");
        let other = ConnectOutcome::died_banner(0xC000_0409u32 as i32, Some("the log"));
        assert!(other.contains("exception 0xC0000409"), "{other}");
    }

    /// A shell that writes no log has no path to name: the banner says "the app's log".
    #[test]
    fn a_shell_without_a_log_file_names_none() {
        let with = ConnectOutcome::died_banner(2, Some("/tmp/client.log"));
        assert!(with.ends_with("Check /tmp/client.log."), "{with}");
        for code in [2, -1073741819, 0xC000_0409u32 as i32] {
            let bare = ConnectOutcome::died_banner(code, None);
            assert!(bare.ends_with("Check the app's log."), "{bare}");
            let console = ConnectOutcome::RendererFailed { code }.console_banner(None);
            assert!(console.unwrap().ends_with("Check the app's log."));
        }
    }

    /// A yes rides every dial of its connect and ends with the session that answered.
    #[test]
    fn a_take_over_ends_with_its_connect() {
        let row: crate::profiles::ListedProfile = serde_json::from_value(serde_json::json!({
            "id": "kid", "display_name": "Kid",
            "seat": { "state": "occupied", "in_use": { "by": "device", "may_take": true } },
        }))
        .unwrap();
        let mut connect = Connect::start(ConnectRequest::default(), false, false);
        assert!(connect.take_over_question(&row).is_some());
        assert!(!connect.dial("ab", false, WhoPlays::default()).take_over);
        connect.take_over();
        assert_eq!(connect.take_over_question(&row), None, "asked once");
        for _ in 0..2 {
            assert!(connect.dial("ab", false, WhoPlays::default()).take_over);
        }
        connect.on_ready();
        assert!(!connect.dial("ab", false, WhoPlays::default()).take_over);

        let pad = ConnectRequest {
            controller: true,
            ..ConnectRequest::default()
        };
        assert_eq!(
            Connect::start(pad, false, false).take_over_question(&row),
            None
        );
    }

    /// The device that lost its stream reads the host's sentence, and nothing redials: the
    /// close is not `Lost`, and its end is a banner.
    #[test]
    fn a_taken_over_stream_says_who_and_stays_ended() {
        use punktfunk_core::client::{end_class, PunktfunkEndClass, PunktfunkEndReason};
        use punktfunk_core::reject::RejectReason;
        let said = punktfunk_core::quic::Refused {
            code: 0x77,
            reason: "Living room TV took over this profile.".into(),
            reason_id: "close_taken_over_by".into(),
            reason_params: vec![("device".into(), "Living room TV".into())],
        };
        let line = crate::trust::reject_message(RejectReason::TakenOver, Some(&said));
        assert_eq!(line, "Living room TV took over this profile.");
        for reason in [PunktfunkEndReason::Lost, PunktfunkEndReason::HostEnded] {
            let class = end_class(reason, Some(RejectReason::TakenOver));
            assert_eq!(class, PunktfunkEndClass::Rejected);
        }
        let mut attempt = ConnectAttempt::default();
        attempt.arm_wake(&HostTarget::default());
        let ended = ConnectOutcome::Ended(Some(line.clone()));
        assert_eq!(
            attempt.on_exit(&HostTarget::default(), &ended, None),
            ExitRoute::Banner(line)
        );
    }

    /// A join has no PIN to fall back on and no wake. One that never got in says so on a surface
    /// of its own, with a retry where the same invite may still get in. Any later end is the
    /// stream's.
    #[test]
    fn a_failed_join_says_so_and_never_pairs() {
        use punktfunk_core::reject::RejectReason as R;
        use ExitRoute::*;
        let code = "0123456789abcdefghjkmnpqrstvwxyz";
        let url = format!(
            "punktfunk://invite/{code}?server=a.example&pq={}",
            "b1".repeat(32)
        );
        let link = crate::deeplink::parse(&url).unwrap();
        let host = HostTarget::invited(&link, &KnownHosts::default()).unwrap();
        let joined = |why| ConnectOutcome::JoinFailed {
            msg: "no".into(),
            why,
        };
        let refused = |reason| ConnectOutcome::Refused {
            msg: "no".into(),
            reason,
        };
        let not_joined = |again| NotJoined {
            msg: "no".into(),
            again,
        };
        let moved = NotJoined {
            msg: pf_l10n::client::join_identity_changed().into(),
            again: false,
        };
        let late = NotJoined {
            msg: pf_l10n::client::join_not_approved().into(),
            again: true,
        };
        let over = ConnectOutcome::Ended(Some("no".into()));
        for (ready, outcome, want) in [
            (false, joined(InviteError::Gone), not_joined(true)),
            (false, joined(InviteError::NoPath), not_joined(true)),
            (false, joined(InviteError::Ended), not_joined(false)),
            (false, joined(InviteError::AppOutdated), not_joined(false)),
            (false, refused(R::Denied), not_joined(false)),
            (false, refused(R::ApprovalTimeout), late),
            (false, refused(R::WireVersionMismatch), not_joined(false)),
            (false, refused(R::PairAgain), moved.clone()),
            (false, ConnectOutcome::TrustRejected("no".into()), moved),
            (false, refused(R::ProfileLocked), not_joined(true)),
            (
                false,
                refused(R::ProfileUnknown),
                ForgetProfileThen("no".into()),
            ),
            (false, ConnectOutcome::Cancelled, Silent),
            (false, over.clone(), Banner("no".into())),
            (true, joined(InviteError::Gone), Banner("no".into())),
        ] {
            let request = ConnectRequest {
                host: host.clone(),
                ..ConnectRequest::default()
            };
            let mut c = Connect::start(request, true, true);
            let kid = WhoPlays {
                profile: Some(Some("kid".into())),
                ..WhoPlays::default()
            };
            let fp = host.pin().unwrap();
            c.dial(fp, true, kid);
            if ready {
                assert_eq!(c.on_ready(), None, "no pin to trust on first use");
            }
            assert_eq!(
                c.on_exit(&outcome, None),
                want,
                "{outcome:?}, ready {ready}"
            );
        }
    }
}
