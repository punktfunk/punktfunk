//! A game's sound on the pad's speaker. The host sends it as 10 ms Opus frames; core's
//! [`PadPlayout`] holds the jitter ring and conceals what the wire lost, and this drains the ring
//! onto the pad's speaker port. The port blocks for a grain, so it has a thread of its own: the
//! voice coils never wait for the speaker.

use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use punktfunk_core::audio::pad_mix::PAD_CHANNELS;
use punktfunk_core::audio::pad_playout::{Fill, PadPlayout, USB_TUNING};
use punktfunk_core::quic::PadAudioFrame;

use crate::platform::{AudioOut, AudioPort};

/// Frames waiting for the thread, 320 ms. Only a port that hangs fills it.
const WAITING_FRAMES: usize = 32;
/// How long a port that would not open is left alone.
const RETRY: Duration = Duration::from_secs(4);

/// The speaker thread. It ends once [`Self::stop`] or a drop closes its queue.
pub(super) struct PadSpeaker {
    frames: SyncSender<PadAudioFrame>,
    thread: std::thread::JoinHandle<()>,
}

impl PadSpeaker {
    pub(super) fn start(audio: Arc<dyn AudioOut>) -> Result<Self> {
        let (frames, rx) = mpsc::sync_channel(WAITING_FRAMES);
        let thread = std::thread::Builder::new()
            .name("pf-pad-speaker".into())
            .spawn(move || play(&rx, audio.as_ref()))
            .context("spawn pad speaker thread")?;
        Ok(Self { frames, thread })
    }

    /// Queues one frame. A full queue drops it: the port hangs, and late sound is no use.
    pub(super) fn push(&self, frame: PadAudioFrame) {
        let _ = self.frames.try_send(frame);
    }

    /// Lets the sound in the ring end, then closes the port.
    pub(super) fn stop(self) {
        drop(self.frames);
        let _ = self.thread.join();
    }
}

/// Plays `frames` on their pad's speaker until the queue closes. A port's blocking write is the
/// clock while a sound plays; between sounds the thread waits for the next frame.
fn play(frames: &Receiver<PadAudioFrame>, audio: &dyn AudioOut) {
    let mut playout = PadPlayout::new(USB_TUNING, false, true);
    let mut port: Option<Box<dyn AudioPort>> = None;
    let mut retry_at = Instant::now();
    let mut quad = Vec::new();
    let mut stereo = Vec::new();
    while let Ok(frame) = frames.recv() {
        let pad = frame.pad;
        playout.push(&frame, Instant::now());
        if port.is_none() && Instant::now() >= retry_at {
            match audio.open_speaker(pad) {
                Ok(opened) => port = Some(opened),
                Err(e) => tracing::warn!("pad speaker: no port on pad {pad}: {e:#}"),
            }
            retry_at = Instant::now() + RETRY;
        }
        while let Some(open) = port.as_mut() {
            for frame in frames.try_iter() {
                playout.push(&frame, Instant::now());
            }
            quad.resize(open.grain_frames() * PAD_CHANNELS, 0.0);
            let fill = playout.fill(&mut quad, Instant::now());
            if fill == Fill::Filling {
                break;
            }
            stereo.clear();
            stereo.extend(quad.chunks_exact(PAD_CHANNELS).flat_map(|f| [f[0], f[1]]));
            if let Err(e) = open.write(&stereo) {
                tracing::warn!("pad speaker: port on pad {pad} ended: {e:#}");
                port = None;
                retry_at = Instant::now() + RETRY;
            }
            if fill == Fill::Ended {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::fake::FakeAudio;
    use punktfunk_core::quic::PAD_AUDIO_KIND_SPEAKER;

    /// A 440 Hz tone on both channels as the host's 10 ms frames.
    fn tone(count: u32) -> Vec<PadAudioFrame> {
        let mut enc =
            opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::Audio).unwrap();
        let step = 2.0 * std::f32::consts::PI * 440.0 / 48_000.0;
        (0..count)
            .map(|seq| {
                let pcm: Vec<f32> = (0..480)
                    .flat_map(|n| [((seq * 480 + n) as f32 * step).sin() * 0.3; 2])
                    .collect();
                PadAudioFrame {
                    pad: 0,
                    kind: PAD_AUDIO_KIND_SPEAKER,
                    seq,
                    pts_ns: u64::from(seq) * 10_000_000,
                    opus: enc.encode_vec_float(&pcm, 400).unwrap(),
                }
            })
            .collect()
    }

    /// Sound on a clean link, read a grain at a time wherever in a grain the frames arrive: no
    /// hole, nothing concealed, and the ring stays at its base.
    #[test]
    fn a_clean_link_plays_at_the_base_depth() {
        let sound = tone(1_000);
        for phase_ms in 0..10 {
            let t0 = Instant::now();
            let mut playout = PadPlayout::new(USB_TUNING, false, true);
            let mut wire = sound.iter().peekable();
            let mut grain = vec![0f32; 256 * PAD_CHANNELS];
            let (mut begun, mut holes) = (false, 0);
            for n in 0..1_800u64 {
                let at = Duration::from_nanos(n * 256 * 1_000_000_000 / 48_000);
                let due = |f: &&PadAudioFrame| {
                    Duration::from_nanos(f.pts_ns) + Duration::from_millis(phase_ms) <= at
                };
                while let Some(frame) = wire.next_if(due) {
                    playout.push(frame, t0 + at);
                }
                let playing = playout.fill(&mut grain, t0 + at) == Fill::Playing;
                begun |= playing;
                holes += u32::from(begun && !playing);
            }
            let base = USB_TUNING.base_target_ms;
            let played = (playout.depth_and_concealed_ms(), holes);
            assert_eq!(played, ((base, 0), 0), "{phase_ms} ms");
        }
    }

    /// Queued sound comes out of the speaker port in unbroken grains, the last sample is silence,
    /// and the coils play none of it.
    #[test]
    fn a_games_sound_plays_on_the_speaker() {
        let audio = Arc::new(FakeAudio {
            speaker: true,
            ..Default::default()
        });
        let speaker = PadSpeaker::start(audio.clone()).unwrap();
        tone(8).into_iter().for_each(|frame| speaker.push(frame));
        speaker.stop();
        let spoken = audio.spoken.lock().unwrap();
        let loud = |grain: &Vec<f32>| grain.iter().any(|s| s.abs() > 0.05);
        let first = spoken.iter().position(loud).expect("nothing was heard");
        assert!(spoken[first..first + 14].iter().all(loud), "80 ms of sound");
        assert_eq!(spoken.last().unwrap().last(), Some(&0.0));
        assert!(audio.grains.lock().unwrap().is_empty(), "the coils played");
    }
}
