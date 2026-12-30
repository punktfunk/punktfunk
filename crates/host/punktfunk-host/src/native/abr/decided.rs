//! What the rule decided for a session, for the threads that act on it.
//!
//! The thread that steps the rule writes it. The stream and send threads read it without a lock,
//! and nobody waits for a newer one, so a rule that stands still leaves the session at the last
//! decision.

use crate::send_pacing::Turns;
use punktfunk_core::abr::frame_rule::{Decision, Stage, Why, LEAST_BUDGET};
use punktfunk_core::abr::record::Sent;
use punktfunk_core::quic::v2::report::Arrival;
use punktfunk_core::quic::{RateLine, RateReason};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Present for a session whose rate the host decides, and for no other.
pub(crate) struct Decided {
    /// `ask << 32 | pace`, both kbps. Zero for one that is not known yet.
    rates: AtomicU64,
    /// When the last train left: the opening one, or the one after a pause.
    train: Mutex<Option<Instant>>,
    /// Video may leave: the rule knows the link, or its wait for the train is over.
    opened: AtomicBool,
    /// A train is due after a pause, and the rule was not told of it yet. What it decides
    /// meanwhile rests on the link from before the pause.
    train_due: AtomicBool,
    /// `sent << 32 | arrived`: packets of the frames whose fate is known, both counts wrapping.
    packets: AtomicU64,
    /// The most bytes of a frame one turn covers.
    turn_bytes: AtomicUsize,
    /// The turns of the session's path, from the first time another session shared it.
    turns: OnceLock<Arc<Turns>>,
    /// Another session shares the path now.
    shared: AtomicBool,
    line: watch::Sender<Option<RateLine>>,
    /// The client's adapter holds a frame's last packets ([`HeldTails`]).
    tails_held: AtomicBool,
    /// The longest pause inside each frame that the client reported, microseconds.
    #[cfg(test)]
    pub(crate) pauses_us: std::sync::Mutex<Vec<u32>>,
}

impl Default for Decided {
    fn default() -> Decided {
        Decided {
            rates: AtomicU64::new(0),
            train: Mutex::new(None),
            opened: AtomicBool::new(false),
            train_due: AtomicBool::new(false),
            packets: AtomicU64::new(0),
            turn_bytes: AtomicUsize::new(0),
            turns: OnceLock::new(),
            shared: AtomicBool::new(false),
            line: watch::channel(None).0,
            tails_held: AtomicBool::new(false),
            #[cfg(test)]
            pauses_us: Default::default(),
        }
    }
}

impl Decided {
    /// The rate the encoder is to be asked for, as a whole wire budget: the rule's, or less for an
    /// encoder that overshoots ([`Ask`]). `None` before the first decision.
    pub(crate) fn ask_kbps(&self) -> Option<u32> {
        let ask = (self.rates.load(Ordering::Relaxed) >> 32) as u32;
        (ask > 0).then_some(ask)
    }

    /// The pace of the next frame. `None` while the rule knows no link.
    pub(crate) fn pace_kbps(&self) -> Option<u32> {
        let pace = self.rates.load(Ordering::Relaxed) as u32;
        (pace > 0).then_some(pace)
    }

    /// Every frame is followed by a packet that frees its last ones
    /// ([`punktfunk_core::session::Session::follow_frame`]).
    pub(crate) fn tails_held(&self) -> bool {
        self.tails_held.load(Ordering::Relaxed)
    }

    pub(super) fn mark_tails_held(&self) {
        self.tails_held.store(true, Ordering::Relaxed);
    }

    pub(crate) fn train_left(&self, at: Instant) {
        *self.train.lock().unwrap_or_else(|e| e.into_inner()) = Some(at);
    }

