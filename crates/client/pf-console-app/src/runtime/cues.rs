//! The console's haptic cues on the pads this title reads, while the menu is up.
//!
//! One cue plays at a time, the newest. A Switch pad plays it as frequency bands and any other
//! pad as motor levels: steps the menu loop's tick writes as they fall due. A `DualSense` on a
//! platform with ports on the voice coils plays PCM, and where its speaker has a port too, a
//! sound beside it. Each port has a thread, since its write blocks. A port opens at a pad's
//! first cue, which plays on the motors and has no sound, and closes after [`PORT_IDLE`].
//! [`Cues::stop`] ends all of it: a stream owns the pads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use pf_client_core::haptics::{self, Feel, Hands};
use pf_client_core::settings::Settings;
use pf_client_core::switch_rumble;

use super::pads::{pad_id, SLOTS};
use super::rumble::plays_reports;
use crate::platform::{AudioOut, AudioPort, PadFeedback, PadKind, PadSample, Pads};
use crate::services::join::{join_with_timeout, SHUTDOWN_JOIN_TIMEOUT};

/// The shortest run of a motor, in ms. The menu's tick rounds it up to whole frames.
const MOTOR_FLOOR_MS: u16 = 20;
/// The rate of a pad's ports, in Hz.
const PORT_RATE: u32 = 48_000;
/// How long a port stays open, or a failed one is left alone, after the last cue.
const PORT_IDLE: Duration = Duration::from_secs(5);

/// The gain of `pad`'s speaker for a cue: the player's volume for the pad, or 0 while they have
/// controller speakers off.
pub(super) fn speaker_gain(settings: &Settings, pad: &PadSample) -> f32 {
    match settings.pad_speaker.as_str() {
        "pad" => f32::from(settings.pad_speaker_volume(&pad_id(pad))) / 100.0,
        _ => 0.0,
    }
}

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

/// What a pad plays PCM on.
#[derive(Clone, Copy, Debug)]
enum Actuator {
    Coils,
    Speaker,
}

impl Actuator {
    fn open(self, audio: &dyn AudioOut, slot: u8) -> anyhow::Result<Box<dyn AudioPort>> {
        match self {
            Actuator::Coils => audio.open_haptics(slot),
            Actuator::Speaker => audio.open_speaker(slot),
        }
    }
}

/// The thread that plays cues on one pad's voice coils or speaker. It ends when `cues` drops.
struct CuePort {
    /// Each cue's PCM. A new one replaces the one playing.
    cues: Sender<Vec<f32>>,
    thread: JoinHandle<()>,
    /// Set once the port is open.
    open: Arc<AtomicBool>,
    /// The port has taken a cue. A pad whose coils have is switched from its motors' rumble.
    driving: bool,
    used: Instant,
}

impl CuePort {
    fn start(audio: Arc<dyn AudioOut>, actuator: Actuator, slot: u8, now: Instant) -> Option<Self> {
        let (cues, rx) = mpsc::channel();
        let open = Arc::new(AtomicBool::new(false));
        let opened = open.clone();
        let thread = std::thread::Builder::new()
            .name("pf-cues".into())
            .spawn(move || port_loop(audio.as_ref(), actuator, slot, &rx, &opened))
            .map_err(|e| tracing::warn!("menu cues: no {actuator:?} thread for pad {slot}: {e}"))
            .ok()?;
        Some(Self {
            cues,
            thread,
            open,
            driving: false,
            used: now,
        })
    }

    /// The port in `held` once it is open. A pad's first cue only starts opening it.
    fn ready<'a>(
        held: &'a mut Option<Self>,
        audio: &Arc<dyn AudioOut>,
        actuator: Actuator,
        slot: u8,
        now: Instant,
    ) -> Option<&'a mut Self> {
        let Some(port) = held else {
            *held = Self::start(audio.clone(), actuator, slot, now);
            return None;
        };
        port.used = now;
        Some(port).filter(|p| p.open.load(Ordering::Relaxed))
    }
}

