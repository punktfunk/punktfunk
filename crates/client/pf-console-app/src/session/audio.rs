//! The audio stage: transport packets → decoded PCM in the session's [`AudioSink`].
//!
//! libopus decodes here, with concealment written once into a reused buffer. **Nothing is
//! mixed down**: a layout the output cannot play is never requested (`core::caps`), so a width
//! mismatch is a bug and is reported as one.
use std::sync::Arc;
use std::time::Instant;

use anyhow::{bail, Result};
use punktfunk_core::audio::{layout_for, AudioGapTracker, AudioLayout, DroughtConceal};

use crate::core::media::{AudioSink, Samples};
use crate::session::pump::AudioFeed;

/// 48 kHz, 5 ms frames — punktfunk's fixed audio framing.
pub const SAMPLE_RATE: u32 = 48_000;
const SAMPLES_PER_FRAME: usize = 240;
/// One packet, in ms, as the concealment arithmetic needs it.
const FRAME_MS: i64 = 5;
/// Max channels punktfunk ever negotiates (7.1) — sizes the scratch decode buffer.
const MAX_CHANNELS: usize = 8;

/// Decodes one session's audio into its sink.
pub struct AudioStage {
    sink: Arc<dyn AudioSink>,
    decoder: opus::MSDecoder,
    /// Negotiated channel count — the decode width.
    channels: usize,
    /// Detects packets lost on the wire so they are concealed rather than skipped.
    gaps: AudioGapTracker,
    /// Conceals a wire gone quiet, which `gaps` only sees once a later packet arrives.
    drought: DroughtConceal,
    /// When the last packet arrived; `None` before the first, when there is nothing to conceal from.
    last_packet: Option<Instant>,
    /// Concealment frames then the packet, filled only when there was concealment.
    f32: Vec<f32>,
    /// Samples in `pcm` from the last decode.
    last: usize,
    /// libopus's output, one frame at the widest layout. A field so it is not zeroed per packet.
    pcm: Box<[f32; SAMPLES_PER_FRAME * MAX_CHANNELS]>,
    /// The level of the host's packets since [`AudioStage::take_level`].
    meter: Meter,
    /// The session is muted: packets still decode and are metered, silence is what plays.
    muted: bool,
}

/// Peak and RMS of decoded samples, full scale 1.0.
#[derive(Default)]
struct Meter {
    peak: f32,
    sum_sq: f64,
    samples: u64,
}

/// The audio's level over a window, in dBFS: 0 is full scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    pub peak_db: f32,
    pub rms_db: f32,
}

/// Silence reads as this rather than minus infinity.
const FLOOR_DB: f32 = -120.0;

fn dbfs(amplitude: f64) -> f32 {
    if amplitude > 0.0 {
        ((20.0 * amplitude.log10()) as f32).max(FLOOR_DB)
    } else {
        FLOOR_DB
    }
}

impl AudioStage {
    /// `channels` and `layout` are host-resolved: the decoder is built from what the handshake
    /// settled on, never from what was requested.
    pub fn new(sink: Arc<dyn AudioSink>, channels: u8, layout: u8) -> Result<Self> {
        let format = sink.format();
        if format.channels() != channels {
            bail!(
                "{} takes {} channel(s), the session negotiated {channels}",
                sink.name(),
                format.channels(),
            );
        }
        let Some(layout) = AudioLayout::from_wire(layout) else {
            bail!("the host encodes audio layout {layout}, which this client does not know");
        };
        let wire = layout_for(channels, layout);
        let decoder = opus::MSDecoder::new(SAMPLE_RATE, wire.streams, wire.coupled, wire.mapping)
            .map_err(|e| anyhow::anyhow!("opus MSDecoder::new: {e}"))?;
        Ok(Self {
            sink,
            decoder,
            channels: wire.channels as usize,
            gaps: AudioGapTracker::new(),
            drought: crate::session::audio_out::playout(channels).drought(),
            last_packet: None,
            f32: Vec::with_capacity(SAMPLES_PER_FRAME * MAX_CHANNELS * 2),
            last: 0,
            pcm: Box::new([0.0; SAMPLES_PER_FRAME * MAX_CHANNELS]),
            meter: Meter::default(),
            muted: false,
        })
    }

