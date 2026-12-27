//! How both video planes put a frame on the wire: every packet on one session clock at the
//! rate the link carries.
//!
//! The rate is `R = min(max(f × B, 0.9 L), cap)` ([`rate_bps`]): `B` the stream rate and `f`
//! its factor, `L` the session's link rate ([`LinkRate::resolve`]), `cap` ([`cap_bps`]) the
//! least of a measured `L`, 0.9 × the ports' speed `L_hard` and 0.9 × a pinned stream's link.
//! Packets leave in groups of [`group_bytes`]; a wait under the sleep floor spins, so the
//! clock holds at multi-gigabit rates. `PUNKTFUNK_DELIVERY` is the operator's A/B ([`forced`]).
//!
//! The frame-driven tick wait ([`wait_next_tick`]), `PUNKTFUNK_VIDEO_DROP` and the
//! percentile helper live here too.

use punktfunk_core::abr::record::Runs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A knob read and parsed once per process: one static per call site.
macro_rules! env_once {
    ($ty:ty, $init:expr) => {{
        static CELL: std::sync::OnceLock<$ty> = std::sync::OnceLock::new();
        *CELL.get_or_init(|| $init)
    }};
}

/// How one frame left: its spread and whether the clock held it back, for the
/// `PUNKTFUNK_PERF` histogram and the host timing, and its hand-off to the socket.
pub(crate) struct PaceStat {
    pub(crate) spread_us: u32,
    pub(crate) paced: bool,
    pub(crate) hand_off: HandOff,
}

/// One frame's hand-off to the socket, for the session's record.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct HandOff {
    /// The start of its first send call; `None` for a frame of no packet.
    pub(crate) started: Option<Instant>,
    pub(crate) runs: Runs,
    pub(crate) packets: u32,
    /// Packets of a send call the socket did not take whole.
    pub(crate) refused: u32,
    /// The end of its last send call.
    pub(crate) ended: Option<Instant>,
}

impl HandOff {
    /// Adds one send call of `packets`, of which the socket took `taken`. `clock` is when the
    /// pacer's clock let the call go and the frame's pace in kbps, `None` in a burst. The run ends
    /// where the pause before the call is over twice what the clock asked for.
    pub(crate) fn add(
        &mut self,
        clock: Option<(Instant, u32)>,
        (from, to): (Instant, Instant),
        bytes: usize,
        (packets, taken): (usize, usize),
    ) {
        let goes_on = self.ended.replace(to).is_some_and(|ended| {
            let asked = clock.map_or(Duration::ZERO, |c| c.0.saturating_duration_since(ended));
            from.saturating_duration_since(ended) <= SPIN_FLOOR.max(2 * asked)
        });
        let started = *self.started.get_or_insert(from);
        let us = |at: Instant| at.duration_since(started).as_micros() as u32;
        let pace_kbps = clock.map_or(0, |c| c.1);
        self.runs
            .add(goes_on, (us(from), us(to)), bytes as u32, pace_kbps);
        self.packets += packets as u32;
        self.refused += packets.saturating_sub(taken) as u32;
    }
}

/// The frame interval of every thread that called [`raise_send_thread`], on every OS.
#[cfg(test)]
pub(crate) static RAISED: std::sync::Mutex<Vec<Duration>> = std::sync::Mutex::new(Vec::new());

/// Raise the calling thread, which sends one frame every `frame`, above a game. On macOS it also
/// joins the real-time band, where the pacer's waits end on time.
pub(crate) fn raise_send_thread(frame: Duration) {
    #[cfg(test)]
    RAISED.lock().unwrap_or_else(|e| e.into_inner()).push(frame);
    pf_frame::thread_qos::boost_thread_priority(false);
    pf_frame::thread_qos::raise_to_frame_rate(frame);
}

/// Ceiling on one frame's spread. Past this the send thread is parked too long; the tail is
/// late but still delivered whole.
pub(crate) const MAX_PACE_SPREAD: Duration = Duration::from_millis(100);

/// `L` with no evidence at all: a fifth under 1 GbE.
pub(crate) const FLOOR_KBPS: u32 = 800_000;

/// The smallest group, and the wake shape's first one: one GSO super-packet.
pub(crate) const GROUP_MIN: usize = 16 * 1024;

/// Packets in one group while nothing bounds `R`, and in a burst: one GSO train.
pub(crate) const GROUP_PACKETS: usize = 64;

/// The wake shape's gap after the first group.
pub(crate) const WAKE_GAP: Duration = Duration::from_micros(300);

/// Waits at or over this sleep; shorter ones spin on the send thread.
const SLEEP_FLOOR: Duration = Duration::from_micros(500);

/// Waits under this are not worth a spin: the clock keeps the debt. A pause no longer than this
/// ends no run ([`HandOff`]).
const SPIN_FLOOR: Duration = Duration::from_micros(20);

/// `PUNKTFUNK_PACE_FACTOR`: the multiple of the stream rate a frame may leave at (default 3;
/// the link carries 1× sustained, so a bounded 3× excursion is safe).
pub(crate) fn pace_factor() -> f64 {
    env_once!(
        f64,
        std::env::var("PUNKTFUNK_PACE_FACTOR")
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|f: &f64| f.is_finite() && *f >= 0.0)
            .unwrap_or(3.0)
    )
}

/// How a session's frames leave. `Auto` and `Wake` are what a client asks for; `Burst` and
/// `Smooth` only `PUNKTFUNK_DELIVERY` sets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Shape {
    /// Every group on the clock at `R`.
    #[default]
    Auto = 0,
    /// A [`GROUP_MIN`] first group, a gap, then the rest at `R`: for a receiver that loses the
    /// head of a burst while its adapter wakes.
    Wake = 1,
    /// No clock: every frame at line rate.
    Burst = 2,
    /// [`GROUP_MIN`] groups at `f × B` alone, the link ignored.
    Smooth = 3,
}

impl Shape {
    pub(crate) fn from_u8(v: u8) -> Self {
        match v {
            1 => Shape::Wake,
            2 => Shape::Burst,
            3 => Shape::Smooth,
            _ => Shape::Auto,
        }
    }
}

/// What `PUNKTFUNK_DELIVERY` pins for every session of both planes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Forced {
    Shape(Shape),
    /// `L` held at [`FLOOR_KBPS`] whatever the link says.
    Capped,
}

impl Forced {
    /// The `StreamConfig` byte: `0` none, then auto, wake, burst, smooth, capped.
    pub(crate) fn wire(f: Option<Forced>) -> u8 {
        match f {
            None => 0,
            Some(Forced::Shape(s)) => s as u8 + 1,
            Some(Forced::Capped) => 5,
        }
    }
}

/// `PUNKTFUNK_DELIVERY=auto|wake|burst|capped|smooth`. Unset leaves the shape to the client.
pub(crate) fn forced() -> Option<Forced> {
    env_once!(Option<Forced>, {
        let s = pf_host_config::knob("PUNKTFUNK_DELIVERY");
        let f = s.as_deref().and_then(parse_forced);
        match (&s, f) {
            (Some(_), Some(f)) => {
                tracing::info!(delivery = ?f, "PUNKTFUNK_DELIVERY pins the delivery")
            }
            (Some(s), None) => tracing::warn!(
                value = %s,
                "PUNKTFUNK_DELIVERY not recognised — auto, wake, burst, capped or smooth"
            ),
            (None, _) => {}
        }
        f
    })
}

fn parse_forced(s: &str) -> Option<Forced> {
    Some(match s.trim().to_ascii_lowercase().as_str() {
        "auto" => Forced::Shape(Shape::Auto),
        "wake" => Forced::Shape(Shape::Wake),
        "burst" => Forced::Shape(Shape::Burst),
        "smooth" => Forced::Shape(Shape::Smooth),
        "capped" => Forced::Capped,
        _ => return None,
    })
}

/// What both ends' OS said about their ports, kbps; `0` where it said nothing or the port
/// is not Ethernet. A PHY rate is not a capacity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ports {
    pub(crate) host_kbps: u32,
    pub(crate) client_kbps: u32,
}

impl Ports {
    /// From the host's facts and the client's, each `(iface_kind, link_mbps)`.
    pub(crate) fn of(host: (u8, u32), client: (u8, u32)) -> Ports {
        let wired = |(kind, mbps): (u8, u32)| {
            if kind == punktfunk_core::transport::IFACE_KIND_ETHERNET {
                mbps.saturating_mul(1_000)
            } else {
                0
            }
        };
        Ports {
            host_kbps: wired(host),
            client_kbps: wired(client),
        }
    }

    /// `L_hard`: the slower port either end knows; `0` = none.
    pub(crate) fn hard_kbps(&self) -> u32 {
        match (self.host_kbps, self.client_kbps) {
            (0, c) => c,
            (h, 0) => h,
            (h, c) => h.min(c),
        }
    }
}

/// Where a session's `L` came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// The client's feedback.
    Client,
    /// This host's port, while the client says nothing.
    HostPort,
    /// No evidence: [`FLOOR_KBPS`].
    Floor,
}

/// An unmeasured `L` is refuted by the host's own evidence that the client cannot drain the
/// stream: an IDR storm (three forced IDRs in a row the client asked past), or two report
/// windows running with a frame lost. A window has lost a frame when an RFI ask landed in it,
/// so parity could not repair a frame; a report a window late starts the run over, and a
/// window whose loss sits at the frames' heads is the wake shape's, not the rate's. The first
/// evidence is kept for the session, and the pacer then caps an unmeasured `L` at 1.5 × B
/// ([`cap_bps`]). A measured `L` is never overridden.
#[derive(Debug, Default)]
pub(crate) struct Refutation(std::sync::OnceLock<Evidence>);

/// What raised a [`Refutation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Evidence {
    IdrStorm,
    DeadWindows,
}

impl Evidence {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Evidence::IdrStorm => "idr_storm",
            Evidence::DeadWindows => "dead_windows",
        }
    }
}

impl Refutation {
    /// Keep `why`, unless earlier evidence is kept.
    pub(crate) fn raise(&self, why: Evidence) {
        let _ = self.0.set(why);
    }

    pub(crate) fn evidence(&self) -> Option<Evidence> {
        self.0.get().copied()
    }
}

/// The session's link rate `L`, and the ports' `L_hard` beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinkRate {
    pub(crate) kbps: u32,
    pub(crate) source: Source,
    pub(crate) hard_kbps: u32,
    /// The host refuted this unmeasured `L` ([`Refutation`]).
    pub(crate) refuted: bool,
}

impl LinkRate {
    /// The client measured `L`. It reports the shared [`FLOOR_KBPS`] until it knows anything.
    pub(crate) fn measured(&self) -> bool {
        self.source == Source::Client && self.kbps != FLOOR_KBPS
    }

    /// `L`: the client's report wins and this host's port caps it; with no report the
    /// host's port; with neither [`FLOOR_KBPS`], under the port too. `capped` holds the
    /// floor whatever the evidence.
    pub(crate) fn resolve(reported: Option<u32>, ports: Ports, forced: Option<Forced>) -> Self {
        let under_port = |k: u32| match ports.host_kbps {
            0 => k,
            p => k.min(p),
        };
        let (kbps, source) = match (forced, reported.filter(|&k| k > 0)) {
            (Some(Forced::Capped), _) => (FLOOR_KBPS, Source::Floor),
            (_, Some(k)) => (under_port(k), Source::Client),
            _ if ports.host_kbps > 0 => (ports.host_kbps, Source::HostPort),
            _ => (FLOOR_KBPS, Source::Floor),
        };
        LinkRate {
            kbps,
            source,
            hard_kbps: ports.hard_kbps(),
            refuted: false,
        }
    }
}

/// `R`, bits/s: `min(max(f × B, 0.9 L), cap)` ([`cap_bps`]).
pub(crate) fn rate_bps(bitrate_kbps: u32, link: &LinkRate, pinned_wall: Option<u32>) -> u64 {
    let stream = (f64::from(bitrate_kbps) * 1_000.0 * pace_factor()) as u64;
    stream
        .max(u64::from(link.kbps) * 900)
        .min(cap_bps(bitrate_kbps, link, pinned_wall))
        .max(1)
}

/// The least a measured `L` holds `R` to, as a multiple of the stream's bitrate.
const CAP_STREAM_FACTOR: u64 = 3;
const CAP_STREAM_DIV: u64 = 2;

