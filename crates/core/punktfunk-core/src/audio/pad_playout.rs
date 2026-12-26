//! One pad's playout (`0xD1`): the host's packets in, blocks of four-channel sound out on the
//! sink's clock, through the same [`JitterPolicy`] and concealment the main audio plays through.
//!
//! The host stops sending once a sound has ended, so a ring that runs dry on silence rests. One
//! that runs dry on sound is the link's doing: concealment bridges it, and the policy answers
//! with a deeper ring. A sound the game cuts off looks late until the next packet's host
//! timestamp tells the two apart ([`PadDecode`]).

use super::jitter::{crossfade_drop, JitterPolicy, JitterTuning};
use super::pad_mix::{PadDecode, QuadMixer, MAX_FRAME_SAMPLES, PAD_CHANNELS};
use super::{FRAME_MS, SAMPLE_RATE_HZ};
use crate::quic::PadAudioFrame;
use std::collections::VecDeque;
use std::time::Instant;

/// The ring in front of a USB endpoint that takes 1 ms at a time. At 15 ms a 5 ms frame is still
/// left when the next packet is due, and with less than that the policy would deepen the ring on
/// a clean link.
pub const USB_TUNING: JitterTuning = JitterTuning {
    base_target_ms: 15,
    ..JitterTuning::AAUDIO
};

/// The policy's frame, [`FRAME_MS`] of all four channels.
const FRAME_SAMPLES: usize = (FRAME_MS * SAMPLE_RATE_HZ / 1000) as usize * PAD_CHANNELS;

/// What [`PadPlayout::fill`] left in the block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    /// Nothing: no sound plays, or the ring is filling for one.
    Filling,
    /// Sound, and the next block follows without a gap.
    Playing,
    /// The end of the sound, padded with silence.
    Ended,
}

/// The de-jitter ring of one rendered pad.
pub struct PadPlayout {
    stage: PadDecode,
    mixer: QuadMixer<f32>,
    pcm: Vec<f32>,
    pad: u8,
    mixed: Vec<f32>,
    ring: VecDeque<f32>,
    policy: JitterPolicy,
    /// `policy` as the last packet found it. What the ring learns while it drains after that is
    /// void once the sound turns out to be over.
    at_packet: JitterPolicy,
}

impl PadPlayout {
    /// `haptics` and `speaker` are the player's settings, as [`PadDecode::new`] takes them.
    pub fn new(tuning: JitterTuning, haptics: bool, speaker: bool) -> PadPlayout {
        let policy = JitterPolicy::new_at_rate(tuning, PAD_CHANNELS as u8, SAMPLE_RATE_HZ);
        PadPlayout {
            stage: PadDecode::new(haptics, speaker),
            // The policy trims the ring; this cap only bounds what one stall can deliver at once.
            mixer: QuadMixer::new((tuning.hard_cap_ms * SAMPLE_RATE_HZ / 1000) as usize),
            pcm: vec![0.0; MAX_FRAME_SAMPLES * 2],
            pad: 0,
            mixed: Vec::new(),
            ring: VecDeque::new(),
            at_packet: policy.clone(),
            policy,
        }
    }

    /// Take one packet, which arrived at `now`. Returns its decoded stereo, as
    /// [`PadDecode::decode_frame`] does.
    pub fn push(&mut self, frame: &PadAudioFrame, now: Instant) -> Option<&[f32]> {
        self.pad = frame.pad;
        self.at_packet = self.policy.clone();
        let n = self
            .stage
            .decode_frame(frame, &mut self.pcm, &mut self.mixer, now)?;
        Some(&self.pcm[..n * 2])
    }

    /// The depth the link has needed so far, and the audio synthesised to bridge it.
    pub fn depth_and_concealed_ms(&self) -> (u32, u64) {
        (self.policy.target_ms(), self.stage.concealed_ms())
    }

