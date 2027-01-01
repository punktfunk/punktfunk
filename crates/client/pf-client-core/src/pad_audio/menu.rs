//! The menu's audio port to a DualSense: its voice coils and, when the player turned it on, its
//! speaker. [`CuePort::open`] returns at once. A thread of the port opens the pad's USB audio
//! device or its Bluetooth link, plays each cue, and closes the pad once the port is dropped.
//! [`CuePort::state`] says whether a cue plays there yet.
//!
//! A session plays the host's audio through [`super::spawn`] instead. The gamepad worker drops
//! the port when it closes the menu pad.

use super::usb::PadOut;
use crate::gamepad::PortState;
use crate::haptics::{self, Feel};
use crate::sc2_capture::Dev;
use anyhow::{anyhow, bail, Context};
use punktfunk_core::audio::pad_bt::{BtEncoder, BT_BLOCK_FRAMES, BT_REPORT_PERIOD};
use punktfunk_core::audio::pad_mix::PAD_CHANNELS;
use punktfunk_core::audio::SAMPLE_RATE_HZ;
use punktfunk_core::quic::HID_RAW_OUTPUT;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Frames per write to the USB device, and how long they last.
const USB_CHUNK_FRAMES: usize = 240;
const USB_CHUNK: Duration = Duration::from_millis(5);
/// A USB device that takes no audio this long after it opened has failed.
const USB_START: Duration = Duration::from_secs(3);
/// A writer this far behind starts its clock again instead of catching up.
const USB_CATCH_UP: Duration = Duration::from_millis(100);
/// Refused Bluetooth writes in a row, about half a second, that mean the pad is gone.
const BT_MAX_REFUSED: u32 = 48;

pub(crate) struct CuePort {
    /// A cue and the speaker's gain for it, 0 with the speaker off.
    tx: Sender<(Feel, f32)>,
    state: Arc<Mutex<PortState>>,
}

impl CuePort {
    /// `hid_path` is the pad's node as SDL names it.
    pub(crate) fn open(hid_path: String, bluetooth: bool) -> CuePort {
        let (tx, rx) = std::sync::mpsc::channel();
        let state = Arc::new(Mutex::new(PortState::Opening));
        let state_t = state.clone();
        let spawned = std::thread::Builder::new()
            .name("pf-pad-cue".into())
            .spawn(move || {
                crate::audio_rt::boost_and_log("pf-pad-cue");
                let ended = match bluetooth {
                    true => play_bluetooth(&rx, &state_t, &hid_path),
                    false => play_usb(&rx, &state_t, &hid_path),
                };
                if let Err(e) = ended {
                    let error = format!("{e:#}");
                    tracing::info!(bluetooth, error, "menu cues play on the DualSense's motors");
                }
                set(&state_t, PortState::Closed);
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "menu cue thread did not start");
            set(&state, PortState::Closed);
        }
        CuePort { tx, state }
    }

    pub(crate) fn state(&self) -> PortState {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Plays `feel` in place of a cue still playing. `speaker` is the speaker's gain, 0..=1.
    /// `false` when the port's thread is gone.
    pub(crate) fn play(&self, feel: Feel, speaker: f32) -> bool {
        self.tx.send((feel, speaker)).is_ok()
    }
}

fn set(state: &Mutex<PortState>, to: PortState) {
    *state.lock().unwrap_or_else(PoisonError::into_inner) = to;
}

/// One cue as the pad's four channels: the speaker on 0 and 1, the coils on 2 and 3. Silence
/// of one Bluetooth report follows, so the last report leaves the coils at rest.
#[derive(Default)]
struct CuePcm {
    quad: Vec<f32>,
    at: usize,
}

impl CuePcm {
    fn new((feel, speaker): (Feel, f32)) -> CuePcm {
        let coils = haptics::coils(&feel, SAMPLE_RATE_HZ);
        let sound = match speaker > 0.0 {
            true => haptics::speaker(&feel, SAMPLE_RATE_HZ),
            false => Vec::new(),
        };
        let frames = coils.len().max(sound.len()) / 2 + BT_BLOCK_FRAMES;
        let mut quad = vec![0.0; frames * PAD_CHANNELS];
        for (out, s) in quad.chunks_mut(PAD_CHANNELS).zip(sound.chunks(2)) {
            out[0] = s[0] * speaker;
            out[1] = s[1] * speaker;
        }
        for (out, c) in quad.chunks_mut(PAD_CHANNELS).zip(coils.chunks(2)) {
            out[2..].copy_from_slice(c);
        }
        CuePcm { quad, at: 0 }
    }

