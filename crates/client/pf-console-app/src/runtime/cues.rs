//! The console's haptic cues on the pads this title reads, while the menu is up.
//!
//! One cue plays at a time, the newest. A Switch pad plays it as frequency bands and any other
//! pad as motor levels: steps the menu loop's tick writes as they fall due. A `DualSense` on a
//! platform with ports on the voice coils plays PCM, from a thread, since a port's write blocks.
//! A port opens at a pad's first cue, which plays on the motors, and closes after
//! [`COIL_IDLE`]. [`Cues::stop`] ends all of it: a stream owns the pads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use pf_client_core::haptics::{self, Feel, Hands};
use pf_client_core::switch_rumble;

use super::pads::SLOTS;
use super::rumble::plays_reports;
use crate::platform::{AudioOut, PadFeedback, PadKind, PadSample, Pads};
use crate::services::join::{join_with_timeout, SHUTDOWN_JOIN_TIMEOUT};

/// The shortest run of a motor, in ms. The menu's tick rounds it up to whole frames.
const MOTOR_FLOOR_MS: u16 = 20;
/// The rate of an [`AudioOut::open_haptics`] port, in Hz.
const COIL_RATE: u32 = 48_000;
/// How long a coil port stays open, or a failed one is left alone, after the last cue.
const COIL_IDLE: Duration = Duration::from_secs(5);

/// One stretch of a cue at a constant feedback.
struct Step {
    /// Its start, after the cue's.
    at: Duration,
    len: Duration,
    play: PadFeedback,
}

/// A cue the tick steps through on one pad.
struct Playing {
    slot: u8,
    began: Instant,
    /// The steps still to start.
    steps: std::iter::Peekable<std::vec::IntoIter<Step>>,
    /// When the step the pad plays now ends; `None` while the pad is silent.
    until: Option<Instant>,
    /// What silences the pad.
    rest: PadFeedback,
}

impl Playing {
    fn new(pad: &PadSample, feel: &Feel, now: Instant) -> Self {
        let step = |at: u16, len: u16, play| Step {
            at: Duration::from_millis(at.into()),
            len: Duration::from_millis(len.into()),
            play,
        };
        let (steps, rest): (Vec<Step>, _) = if plays_reports(pad.kind) {
            let bands = haptics::bands(feel).into_iter();
            (
                bands
                    .map(|b| step(b.at_ms, b.ms, PadFeedback::Hd(b.sides)))
                    .collect(),
                PadFeedback::Hd(switch_rumble::bands(&switch_rumble::NEUTRAL)),
            )
        } else {
            let levels = |low, high| PadFeedback::Rumble { low, high };
            let motors = haptics::motors(feel, MOTOR_FLOOR_MS).into_iter();
            (
                motors
                    .map(|m| step(m.at_ms, m.ms, levels(m.low, m.high)))
                    .collect(),
                levels(0, 0),
            )
        };
        Self {
            slot: pad.slot,
            began: now,
            steps: steps.into_iter().peekable(),
            until: None,
            rest,
        }
    }

    /// Starts the next step once it is due, else silences a step that ended. A late tick starts
    /// one step and runs it for its full length, so none is skipped. `false` once all have run.
    fn tick(&mut self, pads: &mut dyn Pads, now: Instant) -> bool {
        let due = |s: &Step| now >= self.began + s.at;
        if let Some(step) = self.steps.next_if(due) {
            pads.feedback(self.slot, &step.play);
            self.until = Some(now + step.len);
        } else if self.until.is_some_and(|end| now >= end) {
            self.silence(pads);
        }
        self.until.is_some() || self.steps.peek().is_some()
    }

    fn silence(&mut self, pads: &mut dyn Pads) {
        if self.until.take().is_some() {
            pads.feedback(self.slot, &self.rest);
        }
    }
}

/// The thread that plays cues on one pad's voice coils. It ends when `cues` drops.
struct Coils {
    /// Each cue's PCM. A new one replaces the one playing.
    cues: Sender<Vec<f32>>,
    thread: JoinHandle<()>,
    /// Set once the port is open.
    open: Arc<AtomicBool>,
    /// The pad is switched from its motors' rumble to the port.
    driving: bool,
    used: Instant,
}

