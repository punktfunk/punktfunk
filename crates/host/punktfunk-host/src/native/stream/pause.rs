//! A client that shows no video ([`PauseCell`]): the loop of each screen gives its encoder no
//! frame until the client shows video again. Capture, audio, input and every change of mode go on.
//!
//! What an encoder still owes when the pause begins leaves first, so no older frame follows the
//! keyframe that video starts again on. An encoder that runs beside its capture, as the Windows
//! driver's does, works without the loop: it is closed, and opened anew at the end. Every other
//! encoder stays open.

use super::rebuild::Rebuilt;
use super::rebuild_plan::RebuildAsk;
use super::send::SendMsg;
use super::state::{Flow, StreamState};
use crate::capture::CapturedFrame;
use crate::encode::{EncodedFrame, Encoder};
use crate::native::wiring::Pause;
use anyhow::Result;
use std::time::{Duration, Instant};

/// The longest a paused loop waits at a time: a stop, a mode ask or a lost capture is seen after
/// it. The end of the pause ends the wait.
pub(super) const PAUSED_TURN: Duration = Duration::from_millis(100);

/// The least time from one start of the video to the next. A start costs a keyframe past its
/// cooldown, a train where the host decides the rate, and on Windows an encoder opened anew.
const START_EVERY: Duration = Duration::from_secs(1);

/// The wait between two polls for the last access units of an encoder that gets no more frames.
const DRAIN_TURN: Duration = Duration::from_millis(1);

/// Stands in for a remote encoder that is closed. It takes any rate, because the encoder that
/// follows opens at the rate in force then.
pub(super) struct ClosedEncoder;

impl Encoder for ClosedEncoder {
    fn submit(&mut self, _frame: &CapturedFrame) -> Result<()> {
        Ok(())
    }
    fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        Ok(None)
    }
    fn reconfigure_bitrate(&mut self, _bps: u64) -> bool {
        true
    }
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Closes `enc` when it is a remote encoder, the only kind with telemetry. `true` when it did.
pub(super) fn close_remote(enc: &mut Box<dyn Encoder>) -> bool {
    let remote = enc.telemetry().is_some();
    if remote {
        *enc = Box::new(ClosedEncoder);
    }
    remote
}

/// Where a loop stands with the client's pauses.
#[derive(Default)]
pub(super) struct Paused {
    /// [`Pause::count`] of the last pause this loop has ended.
    ended: u32,
    /// When video last started after a pause.
    started: Option<Instant>,
    /// The live encoder is a [`ClosedEncoder`]. A swap clears it.
    pub(super) closed: bool,
}

impl Paused {
    /// A further screen's loop begins at `now`. In a pause it holds until the pause ends.
    pub(super) fn begins(now: Pause) -> Paused {
        Paused {
            ended: now.count.wrapping_sub(u32::from(now.on)),
            ..Paused::default()
        }
    }

    /// Whether the loop gives its encoder no frame at `now`. A pause that ended before this loop
    /// saw it still counts: the client drops every frame up to the next keyframe.
    pub(super) fn holds(&self, now: Pause) -> bool {
        now.on || now.count != self.ended
    }

    /// How long a loop that holds waits at a time. `None` once video may start: the client wants
    /// it, and the last start is [`START_EVERY`] ago. The first return waits for nothing.
    pub(super) fn waits(&self, now: Pause) -> Option<Duration> {
        if now.on {
            return Some(PAUSED_TURN);
        }
        let rest = START_EVERY.saturating_sub(self.started?.elapsed());
        (!rest.is_zero()).then_some(rest.min(PAUSED_TURN))
    }

    pub(super) fn ends(&mut self, now: Pause) {
        self.ended = now.count;
        self.started = Some(Instant::now());
    }
}