    /// The next samples into `out`, silence once the cue is over.
    fn fill(&mut self, out: &mut [f32]) {
        let left = &self.quad[self.at..];
        let n = left.len().min(out.len());
        out[..n].copy_from_slice(&left[..n]);
        out[n..].fill(0.0);
        self.at += n;
    }
}

/// Waits until `due`. A cue that comes before then takes the place of `playing`. `false` once
/// the port is dropped.
fn wait(rx: &Receiver<(Feel, f32)>, due: Instant, playing: &mut CuePcm) -> bool {
    loop {
        match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(cue) => *playing = CuePcm::new(cue),
            Err(RecvTimeoutError::Timeout) => return true,
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}

/// Silence flows between cues: the device's ring drops the start of a cue that finds it empty.
/// The port counts as open once the device hands a played buffer back.
fn play_usb(
    rx: &Receiver<(Feel, f32)>,
    state: &Mutex<PortState>,
    hid_path: &str,
) -> anyhow::Result<()> {
    let out = PadOut::open_for_menu(hid_path)?;
    let opened = Instant::now();
    let mut started = false;
    let mut playing = CuePcm::default();
    let mut due = opened;
    while wait(rx, due, &mut playing) {
        if out.finished() {
            bail!("the pad's audio device went away");
        }
        let mut chunk = out.take_buffer();
        if !started && chunk.capacity() > 0 {
            started = true;
            set(state, PortState::Open);
        }
        if !started && opened.elapsed() >= USB_START {
            bail!("the pad's audio device takes no audio");
        }
        chunk.resize(USB_CHUNK_FRAMES * PAD_CHANNELS, 0.0);
        playing.fill(&mut chunk);
        out.push(chunk);
        due += USB_CHUNK;
        if due.elapsed() > USB_CATCH_UP {
            due = Instant::now();
        }
    }
    Ok(())
}

/// Reports flow without a pause from the first cue on, silent between cues, as a stream's do: the
/// pad plays from a buffer, which the two or three reports of one cue may not fill. Each report
/// mutes the pad's motors, so none goes out while the cue before the first may still play there.
fn play_bluetooth(
    rx: &Receiver<(Feel, f32)>,
    state: &Mutex<PortState>,
    hid_path: &str,
) -> anyhow::Result<()> {
    let dev = Dev::open(hid_path)
        .ok_or_else(|| anyhow!("open pad hid node {hid_path}: {}", sdl3::get_error()))?;
    let mut reports = BtEncoder::new().context("pad speaker opus encoder")?;
    let mut refused = 0;
    set(state, PortState::Open);
    flow(rx, BT_REPORT_PERIOD, |quad| {
        let report = reports.report(quad, None).context("encode pad speaker")?;
        refused = match dev.write(HID_RAW_OUTPUT, &report) < 0 {
            true => refused + 1,
            false => 0,
        };
        if refused >= BT_MAX_REFUSED {
            bail!("pad refused {refused} reports: {}", sdl3::get_error());
        }
        Ok(())
    })
}

/// Writes one Bluetooth report's worth of samples each `period`, from the first cue until the
/// port is dropped or a write fails. A late write moves the clock; none is made up for.
fn flow(
    rx: &Receiver<(Feel, f32)>,
    period: Duration,
    mut write: impl FnMut(&[f32]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let Ok(first) = rx.recv() else {
        return Ok(());
    };
    let mut playing = CuePcm::new(first);
    let mut quad = [0f32; BT_BLOCK_FRAMES * PAD_CHANNELS];
    let mut due = Instant::now();
    while wait(rx, due, &mut playing) {
        playing.fill(&mut quad);
        write(&quad)?;
        due = (due + period).max(Instant::now());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu_nav::MenuPulse;

    /// The speaker pair plays at its gain and the coils at full; both end in silence.
    #[test]
    fn a_cue_is_the_speaker_then_the_coils() {
        let feel = Feel::pad(MenuPulse::Launch);
        let peak = |pcm: &CuePcm, ch: usize| {
            let one = pcm.quad.chunks(PAD_CHANNELS).map(|f| f[ch].abs());
            one.fold(0.0, f32::max)
        };
        let (full, half) = (CuePcm::new((feel, 1.0)), CuePcm::new((feel, 0.5)));
        let off = CuePcm::new((feel, 0.0));
        for ch in [0, 1] {
            assert!(peak(&full, ch) > 0.0);
            assert_eq!(peak(&half, ch), peak(&full, ch) * 0.5);
            assert_eq!(peak(&off, ch), 0.0);
        }
        for ch in [2, 3] {
            assert!(peak(&off, ch) > 0.0);
            assert_eq!(peak(&off, ch), peak(&full, ch));
        }
        let tail = full.quad.len() - BT_BLOCK_FRAMES * PAD_CHANNELS;
        assert!(full.quad[tail..].iter().all(|s| *s == 0.0));
    }

    /// Every sample of a cue comes out once, then silence.
    #[test]
    fn fill_ends_in_silence() {
        let mut cue = CuePcm::new((Feel::pad(MenuPulse::Move), 1.0));
        let want = cue.quad.clone();
        let mut got = Vec::new();
        while cue.at < cue.quad.len() {
            let mut chunk = [9.0; USB_CHUNK_FRAMES * PAD_CHANNELS];
            cue.fill(&mut chunk);
            got.extend(chunk);
        }
        assert_eq!(got[..want.len()], want);
        assert!(got[want.len()..].iter().all(|s| *s == 0.0));
    }

    /// Nothing is written before the first cue. Silent writes follow it, and a later cue plays
    /// among them, until the port is dropped.
    #[test]
    fn bluetooth_writes_flow_between_cues() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (wrote, writes) = std::sync::mpsc::channel();
        let port = std::thread::spawn(move || {
            flow(&rx, Duration::from_millis(1), |quad| {
                let _ = wrote.send(quad.iter().any(|s| *s != 0.0));
                Ok(())
            })
        });
        let next = || {
            writes
                .recv_timeout(Duration::from_secs(5))
                .expect("a write")
        };
        let quiet = writes.recv_timeout(Duration::from_millis(30));
        assert_eq!(quiet, Err(RecvTimeoutError::Timeout));
        for _ in 0..2 {
            tx.send((Feel::pad(MenuPulse::Move), 1.0)).unwrap();
            while !next() {}
            while next() {}
            assert!((0..20).all(|_| !next()), "silence flows on");
        }
        drop(tx);
        assert!(port.join().unwrap().is_ok());
    }

    /// A cue moves the coils in its first report and leaves them at rest in its last.
    #[test]
    fn bluetooth_reports_play_the_coils_then_rest() {
        let mut reports = BtEncoder::new().expect("encoder");
        let mut cue = CuePcm::new((Feel::pad(MenuPulse::Confirm), 0.0));
        let mut quad = [0f32; BT_BLOCK_FRAMES * PAD_CHANNELS];
        let mut coils = Vec::new();
        while cue.at < cue.quad.len() {
            cue.fill(&mut quad);
            let report = reports.report(&quad, None).expect("report");
            // After the header and the state block, each with its two-byte head.
            coils.push(report[78..142].to_vec());
        }
        assert!(coils[0].iter().any(|b| *b != 0));
        let last = coils.last().expect("a report");
        assert!(last[32..].iter().all(|b| *b == 0), "{last:?}");
    }
}