    /// Fill `block`, whole four-channel frames, with what the sink plays next. [`Fill::Filling`]
    /// leaves it as it was.
    pub fn fill(&mut self, block: &mut [f32], now: Instant) -> Fill {
        let queued = self.ring.len() / PAD_CHANNELS;
        self.stage
            .conceal(self.pad, queued, &mut self.pcm, &mut self.mixer, now);
        if self.stage.take_late() {
            self.policy.note_late_packets();
        }
        let want = block.len();
        self.mixed.clear();
        self.mixer.pop(&mut self.mixed, now);
        // A kind that has ended holds the other back only while a playing ring can spare it: with
        // less than a frame left after this block, the policy counts the link as late.
        let low = self.ring.len() + self.mixed.len() < want + FRAME_SAMPLES;
        if low && self.policy.is_primed() {
            self.stage.release_quiet(&mut self.mixer);
            self.mixer.pop(&mut self.mixed, now);
        }
        self.ring.extend(self.mixed.iter());
        let step = self.policy.step(self.ring.len(), want);
        if step.drop_front > 0 {
            crossfade_drop(&mut self.ring, step.drop_front, step.crossfade);
        }
        if step.silence {
            return Fill::Filling;
        }
        let n = self.ring.len().min(want);
        for (d, s) in block.iter_mut().zip(self.ring.drain(..n)) {
            *d = s;
        }
        block[n..].fill(0.0);
        if self.stage.sounding() {
            self.policy.note_read(n < want);
        } else if n < want {
            self.policy = self.at_packet.clone();
            self.policy.rest();
            return Fill::Ended;
        }
        Fill::Playing
    }
}

/// The host's end of the plane, for the tests of every sink.
#[cfg(test)]
pub(super) mod source {
    use super::*;

    /// A host stream of one kind: a 440 Hz tone at `level` on both channels, one packet per call.
    pub(in crate::audio) struct Source {
        enc: opus::Encoder,
        kind: u8,
        frames: usize,
        seq: u32,
        pub(in crate::audio) pts_ns: u64,
        phase: f32,
    }

    impl Source {
        pub(in crate::audio) fn new(kind: u8, frames: usize) -> Source {
            let (rate, ch) = (SAMPLE_RATE_HZ, opus::Channels::Stereo);
            Source {
                enc: opus::Encoder::new(rate, ch, opus::Application::Audio).unwrap(),
                kind,
                frames,
                seq: 0,
                pts_ns: 0,
                phase: 0.0,
            }
        }

