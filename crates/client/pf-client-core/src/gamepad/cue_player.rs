//! Plays the menu's haptic cues on the menu pads. [`CuePlayer::start`] takes a cue for one pad,
//! [`CuePlayer::poll`] makes the writes as they fall due; both run on the gamepad worker.
//! [`super::cue`] decides what each pad plays. A DualSense's coils play through a
//! [`CuePort`], which has a thread of its own, so the worker never waits for an audio device.
//!
//! SDL passes no output report to a Steam Controller 2 and no raw report to a joined Joy-Con
//! pair, and a Deck's pad in the menu is Steam's. Their cues go to HID nodes opened beside SDL
//! ([`Own`]).
//!
//! A pad that refuses its own actuator plays its cues on the motors for as long as it is open.

use super::cue::{
    actuator, joined_by_sdl, joined_halves, port_over, port_plan, Actuator, CuePad, CueWrite,
    CueWrites, PortPlan, PortState,
};
use super::feedback::is_dualsense;
use super::worker::speaker_route_packet;
use crate::ds5::Ds5Feedback;
use crate::haptics::Feel;
use crate::pad_audio::{speaker_active, CuePort};
use crate::sc2_capture::{nodes, Dev};
use crate::settings::Settings;
use crate::switch_rumble::{self, Pacer};
use crate::trust::FileStamp;
use punktfunk_core::config::GamepadPref;
use punktfunk_core::quic::{HID_RAW_FEATURE, HID_RAW_OUTPUT};
use sdl3::gamepad::Gamepad;
use sdl3::joystick::ConnectionState;
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// After its rumble is stopped, SDL can still write two rumble reports it queued, 30 ms apart.
/// The first Switch rumble report waits until both are out and a gap has passed.
pub(super) const SDL_SETTLE: Duration = Duration::from_millis(90);

/// What each menu pad plays.
#[derive(Default)]
pub(super) struct CuePlayer {
    pads: Vec<(u32, PadCue)>,
    /// The settings a DualSense's cues follow, read again when the file changes.
    settings: Settings,
    seen: FileStamp,
}

/// One menu pad's cue and the handles that play it.
struct PadCue {
    pad: CuePad,
    /// The cue playing. The newest one replaces it.
    writes: Option<CueWrites>,
    /// The cue goes to the audio port, if that opens in time.
    port_first: bool,
    port: Option<Port>,
    /// The speaker's gain, 0 while the player has it off.
    speaker: f32,
    /// What the pad's coils and speaker are set up for; `None` once a rumble muted the coils.
    armed: Option<bool>,
    pacer: Pacer,
    /// The pad's own HID nodes, opened by a cue, and when a cue last started on them.
    own: Option<(Own, Instant)>,
    /// The nodes of a joined pair's halves. SDL never swaps a half of an open pair, so one
    /// answer holds for as long as the pad is open.
    halves: Option<[String; 2]>,
    /// The pad refused its own actuator.
    refused: bool,
    /// When SDL's last rumble on the pad is over.
    rumble_until: Option<Instant>,
}

struct Port {
    audio: CuePort,
    bluetooth: bool,
    /// The last cue it played, or when it was opened.
    used: Instant,
}

/// The handles a cue opens beside SDL's.
enum Own {
    /// The node of a Steam Controller 2, or a Deck's own controller beside Steam's pad.
    Steam(Dev),
    Pair(PairWriter),
}

/// Writes rumble reports to both halves of a joined Joy-Con pair, on a thread: a Bluetooth
/// write can wait for the link. At rest SDL writes nothing to a half on Bluetooth. A setting it
/// does write, such as the player lights, carries a rest, which ends a beat early.
struct PairWriter {
    tx: Sender<[u8; switch_rumble::REPORT_LEN]>,
    thread: Option<JoinHandle<()>>,
}

impl PairWriter {
    /// `None` when a half's node will not open.
    fn open([left, right]: &[String; 2]) -> Option<PairWriter> {
        let halves = [Dev::open(left)?, Dev::open(right)?];
        let (tx, rx) = std::sync::mpsc::channel();
        let write = move || {
            let mut count = 0u8;
            while let Ok(report) = rx.recv() {
                // Behind a slow link only the newest report counts.
                let newest = rx.try_iter().last().unwrap_or(report);
                let frames = switch_rumble::halves(&newest, count);
                count = count.wrapping_add(1);
                let mut writes = halves.iter().zip(&frames);
                if writes.any(|(half, frame)| half.write(HID_RAW_OUTPUT, frame) < 0) {
                    return;
                }
            }
        };
        let thread = std::thread::Builder::new()
            .name("pf-joycon-cue".into())
            .spawn(write)
            .map_err(|e| tracing::warn!(error = %e, "joy-con cue thread did not start"))
            .ok()?;
        Some(PairWriter {
            tx,
            thread: Some(thread),
        })
    }

    /// `false` once a half refused a write.
    fn send(&self, report: [u8; switch_rumble::REPORT_LEN]) -> bool {
        self.tx.send(report).is_ok()
    }
}