    /// When the last train left. `None` before the opening one, and for good if that could not
    /// be sent.
    pub(crate) fn train_out(&self) -> Option<Instant> {
        *self.train.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Another train leaves about now, and no video until the rule has decided on its report.
    pub(crate) fn measure_again(&self) {
        self.train_due.store(true, Ordering::Release);
        self.train_left(Instant::now());
    }

    /// The rule was told of a train, so the video waits for what it decides next. The thread that
    /// steps the rule calls this, so no decision from before the train opens the video after it.
    pub(super) fn train_told(&self) {
        self.opened.store(false, Ordering::Release);
        self.train_due.store(false, Ordering::Release);
    }

    pub(crate) fn opened(&self) -> bool {
        !self.train_due.load(Ordering::Acquire) && self.opened.load(Ordering::Acquire)
    }

    /// The rate in force and what sets it, each time either changes.
    pub(crate) fn lines(&self) -> watch::Receiver<Option<RateLine>> {
        let mut lines = self.line.subscribe();
        lines.mark_changed();
        lines
    }

    /// The newest of [`Self::lines`].
    pub(crate) fn line(&self) -> Option<RateLine> {
        *self.line.borrow()
    }

    /// The packets lost per million since the last call with the same `mark`, which starts at zero.
    pub(crate) fn lost_ppm(&self, mark: &mut u64) -> u32 {
        let now = self.packets.load(Ordering::Relaxed);
        let was = std::mem::replace(mark, now);
        let sent = ((now >> 32) as u32).wrapping_sub((was >> 32) as u32);
        let arrived = (now as u32).wrapping_sub(was as u32);
        let lost = u64::from(sent.saturating_sub(arrived));
        (lost * 1_000_000 / u64::from(sent.max(1))) as u32
    }

    pub(crate) fn count(&self, sent: u32, arrived: u32) {
        let packets = u64::from(sent) << 32 | u64::from(arrived);
        self.packets.store(packets, Ordering::Relaxed);
    }

    /// The turns its frames take on a path another session shares, and the most bytes of a frame
    /// one covers. `None` for a session alone on its path.
    pub(crate) fn turns(&self) -> Option<(Arc<Turns>, usize)> {
        let shared = self.shared.load(Ordering::Acquire);
        let turns = self.turns.get().filter(|_| shared)?;
        Some((turns.clone(), self.turn_bytes.load(Ordering::Relaxed)))
    }

    /// Takes in the sessions that share the path now. The first to share one begins its turns.
    pub(crate) fn share_with<'a>(&self, others: impl Iterator<Item = &'a Decided>) {
        // Two pairs of sessions that turn out to share one path keep the turns of each pair.
        let mut others = others.peekable();
        let shared = others.peek().is_some();
        if shared {
            let mut theirs = || others.find_map(|o| o.turns.get().cloned());
            self.turns.get_or_init(|| theirs().unwrap_or_default());
        }
        self.shared.store(shared, Ordering::Release);
    }

    /// Takes in a decision of a session with a rate the user `fixed`, or with none, and the rate to
    /// `ask` the encoder for. The line names the rule's own. A decision from before the opening
    /// train or a frame left, before the session `began`, opens nothing.
    pub(super) fn decide(&self, d: &Decision, ask: u32, began: bool, fixed: bool) {
        let target = target_kbps(d);
        let pace = d.pace.map_or(0, |bytes_per_us| kbps(bytes_per_us * 8e6));
        let rates = u64::from(ask) << 32 | u64::from(pace);
        self.rates.store(rates, Ordering::Relaxed);
        let turn_bytes = (TURN_BUDGETS * d.budget) as usize;
        self.turn_bytes.store(turn_bytes, Ordering::Relaxed);
        if d.hold_video || !began {
            return;
        }
        // After the rates: the stream thread reads the target once it sees this.
        self.opened.store(true, Ordering::Release);
        let line = RateLine {
            code: code(d, fixed),
            bitrate_kbps: target,
            loss_ppm: (d.loss * 1e6).round() as u32,
        };
        self.line.send_if_modified(|told| {
            let news = told.is_none_or(|t| (t.code, t.bitrate_kbps) != (line.code, target));
            if news {
                *told = Some(line);
            }
            news
        });
    }
}