impl Coils {
    fn start(audio: Arc<dyn AudioOut>, slot: u8, now: Instant) -> Option<Self> {
        let (cues, rx) = mpsc::channel();
        let open = Arc::new(AtomicBool::new(false));
        let opened = open.clone();
        let thread = std::thread::Builder::new()
            .name("pf-cues".into())
            .spawn(move || coil_loop(audio.as_ref(), slot, &rx, &opened))
            .map_err(|e| tracing::warn!("menu haptics: no thread for pad {slot}: {e}"))
            .ok()?;
        Some(Self {
            cues,
            thread,
            open,
            driving: false,
            used: now,
        })
    }
}

fn coil_loop(audio: &dyn AudioOut, slot: u8, cues: &Receiver<Vec<f32>>, open: &AtomicBool) {
    let mut port = match audio.open_haptics(slot) {
        Ok(port) => port,
        Err(e) => {
            tracing::warn!("menu haptics: no port on pad {slot}: {e:#}");
            return;
        }
    };
    open.store(true, Ordering::Relaxed);
    let grain = port.grain_frames() * 2;
    let still = vec![0.0; grain];
    let mut next = cues.recv();
    while let Ok(mut pcm) = next {
        pcm.resize(pcm.len().next_multiple_of(grain), 0.0);
        let mut newer = Err(TryRecvError::Empty);
        for part in pcm.chunks_exact(grain) {
            if let Err(e) = port.write(part) {
                tracing::warn!("menu haptics: port on pad {slot} ended: {e:#}");
                return;
            }
            newer = cues.try_recv();
            if newer != Err(TryRecvError::Empty) {
                break;
            }
        }
        // One silent grain ends a cue that no newer one follows, so the port's last samples are
        // zero whatever cut the cue off.
        if newer.is_err() && port.write(&still).is_err() {
            return;
        }
        next = newer.or_else(|_| cues.recv());
    }
}

/// Plays the menu's cues.
pub(super) struct Cues {
    audio: Arc<dyn AudioOut>,
    playing: Option<Playing>,
    coils: [Option<Coils>; SLOTS],
}

impl Cues {
    pub(super) fn new(audio: Arc<dyn AudioOut>) -> Self {
        Self {
            audio,
            playing: None,
            coils: Default::default(),
        }
    }

    /// `feel` on `pad`, in place of what plays now. A cue for the device under a finger is
    /// dropped: no console here has an actuator in its own body.
    pub(super) fn play(
        &mut self,
        pads: &mut dyn Pads,
        pad: Option<&PadSample>,
        feel: &Feel,
        now: Instant,
    ) {
        let Some(pad) = pad.filter(|_| feel.hands == Hands::Pad) else {
            return;
        };
        self.hush(pads);
        if !self.on_coils(pads, pad, feel, now) {
            let mut playing = Playing::new(pad, feel, now);
            playing.tick(pads, now);
            self.playing = Some(playing);
        }
    }

    /// Once a frame: the playing cue's next step, and ports nothing has used for [`COIL_IDLE`].
    pub(super) fn tick(&mut self, pads: &mut dyn Pads, now: Instant) {
        if self.playing.as_mut().is_some_and(|p| !p.tick(pads, now)) {
            self.playing = None;
        }
        for (slot, coils) in (0u8..).zip(&mut self.coils) {
            let idle = coils.take_if(|c| now.duration_since(c.used) >= COIL_IDLE);
            if idle.is_some_and(|c| c.driving) {
                pads.feedback(slot, &PadFeedback::Haptics(false));
            }
        }
    }

    /// Leaves every pad silent, on its motors and with its port closed, for the stream that
    /// takes them.
    pub(super) fn stop(mut self, pads: &mut dyn Pads) {
        self.hush(pads);
        for (slot, coils) in (0u8..).zip(self.coils) {
            let Some(coils) = coils else { continue };
            drop(coils.cues);
            // The session opens a port on the same pad, so this one closes first.
            join_with_timeout(coils.thread, SHUTDOWN_JOIN_TIMEOUT, "menu haptics", || ());
            if coils.driving {
                pads.feedback(slot, &PadFeedback::Haptics(false));
            }
        }
    }