    /// Milliseconds concealed for a quiet wire this session. Low underruns bought with a
    /// climbing figure here are a link in trouble.
    pub fn concealed_ms(&self) -> u64 {
        self.drought.total_ms()
    }

    /// One packet arriving at `now`, concealment included, into the sink. Concealment fills the
    /// hole BEFORE the packet, so it is stamped that many milliseconds earlier than the packet.
    /// Frames [`Self::quiet`] already played for that hole are not concealed again, and the
    /// sink is told when their packets came after all. A muted session feeds silence.
    pub fn play(&mut self, seq: u32, pts_ns: u64, payload: &[u8], now: Instant) -> Result<()> {
        self.last_packet = Some(now);
        let Self {
            decoder,
            f32,
            last,
            pcm,
            channels,
            gaps,
            drought,
            sink,
            meter,
            muted,
            ..
        } = self;
        let channels = *channels;
        let concealed = drought.packet();
        let lost = gaps.missing_before(seq);
        if drought.arrived_late(concealed, lost) {
            sink.late_packets();
        }
        let missing = lost.saturating_sub(concealed);
        f32.clear();
        // A concealment frame gets exactly one frame of buffer: with no packet libopus takes
        // `out.len() / channels` as the frame size and rejects an illegal one.
        let cap = |i: u32| {
            if i < missing {
                SAMPLES_PER_FRAME * channels
            } else {
                SAMPLES_PER_FRAME * MAX_CHANNELS
            }
        };
        let stamp =
            |i: u32| pts_ns.saturating_sub((i64::from(missing - i) * FRAME_MS) as u64 * 1_000_000);
        for i in 0..=missing {
            let input: &[u8] = if i < missing { &[] } else { payload };
            let frames = decoder
                .decode_float(input, &mut pcm[..cap(i)], false)
                .map_err(|e| anyhow::anyhow!("opus decode: {e}"))?;
            let decoded = &pcm[..frames * channels];
            *last = decoded.len();
            if missing > 0 {
                f32.extend_from_slice(decoded);
            }
        }
        for &s in &pcm[..*last] {
            meter.peak = meter.peak.max(s.abs());
            meter.sum_sq += f64::from(s) * f64::from(s);
        }
        meter.samples += *last as u64;
        if *muted {
            pcm[..*last].fill(0.0);
            f32.fill(0.0);
        }
        if missing == 0 {
            return sink.feed(Samples::F32(&pcm[..*last]), stamp(0));
        }
        sink.feed(Samples::F32(f32), stamp(0))
    }

    /// No packet this tick: one concealed frame once the wire has been quiet and the ring is
    /// running out, both on core's thresholds and within its budget. Called once a frame, so
    /// concealment keeps pace with playout. A sink that reports no depth is never concealed for,
    /// and a muted session conceals with silence.
    pub fn quiet(&mut self, now: Instant) -> Result<()> {
        let (Some(last_packet), Some(depth_ms)) = (self.last_packet, self.sink.depth_ms()) else {
            return Ok(());
        };
        let depth_ms = u32::try_from(depth_ms.max(0)).unwrap_or(u32::MAX);
        if !self
            .drought
            .conceal(now.saturating_duration_since(last_packet), depth_ms)
        {
            return Ok(());
        }
        let width = SAMPLES_PER_FRAME * self.channels;
        let frames = self
            .decoder
            .decode_float(&[], &mut self.pcm[..width], false)
            .map_err(|e| anyhow::anyhow!("opus decode: {e}"))?;
        let concealed = &mut self.pcm[..frames * self.channels];
        if self.muted {
            concealed.fill(0.0);
        }
        self.sink.conceal(Samples::F32(concealed))
    }