        pub(in crate::audio) fn packet(&mut self, level: f32) -> PadAudioFrame {
            let mut pcm = vec![0f32; self.frames * 2];
            for fr in pcm.chunks_mut(2) {
                self.phase += 2.0 * std::f32::consts::PI * 440.0 / SAMPLE_RATE_HZ as f32;
                fr.fill(self.phase.sin() * level);
            }
            self.seq += 1;
            self.pts_ns += self.frames as u64 * 1_000_000_000 / u64::from(SAMPLE_RATE_HZ);
            PadAudioFrame {
                pad: 0,
                kind: self.kind,
                seq: self.seq,
                pts_ns: self.pts_ns,
                opus: self.enc.encode_vec_float(&pcm, 400).unwrap(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::source::Source;
    use super::*;
    use crate::audio::pad_mix::peak;
    use crate::quic::{PAD_AUDIO_KIND_HAPTICS, PAD_AUDIO_KIND_SPEAKER};
    use std::time::Duration;

    const MS_SAMPLES: usize = SAMPLE_RATE_HZ as usize / 1000 * PAD_CHANNELS;
    const BASE_MS: u32 = USB_TUNING.base_target_ms;

    /// Both kinds on a wired pad, which reads 1 ms every ms. `held(ms)` keeps the wire back.
    /// Returns the playout and how many ms played nothing once the sound had begun.
    fn wired(run_ms: u64, held: impl Fn(u64) -> bool) -> (PadPlayout, u32) {
        let t0 = Instant::now();
        let mut p = PadPlayout::new(USB_TUNING, true, true);
        let mut spk = Source::new(PAD_AUDIO_KIND_SPEAKER, 480);
        let mut hap = Source::new(PAD_AUDIO_KIND_HAPTICS, 240);
        let (mut wire, mut block) = (Vec::new(), [0f32; MS_SAMPLES]);
        let (mut begun, mut holes) = (false, 0);
        for ms in 0..run_ms {
            let now = t0 + Duration::from_millis(ms);
            if ms % 10 == 0 {
                wire.push(spk.packet(0.3));
            }
            if ms % 5 == 0 {
                wire.push(hap.packet(0.3));
            }
            if !held(ms) {
                for f in wire.drain(..) {
                    p.push(&f, now);
                }
            }
            let hole = p.fill(&mut block, now) != Fill::Playing || peak(&block) == 0.0;
            begun |= !hole;
            holes += u32::from(begun && hole);
        }
        (p, holes)
    }

    /// A clean link costs the base depth and nothing else.
    #[test]
    fn a_wired_pad_stays_at_the_base_depth_on_a_clean_link() {
        let (p, holes) = wired(60_000, |_| false);
        assert_eq!((p.depth_and_concealed_ms(), holes), ((BASE_MS, 0), 0));
    }

    /// The wire holds everything back for 70 ms, once a second: the sound has no hole, and the
    /// ring learns the link's depth.
    #[test]
    fn a_wired_pad_plays_through_a_link_that_stalls() {
        let (p, holes) = wired(8_000, |ms| ms >= 500 && ms % 1000 < 70);
        let (depth, concealed) = p.depth_and_concealed_ms();
        assert_eq!(holes, 0, "ms without sound");
        assert!(concealed > 0, "the first stall is bridged");
        assert!(depth > BASE_MS, "it learns, {depth} ms");
    }

    /// Haptics of 300 ms, once a second for a minute, alone or over a steady speaker. The game
    /// lets them fade, or closes its stream mid-sound, which sends no silent tail: only the
    /// host's timestamp on the next sound shows that nothing was late. Either way the depth
    /// stays, the speaker has no hole, and a pad with nothing else to play rests after each one.
    #[test]
    fn a_sound_that_ends_is_no_late_packet() {
        for (speaker_plays, tail_ms) in [(false, 0), (false, 250), (true, 0), (true, 250)] {
            let t0 = Instant::now();
            let mut p = PadPlayout::new(USB_TUNING, true, true);
            let mut spk = Source::new(PAD_AUDIO_KIND_SPEAKER, 480);
            let mut hap = Source::new(PAD_AUDIO_KIND_HAPTICS, 240);
            let (mut block, mut ended, mut holes) = ([0f32; MS_SAMPLES], 0, 0);
            for ms in 0..60_000u64 {
                let now = t0 + Duration::from_millis(ms);
                if speaker_plays && ms % 10 == 0 {
                    p.push(&spk.packet(0.3), now);
                }
                let at = ms % 1000;
                if at < 300 + tail_ms && ms % 5 == 0 {
                    p.push(&hap.packet(if at < 300 { 0.5 } else { 0.0 }), now);
                } else if at == 999 {
                    hap.pts_ns += (700 - tail_ms) * 1_000_000;
                }
                let filled = p.fill(&mut block, now);
                ended += u32::from(filled == Fill::Ended);
                let speaker = block.chunks_exact(PAD_CHANNELS).any(|f| f[0] != 0.0);
                holes += u32::from(ms > 50 && !(filled == Fill::Playing && speaker));
            }
            let case = format!("speaker {speaker_plays}, tail {tail_ms} ms");
            assert_eq!(p.depth_and_concealed_ms().0, BASE_MS, "{case}");
            if speaker_plays {
                assert_eq!((ended, holes), (0, 0), "{case}");
            } else {
                assert_eq!(ended, 60, "{case}");
            }
        }
    }
}