/// The most `R` may be, bits/s: the `L` the client measured, never under 1.5 × B, or 1.5 × B
/// where the host refuted an unmeasured `L` ([`Refutation`]); then 0.9 `L_hard` (the ports'
/// speed) and 0.9 a pinned stream's proven link ([`pinned_wall`]). The bottleneck drains at
/// `L` however fast a frame leaves. Paced under its own bitrate, a stream delivers only what
/// the pacer lets out, and the next wall reads that. An unmeasured `L` alone caps nothing.
pub(crate) fn cap_bps(bitrate_kbps: u32, link: &LinkRate, pinned_wall: Option<u32>) -> u64 {
    let room = u64::from(bitrate_kbps) * 1_000 * CAP_STREAM_FACTOR / CAP_STREAM_DIV;
    let measured = if link.measured() {
        Some((u64::from(link.kbps) * 1_000).max(room))
    } else {
        link.refuted.then_some(room)
    };
    let hard = [Some(link.hard_kbps), pinned_wall]
        .into_iter()
        .flatten()
        .filter(|&k| k > 0)
        .map(|k| u64::from(k) * 900);
    measured.into_iter().chain(hard).min().unwrap_or(u64::MAX)
}

/// The link a pinned stream proved: the client's report, once the stream fits in 70 % of
/// it. A pinned stream's `f × B` says nothing about the link.
pub(crate) fn pinned_wall(pinned: bool, reported_kbps: u32, bitrate_kbps: u32) -> Option<u32> {
    (pinned && reported_kbps > 0 && u64::from(reported_kbps) * 7 >= u64::from(bitrate_kbps) * 10)
        .then_some(reported_kbps)
}

/// Half a millisecond at `rate_bps`, at least [`GROUP_MIN`]: `G` while nothing bounds `R`,
/// at most [`GROUP_PACKETS`] packets. A link known to carry `R` takes a millisecond with no
/// packet limit ([`Pacer::begin`]).
pub(crate) fn group_bytes(rate_bps: u64) -> usize {
    usize::try_from(rate_bps / 16_000)
        .unwrap_or(usize::MAX)
        .max(GROUP_MIN)
}

/// Bytes leave on a clock at `rate_bps`, carried across frames so back-to-back frames
/// cannot add up to a blast. A caller late by up to one group keeps that debt, so sleep
/// overshoot does not lower the rate; a clock idle longer restarts at `now`, owing no
/// catch-up, so a frame's head is never two groups.
#[derive(Debug)]
pub(crate) struct GroupClock {
    rate_bps: u64,
    next: Instant,
}

impl GroupClock {
    pub(crate) fn new(rate_bps: u64, now: Instant) -> Self {
        GroupClock {
            rate_bps: rate_bps.max(1),
            next: now,
        }
    }

    pub(crate) fn set_rate(&mut self, rate_bps: u64) {
        self.rate_bps = rate_bps.max(1);
    }

    /// Book `bytes` on the clock: the wait owed before they may leave. A wait the caller
    /// skips stays owed, and so does lateness up to this group's own wire time.
    pub(crate) fn advance(&mut self, bytes: usize, now: Instant) -> Duration {
        let ahead = self.next.saturating_duration_since(now);
        let wire =
            Duration::from_nanos((bytes as u64).saturating_mul(8_000_000_000) / self.rate_bps);
        let late = now.saturating_duration_since(self.next);
        let start = if late <= wire { self.next } else { now };
        self.next = start + wire;
        ahead
    }

    /// Book `bytes` and [`wait_out`] what the clock owes. `true` when it held them back.
    pub(crate) fn wait_or_spin(&mut self, bytes: usize, now: Instant) -> bool {
        wait_out(self.advance(bytes, now))
    }

    /// How long until the next group may leave; zero when it may now.
    pub(crate) fn ahead(&self, now: Instant) -> Duration {
        self.next.saturating_duration_since(now)
    }

    /// The wake shape's gap: nothing more leaves for [`WAKE_GAP`].
    pub(crate) fn wake_gap(&mut self, now: Instant) {
        self.next = self.next.max(now + WAKE_GAP);
    }
}

/// How a group waits out what the clock says it owes.
#[derive(Debug, PartialEq, Eq)]
enum Hold {
    Sleep,
    Spin,
    /// Too short to be worth a spin: go now; the clock keeps the debt.
    Go,
}

fn hold(ahead: Duration) -> Hold {
    if ahead >= SLEEP_FLOOR {
        Hold::Sleep
    } else if ahead >= SPIN_FLOOR {
        Hold::Spin
    } else {
        Hold::Go
    }
}

/// Sleep from the floor up, spin above [`SPIN_FLOOR`], else go now, which is `false`.
fn wait_out(ahead: Duration) -> bool {
    match hold(ahead) {
        Hold::Sleep => std::thread::sleep(ahead),
        Hold::Spin => {
            let until = Instant::now() + ahead;
            while Instant::now() < until {
                std::hint::spin_loop();
            }
        }
        Hold::Go => return false,
    }
    true
}

/// When a path is free, for the sessions that share it: their frames take turns on it. A turn
/// runs out by the clock, so a session that stalls or ends inside its own holds nobody longer.
pub(crate) struct Turns {
    epoch: Instant,
    /// The end of the last turn taken, nanoseconds after `epoch`.
    free_ns: AtomicU64,
}

impl Default for Turns {
    fn default() -> Turns {
        Turns {
            epoch: Instant::now(),
            free_ns: AtomicU64::new(0),
        }
    }
}

impl Turns {
    /// Takes the next turn, `holds` long. Returns how long until it starts.
    pub(crate) fn take(&self, now: Instant, holds: Duration) -> Duration {
        let now_ns = now.saturating_duration_since(self.epoch).as_nanos() as u64;
        let after = |free_ns: u64| Some(free_ns.max(now_ns) + holds.as_nanos() as u64);
        let taken = self
            .free_ns
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, after);
        let free_ns = taken.unwrap_or_else(|free_ns| free_ns);
        Duration::from_nanos(free_ns.saturating_sub(now_ns))
    }
}

/// One session's pacer: every frame of every stream on one clock at `R`, in groups of `G`.
pub(crate) struct Pacer {
    link: LinkRate,
    shape: Shape,
    clock: GroupClock,
    max_spread: Duration,
    ports: Ports,
    forced: Option<Forced>,
    /// [`Self::refute`] was called: an unmeasured `L` is capped from then on.
    refuted: bool,
    /// `R` from [`Self::update`]; a frame may raise its own, never past `cap_bps`.
    base_bps: u64,
    cap_bps: u64,
    rate_bps: u64,
    /// The stream rate [`Self::update`] was last given.
    bitrate_kbps: u32,
    group: usize,
    /// [`GROUP_PACKETS`], or no limit where the cap bounds `R`.
    max_packets: usize,
    /// `R` is the rule's own ([`Self::decide`]): no group is held to a least size.
    decided: bool,
    /// The wake shape's first group of this frame is still to leave.
    wake_first: bool,
    /// The turns of a path another session shares, and the most bytes of a frame one covers.
    turns: Option<(Arc<Turns>, usize)>,
    /// What this frame's turns may still cover, bytes.
    turn_left: usize,
    /// This frame waited for a turn.
    turn_waited: bool,
    started: Option<Instant>,
    paced: bool,
    sock_ns: u64,
    hand_off: HandOff,
    /// Packets of the whole stream the socket did not take.
    refused: u64,
}

/// The most packets one stream since the host started lost to a socket that did not take them.
static MOST_REFUSED: AtomicU64 = AtomicU64::new(0);

/// Refused packets in one stream from which the `outgoing_packets` check warns: about 1.4 MB, a
/// few hundredths of a second of a 500 Mbit/s stream. Fewer are a hitch nobody changes Windows for.
pub(crate) const REFUSED_WARN: u64 = 1_000;

/// [`MOST_REFUSED`], for the check. A speed test overfills the socket on purpose and sends
/// past the pacer, so its packets are not in it.
pub(crate) fn most_refused() -> u64 {
    MOST_REFUSED.load(Ordering::Relaxed)
}

impl Pacer {
    pub(crate) fn new(ports: Ports, forced: Option<Forced>) -> Self {
        Pacer {
            link: LinkRate::resolve(None, ports, forced),
            shape: Shape::Auto,
            clock: GroupClock::new(1, Instant::now()),
            max_spread: MAX_PACE_SPREAD,
            ports,
            forced,
            refuted: false,
            base_bps: 1,
            cap_bps: u64::MAX,
            rate_bps: 1,
            bitrate_kbps: 0,
            group: GROUP_MIN,
            max_packets: GROUP_PACKETS,
            decided: false,
            wake_first: false,
            turns: None,
            turn_left: 0,
            turn_waited: false,
            started: None,
            paced: false,
            sock_ns: 0,
            hand_off: HandOff::default(),
            refused: 0,
        }
    }

    /// A [`Refutation`] was raised: from the next update, for the session, an unmeasured `L`
    /// is capped.
    pub(crate) fn refute(&mut self) {
        self.refuted = true;
    }

    /// Per AU: the stream rate, the client's link report (`0` = none yet), a pinned
    /// stream's wall, the client's shape, and the spread one frame may take. Returns `R`, at
    /// most [`cap_bps`] for every shape. A [`Shape::Burst`] frame ignores it and leaves at line
    /// rate.
    pub(crate) fn update(
        &mut self,
        bitrate_kbps: u32,
        link_kbps: u32,
        pinned_wall: Option<u32>,
        shape: Shape,
        max_spread: Duration,
    ) -> u64 {
        self.bitrate_kbps = bitrate_kbps;
        self.link = LinkRate::resolve(Some(link_kbps), self.ports, self.forced);
        self.link.refuted = self.refuted && !self.link.measured();
        self.shape = match self.forced {
            Some(Forced::Shape(s)) => s,
            _ => shape,
        };
        self.cap_bps = cap_bps(bitrate_kbps, &self.link, pinned_wall);
        let stream = (f64::from(bitrate_kbps) * 1_000.0 * pace_factor()) as u64;
        self.base_bps = if self.shape == Shape::Smooth && stream > 0 {
            stream.min(self.cap_bps)
        } else {
            rate_bps(bitrate_kbps, &self.link, pinned_wall)
        };
        self.max_spread = max_spread;
        self.base_bps
    }

    /// Per AU, in [`Self::update`]'s place, of a session whose rate the host's rule decides. `R` is
    /// the rule's `pace_kbps` for every frame, however large and in every shape, under 0.9
    /// `L_hard` alone. `None` is a link the rule does not know yet: three times the stream rate,
    /// near what the rule opens with. `PUNKTFUNK_DELIVERY` pins nothing here: the rule reads the
    /// link off frames that left at its own pace.
    pub(crate) fn decide(&mut self, bitrate_kbps: u32, pace_kbps: Option<u32>, wake: bool) {
        let pace = u64::from(pace_kbps.unwrap_or(bitrate_kbps.saturating_mul(3))) * 1_000;
        let most = match self.ports.hard_kbps() {
            0 => u64::MAX,
            hard => u64::from(hard) * 900,
        };
        self.bitrate_kbps = bitrate_kbps;
        self.shape = if wake { Shape::Wake } else { Shape::Auto };
        self.base_bps = pace.min(most).max(1);
        self.cap_bps = self.base_bps;
        self.decided = true;
    }

    /// The path's [`Turns`] while another session shares it, and the most bytes of a frame one
    /// covers. The next frame that begins takes it up.
    pub(crate) fn share(&mut self, turns: Option<(Arc<Turns>, usize)>) {
        self.turns = turns;
    }

    /// Waits for the begun frame's turn, or its slice's, before `bytes` of it leave. On a path of
    /// its own a session waits for nothing.
    pub(crate) fn take_turn(&mut self, bytes: usize) {
        let holds = self.turn_of(bytes);
        if let Some((turns, _)) = self.turns.as_ref().filter(|_| !holds.is_zero()) {
            self.turn_waited |= wait_out(turns.take(Instant::now(), holds));
        }
    }

    /// How long a turn for `bytes` more of the frame is. What passes the most a turn covers leaves
    /// without one.
    fn turn_of(&mut self, bytes: usize) -> Duration {
        let bytes = bytes.min(self.turn_left);
        self.turn_left -= bytes;
        Duration::from_nanos(bytes as u64 * 8_000_000_000 / self.rate_bps)
    }