    /// The level of the host's packets since the last call, concealment left out: tells "the
    /// host sends it quiet" from "the console plays it quiet".
    pub fn take_level(&mut self) -> Level {
        let m = std::mem::take(&mut self.meter);
        let mean_sq = if m.samples == 0 {
            0.0
        } else {
            m.sum_sq / m.samples as f64
        };
        Level {
            peak_db: dbfs(f64::from(m.peak)),
            rms_db: dbfs(mean_sq.sqrt()),
        }
    }
}

/// The audio pump's view: packets and quiet ticks arrive now, on the pump's thread.
impl AudioFeed for AudioStage {
    fn sink_name(&self) -> &'static str {
        self.sink.name()
    }

    fn play(&mut self, seq: u32, pts_ns: u64, payload: &[u8]) -> Result<()> {
        Self::play(self, seq, pts_ns, payload, Instant::now())
    }

    fn quiet(&mut self) -> Result<()> {
        Self::quiet(self, Instant::now())
    }

    fn status(&mut self) -> String {
        let level = self.take_level();
        format!(
            "depth={}, underruns={}, concealed={}ms, level peak={:.1} dBFS rms={:.1} dBFS",
            self.sink
                .depth_ms()
                .map_or_else(|| "n/a".to_string(), |ms| format!("{ms}ms")),
            self.sink
                .underruns()
                .map_or_else(|| "n/a".to_string(), |count| count.to_string()),
            self.concealed_ms(),
            level.peak_db,
            level.rms_db,
        )
    }

    fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;

    use super::*;
    use crate::core::media::AudioFormat;

    /// Keeps every stereo buffer it is given, with its stamp (`None` for concealment), reports
    /// a fixed queue depth, and counts the times it is told of late packets.
    struct Recorder(Mutex<Vec<(usize, Option<u64>)>>, Option<i64>, AtomicU32);

    fn recorder(depth_ms: Option<i64>) -> Arc<Recorder> {
        Arc::new(Recorder(
            Mutex::new(Vec::new()),
            depth_ms,
            AtomicU32::new(0),
        ))
    }

    impl AudioSink for Recorder {
        fn name(&self) -> &'static str {
            "recorder"
        }

        fn format(&self) -> AudioFormat {
            AudioFormat::PcmF32 {
                channels: 2,
                sample_rate: SAMPLE_RATE,
            }
        }

        fn feed(&self, samples: Samples<'_>, host_pts_ns: u64) -> Result<()> {
            let Samples::F32(pcm) = samples else {
                bail!("the recorder takes PCM, not Opus");
            };
            self.0.lock().unwrap().push((pcm.len(), Some(host_pts_ns)));
            Ok(())
        }

        fn conceal(&self, samples: Samples<'_>) -> Result<()> {
            let Samples::F32(pcm) = samples else {
                bail!("the recorder takes PCM, not Opus");
            };
            self.0.lock().unwrap().push((pcm.len(), None));
            Ok(())
        }

        fn late_packets(&self) {
            self.2.fetch_add(1, Ordering::Relaxed);
        }

        fn depth_ms(&self) -> Option<i64> {
            self.1
        }
    }

    fn packet(encoder: &mut opus::Encoder) -> Vec<u8> {
        let frame = vec![0.25f32; SAMPLES_PER_FRAME * 2];
        let mut out = [0u8; 1500];
        let n = encoder.encode_float(&frame, &mut out).unwrap();
        out[..n].to_vec()
    }

    /// A lost packet comes out as one concealed frame ahead of the next, stamped 5 ms earlier.
    #[test]
    fn a_gap_is_concealed_before_the_next_packet() {
        let sink = recorder(None);
        let mut stage = AudioStage::new(sink.clone(), 2, AudioLayout::Standard.wire()).unwrap();
        let mut encoder = opus::Encoder::new(
            SAMPLE_RATE,
            opus::Channels::Stereo,
            opus::Application::LowDelay,
        )
        .unwrap();
        let now = Instant::now();
        stage
            .play(0, 100_000_000, &packet(&mut encoder), now)
            .unwrap();
        stage
            .play(2, 110_000_000, &packet(&mut encoder), now)
            .unwrap();
        let fed = sink.0.lock().unwrap().clone();
        assert_eq!(fed[0], (SAMPLES_PER_FRAME * 2, Some(100_000_000)));
        assert_eq!(fed[1], (SAMPLES_PER_FRAME * 2 * 2, Some(105_000_000)));
        assert!(stage.take_level().peak_db > FLOOR_DB);
        assert_eq!(
            stage.take_level().peak_db,
            FLOOR_DB,
            "the window starts over"
        );
    }

    /// A wire quiet for two frames over an empty ring is concealed a frame a tick, and the
    /// packet that ends it conceals only the lost frames still owed.
    #[test]
    fn a_quiet_wire_is_concealed_while_it_lasts_and_not_again_after() {
        let sink = recorder(Some(0));
        let mut stage = AudioStage::new(sink.clone(), 2, AudioLayout::Standard.wire()).unwrap();
        let mut encoder = opus::Encoder::new(
            SAMPLE_RATE,
            opus::Channels::Stereo,
            opus::Application::LowDelay,
        )
        .unwrap();
        let t0 = Instant::now();
        let at = |ms| t0 + std::time::Duration::from_millis(ms);
        let frame = SAMPLES_PER_FRAME * 2;
        stage.quiet(at(50)).unwrap();
        assert!(
            sink.0.lock().unwrap().is_empty(),
            "nothing to conceal from yet"
        );
        stage
            .play(0, 100_000_000, &packet(&mut encoder), t0)
            .unwrap();
        stage.quiet(at(5)).unwrap();
        assert_eq!(
            sink.0.lock().unwrap().len(),
            1,
            "one frame of quiet is ordinary jitter"
        );
        stage.quiet(at(10)).unwrap();
        stage.quiet(at(15)).unwrap();
        assert_eq!(sink.0.lock().unwrap()[1..], [(frame, None), (frame, None)]);
        // Seq 1 to 3 were lost; two of them are already in the ring.
        stage
            .play(4, 120_000_000, &packet(&mut encoder), at(20))
            .unwrap();
        assert_eq!(sink.0.lock().unwrap()[3], (frame * 2, Some(115_000_000)));
        // A packet that ends the quiet with no gap conceals nothing more.
        stage.quiet(at(30)).unwrap();
        stage.quiet(at(35)).unwrap();
        stage
            .play(5, 125_000_000, &packet(&mut encoder), at(36))
            .unwrap();
        assert_eq!(sink.0.lock().unwrap()[6], (frame, Some(125_000_000)));
    }

    /// Packets that come for frames already concealed are late, and the sink hears of it
    /// once. Frames concealed for packets that never come are loss, and it hears nothing.
    #[test]
    fn packets_for_concealed_frames_are_reported_late() {
        let sink = recorder(Some(0));
        let mut stage = AudioStage::new(sink.clone(), 2, AudioLayout::Standard.wire()).unwrap();
        let mut encoder = opus::Encoder::new(
            SAMPLE_RATE,
            opus::Channels::Stereo,
            opus::Application::LowDelay,
        )
        .unwrap();
        let t0 = Instant::now();
        let at = |ms| t0 + std::time::Duration::from_millis(ms);
        let late = || sink.2.load(Ordering::Relaxed);
        stage
            .play(0, 100_000_000, &packet(&mut encoder), t0)
            .unwrap();
        stage.quiet(at(10)).unwrap();
        stage.quiet(at(15)).unwrap();
        // Seq 1 and 2 never came: the two concealed frames stood in for them.
        stage
            .play(3, 115_000_000, &packet(&mut encoder), at(20))
            .unwrap();
        assert_eq!(late(), 0);
        stage.quiet(at(30)).unwrap();
        stage.quiet(at(35)).unwrap();
        // Seq 4 was only held back: both concealed frames were for audio that came.
        stage
            .play(4, 120_000_000, &packet(&mut encoder), at(36))
            .unwrap();
        assert_eq!(late(), 1);
        stage
            .play(5, 125_000_000, &packet(&mut encoder), at(36))
            .unwrap();
        assert_eq!(late(), 1, "the packets behind it are in time");
    }

    /// A ring deep enough to cover the quiet plays it out: concealing would only add depth.
    #[test]
    fn a_deep_ring_is_not_concealed_for() {
        let sink = recorder(Some(40));
        let mut stage = AudioStage::new(sink.clone(), 2, AudioLayout::Standard.wire()).unwrap();
        let mut encoder = opus::Encoder::new(
            SAMPLE_RATE,
            opus::Channels::Stereo,
            opus::Application::LowDelay,
        )
        .unwrap();
        let t0 = Instant::now();
        stage
            .play(0, 100_000_000, &packet(&mut encoder), t0)
            .unwrap();
        for ms in (10..200).step_by(5) {
            stage
                .quiet(t0 + std::time::Duration::from_millis(ms))
                .unwrap();
        }
        assert_eq!(sink.0.lock().unwrap().len(), 1);
    }

    /// A muted session plays silence for packets and concealment alike, while the meter still
    /// reads the host's level.
    #[test]
    fn a_muted_session_plays_silence() {
        let sink = Arc::new(Silence(Mutex::new(Vec::new())));
        let mut stage = AudioStage::new(sink.clone(), 2, AudioLayout::Standard.wire()).unwrap();
        let mut encoder = opus::Encoder::new(
            SAMPLE_RATE,
            opus::Channels::Stereo,
            opus::Application::LowDelay,
        )
        .unwrap();
        let t0 = Instant::now();
        AudioFeed::set_muted(&mut stage, true);
        stage
            .play(0, 100_000_000, &packet(&mut encoder), t0)
            .unwrap();
        stage
            .play(2, 110_000_000, &packet(&mut encoder), t0)
            .unwrap();
        stage
            .quiet(t0 + std::time::Duration::from_millis(20))
            .unwrap();
        assert_eq!(
            *sink.0.lock().unwrap(),
            [false, false, false],
            "every buffer silent"
        );
        assert!(
            stage.take_level().peak_db > FLOOR_DB,
            "the host's level still reads"
        );
    }

    /// Records whether each buffer it is given holds any sound; reports an empty ring.
    struct Silence(Mutex<Vec<bool>>);

    impl AudioSink for Silence {
        fn name(&self) -> &'static str {
            "silence"
        }

        fn format(&self) -> AudioFormat {
            AudioFormat::PcmF32 {
                channels: 2,
                sample_rate: SAMPLE_RATE,
            }
        }

        fn feed(&self, samples: Samples<'_>, _host_pts_ns: u64) -> Result<()> {
            self.conceal(samples)
        }

        fn conceal(&self, samples: Samples<'_>) -> Result<()> {
            let Samples::F32(pcm) = samples else {
                bail!("the recorder takes PCM, not Opus");
            };
            self.0.lock().unwrap().push(pcm.iter().any(|s| *s != 0.0));
            Ok(())
        }

        fn depth_ms(&self) -> Option<i64> {
            Some(0)
        }
    }

    #[test]
    fn levels_read_in_dbfs() {
        assert_eq!(dbfs(1.0), 0.0);
        assert!((dbfs(0.5) + 6.02).abs() < 0.01);
        assert_eq!(dbfs(0.0), FLOOR_DB);
    }

    /// A width the sink does not play, or a layout this build does not know, is refused.
    #[test]
    fn mismatches_are_refused() {
        let stereo = recorder(None);
        assert!(AudioStage::new(stereo.clone(), 6, AudioLayout::Standard.wire()).is_err());
        assert!(AudioStage::new(stereo, 2, 9).is_err());
    }
}
