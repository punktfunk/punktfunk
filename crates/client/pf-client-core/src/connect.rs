//! The connect decisions every front-end shares, with no process, session pump or cache
//! behind them (`design/client-architecture-split.md`): the key a host's card goes by
//! ([`CardKey`]), the dial target ([`HostTarget`]), what the player asked for and what one dial
//! adds to it ([`ConnectRequest`], [`WhoPlays`]), one connect from its click to its exit
//! ([`Connect`]), the trust gate before a dial ([`trust_route`]), the route after an exit
//! ([`exit_route`]), how a session exit reads
//! ([`ConnectOutcome`]), the wake cadence ([`WakeWait`]) and where a waking host is asked and
//! dialed ([`wake_asks`], [`woken_at`], pinned by `clients/shared/wake-vectors.json`).
//!
//! Portable, so these tables run on every target, the Mac included. `orchestrate` builds the
//! plans, spawns the session and re-exports every item here.

use crate::trust::{same_pin, KnownHost, KnownHosts};
use punktfunk_core::discovery::DiscoveredHost;
use punktfunk_core::quic::v2::msg::ProfileUnlock;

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
    pub mac: Vec<String>,
    pub id: Option<String>,
    /// Management-API port (library), distinct from `port` (QUIC). Carried like `mac`:
    /// a plan-holder has no [`KnownHost`]. `None` = unknown, fall back to
    /// [`crate::library::DEFAULT_MGMT_PORT`].
    pub mgmt_port: Option<u16>,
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

    /// The host an advert names, with its pin, MACs and management port.
    pub fn advert(d: &DiscoveredHost) -> HostTarget {
        HostTarget {
            name: d.name.clone(),
            addr: d.addr.clone(),
            port: d.port,
            asked: Asked::pin_or(&d.fp_hex, Asked::Typed),
            mac: d.mac.clone(),
            id: None,
            mgmt_port: d.mgmt_port,
        }
    }

    /// The host a link claims: its name as claimed, else its address, and the pin the link
    /// expects. A claim is never trusted on its own.
    #[cfg(desktop)]
    pub fn claimed(u: &crate::orchestrate::UnknownHost) -> HostTarget {
        let name = u.name.clone().unwrap_or_else(|| u.addr.clone());
        HostTarget {
            asked: u
                .fp
                .as_deref()
                .map_or(Asked::Typed, |fp| Asked::pin_or(fp, Asked::Card)),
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

    /// The pin to dial with. The session refuses to dial without one.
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

    /// This host's management API as `identity`.
    #[cfg(desktop)]
    pub fn api(&self, identity: &(String, String)) -> crate::library::HostApi {
        crate::library::HostApi::new(
            &self.addr,
            self.mgmt_port.unwrap_or(crate::library::DEFAULT_MGMT_PORT),
            self.port,
            identity,
            self.pin().and_then(crate::trust::parse_hex32),
        )
    }

    /// Whether the saved record this names keeps its address ([`KnownHost::keep_addr`]): a
    /// woken host is then dialed there, not where it advertised from. Reads the store.
    pub fn keeps_addr(&self) -> bool {
        KnownHosts::read()
            .resolve(self.asked(), &self.addr, self.port)
            .is_some_and(|h| h.keep_addr)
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
            mac: h.mac.clone(),
            id: h.id.clone(),
            mgmt_port: h.mgmt_port,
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
    /// A request names the fingerprint the host must show, so a host without one that parses
    /// pairs by PIN. A changed fingerprint may be an impostor and pairs by PIN alone.
    pub fn offers_request(&self, host: &HostTarget) -> bool {
        let parses = host
            .pin()
            .and_then(punktfunk_core::fp::parse_hex32)
            .is_some();
        *self != TrustRoute::FingerprintChanged && parses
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
        ConnectOutcome::Refused { msg, .. } => ExitRoute::Banner(msg.clone()),
        o if wake_armed && o.warrants_wake() => ExitRoute::Wake,
        ConnectOutcome::TrustRejected(msg) if tofu => ExitRoute::Repair(msg.clone()),
        ConnectOutcome::TrustRejected(_) => {
            ExitRoute::Repair(pf_l10n::client::dial_fingerprint_changed().into())
        }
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

/// The facts [`exit_route`] reads for a [`Connect`]: its armed wake and what its last dial
/// named. Our own kill is on the session's [`CancelHandle`](crate::orchestrate::CancelHandle)
/// and reaches [`ConnectAttempt::on_exit`] inside the outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ConnectAttempt {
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
    fn dial(&mut self, tofu: bool, profile: Option<&str>, redial: bool, unlock: bool) {
        self.tofu = tofu;
        self.profile = profile.map(str::to_string);
        self.retried = redial;
        self.unlock = unlock;
    }

    /// The session is streaming, so the host answered and no later exit is the asleep case.
    /// `true`: the dial trusted its pin on first use, and the caller saves it now.
    fn on_ready(&mut self) -> bool {
        self.wake = None;
        self.ready = true;
        self.tofu
    }

    /// What the host holding this dial with `Pending` means ([`crate::unlock::pending`]).
    fn on_pending(&self) -> crate::unlock::Pending {
        crate::unlock::pending(self.unlock && !self.ready)
    }

    /// The session that dialed `host` is gone: where its exit leads. Every exit ends the
    /// attempt. An armed wake counts only for the host it went out to, matched by pin, or by
    /// address when either side has none.
    fn on_exit(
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

/// What a click asks of the network before its gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    Gate,
    /// Send the magic packet, then run the gate. A failed dial falls into the wake wait.
    PacketThenGate,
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
}

impl Connect {
    /// A click. `asleep`: the caller reads the host as asleep. `auto_wake` is the setting, read
    /// now. Asleep with a MAC and auto-wake on, the packet goes first and a failed dial wakes
    /// the host. A host with no MAC has no packet to send, so its failed dial ends as one.
    pub fn start(req: ConnectRequest, asleep: bool, auto_wake: bool) -> (Connect, Start) {
        let mut attempt = ConnectAttempt::default();
        let start = match asleep && auto_wake && !req.host.mac.is_empty() {
            true => {
                attempt.arm_wake(&req.host);
                Start::PacketThenGate
            }
            false => Start::Gate,
        };
        let dialed = req.host.clone();
        (
            Connect {
                req,
                attempt,
                dialed,
            },
            start,
        )
    }

    pub fn request(&self) -> &ConnectRequest {
        &self.req
    }

    /// The trust gate: [`trust_route`], and what its pairing surface may offer.
    pub fn gate(&self, known: &KnownHosts) -> Gate {
        let (host, optional) = (&self.req.host, self.req.pair_optional);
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

    /// A dial of `fp_hex`, the pin the gate settled on. `tofu`: it is an advertised pin.
    pub fn dial(&mut self, fp_hex: &str, tofu: bool, who: WhoPlays) -> DialSpec {
        let profile = who.profile.as_ref().and_then(|p| p.as_deref());
        self.attempt
            .dial(tofu, profile, who.redial, who.unlock.is_some());
        self.dialed = self.req.host.dialing(fp_hex);
        DialSpec {
            req: self.req.clone(),
            fp_hex: fp_hex.to_string(),
            tofu,
            who,
        }
    }

    /// What the host holding this dial with `Pending` means.
    pub fn on_pending(&self) -> crate::unlock::Pending {
        self.attempt.on_pending()
    }

    /// The session is streaming. `Some`: the dial trusted its pin on first use, and the caller
    /// saves this host, pinned, unpaired.
    pub fn on_ready(&mut self) -> Option<HostTarget> {
        self.attempt.on_ready().then(|| self.dialed.clone())
    }

    /// The session is gone: where its exit leads. The dial's facts and the wake go with it.
    pub fn on_exit(&mut self, outcome: &ConnectOutcome, log: Option<&str>) -> ExitRoute {
        self.attempt.on_exit(&self.dialed, outcome, log)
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

/// Wake-and-wait as a one-second step so every front-end drives its own loop
/// and still agrees on the timings — and so the behavior is testable without
/// waiting out [`WAKE_TIMEOUT_SECS`].
#[derive(Clone, Debug)]
pub struct WakeWait {
    elapsed_secs: u64,
    timeout_secs: u64,
    resend_secs: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeTick {
    pub send_packet: bool,
    pub seconds: u64,
    /// `None` = keep waiting (sleep one second, tick again).
    pub outcome: Option<WakeOutcome>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeOutcome {
    Online,
    /// Budget ran out. The UI PARKS (Try again / Cancel); it does not error out —
    /// "didn't wake in time" is often "give it 10 more".
    TimedOut,
}

/// The parked headline on [`WakeOutcome::TimedOut`]: `Desk didn't wake`, above
/// `dial_wake_parked_hint` and Try Again / Cancel. The console's wake card (`pf-console-ui`)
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
        let send_packet = self.elapsed_secs % self.resend_secs == 0;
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

    /// Replay the same wait. "Try again" after a timeout.
    pub fn restart(&mut self) {
        self.elapsed_secs = 0;
    }

    pub fn seconds(&self) -> u64 {
        self.elapsed_secs
    }
}

/// Where a waking host is asked this second: its saved address, then the address its own
/// advert names, unless that is the saved one or the card keeps its address.
pub fn wake_asks(
    host: &HostTarget,
    keeps_addr: bool,
    advert: Option<(String, u16)>,
) -> Vec<(String, u16)> {
    let saved = (host.addr.clone(), host.port);
    let elsewhere = advert.filter(|a| *a != saved && !keeps_addr);
    std::iter::once(saved).chain(elsewhere).collect()
}

/// Where a woken host is dialed: the first address in `asked` where it answered as itself.
/// `answered` holds one reading per asked address.
pub fn woken_at(asked: &[(String, u16)], answered: &[bool]) -> Option<(String, u16)> {
    asked
        .iter()
        .zip(answered)
        .find_map(|(at, &hit)| hit.then(|| at.clone()))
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

    /// A stored pin dials; a new fingerprint where another is pinned asks for a PIN even
    /// under `pair=optional`; a placeholder holds no pin to change.
    #[test]
    fn trust_route_sends_a_changed_fingerprint_to_the_pin() {
        use TrustRoute::*;
        let (desk, other, fresh) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let (desk, other, fresh) = (desk.as_str(), other.as_str(), fresh.as_str());
        let known = KnownHosts {
            hosts: vec![
                host("Desk", "10.0.0.2", "1", desk),
                host("Typed", "10.0.0.3", "2", ""),
            ],
        };
        for (fp, addr, optional, want) in [
            (Some(desk), "10.0.0.2", false, Pinned(desk.into())),
            (Some(desk), "10.0.0.9", false, Pinned(desk.into())), // a moved lease
            (Some(other), "10.0.0.2", true, FingerprintChanged),
            (Some(other), "10.0.0.2", false, FingerprintChanged),
            (Some(fresh), "10.0.0.9", true, OfferTofu(fresh.into())),
            (Some(fresh), "10.0.0.9", false, NeedsPairing),
            (Some(fresh), "10.0.0.3", true, OfferTofu(fresh.into())),
            (Some(fresh), "10.0.0.3", false, NeedsPairing),
            // A card saved without a pin never borrows the one pinned at its address.
            (Some(""), "10.0.0.2", false, NeedsPairing),
            (Some(""), "10.0.0.3", true, NeedsPairing),
            // A typed address takes whatever is pinned there.
            (None, "10.0.0.2", false, Pinned(desk.into())),
            (None, "10.0.0.3", false, NeedsPairing),
            (None, "10.0.0.9", true, NeedsPairing),
        ] {
            let got = trust_route(&known, fp, addr, 9777, optional);
            assert_eq!(got, want, "{fp:?} at {addr}, optional {optional}");
        }
    }

    /// Whether a pairing surface may send a request for access, by route and host
    /// ([`TrustRoute::offers_request`]): a host without a pin that parses pairs by PIN
    /// (120f6dd188), and a changed fingerprint pairs by PIN alone (ddb45b6380). The GTK shell
    /// reads the rule in its dialog for a host that needs pairing, the only one with a request.
    /// The WinUI pair page reads it where its opener hands it on (`connect_steps_table`). The
    /// console's pair screen offers one for any pin, after a changed fingerprint too.
    #[test]
    fn pairing_offer_table() {
        use TrustRoute::*;
        let pin = "ab".repeat(32);
        let desk = HostTarget::from(&host("Desk", "10.0.0.2", "1", &pin));
        let odd = HostTarget::from(&host("Odd", "10.0.0.4", "4", "zz"));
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
                banner("Stream session was killed — out of memory, or stopped by the system"),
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
            "The session didn't start (punktfunk-session exited with code 1). Check C:\\logs\\client.log."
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

    /// One connect from its click to its exit: a row per start, gate, pairing, exit and
    /// re-entry. Where the shells compose a step differently, a row holds each shell's answer:
    /// GTK, then WinUI.
    #[test]
    fn connect_steps_table() {
        use punktfunk_core::reject::RejectReason as R;
        use ExitRoute::*;
        let (pin, other) = ("ab".repeat(32), "cd".repeat(32));
        let desk = host("Desk", "10.0.0.2", "1", &pin);
        let known = KnownHosts {
            hosts: vec![desk.clone(), host("Bare", "10.0.0.3", "2", "")],
        };
        let advert = |fp: &str, addr: &str| {
            HostTarget::advert(&DiscoveredHost {
                fp_hex: fp.into(),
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
        for (case, asleep, auto_wake, mac, start, exit) in [
            ("asleep", true, true, true, Start::PacketThenGate, Wake),
            (
                "auto-wake off",
                true,
                false,
                true,
                Start::Gate,
                banner.clone(),
            ),
            ("awake", false, true, true, Start::Gate, banner.clone()),
            ("no MAC", true, true, false, Start::Gate, banner.clone()),
        ] {
            let mut req = card();
            if !mac {
                req.host.mac.clear();
            }
            let (mut c, got) = Connect::start(req, asleep, auto_wake);
            assert_eq!((got, fail(&mut c)), (start, exit), "{case}");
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
                Connect::start(req, false, true).0.gate(&known),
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
            let mut c = Connect::start(req.clone(), false, true).0;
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
            let mut c = Connect::start(card(), true, true).0;
            c.dial(&pin, tofu, WhoPlays::default());
            if ready {
                assert_eq!(c.on_ready(), None, "{case}: a stored pin is saved already");
            }
            assert_eq!(c.on_exit(&outcome, None), want, "{case}");
        }
        let mut c = Connect::start(link.clone(), false, true).0;
        c.dial(&other, true, WhoPlays::default());
        assert_eq!(
            c.on_ready(),
            Some(link.host.dialing(&other)),
            "saved once ready"
        );

        // A woken host dials at the address it answered at, with the title, preset and profile
        // intact (74e310100f), and the wake is spent.
        let mut c = Connect::start(titled.clone(), true, true).0;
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
        let mut c = Connect::start(card(), false, true).0;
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
            |_, req| Connect::start(req, false, true).0,
            |_, req| Connect::start(req, false, true).0,
        ];
        let got = next_click.map(|click| {
            let earlier = Connect::start(card(), true, true).0;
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

        // Steps the shells still compose apart. GTK asks who plays for any saved pin, WinUI
        // only for a paired record. "Connect with" on a sleeping card wakes it on GTK, never
        // on WinUI. A link's connect repaired after a refused fingerprint goes back to the
        // hosts on GTK and dials on WinUI.
        let unpaired = KnownHost {
            paired: false,
            ..desk.clone()
        };
        let asks = |h: &KnownHost| [true, h.paired];
        assert_eq!(asks(&unpaired), [true, false], "who plays: GTK, WinUI");
        let connect_with = |sleeping: bool| [sleeping, false];
        let starts = connect_with(true).map(|asleep| Connect::start(card(), asleep, true).1);
        assert_eq!(starts, [Start::PacketThenGate, Start::Gate], "Connect with");
        let repaired: [fn(&ConnectRequest) -> ConnectRequest; 2] = [
            |r| ConnectRequest {
                from_link: false,
                ..r.clone()
            },
            |r| r.clone(),
        ];
        let after = repaired.map(|hand| {
            let c = Connect::start(hand(&link), false, true).0;
            c.paired(&other)
        });
        assert_eq!(
            after,
            [Gate::Home, dial(&other)],
            "a link's repair: GTK, WinUI"
        );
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
            let keeps = case["keeps_addr"].as_bool().unwrap();
            let asks = wake_asks(&host, keeps, case["advert"].as_str().map(at));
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
        };
        let trust = O::from_exit(3, Some(err("pin", true, None)), None, false);
        assert_eq!(trust, O::TrustRejected("pin".into()));
        assert!(!trust.warrants_wake(), "the host answered");
        let failed = O::from_exit(2, Some(err("no route", false, None)), None, false);
        assert_eq!(failed, O::ConnectFailed("no route".into()));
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

    /// A shell that writes no log has no path to name: the banner says "the client log".
    #[test]
    fn a_shell_without_a_log_file_names_none() {
        let with = ConnectOutcome::died_banner(2, Some("/tmp/client.log"));
        assert!(with.ends_with("Check /tmp/client.log."), "{with}");
        for code in [2, -1073741819, 0xC000_0409u32 as i32] {
            let bare = ConnectOutcome::died_banner(code, None);
            assert!(bare.ends_with("Check the client log."), "{bare}");
            let console = ConnectOutcome::RendererFailed { code }.console_banner(None);
            assert!(console.unwrap().ends_with("Check the client log."));
        }
    }
}