    /// The last frame waited for another session's.
    pub(crate) fn turn_waited(&self) -> bool {
        self.turn_waited
    }

    /// The `L` the last [`Self::update`] resolved.
    pub(crate) fn link(&self) -> LinkRate {
        self.link
    }

    /// A frame of `frame_bytes` on the wire begins; `0` when not yet known (a streamed AU).
    /// A frame whose wire time at `R` would pass its spread leaves at the rate that fits it,
    /// up to the cap: past the link it would only be lost or queued. A wait must clear the
    /// sleep floor to sleep, and a known bottleneck drains a 1 ms group as it arrives: where
    /// the cap bounds `R` a group is 1 ms of `R` with no packet limit. Of a decided `R` it is that
    /// down to one packet, since a slow link takes [`GROUP_MIN`] as a burst.
    pub(crate) fn begin(&mut self, frame_bytes: usize) {
        let spread_ns = self.max_spread.min(MAX_PACE_SPREAD).as_nanos().max(1) as u64;
        let floor_bps = (frame_bytes as u64).saturating_mul(8_000_000_000) / spread_ns;
        self.rate_bps = self.base_bps.max(floor_bps).min(self.cap_bps).max(1);
        (self.group, self.max_packets) = match self.shape {
            Shape::Smooth => (GROUP_MIN, GROUP_PACKETS),
            Shape::Burst => (usize::MAX, GROUP_PACKETS),
            _ if self.decided => ((self.rate_bps / 8_000) as usize, usize::MAX),
            _ if self.cap_bps == u64::MAX => (group_bytes(self.rate_bps), GROUP_PACKETS),
            _ => (group_bytes(self.rate_bps.saturating_mul(2)), usize::MAX),
        };
        self.clock.set_rate(self.rate_bps);
        self.wake_first = self.shape == Shape::Wake;
        self.turn_left = self.turns.as_ref().map_or(0, |t| t.1);
        self.turn_waited = false;
        self.started = None;
        self.paced = false;
        self.sock_ns = 0;
        self.hand_off = HandOff::default();
    }

    /// The begun frame's pacing rate and the stream rate, kbps. A burst has no pacing rate: `0`.
    pub(crate) fn rates_kbps(&self) -> (u32, u32) {
        let pace = match self.shape {
            Shape::Burst => 0,
            _ => u32::try_from(self.rate_bps / 1_000).unwrap_or(u32::MAX),
        };
        (pace, self.bitrate_kbps)
    }

    /// Send `pkts` on the clock in groups within `G` and the frame's packet limit. `send`
    /// returns how many of its packets the socket took; an error ends the frame.
    pub(crate) fn send<T: AsRef<[u8]>, E>(
        &mut self,
        pkts: &[T],
        mut send: impl FnMut(&[T]) -> Result<usize, E>,
    ) -> Result<(), E> {
        self.started.get_or_insert_with(Instant::now);
        let mut rest = pkts;
        while !rest.is_empty() {
            let max = if self.wake_first {
                GROUP_MIN.min(self.group)
            } else {
                self.group
            };
            let n = group_len(rest, max, self.max_packets);
            let (group, tail) = rest.split_at(n);
            rest = tail;
            let bytes: usize = group.iter().map(|p| p.as_ref().len()).sum();
            let clock = (self.shape != Shape::Burst).then(|| {
                let due = self.clock.next;
                self.paced |= self.clock.wait_or_spin(bytes, Instant::now());
                (due, self.rates_kbps().0)
            });
            let t0 = Instant::now();
            let taken = send(group)?;
            let t1 = Instant::now();
            self.sock_ns += (t1 - t0).as_nanos() as u64;
            self.hand_off.add(clock, (t0, t1), bytes, (n, taken));
            if std::mem::take(&mut self.wake_first) {
                self.clock.wake_gap(Instant::now());
            }
        }
        Ok(())
    }

    /// The frame's spread, first send to now, its hand-off, and the time spent inside `send`.
    pub(crate) fn finish(&mut self) -> (PaceStat, u64) {
        if self.hand_off.refused > 0 {
            self.refused += u64::from(self.hand_off.refused);
            let most = MOST_REFUSED.fetch_max(self.refused, Ordering::Relaxed);
            if cfg!(windows) && most < REFUSED_WARN && self.refused >= REFUSED_WARN {
                crate::diagnostics::catalog::push_outgoing_packets();
            }
        }
        let spread_us = self
            .started
            .take()
            .map_or(0, |s| s.elapsed().as_micros() as u32);
        (
            PaceStat {
                spread_us,
                paced: self.paced,
                hand_off: self.hand_off,
            },
            std::mem::take(&mut self.sock_ns),
        )
    }
}

/// Packets of the next group: at least one, at most `max_packets`, no more than
/// `max_bytes` past the first.
fn group_len<T: AsRef<[u8]>>(pkts: &[T], max_bytes: usize, max_packets: usize) -> usize {
    let mut cum = 0usize;
    let mut n = 0usize;
    for p in pkts.iter().take(max_packets) {
        let len = p.as_ref().len();
        if n > 0 && cum.saturating_add(len) > max_bytes {
            break;
        }
        cum += len;
        n += 1;
    }
    n
}

/// `PUNKTFUNK_FRAME_DRIVEN=0` restores the fixed-cadence tick. On, the loop wakes on
/// a feed's arrival ([`pf_capture::Feed::wait_arrival`]) or on the
/// next access unit of an encoder that publishes its own; a backend with neither
/// keeps the tick. Shared by both video planes.
pub(crate) fn frame_driven_enabled() -> bool {
    env_once!(
        bool,
        pf_host_config::env_on("PUNKTFUNK_FRAME_DRIVEN").unwrap_or(true)
    )
}

/// Wire-rate credit bucket for arrival-wait capture, shared by both planes.
///
/// Floor-only (0.9 × interval) lets a source that always has a frame pending
/// settle at 1.11× the negotiated rate. Credit accrues at one frame per
/// interval (capped at [`Self::CAP`]); a grab may run early only against
/// banked credit, so per-gap jitter still passes while the average cannot
/// exceed the pacing rate. At or below that rate, credit banks faster than
/// it spends and the source is never delayed.
///
/// The bucket's clock is the grab, never the call after the encode. A slow
/// encode would read there as one long gap and then a short one, the short one
/// overdrawing credit the cap just clipped. A source exactly at the rate never
/// earns that back: every later frame would wait at the gate.
pub(crate) struct CaptureCredit {
    /// Banked frames, in `[-1.0, CAP]`. Dips below 0 when a grab spent credit
    /// it had only partly banked; the owed fraction is repaid before the next grab.
    credit: f32,
    last: Instant,
    /// Repeat ticks since the last fresh frame; past [`IDLE_REPEATS`] the keep-alive backs off.
    idle: u32,
    /// The last fresh tick, grab to wait: how long a repeat tick holds the loop.
    busy: Duration,
    /// The last tick that heard a poke: the next poke-caused tick waits a window after it.
    poked: Option<Instant>,
    /// The source keeps the stream's rate on its own clock, as a VR driver does: no grab waits.
    /// A gate on a second clock would hold its frames back, or let one replace another.
    pub(crate) ungated: bool,
}

/// The shortest gap between two ticks a poke causes, when an interval is shorter. 100 ms is the
/// native client's own ask throttle (`RFI_THROTTLE`), so its asks never wait.
pub(crate) const ASK_EVERY: Duration = Duration::from_millis(100);

impl CaptureCredit {
    /// At most this many frames may follow a stall back-to-back. One frame of
    /// instant catch-up plus the floor's own headroom.
    pub(crate) const CAP: f32 = 1.25;

    pub(crate) fn new(now: Instant) -> CaptureCredit {
        CaptureCredit {
            credit: Self::CAP,
            last: now,
            idle: 0,
            busy: Duration::ZERO,
            poked: None,
            ungated: false,
        }
    }

    /// The end of the poke window, while one is open at `now`: a tick heard a poke less than
    /// `window` ago.
    fn poke_held(&self, now: Instant, window: Duration) -> Option<Instant> {
        self.poked.map(|p| p + window).filter(|&end| end > now)
    }

    /// How long a poke at `now` waits: as [`Self::ask_waits`] rules, from where a wait to the open
    /// poke window's end ([`Self::poke_held`]) ends when one is open, else from `now`. `None`
    /// ticks at once.
    fn poke_waits(
        &self,
        now: Instant,
        not_before: Instant,
        period: Duration,
        window: Duration,
    ) -> Option<Instant> {
        match self.poke_held(now, window) {
            Some(end) => {
                let ends = end.max(not_before);
                Some(self.ask_waits(ends, not_before, period).unwrap_or(end))
            }
            None => self.ask_waits(now, not_before, period),
        }
    }

    /// How long a poke at `now` waits for the next fresh frame to carry the ask; `None` ticks a
    /// repeat at once. The frame is due a source `period` after the last grab and taken no
    /// sooner than `not_before`. Taken within [`Self::busy`], a repeat now would only make it
    /// wait; overdue by more, nothing is coming.
    fn ask_waits(&self, now: Instant, not_before: Instant, period: Duration) -> Option<Instant> {
        let due = self.last + period;
        let take = due.max(not_before);
        (now < due + self.busy && take.saturating_duration_since(now) <= self.busy)
            .then_some(take + self.busy)
    }

    /// Spend one frame for the grab at `t_cap` and return the earliest next grab: the 0.9×
    /// floor or the credit gate, whichever is later, or at once when [`Self::ungated`]. A sync
    /// encoder folds its encode into both.
    pub(crate) fn next_grab(&mut self, t_cap: Instant, interval: Duration) -> Instant {
        self.charge();
        let earliest = self.earliest(t_cap, interval);
        if self.ungated {
            return t_cap;
        }
        earliest.max(t_cap + interval.mul_f32(0.9))
    }

    /// `grab` once a full frame is banked, else later by the missing fraction of an interval.
    fn earliest(&mut self, grab: Instant, interval: Duration) -> Instant {
        let secs = interval.as_secs_f32();
        if secs > 0.0 {
            let accrued = grab.duration_since(self.last).as_secs_f32() / secs;
            self.credit = (self.credit + accrued).min(Self::CAP);
        }
        self.last = grab;
        grab + interval.mul_f32((1.0 - self.credit).max(0.0))
    }

    fn charge(&mut self) {
        self.credit -= 1.0;
        self.idle = 0;
    }

    /// A tick that repeated the last frame: nothing arrived before the keep-alive ran out.
    pub(crate) fn note_repeat(&mut self) {
        self.idle = self.idle.saturating_add(1);
    }
}

/// Repeats at the keep-alive cadence before the idle backoff, about 190 ms at 120 Hz: on CBR
/// they sharpen a still picture.
pub(crate) const IDLE_REPEATS: u32 = 15;

/// How long past `next` the arrival wait runs before a repeat goes out: half an interval
/// with no measured source cadence, else until 1.25× the source period after the last
/// submit. A steady slower source gets no repeat between its own frames; a stalled one
/// re-sends after that same wait. After [`IDLE_REPEATS`] repeats in a row the wait is three
/// intervals: a still desktop re-encodes at a quarter of the rate, under every VRR floor, and
/// the first real frame ends the wait at once.
fn keepalive_wait(interval: Duration, src_period_ns: Option<u64>, idle_repeats: u32) -> Duration {
    if idle_repeats >= IDLE_REPEATS {
        return interval * 3;
    }
    let half = interval.mul_f32(0.5);
    match src_period_ns {
        Some(p) => Duration::from_nanos(p)
            .mul_f32(1.25)
            .saturating_sub(interval)
            .max(half),
        None => half,
    }
}

/// How long past `next` the arrival wait runs while the loop holds its repeat: the idle
/// keep-alive, or two source periods when those are longer. Only a source with a real gap, or
/// a ring that never comes, gets this far.
fn held_wait(interval: Duration, period: Duration) -> Duration {
    (interval * 3).max(period * 2)
}

/// The access units `enc` owes for a pixel-less `frame`, waited for until `deadline`. `None`
/// for a frame with pixels, and from an encoder that owes none: the loop submits the frame.
pub(crate) fn owed_aus(
    frame: &crate::capture::CapturedFrame,
    enc: &mut dyn crate::encode::Encoder,
    deadline: Instant,
) -> Option<usize> {
    match frame.payload {
        pf_frame::FramePayload::Pixelless => enc.ready_aus(deadline),
        _ => None,
    }
}

