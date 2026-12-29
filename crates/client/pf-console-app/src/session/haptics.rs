//! A pad's own sound: its voice coils and its speaker. The host sends a pad's haptics as 5 ms
//! Opus frames; core decodes them and conceals what the wire lost, and this plays the coils' pair
//! on the pad's own port. While frames arrive the coils are the haptics'; [`COILS`] tells the
//! input thread, which then holds the motors' rumble back. Speaker frames go on to
//! [`PadSpeaker`]'s thread.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use punktfunk_core::audio::pad_mix::{
    is_haptics_evidence, HapticsLiveness, PadDecode, QuadMixer, MAX_FRAME_SAMPLES, PAD_CHANNELS,
};
use punktfunk_core::client::NativeClient;
use punktfunk_core::quic::{PAD_AUDIO_KIND_HAPTICS, PAD_AUDIO_KIND_SPEAKER};

use super::pad_speaker::PadSpeaker;
use crate::platform::{AudioOut, AudioPort};

/// Which pads' haptics frames are arriving right now, by wire pad.
pub static COILS: HapticsLiveness = HapticsLiveness::new();

/// The mixer's bound: 100 ms at 48 kHz. Only a port that is gone lets it fill.
const MIXER_FRAMES: usize = 4800;
/// Grains kept for a port that fell behind. Haptics felt late are worse than haptics skipped.
const BACKLOG_GRAINS: usize = 3;
/// How long a port that would not open is left alone.
const RETRY: Duration = Duration::from_secs(4);
/// Longest wait for a frame, so the stop flag is seen.
const WAIT: Duration = Duration::from_millis(10);

/// The kinds of pad sound a session asks the host for, one bit a kind: the haptics where `audio`
/// plays coils, and the game's sound where it plays a pad's speaker. The player's `pad_rumble`
/// and `pad_speaker` settings each turn one off.
pub fn caps(audio: &dyn AudioOut, pad_rumble: bool, pad_speaker: &str) -> u8 {
    let haptics = audio.haptics() && pad_rumble;
    let speaker = audio.speaker() && pad_speaker == "pad";
    (u8::from(haptics) << PAD_AUDIO_KIND_HAPTICS) | (u8::from(speaker) << PAD_AUDIO_KIND_SPEAKER)
}

/// Starts the haptics thread for the kinds in `caps`. It ends with the session, or when `stop`
/// is set.
pub fn spawn(
    client: Arc<NativeClient>,
    audio: Arc<dyn AudioOut>,
    caps: u8,
    stop: Arc<AtomicBool>,
) -> Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("pf-haptics".into())
        .spawn(move || run(&client, &audio, caps, &stop))
        .context("spawn haptics thread")
}

fn run(client: &NativeClient, audio: &Arc<dyn AudioOut>, caps: u8, stop: &AtomicBool) {
    let asked = |kind: u8| caps & (1 << kind) != 0;
    // One pad's coils and speaker play: the first pad whose frames arrive.
    let mut stage = PadDecode::new(asked(PAD_AUDIO_KIND_HAPTICS), false);
    let speaker = asked(PAD_AUDIO_KIND_SPEAKER)
        .then(|| PadSpeaker::start(audio.clone()))
        .and_then(|started| {
            started
                .map_err(|e| tracing::warn!("pad speaker: {e:#}"))
                .ok()
        });
    let mut mixer = QuadMixer::<f32>::new(MIXER_FRAMES);
    let mut pcm = vec![0f32; MAX_FRAME_SAMPLES * 2];
    let mut quad = Vec::new();
    let mut coils = Coils::default();
    let mut pad: Option<u8> = None;
    let mut port: Option<Box<dyn AudioPort>> = None;
    let mut retry_at = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let Some(frame) = client.next_pad_audio(WAIT) else {
            if client.is_session_ended() {
                break;
            }
            continue;
        };
        let to_speaker = (speaker.as_ref()).filter(|_| frame.kind == PAD_AUDIO_KIND_SPEAKER);
        if !stage.wants(frame.kind) && to_speaker.is_none()
            || *pad.get_or_insert(frame.pad) != frame.pad
        {
            continue;
        }
        if let Some(speaker) = to_speaker {
            speaker.push(frame);
            continue;
        }
        if is_haptics_evidence(&frame, port.is_some()) {
            COILS.note(frame.pad);
        }
        stage.decode_frame(&frame, &mut pcm, &mut mixer, Instant::now());
        if port.is_none() && Instant::now() >= retry_at {
            match audio.open_haptics(frame.pad) {
                Ok(opened) => port = Some(opened),
                Err(e) => {
                    tracing::warn!("haptics: no port on pad {}: {e:#}", frame.pad);
                    retry_at = Instant::now() + RETRY;
                }
            }
        }
        quad.clear();
        mixer.pop(&mut quad, Instant::now());
        let Some(open) = port.as_mut() else {
            continue;
        };
        coils.push(&quad, open.grain_frames());
        while let Some(grain) = coils.grain(open.grain_frames()) {
            if let Err(e) = open.write(grain) {
                tracing::warn!("haptics: port on pad {} ended: {e:#}", frame.pad);
                port = None;
                retry_at = Instant::now() + RETRY;
                break;
            }
        }
    }
    if let Some(pad) = pad {
        COILS.clear(pad);
    }
    if let Some(speaker) = speaker {
        speaker.stop();
    }
}