/// The part of a frame one turn covers, in budgets. The slack a link's share leaves takes a frame
/// this large, and an encoder that puts out more is at fault for the rest.
const TURN_BUDGETS: f64 = 1.4;

fn kbps(bits_per_s: f64) -> u32 {
    (bits_per_s / 1e3).round() as u32
}

/// The rate the rule wants on the wire.
pub(super) fn target_kbps(d: &Decision) -> u32 {
    kbps(d.rate_bps * d.target / d.budget)
}

/// The least time between two rates of an encoder that takes a new one only with a rebuild. Each
/// rebuild sends a keyframe, so it is the spacing of the client's controller, `CHANGE_COOLDOWN`.
const REBUILD_EVERY: Duration = Duration::from_millis(1500);

/// Whether an encoder at `from` kbps, last rebuilt for its rate `since` ago, is rebuilt for `to`
/// now. A rate under 0.7 of its own does not wait: the rule gives a stream 0.7 of its link, so
/// the running rate is over the whole link and its queue grows with every frame.
pub(crate) fn rebuild_due(from: u32, to: u32, since: Duration) -> bool {
    since >= REBUILD_EVERY || u64::from(to) * 10 < u64::from(from) * 7
}

/// Frames with held last packets ([`HeldTails`]) that turn the following packet on, and the
/// client time they must fall within. A stall of the link passes for one a few times a minute.
const HELD_TAILS: usize = 8;
const HELD_WITHIN_US: u64 = 60_000_000;
/// How far from due the next frame may arrive. A frame behind a stall of the link is later.
const DUE_WITHIN_US: u64 = 700;
/// Frames whose send time is kept for their reports.
const SENT_TIMES: usize = 64;

/// Whether the client's adapter holds a frame's last packets until a later packet arrives,
/// read off its frame reports. Such a frame's last read is the next frame's first, after a
/// pause of half the time between the two frames or more, and the next frame arrives as far
/// behind it as it left.
pub(super) struct HeldTails {
    /// Index of each of the newest frames, and when it had left, the host's clock.
    sent_us: [Option<(u32, u64)>; SENT_TIMES],
    last: Option<Arrival>,
    /// When the last packets of the newest such frames were freed, the client's clock.
    freed_us: VecDeque<u64>,
}

impl Default for HeldTails {
    fn default() -> HeldTails {
        HeldTails {
            sent_us: [None; SENT_TIMES],
            last: None,
            freed_us: VecDeque::new(),
        }
    }
}

impl HeldTails {
    pub(super) fn sent(&mut self, index: u32, at_us: u64) {
        self.sent_us[index as usize % SENT_TIMES] = Some((index, at_us));
    }

    fn sent_at(&self, index: u32) -> Option<u64> {
        let (of, at_us) = self.sent_us[index as usize % SENT_TIMES]?;
        (of == index).then_some(at_us)
    }

    /// One frame's report. `true` with the one that makes [`HELD_TAILS`] in time.
    pub(super) fn note(&mut self, a: &Arrival) -> bool {
        let before = self.last.replace(*a);
        let freed = before.and_then(|b| {
            let (first, next) = (b.first_read_us?, a.first_read_us?);
            let apart = next.checked_sub(first)?;
            let due = self.sent_at(a.index)?.checked_sub(self.sent_at(b.index)?)?;
            let follows = b.index.wrapping_add(1) == a.index;
            let together = first + u64::from(b.span_us?) == next;
            let paused = u64::from(b.longest_gap_us?) * 2 >= apart;
            let on_time = apart.abs_diff(due) <= DUE_WITHIN_US;
            (follows && together && paused && on_time).then_some(next)
        });
        let Some(at) = freed else {
            return false;
        };
        self.freed_us.push_back(at);
        if self.freed_us.len() > HELD_TAILS {
            self.freed_us.pop_front();
        }
        self.freed_us.len() == HELD_TAILS && at.saturating_sub(self.freed_us[0]) <= HELD_WITHIN_US
    }
}

/// How far back an encoder's overshoot counts.
const OVERSHOOT_US: u64 = 1_000_000;