/// [`wait_tick_or_au`] for a loop that collects no access unit between ticks: an AU-ready
/// wake only resumes the wait.
#[allow(clippy::too_many_arguments)]
pub(crate) fn wait_next_tick(
    capturer: &mut dyn crate::capture::Capturer,
    enc: &mut dyn crate::encode::Encoder,
    frame: &crate::capture::CapturedFrame,
    credit: &mut CaptureCredit,
    next: &mut Instant,
    fresh: Option<Instant>,
    interval: Duration,
    src_period_ns: Option<u64>,
) {
    let mut waited = wait_tick_or_au(
        capturer,
        enc,
        frame,
        credit,
        next,
        fresh,
        interval,
        src_period_ns,
        false,
    );
    while let Waited::AuReady(gate) | Waited::Pointer(gate) = waited {
        waited = gate.resume(capturer, credit, next, false);
    }
}

/// How [`wait_tick_or_au`] ended.
pub(crate) enum Waited {
    /// The next tick is due.
    Tick,
    /// The encoder finished an access unit first: collect it without submitting, then
    /// [`TickGate::resume`] the same wait.
    AuReady(TickGate),
    /// The pointer moved with no frame to carry it: forward it, then resume the same wait.
    Pointer(TickGate),
}

/// One tick's feed wait as [`wait_tick_or_au`] set it: the credit gate, the keep-alive
/// deadline, the source period and the poke window. An AU-ready wake hands it back as it is.
pub(crate) struct TickGate {
    not_before: Instant,
    deadline: Instant,
    /// The deadline while the loop holds its repeat. It bounds a ring that never comes: the
    /// tick after it runs the stall watch.
    held: Instant,
    period: Duration,
    /// An interval or [`ASK_EVERY`], whichever is longer.
    window: Duration,
    /// This wait heard a poke, so the tick it ends stamps [`CaptureCredit::poked`].
    heard: bool,
}

/// Wait for the next tick: the capturer's arrival under the credit pacer, the next access
/// unit an encoder owes for the pixel-less `frame`, or the fixed-interval sleep to `next`.
///
/// `fresh` is a new frame's capture instant. A repeat (`None`) spends no credit and holds no
/// slot: the real frame after it goes out on arrival. An arrival or an AU restarts the grid
/// at `next`. A poke (a recovery ask) ends the wait at once, the credit gate included, unless
/// the next fresh frame carries the ask sooner or a tick heard a poke less than a window ago;
/// then it ends at the window's end ([`CaptureCredit::poke_waits`]). The window is an interval
/// or [`ASK_EVERY`], whichever is longer. An encoder's finished access unit ends the wait too,
/// as [`Waited::AuReady`].
///
/// `hold`: a repeat now would only take the encoder from the next new frame, so none goes out
/// before [`held_wait`] runs out. The encoder still holds an access unit whose completion ends
/// this wait, or the stream is a VR session's, whose client needs no repeat of a late frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn wait_tick_or_au(
    capturer: &mut dyn crate::capture::Capturer,
    enc: &mut dyn crate::encode::Encoder,
    frame: &crate::capture::CapturedFrame,
    credit: &mut CaptureCredit,
    next: &mut Instant,
    fresh: Option<Instant>,
    interval: Duration,
    src_period_ns: Option<u64>,
    hold: bool,
) -> Waited {
    if !frame_driven_enabled() {
        sleep_to_grid(next);
        return Waited::Tick;
    }
    let window = interval.max(ASK_EVERY);
    if capturer.feed().is_some() {
        let not_before = match fresh {
            Some(t_cap) => {
                credit.busy = t_cap.elapsed();
                credit.next_grab(t_cap, interval)
            }
            None => {
                credit.note_repeat();
                Instant::now()
            }
        };
        let period = src_period_ns.map_or(interval, Duration::from_nanos);
        let gate = TickGate {
            not_before,
            deadline: *next + keepalive_wait(interval, src_period_ns, credit.idle),
            held: *next + held_wait(interval, period),
            period,
            window,
            heard: false,
        };
        return gate.resume(capturer, credit, next, hold);
    }
    // No feed: an answer of 0 before `until` is a poke, held while the poke window is open.
    let (mut until, mut heard) = (*next, false);
    let mut owed = owed_aus(frame, enc, until);
    if owed.is_none() {
        sleep_to_grid(next);
        return Waited::Tick;
    }
    while owed == Some(0) && Instant::now() < until {
        heard = true;
        match credit.poke_held(Instant::now(), window) {
            Some(end) if end < until => until = end,
            Some(_) => {}
            None => break,
        }
        owed = owed_aus(frame, enc, until);
    }
    *next = Instant::now();
    if heard {
        credit.poked = Some(*next);
    }
    Waited::Tick
}

impl TickGate {
    /// The feed wait under this gate, until the tick is due, an access unit is ready or the
    /// pointer moved. `hold` as [`wait_tick_or_au`] takes it, read again on every resume. A
    /// tick that ends a wait which heard a poke stamps `credit`'s poke window.
    pub(crate) fn resume(
        mut self,
        capturer: &mut dyn crate::capture::Capturer,
        credit: &mut CaptureCredit,
        next: &mut Instant,
        hold: bool,
    ) -> Waited {
        if let Some(feed) = capturer.feed() {
            loop {
                let deadline = if hold {
                    self.deadline.max(self.held)
                } else {
                    self.deadline
                };
                match feed.wait_paced(self.not_before, deadline) {
                    pf_capture::Paced::Due => break,
                    pf_capture::Paced::Encoded => return Waited::AuReady(self),
                    pf_capture::Paced::Pointer => return Waited::Pointer(self),
                    pf_capture::Paced::Poked => {
                        self.heard = true;
                        let now = Instant::now();
                        match credit.poke_waits(now, self.not_before, self.period, self.window) {
                            Some(latest) => {
                                self.deadline = self.deadline.min(latest);
                                self.held = self.held.min(latest);
                            }
                            None => break,
                        }
                    }
                }
            }
        }
        // On its own phase the grid would hold a finished frame for up to a period.
        *next = Instant::now();
        if self.heard {
            credit.poked = Some(*next);
        }
        Waited::Tick
    }
}

/// The fixed-cadence tick, re-anchored when the loop is behind it.
fn sleep_to_grid(next: &mut Instant) {
    match next.checked_duration_since(Instant::now()) {
        Some(d) => std::thread::sleep(d),
        None => *next = Instant::now(),
    }
}

/// Parsed-once `PUNKTFUNK_VIDEO_DROP` (1..=90, else off): discard N % of
/// sealed wire packets before send. Honored by both video planes.
pub(crate) fn video_drop_pct() -> u32 {
    env_once!(u32, {
        let pct = std::env::var("PUNKTFUNK_VIDEO_DROP")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|p| (1..=90).contains(p))
            .unwrap_or(0);
        if pct > 0 {
            tracing::warn!(
                pct,
                "PUNKTFUNK_VIDEO_DROP: injecting wire-packet loss (FEC test)"
            );
        }
        pct
    })
}

pub(crate) fn inject_video_drop<T>(packets: &mut Vec<T>) -> u64 {
    let pct = video_drop_pct();
    if pct == 0 {
        return 0;
    }
    use rand::RngExt;
    let mut rng = rand::rng();
    let before = packets.len();
    packets.retain(|_| rng.random_range(0..100) >= pct);
    (before - packets.len()) as u64
}