    /// Silences what plays now.
    fn hush(&mut self, pads: &mut dyn Pads) {
        if let Some(mut playing) = self.playing.take() {
            playing.silence(pads);
        }
        for coils in self.coils.iter().flatten().filter(|c| c.driving) {
            // A thread whose port failed is gone, and plays nothing.
            let _ = coils.cues.send(Vec::new());
        }
    }

    /// Whether the pad's voice coils took the cue. The first cue only starts opening the port;
    /// that one, and every cue while there is no port, is left to the motors.
    fn on_coils(
        &mut self,
        pads: &mut dyn Pads,
        pad: &PadSample,
        feel: &Feel,
        now: Instant,
    ) -> bool {
        let coiled = matches!(pad.kind, PadKind::DualSense | PadKind::DualSenseEdge);
        if !coiled || !self.audio.haptics() {
            return false;
        }
        let Some(coils) = self.coils.get_mut(usize::from(pad.slot)) else {
            return false;
        };
        let Some(coils) = coils else {
            *coils = Coils::start(self.audio.clone(), pad.slot, now);
            return false;
        };
        coils.used = now;
        if !coils.open.load(Ordering::Relaxed) {
            return false;
        }
        if !std::mem::replace(&mut coils.driving, true) {
            pads.feedback(pad.slot, &PadFeedback::Haptics(true));
        }
        let sent = coils.cues.send(haptics::coils(feel, COIL_RATE)).is_ok();
        if !sent {
            // The port failed, so the motors take the pad back.
            coils.open.store(false, Ordering::Relaxed);
            coils.driving = false;
            pads.feedback(pad.slot, &PadFeedback::Haptics(false));
        }
        sent
    }
}

#[cfg(test)]
mod tests {
    use pf_client_core::menu_nav::MenuPulse;

    use super::*;
    use crate::platform::fake::{FakeAudio, FakePads};
    use crate::platform::AudioPort;

    /// A menu frame at 60 Hz.
    const FRAME: Duration = Duration::from_millis(16);
    const STILL: PadFeedback = PadFeedback::Rumble { low: 0, high: 0 };

    fn pad(slot: u8, kind: PadKind) -> PadSample {
        PadSample {
            slot,
            kind,
            ..PadSample::default()
        }
    }

    fn neutral() -> PadFeedback {
        PadFeedback::Hd(switch_rumble::bands(&switch_rumble::NEUTRAL))
    }

    fn motors(cue: MenuPulse) -> Vec<PadFeedback> {
        (haptics::motors(&Feel::pad(cue), MOTOR_FLOOR_MS).iter())
            .map(|m| PadFeedback::Rumble {
                low: m.low,
                high: m.high,
            })
            .collect()
    }

    /// Everything the pads were given since the last call.
    fn given(pads: &FakePads) -> Vec<(u8, PadFeedback)> {
        std::mem::take(&mut *pads.feedback.lock().unwrap())
    }

    struct Rig {
        pads: FakePads,
        cues: Cues,
        now: Instant,
    }

    impl Rig {
        fn new(audio: impl AudioOut + 'static) -> Rig {
            Rig {
                pads: FakePads::default(),
                cues: Cues::new(Arc::new(audio)),
                now: Instant::now(),
            }
        }

        fn play(&mut self, pad: PadSample, feel: Feel) {
            (self.cues).play(&mut self.pads, Some(&pad), &feel, self.now);
        }

        fn tick(&mut self, after: Duration) {
            self.now += after;
            self.cues.tick(&mut self.pads, self.now);
        }

        /// Half a second of frames: longer than any cue.
        fn run(&mut self) -> Vec<(u8, PadFeedback)> {
            (0..32).for_each(|_| self.tick(FRAME));
            given(&self.pads)
        }

        /// Waits for the port of slot 0, which its thread opens.
        fn opened(&self) {
            let coils = self.cues.coils[0].as_ref().expect("a coil thread");
            while !coils.open.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
        }
    }