fn port_loop(
    audio: &dyn AudioOut,
    actuator: Actuator,
    slot: u8,
    cues: &Receiver<Vec<f32>>,
    open: &AtomicBool,
) {
    let mut port = match actuator.open(audio, slot) {
        Ok(port) => port,
        Err(e) => {
            tracing::warn!("menu cues: no {actuator:?} port on pad {slot}: {e:#}");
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
                tracing::warn!("menu cues: {actuator:?} port on pad {slot} ended: {e:#}");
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

/// Whether the pad has voice coils and a speaker.
fn dualsense(pad: &PadSample) -> bool {
    matches!(pad.kind, PadKind::DualSense | PadKind::DualSenseEdge)
}

/// Plays the menu's cues.
pub(super) struct Cues {
    audio: Arc<dyn AudioOut>,
    playing: Option<Playing>,
    coils: [Option<CuePort>; SLOTS],
    speakers: [Option<CuePort>; SLOTS],
}

impl Cues {
    pub(super) fn new(audio: Arc<dyn AudioOut>) -> Self {
        Self {
            audio,
            playing: None,
            coils: Default::default(),
            speakers: Default::default(),
        }
    }

    /// `feel` on `pad`, in place of what plays now, with `speaker` as the gain of the pad's
    /// speaker ([`speaker_gain`]). A cue for the device under a finger is dropped: no console
    /// here has an actuator in its own body.
    pub(super) fn play(
        &mut self,
        pads: &mut dyn Pads,
        pad: Option<&PadSample>,
        feel: &Feel,
        speaker: f32,
        now: Instant,
    ) {
        let Some(pad) = pad.filter(|_| feel.hands == Hands::Pad) else {
            return;
        };
        self.hush(pads);
        if feel.ticks {
            self.on_speaker(pad, feel, speaker, now);
        }
        if !self.on_coils(pads, pad, feel, now) {
            let mut playing = Playing::new(pad, feel, now);
            playing.tick(pads, now);
            self.playing = Some(playing);
        }
    }

    /// Once a frame: the playing cue's next step, and ports nothing has used for [`PORT_IDLE`].
    pub(super) fn tick(&mut self, pads: &mut dyn Pads, now: Instant) {
        if self.playing.as_mut().is_some_and(|p| !p.tick(pads, now)) {
            self.playing = None;
        }
        let idle = |p: &mut CuePort| now.duration_since(p.used) >= PORT_IDLE;
        for (slot, coils) in (0u8..).zip(&mut self.coils) {
            if coils.take_if(idle).is_some_and(|c| c.driving) {
                pads.feedback(slot, &PadFeedback::Haptics(false));
            }
        }
        for speaker in &mut self.speakers {
            speaker.take_if(idle);
        }
    }

    /// Leaves every pad silent, on its motors and with its ports closed, for the stream that
    /// takes them.
    pub(super) fn stop(mut self, pads: &mut dyn Pads) {
        self.hush(pads);
        // The session opens a port on the same pad, so these close first.
        let close = |port: CuePort| {
            drop(port.cues);
            join_with_timeout(port.thread, SHUTDOWN_JOIN_TIMEOUT, "menu cues", || ());
        };
        self.speakers.into_iter().flatten().for_each(close);
        for (slot, coils) in (0u8..).zip(self.coils) {
            let Some(coils) = coils else { continue };
            let driving = coils.driving;
            close(coils);
            if driving {
                pads.feedback(slot, &PadFeedback::Haptics(false));
            }
        }
    }

    /// Silences what plays now.
    fn hush(&mut self, pads: &mut dyn Pads) {
        if let Some(mut playing) = self.playing.take() {
            playing.silence(pads);
        }
        let ports = self.coils.iter().chain(&self.speakers).flatten();
        for port in ports.filter(|p| p.driving) {
            // A thread whose port failed is gone, and plays nothing.
            let _ = port.cues.send(Vec::new());
        }
    }

    /// Plays the cue's sound on the pad's speaker, beside whatever the hands feel. A speaker
    /// with no open port stays silent, and the coils and motors never wait for it.
    fn on_speaker(&mut self, pad: &PadSample, feel: &Feel, gain: f32, now: Instant) {
        if gain <= 0.0 || !dualsense(pad) || !self.audio.speaker() {
            return;
        }
        let Some(held) = self.speakers.get_mut(usize::from(pad.slot)) else {
            return;
        };
        if let Some(port) = CuePort::ready(held, &self.audio, Actuator::Speaker, pad.slot, now) {
            let mut pcm = haptics::speaker(feel, PORT_RATE);
            pcm.iter_mut().for_each(|s| *s *= gain);
            port.driving = port.cues.send(pcm).is_ok();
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
        if !dualsense(pad) || !self.audio.haptics() {
            return false;
        }
        let Some(held) = self.coils.get_mut(usize::from(pad.slot)) else {
            return false;
        };
        let Some(coils) = CuePort::ready(held, &self.audio, Actuator::Coils, pad.slot, now) else {
            return false;
        };
        if !std::mem::replace(&mut coils.driving, true) {
            pads.feedback(pad.slot, &PadFeedback::Haptics(true));
        }
        let sent = coils.cues.send(haptics::coils(feel, PORT_RATE)).is_ok();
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
    use crate::platform::fake::{FakeAudio, FakePads, Grains};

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

    /// Waits until the port's thread has it open.
    fn opened(port: &Option<CuePort>) {
        let port = port.as_ref().expect("a port's thread");
        while !port.open.load(Ordering::Relaxed) {
            std::thread::yield_now();
        }
    }

    /// Waits until the port played `pcm`, and returns it in whole grains.
    fn played(grains: &Grains, mut pcm: Vec<f32>) -> Vec<f32> {
        let whole = pcm.len().div_ceil(512);
        while grains.lock().unwrap().len() < whole {
            std::thread::yield_now();
        }
        pcm.resize(whole * 512, 0.0);
        pcm
    }

    /// The port played `want` and then silence.
    fn assert_ends_silent(grains: &Grains, want: &[f32]) {
        let all = grains.lock().unwrap().concat();
        let (cue, tail) = all.split_at(want.len());
        assert_eq!(cue, want);
        assert!(
            !tail.is_empty() && tail.iter().all(|s| *s == 0.0),
            "a silent grain ends it"
        );
    }

    struct Rig {
        pads: FakePads,
        cues: Cues,
        settings: Settings,
        now: Instant,
    }

    impl Rig {
        fn new(audio: impl AudioOut + 'static) -> Rig {
            Rig {
                pads: FakePads::default(),
                cues: Cues::new(Arc::new(audio)),
                settings: Settings::default(),
                now: Instant::now(),
            }
        }

        fn play(&mut self, pad: PadSample, feel: Feel) {
            let speaker = speaker_gain(&self.settings, &pad);
            (self.cues).play(&mut self.pads, Some(&pad), &feel, speaker, self.now);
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
        r.cues.play(&mut r.pads, None, &feel, 1.0, r.now);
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
        opened(&r.cues.coils[0]);
        r.play(pad(0, PadKind::DualSense), feel);
        assert_eq!(
            r.run(),
            [(0, STILL), (0, PadFeedback::Haptics(true))],
            "no motor beside the coils"
        );
        let want = played(&grains, haptics::coils(&feel, PORT_RATE));
        r.cues.stop(&mut r.pads);
        assert_eq!(given(&r.pads), [(0, PadFeedback::Haptics(false))]);
        assert_ends_silent(&grains, &want);
    }

    /// The speaker plays the cue's sound at the pad's volume, while the coils play what they
    /// play without it.
    #[test]
    fn a_dualsense_ticks_on_its_speaker_beside_the_coils() {
        let audio = FakeAudio {
            coils: true,
            speaker: true,
            ..FakeAudio::default()
        };
        let (grains, spoken) = (audio.grains.clone(), audio.spoken.clone());
        let (mut r, feel) = (Rig::new(audio), Feel::pad(MenuPulse::Confirm));
        r.settings.set_pad_speaker_volume("slot0", 50);
        r.play(pad(0, PadKind::DualSense), feel);
        opened(&r.cues.coils[0]);
        opened(&r.cues.speakers[0]);
        assert!(spoken.lock().unwrap().is_empty(), "the first cue opens it");
        r.play(pad(0, PadKind::DualSense), feel);
        let mut half = haptics::speaker(&feel, PORT_RATE);
        half.iter_mut().for_each(|s| *s *= 0.5);
        let sound = played(&spoken, half);
        let felt = played(&grains, haptics::coils(&feel, PORT_RATE));
        r.cues.stop(&mut r.pads);
        assert_ends_silent(&spoken, &sound);
        assert_ends_silent(&grains, &felt);
    }

    /// Controller speaker off, or a pad with no speaker: no speaker port opens. Every cue is
    /// felt as before.
    #[test]
    fn no_speaker_port_opens_where_none_may_play() {
        let step = Feel::pad(MenuPulse::Move);
        for (stored, kind) in [
            ("off", PadKind::DualSense),
            ("mix", PadKind::DualSense),
            ("pad", PadKind::SwitchPro),
        ] {
            let mut r = Rig::new(FakeAudio {
                speaker: true,
                ..FakeAudio::default()
            });
            r.settings.pad_speaker = stored.into();
            r.play(pad(0, kind), step);
            assert!(r.cues.speakers.iter().all(Option::is_none), "{stored}");
            assert_eq!(r.run().len(), 2, "{stored}: a beat and its end");
        }
    }

    /// An unused port closes, which gives the pad back to its motors, and the next cue opens
    /// it anew.
    #[test]
    fn an_idle_port_closes() {
        let mut r = Rig::new(FakeAudio {
            coils: true,
            speaker: true,
            ..FakeAudio::default()
        });
        let step = Feel::pad(MenuPulse::Move);
        r.play(pad(0, PadKind::DualSenseEdge), step);
        opened(&r.cues.coils[0]);
        r.play(pad(0, PadKind::DualSenseEdge), step);
        r.tick(PORT_IDLE - FRAME);
        given(&r.pads);
        assert!(r.cues.speakers[0].is_some());
        r.tick(FRAME);
        assert_eq!(given(&r.pads), [(0, PadFeedback::Haptics(false))]);
        assert!(r.cues.coils[0].is_none() && r.cues.speakers[0].is_none());
        r.play(pad(0, PadKind::DualSenseEdge), step);
        assert_eq!(given(&r.pads), [(0, motors(MenuPulse::Move).remove(0))]);
        opened(&r.cues.coils[0]);
    }

    /// Voice coils and a speaker whose ports do not open, or fail at their first grain.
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
            self.open(2, PORT_RATE)
        }

        fn speaker(&self) -> bool {
            true
        }

        fn open_speaker(&self, _: u8) -> anyhow::Result<Box<dyn AudioPort>> {
            self.open(2, PORT_RATE)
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
                opened(&r.cues.coils[0]);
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
