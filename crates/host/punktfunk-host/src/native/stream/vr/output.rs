//! What both hands play, and when the client hears of it.
//!
//! A pulse comes from the VR driver and ends by itself. A trigger effect comes from a named source
//! and stays until that source ends: it outlives a session, and a controller that goes and comes
//! back. Each VR session has one task ([`run`]) that sends both as VR output. A change goes out at
//! once, with no video frame, and repeats, because a datagram can be lost. The task sends only
//! while its session holds the driver's slot and the gamepad grant and the client shows a
//! controller, and its last output is silence.

use super::VrHost;
use crate::native::link::DatagramSend;
use pf_vr::proto::msg::Haptic;
use punktfunk_core::quic::v2::vr::{Hand, HandOutput, Output};
use punktfunk_core::quic::{CHANGE_REPEATS, GRANT_GAMEPAD, TRIGGER_EFFECT_MAX};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// How often the output repeats after the last of [`CHANGE_REPEATS`]. A client that hears none
/// for 1 s falls silent.
const REFRESH: Duration = Duration::from_millis(250);
/// How long a pulse goes out with its whole length: past the last copy, however late the task
/// sends that one, so a pulse whose first datagrams are lost still plays in full.
const WHOLE_FOR: Duration = Duration::from_millis(40);

/// The controller's own mode byte and its ten parameters. All zero is no effect.
pub(super) type Effect = [u8; TRIGGER_EFFECT_MAX];
const NO_EFFECT: Effect = [0; TRIGGER_EFFECT_MAX];

/// Each hand's trigger effect, with the source that set it, and the wake of the session's task.
pub(super) struct Effects {
    hands: Mutex<[Option<(&'static str, Effect)>; 2]>,
    news: watch::Sender<()>,
}

impl Default for Effects {
    fn default() -> Effects {
        Effects {
            hands: Mutex::default(),
            news: watch::Sender::new(()),
        }
    }
}

impl Effects {
    fn hands(&self) -> MutexGuard<'_, [Option<(&'static str, Effect)>; 2]> {
        self.hands.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wakes the session's task: what plays, or who may hear it, has changed.
    pub(super) fn wake(&self) {
        self.news.send_replace(());
    }

    /// `source` gives `hand` an effect. The newest one wins, whoever set the last.
    pub(super) fn set(&self, source: &'static str, hand: Hand, effect: Effect) {
        self.hands()[hand as usize] = Some((source, effect));
        self.wake();
    }

    /// `source` is gone: clears the effects that are still its own.
    pub(super) fn end(&self, source: &str) {
        for effect in self.hands().iter_mut() {
            effect.take_if(|(by, _)| *by == source);
        }
        self.wake();
    }

    /// Every source is gone.
    pub(super) fn clear(&self) {
        *self.hands() = [None; 2];
        self.wake();
    }

    pub(super) fn now(&self) -> [Effect; 2] {
        self.hands()
            .map(|e| e.map_or(NO_EFFECT, |(_, effect)| effect))
    }
}

/// One session's output: what it plays, what the client heard, and when the next datagram is due.
/// It reads no clock, so the caller gives each call its time.
#[derive(Default)]
struct Outgoing {
    /// Each hand's newest pulse: its number, and what it is with its start. `None` is silence.
    pulses: [(u8, Option<(Haptic, Instant)>); 2],
    effects: [Effect; 2],
    /// The hands whose controllers the client shows.
    shown: [bool; 2],
    /// The next datagram's number.
    seq: u32,
    /// The client heard something after the last silence of [`Self::close`].
    heard: bool,
    /// When the last change went out.
    changed: Option<Instant>,
    /// When the output goes out again without a change.
    due: Option<Instant>,
}

impl Outgoing {
    /// The datagram to send at `now`, if one is due, after `haptics` and with `effects` and the
    /// controllers `shown`.
    fn step(
        &mut self,
        now: Instant,
        haptics: &[Haptic],
        effects: [Effect; 2],
        shown: [bool; 2],
    ) -> Option<Vec<u8>> {
        let appeared = (0..2).any(|i| shown[i] && !self.shown[i]);
        let changed = appeared || !haptics.is_empty() || effects != self.effects;
        let before = std::mem::replace(&mut self.effects, effects);
        let silent = std::mem::replace(&mut self.shown, shown) == [false; 2];
        for h in haptics {
            self.start(Some((*h, now)), h.device as usize);
        }
        if shown == [false; 2] {
            self.due = None;
            return None;
        }
        if changed {
            self.changed = Some(now);
            for (i, hand) in [Hand::Left, Hand::Right].into_iter().enumerate() {
                // A pulse that began with no controller shown goes out with the first one.
                let sent = |p: &(Haptic, Instant)| p.1 == now || silent && left_us(p, now) > 0;
                if let Some((h, _)) = self.pulses[i].1.filter(sent) {
                    let (hz, amplitude, seconds) = (h.frequency_hz, h.amplitude, h.duration_s);
                    tracing::trace!(?hand, hz, amplitude, seconds, "vr vibration sent");
                }
                let known = if silent { NO_EFFECT } else { before[i] };
                if effects[i] != known {
                    tracing::trace!(?hand, effect = ?effects[i], "vr trigger effect sent");
                }
            }
        } else if self.due.is_none_or(|due| due > now) {
            return None;
        }
        let copy = self
            .changed
            .and_then(|t| CHANGE_REPEATS.iter().map(|d| t + *d).find(|t| *t > now));
        self.due = Some(copy.unwrap_or(now + REFRESH));
        self.heard = true;
        Some(self.datagram(now))
    }