impl Drop for PairWriter {
    /// Both nodes are closed when this returns, after the write in flight.
    fn drop(&mut self) {
        self.tx = std::sync::mpsc::channel().0;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl CuePlayer {
    /// Plays `feel` on `pad` in place of a cue still playing there. `key` is the pad's
    /// [`crate::menu_nav::PadInfo::key`].
    pub(super) fn start(
        &mut self,
        id: u32,
        pad: &mut Gamepad,
        what: CuePad,
        key: &str,
        feel: Feel,
        now: Instant,
    ) {
        if let Some(settings) = Settings::load_if_changed(&mut self.seen) {
            self.settings = settings;
        }
        let link = pad.connection_state();
        let bluetooth = matches!(link, Ok(ConnectionState::Wireless));
        // A pad whose link SDL does not know gives no way to pick between the two ports.
        let linked = bluetooth || matches!(link, Ok(ConnectionState::Wired));
        let what = CuePad {
            coils: is_dualsense(what.pref) && linked && self.settings.pad_haptics,
            ..what
        };
        let i = match self.pads.iter().position(|(p, _)| *p == id) {
            Some(i) => i,
            None => {
                self.pads.push((id, PadCue::new(what)));
                self.pads.len() - 1
            }
        };
        let cue = &mut self.pads[i].1;
        if let Some((_, used)) = &mut cue.own {
            *used = now;
        }
        let what = CuePad {
            halves: cue.open_pair(pad, what.usb, now),
            ..what
        };
        cue.pad = what;
        cue.speaker = match speaker_active(&self.settings.pad_speaker) {
            true => f32::from(self.settings.pad_speaker_volume(key)) / 100.0,
            false => 0.0,
        };
        let how = match cue.refused {
            true => Actuator::Motors,
            false => actuator(&what),
        };
        cue.port_first = how == Actuator::Coils;
        if !cue.port_first {
            cue.port = None; // its reports would mute the motors
        }
        if cue.port_first && cue.port.is_none() {
            cue.port = pad.path().map(|path| Port {
                audio: CuePort::open(path, bluetooth),
                bluetooth,
                used: now,
            });
        }
        cue.writes = Some(CueWrites::new(feel, how, &what, now));
        cue.play(pad, now);
    }

    /// SDL is about to rumble pad `id` until `until` for something else. The cue there ends, and
    /// a Bluetooth port closes: its reports would mute the motors.
    pub(super) fn yield_to_rumble(&mut self, id: u32, until: Instant) {
        if let Some((_, cue)) = self.pads.iter_mut().find(|(p, _)| *p == id) {
            cue.writes = None;
            cue.armed = None;
            cue.port.take_if(|p| p.bluetooth);
            cue.rumble_until = Some(until);
        }
    }

    /// Ends the cues of the pads `ids` and lets go of every handle opened for them.
    pub(super) fn close(&mut self, ids: &[u32]) {
        self.pads.retain(|(id, _)| !ids.contains(id));
    }

    /// The writes due on `open`, the menu pads.
    pub(super) fn poll(&mut self, open: &mut [(u32, Gamepad)], now: Instant) {
        for (id, cue) in &mut self.pads {
            if let Some((_, pad)) = open.iter_mut().find(|(o, _)| o == id) {
                cue.play(pad, now);
            }
        }
    }
}

impl PadCue {
    fn new(pad: CuePad) -> PadCue {
        PadCue {
            pad,
            writes: None,
            port_first: false,
            port: None,
            speaker: 0.0,
            armed: None,
            pacer: Pacer::default(),
            own: None,
            halves: None,
            refused: false,
            rumble_until: None,
        }
    }

    /// What is due at `now`: a cue the port takes whole, the next write of one it can't, or a
    /// Switch report its pacer held back.
    fn play(&mut self, pad: &mut Gamepad, now: Instant) {
        self.port
            .take_if(|p| port_over(p.audio.state(), now.saturating_duration_since(p.used)));
        self.own.take_if(|(_, used)| {
            let since = now.saturating_duration_since(*used);
            port_over(PortState::Open, since)
        });
        if self.port_first && !self.try_port(pad, now) {
            return;
        }
        let write = self.writes.as_mut().and_then(|s| s.due(now));
        let sent = match write {
            Some(CueWrite::Motors { low, high, ms }) => {
                self.rumble(pad, low, high, ms, now);
                true
            }
            Some(CueWrite::Pulse(report)) => self.pulse(pad, HID_RAW_FEATURE, &report, now),
            Some(CueWrite::PulseOut(report)) => self.pulse(pad, HID_RAW_OUTPUT, &report, now),
            Some(CueWrite::Switch(report)) => {
                self.take_switch(pad, now);
                self.pacer.take(report, now);
                true
            }
            None => true,
        };
        let paced = match self.pacer.due(now) {
            Some(report) => match &self.own {
                Some((Own::Pair(halves), _)) => halves.send(report),
                _ => pad.send_effect(&report).is_ok(),
            },
            None => true,
        };
        if !(sent && paced) {
            tracing::info!(pref = ?self.pad.pref, error = %sdl3::get_error(), "pad refused its haptics — cues play on its motors");
            self.refused = true;
            self.own = None;
            self.pacer = Pacer::default();
            self.writes = self.writes.take().map(|s| s.on_motors(&self.pad));
            return self.play(pad, now);
        }
        if self.writes.as_ref().is_some_and(CueWrites::done) {
            self.writes = None;
        }
    }

    /// Hands the cue to the audio port or leaves it to the motors. `false` while the port may
    /// still open in time.
    fn try_port(&mut self, pad: &mut Gamepad, now: Instant) -> bool {
        let Some(writes) = &self.writes else {
            self.port_first = false;
            return true;
        };
        let (feel, start) = (writes.feel, writes.start);
        let plan = self.port.as_ref().map_or(PortPlan::Motors, |p| {
            let waited = now.saturating_duration_since(start);
            port_plan(p.audio.state(), p.bluetooth, waited)
        });
        if plan == PortPlan::Wait {
            return false;
        }
        self.port_first = false;
        if plan == PortPlan::Play && !self.arm(pad) {
            self.refused = true;
            self.port = None;
        }
        if let Some(p) = self.port.as_mut().filter(|_| plan == PortPlan::Play) {
            p.used = now;
            if p.audio.play(feel, self.speaker) {
                self.writes = None;
            }
        }
        true
    }

    /// Sets a DualSense up for the port: SDL's rumble off, since it mutes the coils, and the
    /// pad's sound on its speaker while the player has that on.
    fn arm(&mut self, pad: &mut Gamepad) -> bool {
        let speaker = self.speaker > 0.0;
        if self.armed == Some(speaker) {
            return true;
        }
        let _ = pad.set_rumble(0, 0, 0);
        self.rumble_until = None;
        let packet = match speaker {
            true => speaker_route_packet(),
            false => Ds5Feedback::audio_haptics_packet(),
        };
        let sent = pad.send_effect(&packet);
        if let Err(e) = &sent {
            tracing::info!(error = %e, "menu cues play on the DualSense's motors");
        }
        self.armed = sent.is_ok().then_some(speaker);
        sent.is_ok()
    }

    fn rumble(&mut self, pad: &mut Gamepad, low: u16, high: u16, ms: u16, now: Instant) {
        self.armed = None;
        self.rumble_until = Some(now + Duration::from_millis(ms.into()));
        if let Err(e) = pad.set_rumble(low, high, ms.into()) {
            tracing::debug!(pref = ?self.pad.pref, error = %e, "menu cue rumble");
        }
    }

    /// The Switch reports take the motors from a rumble SDL may still be writing.
    fn take_switch(&mut self, pad: &mut Gamepad, now: Instant) {
        if self
            .rumble_until
            .take()
            .is_some_and(|t| now < t + SDL_SETTLE)
        {
            let _ = pad.set_rumble(0, 0, 0);
            self.pacer = Pacer::not_before(now + SDL_SETTLE);
        }
    }

    /// Whether both halves of the Joy-Con pair `pad` are open, which this opens when it can. A
    /// pair whose halves can't be told apart from other Joy-Cons, or will not open, plays on its
    /// motors from then on.
    fn open_pair(&mut self, pad: &Gamepad, usb: (u16, u16), now: Instant) -> bool {
        if self.refused || !joined_by_sdl(usb, pad.path().as_deref()) {
            return false;
        }
        if self.own.is_none() {
            if self.halves.is_none() {
                let nintendo = nodes(usb.0, 0).into_iter();
                self.halves = joined_halves(nintendo.map(|n| (n.product, n.path)));
            }
            let opened = self.halves.as_ref().and_then(PairWriter::open);
            self.own = opened.map(|halves| (Own::Pair(halves), now));
        }
        if self.own.is_none() {
            let told = self.halves.is_some();
            tracing::info!(
                told,
                "Joy-Con halves not open — cues play on the pair's motors"
            );
            self.refused = true;
        }
        self.own.is_some()
    }

    /// SDL's driver takes the frame for a 2015 Steam Controller. A Deck's goes to the Deck's own
    /// controller, since the pad in the menu is Steam's. A Steam Controller 2's goes to the pad's
    /// node, since SDL's driver takes feature reports only.
    fn pulse(&mut self, pad: &mut Gamepad, kind: u8, report: &[u8], now: Instant) -> bool {
        if !self.pad.deck && self.pad.pref == GamepadPref::SteamController {
            return pad.send_effect(report).is_ok();
        }
        if self.own.is_none() {
            let dev = match self.pad.deck {
                true => Dev::open_deck(),
                false => pad.path().and_then(|path| Dev::open(&path)),
            };
            self.own = dev.map(|dev| (Own::Steam(dev), now));
        }
        matches!(&self.own, Some((Own::Steam(dev), _)) if dev.write(kind, report) >= 0)
    }
}