/// The coils' stereo samples between the mixer and the port's grains.
#[derive(Default)]
struct Coils {
    samples: VecDeque<f32>,
    grain: Vec<f32>,
}

impl Coils {
    /// Takes the coils' pair out of the pad's four-channel frames, dropping the oldest grains
    /// past [`BACKLOG_GRAINS`].
    fn push(&mut self, quad: &[f32], grain_frames: usize) {
        for frame in quad.chunks_exact(PAD_CHANNELS) {
            self.samples.extend([frame[2], frame[3]]);
        }
        let keep = grain_frames * 2 * BACKLOG_GRAINS;
        let over = self.samples.len().saturating_sub(keep);
        self.samples.drain(..over - over % 2);
    }

    /// The next whole grain, if the samples for one are in.
    fn grain(&mut self, grain_frames: usize) -> Option<&[f32]> {
        let want = grain_frames * 2;
        if self.samples.len() < want {
            return None;
        }
        self.grain.clear();
        self.grain.extend(self.samples.drain(..want));
        Some(&self.grain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::fake::FakeAudio;

    /// Bit 0 asks for haptics and bit 1 for the speaker's sound, each only where a port plays
    /// it and while the player has it on.
    #[test]
    fn a_session_asks_for_what_the_pad_plays() {
        let audio = |coils, speaker| FakeAudio {
            coils,
            speaker,
            ..Default::default()
        };
        for (coils, speaker, rumble, setting, want) in [
            (true, true, true, "pad", 0b11),
            (true, true, true, "off", 0b01),
            (true, true, false, "pad", 0b10),
            (true, true, false, "off", 0),
            (true, false, true, "pad", 0b01),
            (false, true, true, "pad", 0b10),
            (false, false, true, "pad", 0),
        ] {
            let got = caps(&audio(coils, speaker), rumble, setting);
            assert_eq!(got, want, "rumble {rumble}, speaker {setting}");
        }
    }

    /// `frames` four-channel frames whose coil pair counts up from `first`.
    fn quad(first: usize, frames: usize) -> Vec<f32> {
        (first..first + frames)
            .flat_map(|n| [9.0, 9.0, n as f32, -(n as f32)])
            .collect()
    }

    #[test]
    fn the_coils_pair_comes_out_in_whole_grains() {
        let mut coils = Coils::default();
        coils.push(&quad(0, 3), 4);
        assert_eq!(coils.grain(4), None, "three frames are no grain of four");
        coils.push(&quad(3, 2), 4);
        assert_eq!(
            coils.grain(4),
            Some(&[0.0, -0.0, 1.0, -1.0, 2.0, -2.0, 3.0, -3.0][..])
        );
        assert_eq!(coils.grain(4), None);
    }

    #[test]
    fn a_port_that_fell_behind_plays_the_newest() {
        let mut coils = Coils::default();
        coils.push(&quad(0, 4 * (BACKLOG_GRAINS + 2)), 4);
        let first = coils.grain(4).unwrap()[0];
        assert_eq!(first, 8.0, "the two oldest grains are gone");
    }
}