    /// The session may send no more, or not now: silence and no effect, once. Pulses the client
    /// never heard are forgotten with the rest.
    fn close(&mut self, now: Instant) -> Option<Vec<u8>> {
        for hand in 0..2 {
            if self.pulses[hand].1.is_some() {
                self.start(None, hand);
            }
        }
        (self.effects, self.shown) = ([NO_EFFECT; 2], [false; 2]);
        self.due = None;
        std::mem::take(&mut self.heard).then(|| self.datagram(now))
    }

    /// `pulse` replaces what `hand` plays. The client takes a pulse by its new number.
    fn start(&mut self, pulse: Option<(Haptic, Instant)>, hand: usize) {
        let Some((number, playing)) = self.pulses.get_mut(hand) else {
            return;
        };
        (*number, *playing) = (number.wrapping_add(1), pulse);
    }

    fn datagram(&mut self, now: Instant) -> Vec<u8> {
        let hand = |i: usize| {
            let (number, playing) = self.pulses[i];
            let silent = HandOutput {
                pulse: number,
                trigger_effect: self.effects[i],
                ..HandOutput::default()
            };
            let Some(playing) = playing else {
                return silent;
            };
            HandOutput {
                frequency_hz: playing.0.frequency_hz,
                amplitude: playing.0.amplitude,
                remaining_us: left_us(&playing, now),
                ..silent
            }
        };
        let out = Output {
            hands: [0, 1].map(|i| Some(hand(i))),
        };
        let datagram = out.encode(self.seq);
        self.seq = self.seq.wrapping_add(1);
        datagram
    }
}

/// The microseconds a pulse that began at `started` has left at `now`, as the client is told.
fn left_us((h, started): &(Haptic, Instant), now: Instant) -> u32 {
    let ran = now.saturating_duration_since(*started);
    let length = Duration::from_secs_f32(h.duration_s);
    let left = if ran < WHOLE_FOR {
        length
    } else {
        length.saturating_sub(ran)
    };
    left.as_micros() as u32
}

/// Gives `send` the output of the session whose stop flag is `stop`, until that session is out of
/// the slot or its connection ends. `shown` is the hands whose controllers the client shows; its
/// sender goes with the connection's reader. `grants` is the live mask.
pub(super) async fn run(
    host: Arc<VrHost>,
    stop: Arc<AtomicBool>,
    send: impl Fn(Vec<u8>) -> DatagramSend,
    grants: Arc<AtomicU32>,
    mut shown: watch::Receiver<[bool; 2]>,
) {
    let mut news = host.effects().news.subscribe();
    let mut out = Outgoing::default();
    loop {
        // Both read as seen before the state they tell of is read, so no change is missed.
        news.borrow_and_update();
        let hands = *shown.borrow_and_update();
        let playing = host.playing(&stop);
        let granted = grants.load(Ordering::Relaxed) & GRANT_GAMEPAD != 0;
        let now = tokio::time::Instant::now().into_std();
        let datagram = match &playing {
            Some((haptics, effects)) if granted => out.step(now, haptics, *effects, hands),
            _ => out.close(now),
        };
        let sent = datagram.map(&send);
        if playing.is_none() || matches!(sent, Some(DatagramSend::Unavailable)) {
            return;
        }
        let due = async {
            match out.due {
                Some(t) => tokio::time::sleep_until(t.into()).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = news.changed() => {}
            alive = shown.changed() => if alive.is_err() { return },
            () = due => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_vr::proto::msg::device;

    const RIGHT: [bool; 2] = [false, true];
    const STIFF: Effect = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

    fn pulse(device: u32, amplitude: f32, duration_s: f32) -> Haptic {
        Haptic {
            device,
            frequency_hz: 160.0,
            amplitude,
            duration_s,
        }
    }

    /// An output at work, its clock in ms from its start.
    struct Clocked {
        out: Outgoing,
        start: Instant,
        effects: [Effect; 2],
        shown: [bool; 2],
    }

    impl Clocked {
        fn new(shown: [bool; 2]) -> Clocked {
            Clocked {
                out: Outgoing::default(),
                start: Instant::now(),
                effects: [NO_EFFECT; 2],
                shown,
            }
        }

        fn at(&self, ms: u64) -> Instant {
            self.start + Duration::from_millis(ms)
        }

        /// What goes out at `ms` after `haptics`: its number, and each hand.
        fn step(&mut self, ms: u64, haptics: &[Haptic]) -> Option<(u32, [HandOutput; 2])> {
            let now = self.at(ms);
            let sent = self.out.step(now, haptics, self.effects, self.shown);
            sent.map(|d| read(&d))
        }

        /// The ms of `range` at which something goes out with nothing new.
        fn quiet(&mut self, range: std::ops::Range<u64>) -> Vec<u64> {
            range.filter(|ms| self.step(*ms, &[]).is_some()).collect()
        }
    }

    /// Both hands are in every datagram.
    fn read(datagram: &[u8]) -> (u32, [HandOutput; 2]) {
        let (seq, out) = Output::decode(datagram).expect("a VR output");
        (seq, out.hands.map(|h| h.expect("both hands, always")))
    }

    /// A change goes out at once, 4 and 16 ms later, then every 250 ms. A change in between starts
    /// this again, and so does a controller that appears.
    #[test]
    fn a_change_leaves_at_once_and_repeats() {
        let mut c = Clocked::new(RIGHT);
        assert!(c.step(0, &[]).is_some(), "the controller appears");
        assert_eq!(c.quiet(1..800), [4, 16, 266, 516, 766]);
        let tap = [pulse(device::RIGHT, 0.5, 0.005)];
        assert!(c.step(800, &tap).is_some(), "a pulse");
        assert!(c.quiet(801..803).is_empty());
        c.effects[1] = STIFF;
        assert!(c.step(803, &[]).is_some(), "an effect");
        assert_eq!(c.quiet(804..1100), [807, 819, 1069]);
        c.shown = [true; 2];
        assert!(c.step(1100, &[]).is_some(), "the other controller");
        assert_eq!(c.quiet(1101..1200), [1104, 1116]);
        // Nothing ran between 1200 and 1500: one datagram, not one for each that was due.
        assert!(c.step(1200, &tap).is_some());
        assert_eq!(c.quiet(1500..1760), [1500, 1750]);
        let (seq, _) = c.step(2000, &[]).expect("due");
        assert_eq!(seq, 17, "each datagram has the next number");
    }

    /// A pulse goes out with its whole length while a copy may be the first to arrive, then with
    /// what is left of it, and with nothing once it is over, however long ago.
    #[test]
    fn a_pulse_carries_what_is_left_of_it() {
        let mut c = Clocked::new(RIGHT);
        c.step(0, &[]);
        let left = |c: &mut Clocked, ms, haptics: &[Haptic]| {
            let hands = c.step(ms, haptics).expect("due").1;
            assert_eq!(hands[0], HandOutput::default(), "the left hand is silent");
            (hands[1].pulse, hands[1].remaining_us)
        };
        let short = [pulse(device::RIGHT, 0.5, 0.005)];
        assert_eq!(left(&mut c, 100, &short), (1, 5_000));
        assert_eq!(left(&mut c, 104, &[]), (1, 5_000));
        assert_eq!(left(&mut c, 139, &[]), (1, 5_000), "the last copy, late");
        assert_eq!(left(&mut c, 389, &[]), (1, 0));
        let long = [pulse(device::RIGHT, 0.5, 10.0)];
        assert_eq!(left(&mut c, 1000, &long), (2, 10_000_000));
        assert_eq!(left(&mut c, 1016, &[]), (2, 10_000_000));
        assert_eq!(left(&mut c, 1266, &[]), (2, 9_734_000));
        let day = 24 * 3600 * 1000;
        assert_eq!(left(&mut c, 1000 + day, &[]), (2, 0));
        // A pulse the controller was not there for is heard when it is, for what is left.
        c.shown = [false; 2];
        let t = 2000 + day;
        assert_eq!(c.step(t, &long), None);
        c.shown = RIGHT;
        assert_eq!(left(&mut c, t + 3000, &[]), (3, 7_000_000));
    }

    /// Each hand hears the newest of its own pulses, with the game's pitch and strength, beside
    /// its own trigger effect.
    #[test]
    fn each_hand_plays_its_own() {
        let mut c = Clocked::new(RIGHT);
        c.effects = [NO_EFFECT, STIFF];
        let both = [
            pulse(device::LEFT, 0.25, 0.1),
            pulse(device::RIGHT, 1.0, 0.1),
            pulse(device::LEFT, 0.0, 0.0),
        ];
        let (_, [left, right]) = c.step(0, &both).expect("due");
        assert_eq!((left.pulse, left.amplitude), (2, 0.0), "stopped");
        assert_eq!(left.trigger_effect, NO_EFFECT);
        let want = HandOutput {
            pulse: 1,
            frequency_hz: 160.0,
            amplitude: 1.0,
            remaining_us: 100_000,
            trigger_effect: STIFF,
        };
        assert_eq!(right, want);
    }

    /// Each vibration and each effect is one line in the log, whatever goes out again, and only
    /// once the client shows a controller. A vibration over by then has none.
    #[test]
    fn what_goes_out_is_logged_once() {
        let dir = tempfile::tempdir().expect("a dir");
        let path = dir.path().join("log");
        let file = std::fs::File::create(&path).expect("a log file");
        let log = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(Mutex::new(file));
        tracing::subscriber::with_default(log.finish(), || {
            let mut c = Clocked::new([false; 2]);
            c.effects[1] = STIFF;
            c.step(0, &[pulse(device::LEFT, 0.1, 0.1)]);
            c.step(0, &[pulse(device::RIGHT, 0.2, 5.0)]);
            c.shown = RIGHT;
            c.step(100, &[]);
            c.step(120, &[pulse(device::RIGHT, 0.5, 5.0)]);
            c.quiet(121..1000);
            c.effects[0] = [2; 11];
            c.step(1000, &[]);
        });
        let log = std::fs::read_to_string(&path).expect("the log");
        let lines = |what: &str| log.lines().filter(|l| l.contains(what)).count();
        assert_eq!(lines("vibration sent hand=Right hz=160.0 amplitude=0.2"), 1);
        assert_eq!(lines("vibration sent hand=Right hz=160.0 amplitude=0.5"), 1);
        assert_eq!(lines("vibration"), 2, "{log}");
        assert_eq!(lines("effect sent hand=Right"), 1, "{log}");
        assert_eq!(lines("effect sent hand=Left"), 1, "{log}");
    }

    /// Nothing goes out while the client shows no controller.
    #[test]
    fn no_controller_no_output() {
        let mut c = Clocked::new([false; 2]);
        assert_eq!(c.step(0, &[pulse(device::LEFT, 1.0, 1.0)]), None);
        c.effects = [STIFF; 2];
        assert!(c.quiet(1..600).is_empty());
        c.shown = RIGHT;
        assert!(c.step(600, &[]).is_some());
        c.shown = [false; 2];
        assert!(c.quiet(601..1200).is_empty());
        assert_eq!(c.out.due, None, "a past time would spin the task");
        assert_eq!(c.out.close(c.at(1200)).map(|d| read(&d).0), Some(1));
    }

    /// Out of the slot or the grant, the client hears silence once, as a pulse it has not heard
    /// yet, and no effect. The effect is back with the grant; the pulse is not.
    #[test]
    fn the_last_output_is_silence() {
        let mut c = Clocked::new(RIGHT);
        assert_eq!(c.out.close(c.at(0)), None, "nothing to silence");
        c.effects[1] = STIFF;
        let (_, hands) = c.step(1, &[pulse(device::RIGHT, 1.0, 10.0)]).expect("due");
        assert_eq!((hands[1].pulse, hands[1].trigger_effect), (1, STIFF));
        let last = c.out.close(c.at(2)).expect("the client heard a pulse");
        let silence = HandOutput {
            pulse: 2,
            ..HandOutput::default()
        };
        assert_eq!(read(&last).1, [HandOutput::default(), silence]);
        assert_eq!(c.out.close(c.at(3)), None, "once");
        let (_, hands) = c.step(4, &[]).expect("the controller appears again");
        let back = HandOutput {
            trigger_effect: STIFF,
            ..silence
        };
        assert_eq!(hands[1], back);
        c.effects[1] = NO_EFFECT;
        assert!(c.out.close(c.at(5)).is_some());
        assert!(c.step(6, &[]).is_some(), "it appears with no effect too");
    }

    /// The newest effect of a hand wins. A source that ends clears only what is still its own.
    #[test]
    fn an_effect_ends_with_its_source_alone() {
        let effects = Effects::default();
        effects.set("one", Hand::Left, STIFF);
        effects.set("one", Hand::Right, STIFF);
        effects.set("two", Hand::Right, [2; 11]);
        assert_eq!(effects.now(), [STIFF, [2; 11]]);
        effects.end("one");
        assert_eq!(effects.now(), [NO_EFFECT, [2; 11]]);
        effects.end("one");
        effects.end("two");
        assert_eq!(effects.now(), [NO_EFFECT; 2]);
        effects.set("two", Hand::Left, STIFF);
        effects.clear();
        assert_eq!(effects.now(), [NO_EFFECT; 2]);
    }
}