/// The rate an encoder is asked for so that the wire carries the rule's target. An encoder that
/// overshoots is asked for less by as much, but for no less than the smallest frames carry.
#[derive(Default)]
pub(super) struct Ask {
    /// When each frame of the last second left, its bytes on the wire, and the bytes asked for.
    frames: VecDeque<(u64, f64, f64)>,
    /// The session is a second old, so one correction is the whole of it.
    whole: bool,
    /// The rate of [`LEAST_BUDGET`] at the stream's refresh, kbps. A lower ask saves no byte.
    least: u32,
    /// The rule's target at the last ask, and that ask, both kbps.
    last: Option<(u32, u32)>,
}

impl Ask {
    /// A frame of a stream at `refresh_mhz` left at `at_us`. It was asked for at the rate its
    /// encoder ran at then.
    pub(super) fn sent(&mut self, at_us: u64, sent: &Sent, refresh_mhz: u32) {
        let asked = f64::from(sent.target_kbps) * 125e3 / f64::from(refresh_mhz.max(1));
        self.frames.push_back((at_us, sent.bytes() as f64, asked));
        self.least = kbps(LEAST_BUDGET * 8.0 * f64::from(refresh_mhz) / 1e3);
        while let Some(&(oldest_us, ..)) = self.frames.front() {
            if at_us.saturating_sub(oldest_us) < OVERSHOOT_US {
                break;
            }
            self.frames.pop_front();
            self.whole = true;
        }
    }

    /// Bytes on the wire per byte asked over the last second, at least one. Its largest frame is
    /// left out, so that a keyframe moves no rate. A second with few frames counts as a full one,
    /// or the first of them after a pause would stand for all of it.
    fn overshoot(&self) -> f64 {
        if !self.whole {
            return 1.0;
        }
        let of = |f: fn(&(u64, f64, f64)) -> f64| self.frames.iter().map(f).sum::<f64>();
        let largest = self.frames.iter().max_by(|a, b| a.1.total_cmp(&b.1));
        let (_, most, its) = largest.copied().unwrap_or_default();
        let (out, asked) = (of(|f| f.1) - most, of(|f| f.2) - its);
        let full = self.last.map_or(0.0, |(_, ask)| f64::from(ask) * 125.0);
        1.0 + (out - asked).max(0.0) / asked.max(full).max(1.0)
    }

    /// The rate to ask for at the rule's `target`, corrected no further down than the rate of the
    /// smallest frames. It stays while the corrected rate is within a tenth of it, unless the
    /// target fell by more than that. A rate the user `fixed` is asked for as it is.
    pub(super) fn rate(&mut self, target: u32, fixed: bool) -> u32 {
        let ask = match fixed {
            true => target,
            false => {
                ((f64::from(target) / self.overshoot()).round() as u32).max(self.least.min(target))
            }
        };
        let near = |&(rule, last): &(u32, u32)| {
            !fixed && target >= rule - rule / 10 && ask.abs_diff(last) <= last / 10
        };
        self.last = self.last.filter(near).or(Some((target, ask)));
        self.last.map_or(ask, |(_, ask)| ask)
    }
}

#[cfg(test)]
impl Decided {
    /// A decision at these rates, the opening over.
    pub(crate) fn set(&self, ask_kbps: u32, pace_kbps: u32) {
        let rates = u64::from(ask_kbps) << 32 | u64::from(pace_kbps);
        self.rates.store(rates, Ordering::Relaxed);
        self.turn_bytes.store(1 << 20, Ordering::Relaxed);
        self.opened.store(true, Ordering::Release);
    }
}