impl StreamState {
    /// The client's pause, once a tick before the encoder gets its frame. `Next` outside one;
    /// `Continue` when the tick was spent waiting or on the start after it; `Break` = the send
    /// thread is gone or the session ends.
    pub(super) fn follow_pause(&mut self) -> Result<Flow> {
        let now = self.shared.screen_wire.pause.get();
        if !self.paused.holds(now) {
            return Ok(Flow::Next);
        }
        // No access unit refills the budget now ([`Self::on_au`]), so the source's frame does.
        if self.last_real_cap.is_some() {
            self.capture_rebuilds = 0;
        }
        if close_remote(&mut self.live.enc) {
            self.paused.closed = true;
            self.clock.inflight.clear();
        }
        if let Some(stamps) = self.tick_stamps.filter(|_| !self.clock.inflight.is_empty()) {
            if let Flow::Break = self.drain_ready(&stamps)? {
                return Ok(Flow::Break);
            }
        }
        let wait = match self.clock.inflight.is_empty() {
            false => DRAIN_TURN,
            true => match self.paused.waits(now) {
                Some(wait) => wait,
                None => return self.start_again(now, Self::rebuild),
            },
        };
        self.shared.screen_wire.pause.wait(now, wait);
        Ok(Flow::Continue)
    }

    /// Video starts after the pause `now` counts. The rate comes first ([`super::train::again`]),
    /// so the keyframe has the size the link takes. It passes the cooldown, which is for a
    /// client's asks. A closed encoder opens on one through `reopen`, the step a test scripts.
    /// Then what a clock would read the pause as is forgotten.
    fn start_again(
        &mut self,
        now: Pause,
        reopen: impl FnOnce(&mut Self, RebuildAsk) -> Result<Rebuilt>,
    ) -> Result<Flow> {
        super::train::again(
            self.shared.decided.as_deref(),
            self.facts.life.stop_flag(),
            || self.send.send(SendMsg::Train, || self.leaving()),
        );
        self.on_bitrate_request();
        self.paused.ends(now);
        self.shared.screen_wire.pause.first_started(now);
        if self.paused.closed {
            let kbps = self.live.bitrate_kbps;
            if let Rebuilt::Kept(e) = reopen(self, RebuildAsk::Bitrate(kbps))? {
                if !self.on_capture_lost(e)? {
                    return Ok(Flow::Break);
                }
            }
        } else {
            self.live.enc.request_keyframe();
            self.facts.counters.link.note_idr();
            self.clock.last_forced_idr = Some(Instant::now());
        }
        self.clock.watchdog.on_au();
        self.frame_unsent = false;
        (self.src_period_ns, self.last_real_cap) = (None, None);
        let p = &mut self.pipelining;
        (p.depth_frames, p.behind_score, p.run, p.clean_since) = (0, 0, None, None);
        self.next = Instant::now();
        tracing::info!(kbps = self.live.bitrate_kbps, "video starts after a pause");
        Ok(Flow::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::super::state::Tick;
    use super::super::swap::{tests as fakes, SwapReason};
    use super::*;
    use punktfunk_core::packet::FLAG_SOF;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    /// Puts each frame out at the third poll after the one before it, or at the next one when
    /// `quick`: a keyframe when it was asked for one, else a delta frame.
    #[derive(Default)]
    struct Slow {
        quick: bool,
        inside: VecDeque<bool>,
        key: bool,
        polls: u32,
        submits: Arc<AtomicU32>,
    }

    impl Encoder for Slow {
        fn submit(&mut self, _frame: &CapturedFrame) -> Result<()> {
            self.submits.fetch_add(1, Ordering::Relaxed);
            self.inside.push_back(std::mem::take(&mut self.key));
            Ok(())
        }
        fn poll(&mut self) -> Result<Option<EncodedFrame>> {
            self.polls += 1;
            let done = self.quick || self.polls.is_multiple_of(3);
            Ok(done
                .then(|| self.inside.pop_front())
                .flatten()
                .map(|key| EncodedFrame {
                    data: vec![0; 8],
                    pts_ns: 0,
                    keyframe: key,
                    recovery_anchor: false,
                    recovery_point: false,
                    recovery_close: false,
                    chunk_aligned: false,
                }))
        }
        fn request_keyframe(&mut self) {
            self.key = true;
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn encodes(st: &mut StreamState) {
        let tick = Tick {
            t_cap: Instant::now(),
            cap_us: 0,
            repeat: false,
            measure: false,
        };
        assert!(matches!(st.encode_and_send(tick).unwrap(), Flow::Next));
    }

    /// The index and the keyframe mark of each frame that left.
    fn left(sent: &std::sync::mpsc::Receiver<SendMsg>) -> Vec<(u32, bool)> {
        let of = |m| match m {
            SendMsg::Frame(f) => (f.meta.frame_index, f.meta.flags & u32::from(FLAG_SOF) != 0),
            _ => panic!("not a frame"),
        };
        sent.try_iter().map(of).collect()
    }

    /// The frames inside the encoder leave first, and none goes in while the pause lasts. The
    /// loop sleeps through it. Its end wakes the loop, and the next frame is a keyframe, though
    /// the last one is a moment old. A pause that ended before the loop looked ends the same way.
    #[test]
    fn a_pause_lets_the_encoder_finish_and_ends_on_a_keyframe() {
        let mut f = fakes::fake();
        let st = &mut f.st;
        let sent = super::super::encode::tests::sink(st);
        let submits = Arc::new(AtomicU32::new(0));
        st.live.enc = Box::new(Slow {
            submits: submits.clone(),
            ..Slow::default()
        });
        st.clock.inflight.clear();
        st.clock.last_forced_idr = Some(Instant::now());
        st.pipelining.clean_since = Some(Instant::now());
        let wire = st.shared.screen_wire.clone();
        assert!(matches!(st.follow_pause().unwrap(), Flow::Next), "no pause");
        encodes(st);
        encodes(st);
        assert_eq!(st.clock.inflight.len(), 2);

        wire.pause.set(true);
        while !st.clock.inflight.is_empty() {
            assert!(matches!(st.follow_pause().unwrap(), Flow::Continue));
        }
        assert_eq!(left(&sent), [(40, false), (41, false)]);
        let paused = Instant::now();
        for _ in 0..3 {
            assert!(matches!(st.follow_pause().unwrap(), Flow::Continue));
        }
        assert!(paused.elapsed() >= 2 * PAUSED_TURN, "the loop spins");
        assert_eq!(submits.load(Ordering::Relaxed), 2);

        let (seen, woken) = (wire.pause.get(), Instant::now());
        std::thread::scope(|s| {
            s.spawn(|| wire.pause.set(false));
            wire.pause.wait(seen, Duration::from_secs(30));
        });
        assert!(
            woken.elapsed() < Duration::from_secs(10),
            "the end wakes a loop"
        );
        for short in [false, true] {
            if short {
                wire.pause.set(true);
                wire.pause.set(false);
            }
            let further =
                |wire: &crate::native::wiring::ScreenWire| wire.pause.get().of_further_screen().on;
            assert!(further(&wire), "a further screen waits for this one");
            while !matches!(st.follow_pause().unwrap(), Flow::Next) {}
            assert!(!further(&wire));
            assert_eq!(st.pipelining.clean_since, None, "a pause is no clean run");
            encodes(st);
            encodes(st);
            while let Some(stamps) = st.tick_stamps.filter(|_| !st.clock.inflight.is_empty()) {
                assert!(matches!(st.drain_ready(&stamps).unwrap(), Flow::Next));
            }
            let left = left(&sent);
            assert!(left[0].1 && !left[1].1, "short {short}: {left:?}");
        }
    }

    /// The first return starts at once. The next start comes no sooner than a second after that
    /// one, however often the client turns meanwhile.
    #[test]
    fn a_client_that_turns_quickly_gets_one_start_a_second() {
        let mut f = fakes::fake();
        let st = &mut f.st;
        st.clock.inflight.clear();
        let wire = st.shared.screen_wire.clone();
        let turn = || {
            wire.pause.set(true);
            wire.pause.set(false);
        };
        turn();
        assert_eq!(st.paused.waits(wire.pause.get()), None, "the first return");
        assert!(matches!(st.follow_pause().unwrap(), Flow::Continue));
        let first = st.paused.started.expect("it started");
        while st.paused.started == Some(first) {
            turn();
            assert!(matches!(st.follow_pause().unwrap(), Flow::Continue));
        }
        assert!(st.paused.started.unwrap() - first >= START_EVERY);
        assert!(matches!(st.follow_pause().unwrap(), Flow::Next));
    }

    /// A capture rebuilt in a pause has the whole budget again once it delivered a source frame.
    /// One that only came up does not.
    #[test]
    fn a_capture_that_delivers_in_a_pause_has_the_whole_budget() {
        let mut f = fakes::fake();
        let st = &mut f.st;
        st.capture_rebuilds = 3;
        st.shared.screen_wire.pause.set(true);
        assert!(matches!(st.follow_pause().unwrap(), Flow::Continue));
        assert_eq!(st.capture_rebuilds, 3);
        st.last_real_cap = Some(Instant::now());
        assert!(matches!(st.follow_pause().unwrap(), Flow::Continue));
        assert_eq!(st.capture_rebuilds, 0);
    }

    /// The session's loop itself: its encoder gets frames, none in a pause but the one the loop
    /// may hold as the pause begins, and frames again after it.
    #[test]
    fn the_loop_feeds_its_encoder_only_outside_of_a_pause() {
        let mut f = fakes::fake();
        let st = &mut f.st;
        let _sent = super::super::encode::tests::sink(st);
        let submits = Arc::new(AtomicU32::new(0));
        st.live.enc = Box::new(Slow {
            quick: true,
            submits: submits.clone(),
            ..Slow::default()
        });
        st.clock.inflight.clear();
        let (life, wire) = (st.facts.life.clone(), st.shared.screen_wire.clone());
        let submits = || submits.load(Ordering::Relaxed);
        let past = |seen: u32| {
            let began = Instant::now();
            while submits() <= seen && began.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(1));
            }
            submits() > seen
        };
        let (fed, in_pause, again) = std::thread::scope(|s| {
            let client = s.spawn(|| {
                let fed = past(2);
                wire.pause.set(true);
                let before = submits();
                std::thread::sleep(Duration::from_millis(400));
                let paused = submits();
                wire.pause.set(false);
                let again = past(paused + 2);
                life.end(crate::events::SessionEndReason::HostEnded);
                (fed, paused - before, again)
            });
            st.tick_loop().expect("the session goes on");
            client.join().unwrap()
        });
        assert!(fed, "no frame before the pause");
        assert!(in_pause <= 1, "{in_pause} frames in the pause");
        assert!(again, "no frame after the pause");
    }

    /// Encodes on its own beside the capture, until it is dropped.
    struct Remote(Arc<AtomicU32>);

    impl Drop for Remote {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl Encoder for Remote {
        fn submit(&mut self, _frame: &CapturedFrame) -> Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> Result<Option<EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
        fn telemetry(&self) -> Option<pf_frame::health::EncoderTelemetry> {
            Some(pf_frame::health::EncoderTelemetry {
                opened_at: Instant::now(),
                published_total: 0,
                detached: 0,
                source_seq: 0,
                dropped_total: 0,
                drain_heartbeat: None,
                present_to_arrival: None,
                driver_split: None,
                au_repeat: false,
                state: 0,
                backend: "test",
            })
        }
    }

    /// A pause closes an encoder that runs beside its capture, and the one a mode change opens
    /// meanwhile. The end of the pause opens one, at the rate asked for in the pause.
    #[test]
    fn a_pause_closes_a_remote_encoder_and_opens_it_after() {
        let mut f = fakes::fake();
        let st = &mut f.st;
        let closed = Arc::new(AtomicU32::new(0));
        let (rates, asks) = std::sync::mpsc::channel();
        st.ends.bitrate_rx = asks;
        st.live.enc = Box::new(Remote(closed.clone()));
        let wire = st.shared.screen_wire.clone();
        wire.pause.set(true);
        assert!(matches!(st.follow_pause().unwrap(), Flow::Continue));
        assert_eq!(
            (closed.load(Ordering::Relaxed), st.clock.inflight.len()),
            (1, 0)
        );
        st.swap_pipeline(fakes::encoder(None), SwapReason::ModeSwitch);
        assert!(!st.paused.closed);
        st.live.enc = Box::new(Remote(closed.clone()));
        assert!(matches!(st.follow_pause().unwrap(), Flow::Continue));
        assert_eq!(closed.load(Ordering::Relaxed), 2);
        rates.send(9_000).unwrap();
        st.on_bitrate_request();

        wire.pause.set(false);
        let mut opened = Vec::new();
        let flow = st.start_again(wire.pause.get(), |st, ask| {
            let RebuildAsk::Bitrate(kbps) = ask else {
                panic!("not an encoder alone");
            };
            opened.push(kbps);
            st.swap_pipeline(fakes::encoder(None), SwapReason::Bitrate);
            Ok(Rebuilt::Built)
        });
        assert!(matches!(flow.unwrap(), Flow::Continue));
        assert_eq!(opened, [9_000]);
        assert!(matches!(st.follow_pause().unwrap(), Flow::Next));
    }
}