    /// Every cue's steps reach the pad once, in order, and the last thing it gets is silence.
    #[test]
    fn a_cues_steps_arrive_in_order_and_end_silent() {
        for cue in MenuPulse::ALL {
            let mut r = Rig::new(FakeAudio::default());
            r.play(pad(1, PadKind::Other), Feel::pad(cue));
            let all = r.run();
            assert!(all.iter().all(|(slot, _)| *slot == 1), "{cue:?}");
            assert_eq!(all.last(), Some(&(1, STILL)), "{cue:?}");
            let steps = all.into_iter().map(|(_, f)| f).filter(|f| *f != STILL);
            assert_eq!(steps.collect::<Vec<_>>(), motors(cue), "{cue:?}");
            assert_eq!(r.run(), [], "{cue:?}: silence is written once");
        }
    }

    /// A frame that took longer than the whole cue still plays each step.
    #[test]
    fn a_late_frame_skips_no_step() {
        let mut r = Rig::new(FakeAudio::default());
        r.play(pad(0, PadKind::Other), Feel::pad(MenuPulse::Boundary));
        r.tick(Duration::from_secs(1));
        let [bump, echo] = &motors(MenuPulse::Boundary)[..] else {
            panic!("two beats");
        };
        assert_eq!(given(&r.pads), [(0, bump.clone()), (0, echo.clone())]);
        assert_eq!(r.run(), [(0, STILL)]);
    }

    /// The old cue's pad falls silent and the rest of that cue never plays.
    #[test]
    fn a_newer_cue_replaces_a_playing_one() {
        let mut r = Rig::new(FakeAudio::default());
        r.play(pad(0, PadKind::Other), Feel::pad(MenuPulse::Fail));
        r.play(pad(1, PadKind::Other), Feel::pad(MenuPulse::Move));
        let fail = motors(MenuPulse::Fail).remove(0);
        let step = motors(MenuPulse::Move).remove(0);
        assert_eq!(
            r.run(),
            [(0, fail), (0, STILL), (1, step), (1, STILL)],
            "one beat of the old cue"
        );
    }

    /// Joy-Cons and a Pro Controller take the bands, every other pad the motor levels.
    #[test]
    fn a_switch_pad_plays_bands() {
        let feel = Feel::pad(MenuPulse::Launch);
        let bands = haptics::bands(&feel);
        for kind in [PadKind::JoyConPair, PadKind::JoyConLeft, PadKind::SwitchPro] {
            let mut r = Rig::new(FakeAudio::default());
            r.play(pad(0, kind), feel);
            let mut want = Vec::new();
            for b in &bands {
                want.extend([(0, PadFeedback::Hd(b.sides)), (0, neutral())]);
            }
            assert_eq!(r.run(), want, "{kind:?}");
        }
        let mut r = Rig::new(FakeAudio::default());
        r.play(pad(0, PadKind::DualSense), feel);
        let rumble = |f: &PadFeedback| matches!(f, PadFeedback::Rumble { .. });
        assert!(r.run().iter().all(|(_, f)| rumble(f)), "no coil ports here");
    }

    /// A finger's cue and a cue with no pad in hand play nothing, and end nothing.
    #[test]
    fn a_cue_for_no_pad_plays_nothing() {
        let mut r = Rig::new(FakeAudio::default());
        let body = Feel {
            hands: Hands::Body,
            ..Feel::pad(MenuPulse::Confirm)
        };
        r.play(pad(0, PadKind::Other), body);
        let feel = Feel::pad(MenuPulse::Confirm);
        r.cues.play(&mut r.pads, None, &feel, r.now);
        assert_eq!(r.run(), []);
        r.play(pad(0, PadKind::Other), feel);
        r.play(pad(0, PadKind::Other), body);
        assert_eq!(given(&r.pads).len(), 1, "the pad's cue plays on");
    }

    #[test]
    fn a_stream_takes_silent_pads() {
        for (kind, rest) in [(PadKind::Other, STILL), (PadKind::SwitchPro, neutral())] {
            let mut r = Rig::new(FakeAudio::default());
            r.play(pad(2, kind), Feel::pad(MenuPulse::Launch));
            r.cues.stop(&mut r.pads);
            let all = given(&r.pads);
            assert_eq!(all.len(), 2, "{kind:?}");
            assert_eq!(all[1], (2, rest), "{kind:?}");
        }
        let mut r = Rig::new(FakeAudio::default());
        r.play(pad(2, PadKind::Other), Feel::pad(MenuPulse::Move));
        r.run();
        r.cues.stop(&mut r.pads);
        assert_eq!(given(&r.pads), [], "a silent pad is left alone");
    }