/// The [`RateReason`] of a decision, `0` for a fixed rate that every stage carries. A stage that
/// can't hold a fixed rate is named before what else is wrong with it, but a client that sends no
/// reports is named first: nothing the rule says of a stage is known then.
fn code(d: &Decision, fixed: bool) -> u8 {
    use RateReason as R;
    let reason = match (d.why, d.stage) {
        (Why::NoReports, _) => R::NoReports,
        (_, Stage::Link) if fixed => R::FixedLink,
        (_, Stage::Encoder) if fixed => R::FixedEncoder,
        (_, Stage::Decoder) if fixed => R::FixedDecoder,
        (Why::LinkTooSlow, _) => R::LinkBelowMode,
        (Why::HostLate, _) => R::HostLate,
        (Why::LinkBehind, _) => R::LinkBehind,
        (Why::LinkLoss, _) => R::LinkLoses,
        (Why::EncoderSlow, _) => R::EncoderSlow,
        (Why::DecoderSlow, _) => R::DecoderSlow,
        (Why::PictureNeedsNoMore, _) => R::PictureFull,
        (Why::Bound, Stage::Link) => R::Link,
        (Why::Bound, Stage::Encoder) => R::Encoder,
        (Why::Bound, Stage::Decoder) => R::Decoder,
        (Why::Bound, Stage::Mode) => R::Mode,
        (Why::Bound, Stage::Fixed) => return 0,
    };
    reason as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames leave 6.9 ms apart. A frame with held last packets ends in the next frame's first
    /// read after a 6 ms pause, and that frame is on time. Behind a stall of the link the next
    /// frame is late.
    #[test]
    fn eight_held_tails_in_a_minute_turn_the_following_packet_on() {
        const APART: u64 = 6_900;
        let frame = |index: u32, late_us: u64, span_us, gap_us| Arrival {
            index,
            first_read_us: Some(u64::from(index) * APART + late_us),
            span_us: Some(span_us),
            longest_gap_us: Some(gap_us),
            ..Default::default()
        };
        let run = |held_every: u32, stalled_every: u32| {
            let mut tails = HeldTails::default();
            (0..20_000u32).find(|&index| {
                tails.sent(index, 1_000_000 + u64::from(index) * APART);
                let a = if index % held_every == 0 {
                    frame(index, 0, APART as u32, 6_000)
                } else if index % stalled_every == 5 {
                    frame(index, 0, 20_000, 19_000)
                } else if index % stalled_every == 6 {
                    frame(index, 20_000 - APART, 100, 0)
                } else {
                    frame(index, 0, 300, 100)
                };
                tails.note(&a)
            })
        };
        assert_eq!(
            run(100, 3_000),
            Some(701),
            "the report after the eighth held frame"
        );
        assert_eq!(
            run(3_000, 10),
            None,
            "stalls, and seven frames with held last packets"
        );
        assert_eq!(run(1_500, 30_000), None, "one every ten seconds");
    }

    /// 20 Mbit/s at 60 Hz, as the encoder is asked for it.
    fn decision(why: Why, stage: Stage) -> Decision {
        Decision {
            budget: 41_667.0,
            target: 41_667.0,
            rate_bps: 20e6,
            pace: Some(4.0),
            factor: 1.0,
            cost: Some(0.25),
            stage,
            why,
            hold_video: false,
            sample: None,
            trouble: false,
            loss: 0.0125,
        }
    }

    #[test]
    fn a_line_names_the_first_thing_wrong_then_the_stage() {
        let auto = |why, stage| code(&decision(why, stage), false);
        let fixed = |why, stage| code(&decision(why, stage), true);
        assert_eq!(auto(Why::Bound, Stage::Link), RateReason::Link as u8);
        assert_eq!(auto(Why::Bound, Stage::Mode), RateReason::Mode as u8);
        let lossy = auto(Why::LinkLoss, Stage::Decoder);
        assert_eq!(lossy, RateReason::LinkLoses as u8);
        assert_eq!(fixed(Why::Bound, Stage::Fixed), 0, "every stage holds it");
        let too_much = fixed(Why::LinkBehind, Stage::Link);
        assert_eq!(too_much, RateReason::FixedLink as u8);
        let slow = fixed(Why::DecoderSlow, Stage::Decoder);
        assert_eq!(slow, RateReason::FixedDecoder as u8);
        let silent = fixed(Why::NoReports, Stage::Link);
        assert_eq!(silent, RateReason::NoReports as u8);
    }

    /// Nothing opens before the train left, and a line comes only with another code or rate.
    #[test]
    fn the_threads_read_the_last_decision() {
        let cell = Decided::default();
        assert_eq!((cell.ask_kbps(), cell.pace_kbps()), (None, None));
        let mut lines = cell.lines();
        cell.decide(&decision(Why::Bound, Stage::Link), 20_000, false, false);
        assert!(!cell.opened() && cell.line().is_none());
        cell.decide(&decision(Why::Bound, Stage::Link), 15_000, true, false);
        assert!(cell.opened());
        assert_eq!(cell.ask_kbps(), Some(15_000));
        assert_eq!(cell.pace_kbps(), Some(32_000));
        let told = lines.borrow_and_update().unwrap();
        assert_eq!((told.bitrate_kbps, told.loss_ppm), (20_000, 12_500));
        let mut same = decision(Why::Bound, Stage::Link);
        same.loss = 0.0;
        cell.decide(&same, 14_000, true, false);
        assert!(!lines.has_changed().unwrap());
        cell.decide(&decision(Why::HostLate, Stage::Link), 14_000, true, false);
        assert!(lines.has_changed().unwrap());
    }

    #[test]
    fn sessions_on_one_path_take_the_same_turns() {
        let [a, b, c] = std::array::from_fn(|_| Decided::default());
        a.decide(&decision(Why::Bound, Stage::Link), 20_000, true, false);
        a.share_with([].into_iter());
        assert!(a.turns().is_none(), "alone");
        a.share_with([&b].into_iter());
        b.share_with([&a].into_iter());
        let (turns, most) = a.turns().unwrap();
        assert_eq!(most, 58_333, "1.4 budgets");
        assert!(Arc::ptr_eq(&turns, &b.turns().unwrap().0));
        // The first leaves, and one more comes to the second.
        b.share_with([].into_iter());
        assert!(b.turns().is_none());
        c.share_with([&b].into_iter());
        assert!(Arc::ptr_eq(&turns, &c.turns().unwrap().0));
    }

    /// `frames` of a 60 Hz stream leave `over` their ask, which is asked for anew after each.
    /// Returns the asks that differ from the one before.
    fn asks(
        ask: &mut Ask,
        target: u32,
        fixed: bool,
        over: impl IntoIterator<Item = f64>,
    ) -> Vec<u32> {
        let mut asks = vec![ask.rate(target, fixed)];
        let mut at_us = ask.frames.back().map_or(0, |f| f.0);
        for over in over {
            at_us += 16_667;
            let target_kbps = *asks.last().unwrap();
            let mut sent = Sent {
                target_kbps,
                ..Sent::default()
            };
            let bytes = f64::from(target_kbps) * 125.0 / 60.0 * over;
            sent.runs.add(false, (0, 1_000), bytes as u32, 0);
            ask.sent(at_us, &sent, 60_000);
            asks.push(ask.rate(target, fixed));
        }
        asks.dedup();
        asks
    }

    #[test]
    fn an_encoder_that_overshoots_is_asked_for_less() {
        // Within a hundredth: the largest frame of the second does not count.
        let near = |ask: u32, want: u32| {
            assert!(ask.abs_diff(want) * 100 <= want, "{ask}, not {want}");
            ask
        };
        let mut ask = Ask::default();
        let steps = asks(&mut ask, 13_000, false, [1.3; 120]);
        assert_eq!(steps, [13_000, near(steps[1], 10_000)]);
        // Around one value nothing is asked again. A moved target is.
        let wander = (0..240).map(|i| if i / 20 % 2 == 0 { 1.28 } else { 1.32 });
        assert_eq!(asks(&mut ask, 13_000, false, wander), steps[1..]);
        ask.rate(6_500, false);
        // The user's own rate is asked for as it is, and Automatic knows the encoder again.
        assert_eq!(asks(&mut ask, 6_500, true, [1.3; 60]), [6_500]);
        let again = near(ask.rate(6_500, false), 5_000);
        // A twentieth more asks nothing.
        assert_eq!(asks(&mut ask, 6_500, false, [1.365; 60]), [again]);
    }

    /// A second of loss at one target, on an encoder whose sizes swing by a tenth around a
    /// steady overshoot.
    #[test]
    fn a_noisy_second_of_trouble_asks_nothing_new() {
        let mut ask = Ask::default();
        asks(&mut ask, 13_000, false, [1.3; 120]);
        let noisy = (0..60).map(|i| 1.3 + 0.13 * f64::from(i % 7 - 3) / 3.0);
        let mut last = ask.last.unwrap().1;
        let mut asked = 0;
        for (i, over) in (0..).zip(noisy) {
            let mut sent = Sent {
                target_kbps: last,
                ..Sent::default()
            };
            let bytes = f64::from(last) * 125.0 / 60.0 * over;
            sent.runs.add(false, (0, 1_000), bytes as u32, 0);
            ask.sent(2_000_000 + i * 16_667, &sent, 60_000);
            let next = ask.rate(13_000, false);
            asked += u32::from(next != last);
            last = next;
        }
        println!("H4: {asked} asks in a second of trouble");
        assert_eq!(asked, 0);
        // The rule's own cut goes through, however the correction moved.
        assert!(ask.rate(11_000, false) < last);
    }

    /// A session opens from 5 to 100 Mbit/s, a tenth every other frame.
    #[test]
    fn an_opening_climb_rebuilds_an_encoder_once_in_a_cooldown() {
        let mut ask = Ask::default();
        let (mut asked, mut last) = (0, 0);
        let mut rebuilt: Option<(u32, u64)> = None;
        let mut rebuilds = 0;
        for i in 0..180u64 {
            let target = (5e3 * 1.1f64.powi(i as i32 / 2)).min(100e3) as u32;
            let next = ask.rate(target, false);
            asked += u32::from(next != last);
            last = next;
            let due = rebuilt.is_none_or(|(from, at)| {
                rebuild_due(from, next, Duration::from_micros((i - at) * 16_667))
            });
            if due && rebuilt.is_none_or(|r| r.0 != next) {
                rebuilt = Some((next, i));
                rebuilds += 1;
            }
        }
        println!("H4: {asked} asks, {rebuilds} rebuilds in an opening of three seconds");
        assert_eq!(rebuilds, 2);
        assert_eq!(rebuilt.unwrap().0, last);
    }

    /// The encoder makes six packets a frame however little it is asked for.
    #[test]
    fn no_encoder_is_asked_for_less_than_the_least_frame() {
        // Three packets of 1200 bytes, 60 times a second.
        let least = 1_728;
        let mut ask = Ask::default();
        let mut asked = ask.rate(least, false);
        for i in 0..180 {
            let mut sent = Sent {
                target_kbps: asked,
                ..Sent::default()
            };
            sent.runs.add(false, (0, 1_000), 6 * 1_200, 0);
            ask.sent(i * 16_667, &sent, 60_000);
            asked = ask.rate(least, false);
            assert_eq!(asked, least, "frame {i}");
        }
        assert_eq!(
            ask.rate(2 * least, false),
            least,
            "twice what it is asked for"
        );
        assert_eq!(
            ask.rate(least / 2, false),
            least / 2,
            "the rule's own rate stays"
        );
    }

    #[test]
    fn small_frames_and_a_keyframe_correct_nothing() {
        let asks = |over: &[f64]| {
            let over = over.iter().copied();
            asks(&mut Ask::default(), 13_000, false, over)
        };
        assert_eq!(asks(&[0.4; 120]), [13_000]);
        // The first frame of all, and one in the middle of a steady stream.
        assert_eq!(asks(&[&[8.0][..], &[1.0; 90]].concat()), [13_000]);
        let steady = [1.0; 90];
        assert_eq!(asks(&[&steady[..], &[8.0], &steady].concat()), [13_000]);
    }
}