/// Percentile of a slice (`q` in `0.0..=1.0`). Sorts in place.
pub(crate) fn percentile(v: &mut [u32], q: f64) -> u32 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    let i = ((v.len() as f64 * q) as usize).min(v.len() - 1);
    v[i]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers every ask with `owes`; `asks` counts them.
    struct Owes {
        owes: Option<usize>,
        asks: u32,
    }

    impl crate::encode::Encoder for Owes {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn ready_aus(&mut self, _deadline: Instant) -> Option<usize> {
            self.asks += 1;
            self.owes
        }
    }

    /// The payload decides whether the loop asks; the encoder decides what is owed.
    #[test]
    fn only_a_pixel_less_frame_asks_what_is_owed() {
        use pf_frame::FramePayload::{Cpu, Pixelless};
        let rows = [
            (Pixelless, Some(2), Some(2), "the driver's access units"),
            (
                Pixelless,
                None,
                None,
                "an encoder that owes none takes the frame",
            ),
            (
                Cpu(vec![0; 64]),
                None,
                None,
                "a frame with pixels is submitted",
            ),
            (
                Cpu(vec![0; 64]),
                Some(2),
                None,
                "whatever the encoder holds",
            ),
        ];
        for (payload, owes, want, why) in rows {
            let asks = u32::from(matches!(payload, Pixelless));
            let frame = crate::capture::CapturedFrame {
                width: 4,
                height: 4,
                pts_ns: 0,
                format: crate::capture::PixelFormat::Bgrx,
                payload,
                cursor: None,
                provenance: Default::default(),
            };
            let mut enc = Owes { owes, asks: 0 };
            assert_eq!(owed_aus(&frame, &mut enc, Instant::now()), want, "{why}");
            assert_eq!(enc.asks, asks, "{why}");
        }
    }

    fn packets(n: usize, len: usize) -> Vec<Vec<u8>> {
        (0..n).map(|_| vec![0u8; len]).collect()
    }

    const ETH: u8 = punktfunk_core::transport::IFACE_KIND_ETHERNET;

    fn gbe() -> Ports {
        Ports::of((ETH, 1_000), (ETH, 1_000))
    }

    /// Every group's size and send instant for one frame through `p`.
    fn run(p: &mut Pacer, pkts: &[Vec<u8>]) -> Vec<(usize, Instant)> {
        let mut out = Vec::new();
        p.send(pkts, |g| {
            out.push((g.iter().map(|x| x.len()).sum(), Instant::now()));
            Ok::<_, ()>(g.len())
        })
        .unwrap();
        out
    }

    fn pacer(rate_kbps: u32, shape: Shape) -> Pacer {
        // A stream rate whose 3 × wins over the floor sets `R` directly.
        let mut p = Pacer::new(Ports::default(), None);
        p.update(rate_kbps / 3, 0, None, shape, Duration::from_millis(33));
        p
    }

    /// The client's report wins and this host's port caps it; the host's port stands in for
    /// a silent client; nothing at all is the floor; `capped` is the floor whatever the
    /// evidence. Wi-Fi sets no port, and `L_hard` is the slower port either end knows.
    #[test]
    fn l_comes_from_the_client_then_the_host_port_then_the_floor() {
        let wifi = punktfunk_core::transport::IFACE_KIND_WIFI;
        let asym = Ports::of((ETH, 2_500), (ETH, 1_000));
        assert_eq!((asym.host_kbps, asym.hard_kbps()), (2_500_000, 1_000_000));
        assert_eq!(Ports::of((ETH, 2_500), (wifi, 866)).hard_kbps(), 2_500_000);
        assert_eq!(Ports::of((wifi, 866), (ETH, 1_000)).hard_kbps(), 1_000_000);
        assert_eq!(Ports::of((wifi, 866), (wifi, 866)), Ports::default());

        let l = LinkRate::resolve;
        assert_eq!(
            l(Some(940_000), asym, None),
            LinkRate {
                kbps: 940_000,
                source: Source::Client,
                hard_kbps: 1_000_000,
                refuted: false,
            }
        );
        assert_eq!(l(Some(9_000_000), asym, None).kbps, 2_500_000);
        let silent = l(None, asym, None);
        assert_eq!((silent.kbps, silent.source), (2_500_000, Source::HostPort));
        assert_eq!(l(Some(0), asym, None).source, Source::HostPort);
        let none = l(None, Ports::default(), None);
        assert_eq!((none.kbps, none.source), (FLOOR_KBPS, Source::Floor));
        assert_eq!(
            l(Some(940_000), asym, Some(Forced::Capped)).kbps,
            FLOOR_KBPS
        );
    }

    /// (a) 1 GbE both ends, 80 Mbit/s: `R` is 0.9 L and [`group_bytes`] half a millisecond.
    /// (b) a 2.5 GbE host and a 1 GbE client's report: 900 Mbit/s, and the 10 GbE →
    /// 2.5 GbE desk 2.25 Gbit/s. (c) a measured 12 Mbit/s tunnel under an 8 Mbit/s stream:
    /// 3 × B stops at `L` and the group is the floor; the client's floor caps nothing.
    #[test]
    fn r_is_the_link_rate_unless_the_stream_needs_more() {
        let one_g = LinkRate::resolve(None, gbe(), None);
        assert_eq!(rate_bps(80_000, &one_g, None), 900_000_000);
        assert_eq!(group_bytes(900_000_000), 56_250);

        let asym = Ports::of((ETH, 2_500), (ETH, 1_000));
        let reported = LinkRate::resolve(Some(1_000_000), asym, None);
        assert_eq!(rate_bps(80_000, &reported, None), 900_000_000);
        let desk = Ports::of((ETH, 10_000), (ETH, 2_500));
        let silent = LinkRate::resolve(None, desk, None);
        assert_eq!(rate_bps(80_000, &silent, None), 2_250_000_000);

        let wan = LinkRate::resolve(Some(12_000), Ports::default(), None);
        let r = rate_bps(8_000, &wan, None);
        assert_eq!(r, 12_000_000);
        assert_eq!(group_bytes(r), GROUP_MIN);
        let lan = LinkRate::resolve(Some(928_000), Ports::default(), None);
        assert_eq!(rate_bps(400_000, &lan, None), 928_000_000);
        // A notched or stale `L` under the stream never starves it: 1.5 × B stands.
        let notched = LinkRate::resolve(Some(10_000), Ports::default(), None);
        assert_eq!(rate_bps(12_000, &notched, None), 18_000_000);
        let unknown = LinkRate::resolve(Some(FLOOR_KBPS), Ports::default(), None);
        assert_eq!(rate_bps(400_000, &unknown, None), 1_200_000_000);
        // A fixed rate on the client's floor, then on the stream's own rate once frames die.
        assert_eq!(rate_bps(80_000, &unknown, None), 720_000_000);
        let fixed = LinkRate::resolve(Some(80_000), Ports::default(), None);
        assert_eq!(rate_bps(80_000, &fixed, None), 120_000_000);
        assert_eq!(cap_bps(80_000, &fixed, None), 120_000_000);

        // Smooth ignores the link, until there is no stream rate to pace at.
        let mut p = Pacer::new(gbe(), None);
        let d = Duration::from_millis(33);
        assert_eq!(p.update(80_000, 0, None, Shape::Smooth, d), 240_000_000);
        assert_eq!(p.update(0, 0, None, Shape::Smooth, d), 900_000_000);
        // The operator's shape wins over the client's.
        let mut forced = Pacer::new(gbe(), Some(Forced::Shape(Shape::Smooth)));
        assert_eq!(forced.update(80_000, 0, None, Shape::Wake, d), 240_000_000);
    }

    /// A pinned stream's hard ceiling is the link the client proved once the stream fits
    /// in 70 % of it, under the ports when they are known: a 1.4 Gbit/s PyroWave stream
    /// into a 2.5 GbE client is sent its own port, not 3 × 1.4.
    #[test]
    fn a_pinned_stream_paces_at_the_proven_link_rate() {
        assert_eq!(pinned_wall(true, 2_450_000, 1_427_000), Some(2_450_000));
        let ten_to_two = Ports::of((ETH, 10_000), (ETH, 2_500));
        let link = LinkRate::resolve(Some(2_450_000), ten_to_two, None);
        let wall = pinned_wall(true, 2_450_000, 1_427_000);
        assert_eq!(rate_bps(1_427_000, &link, wall), 2_205_000_000);
        let unknown = LinkRate::resolve(Some(2_450_000), Ports::default(), None);
        assert_eq!(rate_bps(1_427_000, &unknown, wall), 2_205_000_000);
        // A proof the stream does not fit under, or an adaptive stream, sets no wall; the
        // measured link still caps the adaptive stream.
        assert_eq!(pinned_wall(true, 1_000_000, 778_000), None);
        assert_eq!(pinned_wall(false, 2_450_000, 1_427_000), None);
        assert_eq!(rate_bps(1_427_000, &unknown, None), 2_450_000_000);
    }

    /// A refutation caps an unmeasured `L` (the floor, the host's port, the client's echo of
    /// the floor) at 1.5 × B, an IDR's spread floor included, frame after frame. A measured
    /// `L` takes over and is never lowered; back at the floor, the cap holds again. The first
    /// evidence raised is the one kept.
    #[test]
    fn a_refutation_caps_only_an_unmeasured_link() {
        let r = Refutation::default();
        assert_eq!(r.evidence(), None);
        r.raise(Evidence::DeadWindows);
        r.raise(Evidence::IdrStorm);
        assert_eq!(r.evidence(), Some(Evidence::DeadWindows));
        let d = Duration::from_millis(33);
        let host = Ports::of((ETH, 2_500), (0, 0));
        for (ports, report) in [(Ports::default(), 0), (host, 0), (host, FLOOR_KBPS)] {
            let mut p = Pacer::new(ports, None);
            assert!(p.update(80_000, report, None, Shape::Auto, d) >= 720_000_000);
            p.refute();
            for _ in 0..3 {
                assert_eq!(p.update(80_000, report, None, Shape::Auto, d), 120_000_000);
                assert!(p.link().refuted, "{ports:?} {report}");
                p.begin(1_000_000);
                assert_eq!(p.rate_bps, 120_000_000, "an IDR leaves under the cap");
            }
        }
        for measured in [940_000, 93_000, 12_000] {
            let mut fresh = Pacer::new(host, None);
            let mut p = Pacer::new(host, None);
            p.refute();
            assert_eq!(
                p.update(80_000, measured, None, Shape::Auto, d),
                fresh.update(80_000, measured, None, Shape::Auto, d),
                "{measured}"
            );
            assert!(!p.link().refuted);
            assert_eq!(
                p.update(80_000, FLOOR_KBPS, None, Shape::Auto, d),
                120_000_000
            );
        }
    }

    /// (a) A 167 KB frame at 900 Mbit/s on known 1 GbE ports leaves in 1 ms groups, each on
    /// the clock: about 1.5 ms end to end instead of one line-rate blast.
    #[test]
    fn a_frame_leaves_in_groups_on_the_clock() {
        let t0 = Instant::now();
        let mut p = Pacer::new(gbe(), None);
        p.update(80_000, 0, None, Shape::Auto, Duration::from_millis(33));
        p.begin(0);
        assert_eq!(p.group, 112_500);
        let pkts = packets(116, 1_440);
        let groups = run(&mut p, &pkts);
        let (stat, _) = p.finish();
        assert!(groups.iter().all(|&(b, _)| b <= 112_500), "{groups:?}");
        assert_eq!(groups.iter().map(|g| g.0).sum::<usize>(), 116 * 1_440);
        // The last group waits for the wire time of all before it, from the clock's start.
        let before_last: usize = groups[..groups.len() - 1].iter().map(|g| g.0).sum();
        let owed = Duration::from_nanos(before_last as u64 * 8_000_000_000 / 900_000_000);
        let took = groups.last().unwrap().1 - t0;
        assert!(
            took + Duration::from_micros(30) >= owed,
            "{took:?} < {owed:?}"
        );
        assert!(took < Duration::from_millis(20), "{took:?}");
        assert!(stat.paced);

        // On a simulated clock: the last group is out by 1.6 ms, and each group waits for
        // the wire time of the one before it.
        let (rate, g) = (900_000_000, 112_500);
        let mut c = GroupClock::new(rate, t0);
        let (mut now, mut rest, mut sent) = (t0, &pkts[..], Vec::new());
        while !rest.is_empty() {
            let n = group_len(rest, g, usize::MAX);
            let bytes: usize = rest[..n].iter().map(Vec::len).sum();
            now += c.advance(bytes, now);
            sent.push((now, bytes));
            rest = &rest[n..];
        }
        let wire = |b: usize| Duration::from_nanos(b as u64 * 8_000_000_000 / rate);
        let (last_at, last_bytes) = *sent.last().unwrap();
        assert!(last_at + wire(last_bytes) - t0 <= Duration::from_micros(1_600));
        assert!(sent.windows(2).all(|w| w[1].0 - w[0].0 >= wire(w[0].1)));
    }

    /// A 1.4 Gbit/s pinned stream into a 2.5 GbE client paces at 2.2 Gbit/s under a known
    /// cap: a group is 1 ms of it, 191 packets. With no evidence `R` is 3 × B and nothing
    /// bounds it, so a group stays one train.
    #[test]
    fn a_known_link_lets_a_group_outgrow_one_train() {
        let (spread, pkts) = (Duration::from_millis(33), packets(300, 1_440));
        let train = GROUP_PACKETS * 1_440;
        let mut p = Pacer::new(Ports::of((ETH, 10_000), (ETH, 2_500)), None);
        let wall = pinned_wall(true, 2_450_000, 1_400_000);
        let r = p.update(1_400_000, 2_450_000, wall, Shape::Auto, spread);
        assert_eq!(r, 2_205_000_000);
        p.begin(0);
        let groups = run(&mut p, &pkts);
        assert_eq!(groups[0].0, 191 * 1_440);
        assert!(groups.iter().all(|&(b, _)| b <= 275_625), "{groups:?}");

        let mut p = Pacer::new(Ports::default(), None);
        assert_eq!(
            p.update(1_400_000, 0, None, Shape::Auto, spread),
            4_200_000_000
        );
        p.begin(0);
        let groups = run(&mut p, &pkts);
        assert!(groups.iter().all(|&(b, _)| b <= train), "{groups:?}");
    }

    /// (d) The wake shape: a [`GROUP_MIN`] first group, then at least [`WAKE_GAP`], then the rest.
    #[test]
    fn the_wake_shape_sends_a_small_group_then_waits() {
        let mut p = pacer(2_000_000, Shape::Wake);
        p.begin(0);
        let groups = run(&mut p, &packets(100, 1_440));
        assert!(groups[0].0 <= GROUP_MIN, "{}", groups[0].0);
        assert!(groups[1].1 - groups[0].1 >= WAKE_GAP);
        // The next frame takes the shape again.
        p.finish();
        p.begin(0);
        assert!(run(&mut p, &packets(100, 1_440))[0].0 <= GROUP_MIN);
    }

    /// (e) A frame whose wire time at `R` would pass its spread leaves at the rate that
    /// fits it, up to the cap: 6 MB in 33 ms on a link nobody measured leaves at 1.45
    /// Gbit/s; 600 KB on a measured 12 Mbit/s tunnel stays at 12, and on 1 GbE ports at 900.
    #[test]
    fn a_giant_frame_fits_its_spread_under_the_cap() {
        let spread = Duration::from_millis(33);
        let mut p = Pacer::new(Ports::default(), None);
        p.update(8_000, FLOOR_KBPS, None, Shape::Auto, spread);
        p.begin(6_000_000);
        assert_eq!(p.rate_bps, 6_000_000 * 8_000 / 33);
        p.update(8_000, 12_000, None, Shape::Auto, spread);
        p.begin(600_000);
        assert_eq!(p.rate_bps, 12_000_000);
        assert_eq!(p.rates_kbps(), (12_000, 8_000));
        let mut p = Pacer::new(gbe(), None);
        p.update(80_000, 0, None, Shape::Smooth, spread);
        p.begin(6_000_000);
        assert_eq!(p.rate_bps, 900_000_000);
    }

    /// (f) `Burst` has no clock: the frame leaves in 64-packet trains, nothing waits.
    #[test]
    fn burst_sends_without_waiting() {
        let mut p = pacer(24_000, Shape::Burst);
        p.begin(0);
        assert_eq!(p.rates_kbps(), (0, 8_000), "no pacing rate");
        let t0 = Instant::now();
        let groups = run(&mut p, &packets(200, 1_440));
        assert!(t0.elapsed() < Duration::from_millis(5));
        assert_eq!(groups.len(), 4);
        assert!(!p.finish().0.paced);
    }

    /// The clock's waits part no frame, however long they are: a paced run is as long as its bytes
    /// take at the pace. A pause over twice what the clock asked for parts one, and so does one of
    /// over 20 us it did not ask for.
    #[test]
    fn a_run_ends_at_a_pause_the_clock_did_not_ask_for() {
        let base = Instant::now();
        let at = |us| base + Duration::from_micros(us);
        // A call of 10 us from `from`, which the clock let go at `due`: 10 bytes a microsecond.
        let paced = |calls: &[(u64, u64)]| {
            let mut h = HandOff::default();
            for &(due, from) in calls {
                let clock = Some((at(due), 80_000));
                h.add(clock, (at(from), at(from + 10)), 5_000, (4, 4));
            }
            let runs = h.runs.iter().map(|r| (r.start_us, r.bytes, r.fed_us));
            runs.collect::<Vec<_>>()
        };
        assert_eq!(paced(&[(0, 0), (500, 500)]), [(0, 10_000, 1_000)]);
        // The clock asked for 490 us after the first call. Twice that ends at 990.
        assert_eq!(paced(&[(0, 0), (500, 990)]), [(0, 10_000, 1_000)]);
        let parted = [(0, 5_000, 500), (991, 5_000, 500)];
        assert_eq!(paced(&[(0, 0), (500, 991)]), parted);
        // A long wait is still the clock's.
        assert_eq!(paced(&[(0, 0), (9_000, 9_000)]), [(0, 10_000, 1_000)]);
        // It was due before the call ended, so the clock asked for nothing.
        assert_eq!(paced(&[(0, 0), (5, 30)]).len(), 1);
        assert_eq!(paced(&[(0, 0), (5, 31)]).len(), 2);

        let burst = |from| {
            let mut h = HandOff::default();
            h.add(None, (at(0), at(10)), 5_000, (4, 4));
            h.add(None, (at(from), at(from + 10)), 5_000, (4, 3));
            assert_eq!((h.packets, h.refused), (8, 1));
            h.runs.iter().map(|r| r.fed_us).collect::<Vec<_>>()
        };
        assert_eq!(burst(30), [40]);
        assert_eq!(burst(31), [10, 10]);
    }

    /// The rule's pace is `R` far under the floor of an unmeasured link, in both shapes and for a
    /// frame past its spread, one packet at a time. Only a wired port bounds it.
    #[test]
    fn a_decided_pace_is_the_pace() {
        for wake in [false, true] {
            let mut p = Pacer::new(Ports::default(), Some(Forced::Shape(Shape::Burst)));
            p.update(20_000, 900_000, None, Shape::Auto, Duration::ZERO);
            p.decide(4_000, Some(6_000), wake);
            // 60 packets of 1,500 bytes at 6 Mbit/s are 120 ms, the first of them ahead.
            p.begin(90_000);
            assert_eq!(p.rates_kbps(), (6_000, 4_000));
            let groups = run(&mut p, &packets(60, 1_500));
            assert!(groups.iter().all(|g| g.0 == 1_500), "{groups:?}");
            let took = groups[59].1 - groups[0].1;
            assert!(took >= Duration::from_millis(114), "{took:?}");
            let runs = p.finish().0.hand_off.runs;
            let bytes: u32 = runs.iter().map(|r| r.bytes).sum();
            let fed: u32 = runs.iter().map(|r| r.fed_us).sum();
            let pace = f64::from(bytes) * 8e3 / f64::from(fed);
            assert!((pace / 6_000.0 - 1.0).abs() < 0.05, "{pace}");
        }
        let mut p = Pacer::new(gbe(), None);
        p.decide(300_000, Some(2_000_000), false);
        p.begin(1 << 20);
        assert_eq!(p.rates_kbps().0, 900_000, "0.9 of the port");
        p.decide(20_000, None, false);
        p.begin(1 << 20);
        assert_eq!(p.rates_kbps().0, 60_000, "no link known yet");
    }

    /// Only what holds however late the thread wakes. A frame begun next starts with no run.
    #[test]
    fn a_frames_runs_part_at_its_pauses() {
        let sent = |p: &mut Pacer| p.finish().0.hand_off;
        let bytes = |h: &HandOff| h.runs.iter().map(|r| r.bytes as usize).sum::<usize>();
        let mut p = pacer(24_000, Shape::Burst);
        p.begin(0);
        run(&mut p, &packets(200, 1_440));
        let h = sent(&mut p);
        assert_eq!((h.packets, h.refused, bytes(&h)), (200, 0, 200 * 1_440));
        // Another thread may take the core between two calls, which is a pause too.
        assert!((1..=4).contains(&h.runs.len()), "{h:?}");

        // Smooth alone leaves at the stream's own multiple: any other shape is at the floor.
        let slow = || {
            let mut p = pacer(24_000, Shape::Smooth);
            p.begin(0);
            p
        };
        let mut p = slow();
        run(&mut p, &packets(60, 1_440));
        let h = sent(&mut p);
        assert_eq!(bytes(&h), 60 * 1_440);
        let pace_kbps = f64::from(h.runs[0].bytes) * 8e3 / f64::from(h.runs[0].fed_us);
        assert!((pace_kbps / 24_000.0 - 1.0).abs() < 0.01, "{h:?}");

        // The clock asks for 5.3 ms between two groups of 11 packets.
        let mut p = slow();
        run(&mut p, &packets(11, 1_440));
        std::thread::sleep(Duration::from_millis(20));
        run(&mut p, &packets(11, 1_440));
        let h = sent(&mut p);
        assert_eq!((h.runs.len(), bytes(&h)), (2, 22 * 1_440), "{h:?}");
        assert!(h.runs[1].start_us >= 20_000, "{h:?}");

        // Two slices, the second 2 ms after the first. The socket takes half of it.
        let mut p = pacer(24_000, Shape::Burst);
        p.begin(0);
        run(&mut p, &packets(10, 1_440));
        std::thread::sleep(Duration::from_millis(2));
        p.send(&packets(10, 1_440), |_| Ok::<_, ()>(5)).unwrap();
        let h = sent(&mut p);
        assert_eq!((h.packets, h.refused, h.runs.len()), (20, 5, 2));
        assert!(p.refused == 5 && most_refused() >= 5, "the stream's count");
        assert!(h.runs[1].start_us >= 2_000, "{h:?}");
        p.begin(0);
        assert!(sent(&mut p).started.is_none());
    }

    #[test]
    fn forced_names_parse_and_unknown_is_none() {
        assert_eq!(parse_forced(" Capped "), Some(Forced::Capped));
        assert_eq!(parse_forced("wake"), Some(Forced::Shape(Shape::Wake)));
        assert_eq!(parse_forced("fast"), None);
        for s in [Shape::Auto, Shape::Wake, Shape::Burst, Shape::Smooth] {
            assert_eq!(Shape::from_u8(s as u8), s);
        }
        assert_eq!(Forced::wire(None), 0);
        assert_eq!(Forced::wire(Some(Forced::Shape(Shape::Auto))), 1);
        assert_eq!(Forced::wire(Some(Forced::Capped)), 5);
    }

    /// The clock owes the wire time of what already left, carries it across frames, and
    /// never owes a catch-up after idle. The wake gap holds the next group back.
    #[test]
    fn a_group_clock_carries_its_phase_and_owes_no_catch_up() {
        let t0 = Instant::now();
        let mut c = GroupClock::new(800_000_000, t0);
        assert_eq!(c.advance(64 * 1024, t0), Duration::ZERO);
        // 64 KiB at 0.8 Gbit/s = 655.36 µs.
        assert_eq!(c.advance(64 * 1024, t0), Duration::from_nanos(655_360));
        // A skipped wait stays owed: the third group waits for both.
        assert_eq!(c.advance(64 * 1024, t0), Duration::from_nanos(1_310_720));
        // Idle past the clock: restart at `now`, nothing owed.
        let later = t0 + Duration::from_millis(10);
        assert_eq!(c.advance(64 * 1024, later), Duration::ZERO);
        assert_eq!(c.advance(1, later), Duration::from_nanos(655_360));
        let much_later = t0 + Duration::from_millis(50);
        c.wake_gap(much_later);
        assert_eq!(c.ahead(much_later), WAKE_GAP);
    }

    /// 36 kB at 80 Mbit/s is a 3.6 ms group. A caller 2 ms late books one group after the
    /// last deadline; one 50 ms late restarts at `now`, owing no catch-up.
    #[test]
    fn a_late_caller_keeps_at_most_one_group_of_debt() {
        let group = Duration::from_micros(3_600);
        let t0 = Instant::now();
        let mut c = GroupClock::new(80_000_000, t0);
        c.advance(36_000, t0);
        let late = t0 + group + Duration::from_millis(2);
        assert_eq!(c.advance(36_000, late), Duration::ZERO);
        assert_eq!(c.ahead(late), Duration::from_micros(1_600));

        let idle = late + Duration::from_millis(50);
        assert_eq!(c.advance(36_000, idle), Duration::ZERO);
        assert_eq!(c.ahead(idle), group);
    }

    /// A wait from the sleep floor up sleeps, one above the spin floor spins, a shorter one
    /// goes now and stays owed.
    #[test]
    fn short_waits_spin_and_tiny_ones_go_now() {
        assert_eq!(hold(Duration::from_micros(800)), Hold::Sleep);
        assert_eq!(hold(SLEEP_FLOOR), Hold::Sleep);
        assert_eq!(hold(Duration::from_micros(120)), Hold::Spin);
        assert_eq!(hold(SPIN_FLOOR), Hold::Spin);
        assert_eq!(hold(Duration::from_micros(5)), Hold::Go);
        // At the clock: a 100 µs debt spins and holds the group back.
        let t0 = Instant::now();
        let mut c = GroupClock::new(8_000_000_000, t0);
        c.advance(100_000, t0);
        assert!(c.wait_or_spin(1_000, t0));
        assert!(!c.wait_or_spin(1_000, t0 + Duration::from_millis(5)));
    }

    #[test]
    fn drop_injection_off_by_default() {
        let mut pkts = packets(100, 64);
        assert_eq!(inject_video_drop(&mut pkts), 0);
        assert_eq!(pkts.len(), 100);
    }

    /// Saturated source: grab the instant the gate opens, then `earliest`
    /// again (encode folded into the wait). Returns grab instants.
    fn grab_saturated(
        b: &mut CaptureCredit,
        start: Instant,
        interval: Duration,
        n: usize,
    ) -> Vec<Instant> {
        let mut now = start;
        let mut grabs = Vec::with_capacity(n);
        for _ in 0..n {
            let gate = b.earliest(now, interval);
            let grab = gate.max(now);
            b.charge();
            grabs.push(grab);
            now = grab;
        }
        grabs
    }

    #[test]
    fn capture_credit_pins_a_saturated_source_at_the_interval() {
        let interval = Duration::from_millis(10);
        let t0 = Instant::now();
        let mut b = CaptureCredit::new(t0);
        let grabs = grab_saturated(&mut b, t0, interval, 120);
        // Total may exceed the on-rate schedule by at most the burst cap —
        // 120 grabs span no less than (120 - 1 - CAP) intervals.
        let span = grabs[119].duration_since(grabs[0]);
        assert!(
            span >= interval.mul_f32(120.0 - 1.0 - CaptureCredit::CAP),
            "span {span:?} admits more than CAP frames of overshoot"
        );
        // Steady state is the interval, not 0.9 × interval.
        for w in grabs[20..].windows(2) {
            let gap = w[1].duration_since(w[0]);
            assert!(
                gap >= interval.mul_f32(0.999) && gap <= interval.mul_f32(1.001),
                "steady-state gap {gap:?} != interval {interval:?}"
            );
        }
    }

    #[test]
    fn capture_credit_never_delays_an_on_rate_or_slow_source() {
        let interval = Duration::from_millis(10);
        let t0 = Instant::now();
        let mut b = CaptureCredit::new(t0);
        // Half the pacing rate (60 fps game on a 120 fps session): every arrival
        // banks two frames and spends one — the gate is always already open.
        let mut now = t0;
        for _ in 0..50 {
            now += interval * 2;
            assert_eq!(
                b.earliest(now, interval),
                now,
                "slow source must not be gated"
            );
            b.charge();
        }
        // On-rate: never gated (credit hovers at the cap, never below 1).
        let mut b = CaptureCredit::new(t0);
        let mut now = t0;
        for _ in 0..50 {
            now += interval;
            assert_eq!(
                b.earliest(now, interval),
                now,
                "on-rate source must not be gated"
            );
            b.charge();
        }
    }

    #[test]
    fn capture_credit_burst_after_a_stall_is_capped() {
        let interval = Duration::from_millis(10);
        let t0 = Instant::now();
        let mut b = CaptureCredit::new(t0);
        // Settle into the gated steady state, then stall for 10 intervals.
        let grabs = grab_saturated(&mut b, t0, interval, 20);
        let stall_end = grabs[19] + interval * 10;
        // Recovery may run ahead of on-rate by at most CAP frames: the second
        // post-stall grab is already re-gated.
        let after = grab_saturated(&mut b, stall_end, interval, 3);
        assert_eq!(after[0], stall_end, "first post-stall grab is immediate");
        assert!(
            after[1].duration_since(after[0]) >= interval.mul_f32(2.0 - CaptureCredit::CAP),
            "second post-stall grab spent more than the burst cap"
        );
        assert!(
            after[2].duration_since(after[1]) >= interval.mul_f32(0.999),
            "third post-stall grab must be back on the interval grid"
        );
    }

    /// `wait_next_tick` over a mailbox that hands out its newest frame: `(grab, arrival)` of
    /// each frame taken. `encode(n)` is how long the loop is busy after its `n`th grab.
    fn run_mailbox(
        interval: Duration,
        arrivals: &[Instant],
        encode: impl Fn(usize) -> Duration,
    ) -> Vec<(Instant, Instant)> {
        let mut b = CaptureCredit::new(arrivals[0]);
        let mut taken = Vec::new();
        let (mut i, mut free) = (0, arrivals[0]);
        while i < arrivals.len() {
            while i + 1 < arrivals.len() && arrivals[i + 1] <= free {
                i += 1;
            }
            let grab = arrivals[i].max(free);
            taken.push((grab, arrivals[i]));
            i += 1;
            free = b.next_grab(grab, interval).max(grab + encode(taken.len()));
        }
        taken
    }

    /// One slow encode, the session's first or a later one, leaves no frame of a source
    /// exactly at the rate waiting in the mailbox.
    #[test]
    fn capture_credit_leaves_no_wait_after_a_slow_encode() {
        let interval = Duration::from_millis(10);
        let t0 = Instant::now();
        let arrivals: Vec<Instant> = (1..300).map(|k| t0 + interval * k).collect();
        for (slow_at, slow) in [(1, 2.4), (1, 1.6), (100, 1.7), (100, 3.3)] {
            let taken = run_mailbox(interval, &arrivals, |n| {
                if n == slow_at {
                    interval.mul_f32(slow)
                } else {
                    Duration::from_millis(2)
                }
            });
            for (grab, arrival) in &taken[taken.len() - 50..] {
                assert_eq!(
                    grab, arrival,
                    "a {slow}-interval encode at grab {slow_at} left frames waiting"
                );
            }
        }
    }

    /// A source at twice the rate stays inside the burst cap through slow encodes.
    #[test]
    fn capture_credit_holds_the_rate_through_slow_encodes() {
        let interval = Duration::from_millis(10);
        let t0 = Instant::now();
        let arrivals: Vec<Instant> = (1..2000).map(|k| t0 + interval * k / 2).collect();
        let taken = run_mailbox(interval, &arrivals, |n| {
            interval.mul_f32(if n % 40 == 0 { 2.6 } else { 0.2 })
        });
        let span = taken[taken.len() - 1].0.duration_since(taken[0].0);
        let banked = span.as_secs_f32() / interval.as_secs_f32();
        assert!(
            taken.len() as f32 <= banked + 1.0 + CaptureCredit::CAP,
            "{} frames in {banked} intervals",
            taken.len()
        );
    }

    /// A source at 2× the interval gets its next frame before any repeat; one at the
    /// interval, or none measured, keeps the plain half-interval keep-alive.
    #[test]
    fn a_slower_steady_source_outlives_the_keepalive() {
        let i = Duration::from_micros(8_333);
        assert_eq!(keepalive_wait(i, None, 0), i.mul_f32(0.5));
        assert_eq!(
            keepalive_wait(i, Some(i.as_nanos() as u64), 0),
            i.mul_f32(0.5)
        );
        let two = keepalive_wait(i, Some(2 * i.as_nanos() as u64), 0);
        assert!(two > i.mul_f32(1.4) && two < i.mul_f32(1.6), "{two:?}");
    }

    /// A still desktop keeps the sharpening repeats, then waits three intervals a repeat
    /// until a fresh frame is charged.
    #[test]
    fn an_idle_desktop_backs_off_after_the_sharpening_repeats() {
        let i = Duration::from_micros(8_333);
        assert_eq!(keepalive_wait(i, None, IDLE_REPEATS - 1), i.mul_f32(0.5));
        assert_eq!(keepalive_wait(i, None, IDLE_REPEATS), i * 3);
        assert_eq!(
            keepalive_wait(i, Some(i.as_nanos() as u64), IDLE_REPEATS + 9),
            i * 3
        );
        let mut credit = CaptureCredit::new(Instant::now());
        for _ in 0..IDLE_REPEATS {
            credit.note_repeat();
        }
        assert_eq!(credit.idle, IDLE_REPEATS);
        credit.charge();
        assert_eq!(credit.idle, 0);
    }

    /// A feed whose `wait_paced` answers from `pokes` at once, recording what it was asked.
    struct Scripted {
        pokes: std::collections::VecDeque<bool>,
        waits: Vec<(Instant, Instant)>,
    }

    impl pf_capture::Feed for Scripted {
        fn wait_arrival(&mut self, _deadline: Instant) {}

        fn wait_paced(&mut self, not_before: Instant, deadline: Instant) -> pf_capture::Paced {
            self.waits.push((not_before, deadline));
            match self.pokes.pop_front() {
                Some(true) => pf_capture::Paced::Poked,
                _ => pf_capture::Paced::Due,
            }
        }
    }

    impl crate::capture::Capturer for Scripted {
        fn next_frame(
            &mut self,
            _budget: pf_capture::FirstFrame,
        ) -> anyhow::Result<crate::capture::CapturedFrame> {
            anyhow::bail!("scripted feed only")
        }

        fn feed(&mut self) -> Option<&mut dyn pf_capture::Feed> {
            Some(self)
        }
    }

    /// A fresh tick that grabbed `ago` before the wait, on a 100 ms source at the rate: the
    /// waits it asked of a feed that pokes once. `vr`: ungated and with the repeat held, as a VR
    /// session waits.
    fn poked_tick(ago: Duration, vr: bool) -> (Instant, Vec<(Instant, Instant)>) {
        let interval = Duration::from_millis(100);
        let t_cap = Instant::now() - ago;
        let mut feed = Scripted {
            pokes: [true].into(),
            waits: Vec::new(),
        };
        let mut credit = CaptureCredit::new(t_cap - interval * 4);
        credit.ungated = vr;
        let mut next = Instant::now() + interval * 2;
        let frame = crate::capture::CapturedFrame {
            width: 4,
            height: 4,
            pts_ns: 0,
            format: crate::capture::PixelFormat::Bgrx,
            payload: pf_frame::FramePayload::Cpu(vec![0; 64]),
            cursor: None,
            provenance: Default::default(),
        };
        let mut enc = Owes {
            owes: None,
            asks: 0,
        };
        let period = Some(interval.as_nanos() as u64);
        let fresh = Some(t_cap);
        let waited = wait_tick_or_au(
            &mut feed,
            &mut enc,
            &frame,
            &mut credit,
            &mut next,
            fresh,
            interval,
            period,
            vr,
        );
        assert!(matches!(waited, Waited::Tick));
        (t_cap, feed.waits)
    }

    /// A poke far from the next frame ends the credit gate at once; one landing inside the
    /// loop's own busy time of it waits for that frame, no longer than that time past it.
    #[test]
    fn a_poke_ends_the_gate_unless_the_next_frame_is_closer() {
        let interval = Duration::from_millis(100);
        let (t_cap, waits) = poked_tick(Duration::ZERO, false);
        assert_eq!(waits.len(), 1, "the poke ended the wait");
        assert_eq!(
            waits[0].0,
            t_cap + interval.mul_f32(0.9),
            "the gate it ended"
        );
        let busy = Duration::from_millis(95);
        let (t_cap, waits) = poked_tick(busy, false);
        assert_eq!(waits.len(), 2, "the wait went on after the poke");
        let latest = waits[1].1.duration_since(t_cap + interval);
        assert!(waits[1].1 < waits[0].1, "bounded past the frame");
        assert!(latest >= busy && latest < busy * 2, "{latest:?}");
    }

    /// A VR session's wait: a new frame ends it from the start, however soon after the last
    /// grab, a repeat only three intervals past `next`, and a poke at once.
    #[test]
    fn a_vr_wait_gates_no_frame_and_holds_the_repeat() {
        let interval = Duration::from_millis(100);
        let (t_cap, waits) = poked_tick(Duration::ZERO, true);
        assert_eq!(waits.len(), 1, "the poke ended the wait");
        let (not_before, deadline) = waits[0];
        assert!(not_before <= t_cap, "a frame that lands now waits");
        let held = deadline.duration_since(t_cap + interval * 2);
        assert!((interval * 3..interval * 4).contains(&held), "{held:?}");
    }

    /// How the arrival wait meets a poke: `Asleep` sleeps out the credit gate (the default
    /// [`pf_capture::Feed::wait_paced`]), `Deaf` hears none (a feed with no `arrival_poke`),
    /// `PokeAware` asks [`CaptureCredit::poke_waits`].
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Gate {
        Asleep,
        Deaf,
        PokeAware,
    }

    /// One tick of [`simulate`]: its start, the arrival it took (`None`: a repeat), and
    /// whether it carried an ask.
    struct SimTick {
        at: Instant,
        took: Option<Instant>,
        ask: bool,
    }

    /// The tick loop on a virtual clock over a mailbox: frames at `arrivals`, asks (each
    /// with its poke) at `asks`, every tick `busy` long. Each wait is `wait_next_tick`'s,
    /// over the real [`CaptureCredit`], computed instead of slept. A tick whose wait heard a
    /// poke stamps the poke window.
    fn simulate(
        gate: Gate,
        interval: Duration,
        arrivals: &[Instant],
        asks: &[Instant],
        busy: Duration,
    ) -> Vec<SimTick> {
        let (period, period_ns) = (interval, Some(interval.as_nanos() as u64));
        let end = *arrivals.last().unwrap();
        let mut credit = CaptureCredit::new(arrivals[0]);
        credit.busy = busy;
        let (mut a, mut carried, mut poked) = (0, 0, 0);
        let mut t = arrivals[0];
        let mut ticks = Vec::new();
        while t < end {
            let reached = asks[carried..].iter().take_while(|&&q| q <= t).count();
            carried += reached;
            poked = poked.max(carried);
            while a + 1 < arrivals.len() && arrivals[a + 1] <= t {
                a += 1;
            }
            let took = (arrivals[a] <= t).then(|| {
                a += 1;
                arrivals[a - 1]
            });
            ticks.push(SimTick {
                at: t,
                took,
                ask: reached > 0,
            });
            let start = t + busy;
            let not_before = match took {
                Some(_) => credit.next_grab(t, interval),
                None => {
                    credit.note_repeat();
                    start
                }
            };
            let mut deadline = start + interval + keepalive_wait(interval, period_ns, credit.idle);
            let (window, mut heard) = (interval.max(ASK_EVERY), false);
            t = loop {
                let arrival = arrivals.get(a).copied().unwrap_or(end + interval * 9);
                let natural = not_before.max(arrival.min(deadline));
                let Some(&q) = asks
                    .get(poked)
                    .filter(|&&q| q < natural && gate != Gate::Deaf)
                else {
                    break natural;
                };
                let seen = q.max(start);
                poked += asks[poked..].iter().take_while(|&&x| x <= seen).count();
                heard = true;
                match gate {
                    Gate::PokeAware => match credit.poke_waits(seen, not_before, period, window) {
                        Some(latest) => deadline = deadline.min(latest),
                        None => break seen,
                    },
                    _ => break seen.max(not_before),
                }
            };
            if heard && gate == Gate::PokeAware {
                credit.poked = Some(t);
            }
        }
        ticks
    }

    /// A source at the rate and one ask `x` after a fresh grab: ask to the tick that carries
    /// it, whether that tick took a fresh frame, and the longest any fresh frame waited.
    fn one_ask(gate: Gate, hz: u32, busy: Duration, x: Duration) -> (Duration, bool, Duration) {
        let interval = Duration::from_secs(1) / hz;
        let t0 = Instant::now();
        let arrivals: Vec<Instant> = (0..40).map(|k| t0 + interval * k).collect();
        let ask = arrivals[20] + x;
        let ticks = simulate(gate, interval, &arrivals, &[ask], busy);
        let acted = ticks.iter().find(|t| t.ask).expect("the ask is carried");
        let late = ticks.iter().filter_map(|t| t.took.map(|a| t.at - a)).max();
        (acted.at - ask, acted.took.is_some(), late.unwrap())
    }

    /// Every phase of an ask against a source at the rate, 3 ms ticks: the poke-aware wait
    /// acts no later than [`Gate::Asleep`] unless a fresh frame carries the ask on time, and no
    /// fresh frame ever waits on its arrival. `--nocapture` prints the before/after table.
    #[test]
    fn an_ask_ends_the_gate_without_delaying_a_fresh_frame() {
        let busy = Duration::from_millis(3);
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        for hz in [60, 120] {
            let interval = Duration::from_secs(1) / hz;
            let mut rows = Vec::new();
            for step in 0..200 {
                let x = interval * step / 200;
                let row =
                    [Gate::Asleep, Gate::Deaf, Gate::PokeAware].map(|g| one_ask(g, hz, busy, x));
                let (act, fresh, late) = row[2];
                assert!(
                    act <= row[0].0 || fresh,
                    "{hz} Hz at {x:?}: {act:?} after {:?}",
                    row[0].0
                );
                assert!(
                    act <= row[1].0,
                    "{hz} Hz at {x:?}: later than no poke at all"
                );
                assert_eq!(
                    late,
                    Duration::ZERO,
                    "{hz} Hz at {x:?}: a fresh frame waited"
                );
                rows.push(row);
            }
            let short_tail = Duration::from_micros(4_450);
            let at_tail = [Gate::Asleep, Gate::Deaf, Gate::PokeAware]
                .map(|g| ms(one_ask(g, hz, busy, short_tail).0));
            for (i, name) in ["pipewire today", "direct today", "poke-aware"]
                .iter()
                .enumerate()
            {
                let acts: Vec<f64> = rows.iter().map(|r| ms(r[i].0)).collect();
                let late: Vec<f64> = rows.iter().map(|r| ms(r[i].2)).collect();
                println!(
                    "{hz} Hz {name}: ask->act mean {:.2} max {:.2} ms, short tail {:.2} ms; \
                     fresh frames late {} of {}, max {:.2} ms",
                    acts.iter().sum::<f64>() / acts.len() as f64,
                    acts.iter().cloned().fold(0.0, f64::max),
                    at_tail[i],
                    late.iter().filter(|&&l| l > 0.0).count(),
                    late.len(),
                    late.iter().cloned().fold(0.0, f64::max),
                );
            }
            assert_eq!(
                at_tail[2], 0.0,
                "{hz} Hz: the short-tail ask acts on landing"
            );
        }
    }

    /// Ten asks a second change neither how many fresh frames the loop takes nor when, past
    /// one repeat tick each: a source at the rate, and one at twice it the gate holds back.
    #[test]
    fn asks_add_one_tick_each_and_keep_the_rate() {
        let busy = Duration::from_millis(3);
        for (hz, per_interval) in [(120u32, 1u32), (60, 1), (120, 2)] {
            let interval = Duration::from_secs(1) / hz;
            let t0 = Instant::now();
            let arrivals: Vec<Instant> = (0..hz * 10 * per_interval)
                .map(|k| t0 + interval * k / per_interval)
                .collect();
            let asks: Vec<Instant> = (1..100u32)
                .map(|k| {
                    let drift = Duration::from_micros(u64::from(k * 1_370 % 8_000));
                    t0 + Duration::from_millis(100) * k + drift
                })
                .collect();
            let fresh = |ticks: &[SimTick]| ticks.iter().filter(|t| t.took.is_some()).count();
            let quiet = simulate(Gate::PokeAware, interval, &arrivals, &[], busy);
            let today = simulate(Gate::Asleep, interval, &arrivals, &asks, busy);
            let asked = simulate(Gate::PokeAware, interval, &arrivals, &asks, busy);
            let (f0, f1) = (fresh(&quiet), fresh(&asked));
            assert!(
                f1.abs_diff(f0) <= 1,
                "{hz}x{per_interval}: {f0} fresh, {f1} with asks"
            );
            assert!(
                fresh(&today).abs_diff(f0) <= 1,
                "{hz}x{per_interval}: today"
            );
            assert!(
                asked.len() <= quiet.len() + asks.len(),
                "{hz}x{per_interval}: ticks"
            );
            if per_interval == 1 {
                let late = asked.iter().filter_map(|t| t.took.map(|a| t.at - a)).max();
                assert_eq!(late, Some(Duration::ZERO), "{hz}: a fresh frame waited");
            }
            println!(
                "{hz} Hz, source x{per_interval}: fresh {f0} quiet, {} today, {f1} poke-aware; \
                 ticks {} quiet, {} today, {} poke-aware, {} asks",
                fresh(&today),
                quiet.len(),
                today.len(),
                asked.len(),
                asks.len()
            );
        }
    }

    /// Asks one per interval at half an interval after each arrival, and asks every 200 µs,
    /// add at most one tick a poke window, at any rate and on a source at the rate or at 1 Hz.
    /// No fresh frame waits on the source at the rate.
    #[test]
    fn a_timed_ask_storm_adds_at_most_one_tick_a_window() {
        let busy = Duration::from_millis(3);
        for hz in [60u32, 120, 240] {
            let interval = Duration::from_secs(1) / hz;
            let window = interval.max(ASK_EVERY);
            for source in [interval, Duration::from_secs(1)] {
                let t0 = Instant::now();
                let span = Duration::from_secs(10);
                let n = (span.as_nanos() / source.as_nanos()) as u32;
                let arrivals: Vec<Instant> = (0..=n).map(|k| t0 + source * k).collect();
                let phased: Vec<Instant> = (1..hz * 10)
                    .map(|k| t0 + interval * k + interval / 2)
                    .collect();
                let storm: Vec<Instant> = (1..50_000u32)
                    .map(|k| t0 + Duration::from_micros(200) * k)
                    .collect();
                let quiet = simulate(Gate::PokeAware, interval, &arrivals, &[], busy).len();
                let most = quiet + (span.as_nanos() / window.as_nanos()) as usize + 1;
                for asks in [&phased, &storm] {
                    let ticks = simulate(Gate::PokeAware, interval, &arrivals, asks, busy);
                    assert!(
                        ticks.len() <= most,
                        "{hz} Hz, {source:?}: {} > {most}",
                        ticks.len()
                    );
                    if source == interval {
                        let late = ticks.iter().filter_map(|t| t.took.map(|a| t.at - a)).max();
                        assert_eq!(late, Some(Duration::ZERO), "{hz} Hz: a fresh frame waited");
                    }
                }
            }
        }
    }

    /// Two ticks a feed pokes: the first ends on its poke; the second, inside the poke window,
    /// waits on until the window ends.
    #[test]
    fn a_second_poke_inside_the_window_waits_for_its_end() {
        let interval = Duration::from_millis(10);
        let mut feed = Scripted {
            pokes: [true, true, false].into(),
            waits: Vec::new(),
        };
        let mut credit = CaptureCredit::new(Instant::now() - interval * 4);
        let frame = crate::capture::CapturedFrame {
            width: 4,
            height: 4,
            pts_ns: 0,
            format: crate::capture::PixelFormat::Bgrx,
            payload: pf_frame::FramePayload::Cpu(vec![0; 64]),
            cursor: None,
            provenance: Default::default(),
        };
        let mut enc = Owes {
            owes: None,
            asks: 0,
        };
        let mut next = Instant::now() + Duration::from_secs(1);
        let mut tick = |credit: &mut CaptureCredit, next: &mut Instant| {
            *next = Instant::now() + Duration::from_secs(1);
            wait_next_tick(
                &mut feed, &mut enc, &frame, credit, next, None, interval, None,
            );
            feed.waits.len()
        };
        assert_eq!(
            tick(&mut credit, &mut next),
            1,
            "the first poke ended the wait"
        );
        let poked = credit.poked.expect("the first tick heard its poke");
        assert_eq!(tick(&mut credit, &mut next), 3, "the second poke waited on");
        let waits = &feed.waits;
        assert!(waits[2].1 <= poked + ASK_EVERY, "{:?}", waits[2].1 - poked);
    }

    /// Answers the first ask at once with nothing owed, a poke; every later one at its
    /// deadline. `deadlines` records each ask's deadline.
    struct PokesOnce {
        deadlines: Vec<Instant>,
    }

    impl crate::encode::Encoder for PokesOnce {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn ready_aus(&mut self, deadline: Instant) -> Option<usize> {
            self.deadlines.push(deadline);
            if self.deadlines.len() > 1 {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
            Some(0)
        }
    }

    /// A capturer with no feed, as the driver's and the capture worker's are.
    struct NoFeed;

    impl crate::capture::Capturer for NoFeed {
        fn next_frame(
            &mut self,
            _budget: pf_capture::FirstFrame,
        ) -> anyhow::Result<crate::capture::CapturedFrame> {
            anyhow::bail!("no frames")
        }
    }

    /// A pixel-less poke less than a window after the last one waits for the window's end,
    /// not the grid's, and the tick it ends stamps the window again.
    #[test]
    fn a_pixel_less_poke_inside_the_window_waits() {
        let interval = Duration::from_millis(10);
        let frame = crate::capture::CapturedFrame {
            width: 4,
            height: 4,
            pts_ns: 0,
            format: crate::capture::PixelFormat::Bgrx,
            payload: pf_frame::FramePayload::Pixelless,
            cursor: None,
            provenance: Default::default(),
        };
        let mut credit = CaptureCredit::new(Instant::now());
        let poked = Instant::now() - Duration::from_millis(50);
        credit.poked = Some(poked);
        let mut enc = PokesOnce {
            deadlines: Vec::new(),
        };
        let mut next = Instant::now() + Duration::from_secs(1);
        let waited = wait_tick_or_au(
            &mut NoFeed,
            &mut enc,
            &frame,
            &mut credit,
            &mut next,
            None,
            interval,
            None,
            false,
        );
        assert!(matches!(waited, Waited::Tick));
        assert_eq!(enc.deadlines.len(), 2, "the poke was held");
        assert!(enc.deadlines[1] <= poked + ASK_EVERY);
        assert!(credit.poked.is_some_and(|p| p >= poked + ASK_EVERY));
    }

    #[test]
    fn percentile_picks_expected_ranks() {
        let mut v = vec![90, 10, 50, 70, 30];
        assert_eq!(percentile(&mut v, 0.0), 10);
        assert_eq!(percentile(&mut v, 0.5), 50);
        assert_eq!(percentile(&mut v, 0.99), 90);
        assert_eq!(percentile(&mut [], 0.5), 0);
    }

    #[test]
    fn a_turn_starts_after_the_last_and_runs_out_unused() {
        let turns = Turns::default();
        let at = |ms: u64| turns.epoch + Duration::from_millis(ms);
        let ms = Duration::from_millis;
        assert_eq!(turns.take(at(10), ms(5)), ms(0));
        assert_eq!(turns.take(at(12), ms(5)), ms(3), "the first's end");
        assert_eq!(turns.take(at(12), ms(5)), ms(8));
        // Nobody sent in the last two.
        assert_eq!(turns.take(at(30), ms(5)), ms(0));
    }

    /// At 8 Mbit/s a turn of 1,000 bytes is 1 ms.
    #[test]
    fn a_turn_covers_no_more_of_a_frame_than_its_most() {
        let ms = Duration::from_millis;
        let mut p = Pacer::new(Ports::default(), None);
        p.decide(4_000, Some(8_000), false);
        p.begin(9_000);
        assert_eq!(p.turn_of(9_000), ms(0), "alone on its path");
        let turns = Arc::new(Turns::default());
        p.share(Some((turns.clone(), 40_000)));
        p.begin(0);
        let slices = [30_000, 30_000, 30_000].map(|bytes| p.turn_of(bytes));
        assert_eq!(slices, [ms(30), ms(10), ms(0)]);
        // Another session's turn of 60 ms goes first.
        turns.take(Instant::now(), ms(60));
        p.begin(100_000);
        let before = Instant::now();
        p.take_turn(100_000);
        assert!(p.turn_waited() && before.elapsed() > ms(10));
        assert_eq!(p.turn_left, 0);
        p.begin(9_000);
        assert!(!p.turn_waited());
    }
}