    /// The first cue opens the port and plays on the motors. The next one is PCM in whole
    /// grains, with the pad switched to its port; the stream gets it back on its motors.
    #[test]
    fn a_dualsense_plays_on_its_coils_once_the_port_is_open() {
        let audio = FakeAudio {
            coils: true,
            ..FakeAudio::default()
        };
        let grains = audio.grains.clone();
        let (mut r, feel) = (Rig::new(audio), Feel::pad(MenuPulse::Confirm));
        r.play(pad(0, PadKind::DualSense), feel);
        assert_eq!(given(&r.pads), [(0, motors(MenuPulse::Confirm).remove(0))]);
        r.opened();
        r.play(pad(0, PadKind::DualSense), feel);
        assert_eq!(
            r.run(),
            [(0, STILL), (0, PadFeedback::Haptics(true))],
            "no motor beside the coils"
        );
        let mut want = haptics::coils(&feel, COIL_RATE);
        let whole = want.len().div_ceil(512);
        while grains.lock().unwrap().len() < whole {
            std::thread::yield_now();
        }
        r.cues.stop(&mut r.pads);
        assert_eq!(given(&r.pads), [(0, PadFeedback::Haptics(false))]);
        want.resize(whole * 512, 0.0);
        let played = grains.lock().unwrap().concat();
        assert_eq!(played[..want.len()], want);
        let tail = &played[want.len()..];
        assert!(
            !tail.is_empty() && tail.iter().all(|s| *s == 0.0),
            "a silent grain ends it"
        );
    }

    /// An unused port closes, which gives the pad back to its motors, and the next cue opens
    /// it anew.
    #[test]
    fn an_idle_port_closes() {
        let mut r = Rig::new(FakeAudio {
            coils: true,
            ..FakeAudio::default()
        });
        let step = Feel::pad(MenuPulse::Move);
        r.play(pad(0, PadKind::DualSenseEdge), step);
        r.opened();
        r.play(pad(0, PadKind::DualSenseEdge), step);
        r.tick(COIL_IDLE - FRAME);
        given(&r.pads);
        r.tick(FRAME);
        assert_eq!(given(&r.pads), [(0, PadFeedback::Haptics(false))]);
        assert!(r.cues.coils[0].is_none());
        r.play(pad(0, PadKind::DualSenseEdge), step);
        assert_eq!(given(&r.pads), [(0, motors(MenuPulse::Move).remove(0))]);
        r.opened();
    }

    /// Voice coils whose port does not open, or fails at its first grain.
    struct Broken {
        opens: bool,
    }

    impl AudioOut for Broken {
        fn open(&self, _: u8, _: u32) -> anyhow::Result<Box<dyn AudioPort>> {
            anyhow::ensure!(self.opens, "no port");
            Ok(Box::new(BrokenPort))
        }

        fn haptics(&self) -> bool {
            true
        }

        fn open_haptics(&self, _: u8) -> anyhow::Result<Box<dyn AudioPort>> {
            self.open(2, COIL_RATE)
        }
    }

    struct BrokenPort;

    impl AudioPort for BrokenPort {
        fn grain_frames(&self) -> usize {
            256
        }

        fn write(&mut self, _: &[f32]) -> anyhow::Result<()> {
            anyhow::bail!("gone")
        }
    }

    /// Cues on a pad whose port will not open, or is gone, play on its motors.
    #[test]
    fn a_failed_port_leaves_the_motors() {
        let first = motors(MenuPulse::Move).remove(0);
        for opens in [false, true] {
            let mut r = Rig::new(Broken { opens });
            let step = Feel::pad(MenuPulse::Move);
            r.play(pad(0, PadKind::DualSense), step);
            if opens {
                r.opened();
                r.play(pad(0, PadKind::DualSense), step);
            }
            let coils = r.cues.coils[0].as_ref().unwrap();
            while !coils.thread.is_finished() {
                std::thread::yield_now();
            }
            r.run();
            r.play(pad(0, PadKind::DualSense), step);
            let mut want = vec![(0, first.clone())];
            if opens {
                want.insert(0, (0, PadFeedback::Haptics(false)));
            }
            assert_eq!(given(&r.pads), want, "opens: {opens}");
        }
    }
}
