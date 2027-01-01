//! The console's audio route: decoded PCM into a ring, a writer thread draining it into the
//! platform's [`AudioPort`] one grain at a time.
//!
//! The port blocks for a grain and nothing rate-matches it to the host, so depth is steered by
//! punktfunk-core's shared [`JitterPolicy`], the same one every client's ring runs.
//!
//! Every packet is also placed against the picture on the glass with core's [`AvSync`]: where
//! the audio will play in the host's capture clock, next to where the video is. That only
//! measures: the offset goes to the stats line and the `audio[10s]` line, and the ring is not
//! steered by it. The same line splits the underruns by whether the audio before them was
//! silent, and counts the host's pauses, the frames concealed while the wire was quiet and the
//! quiets whose packets then came late.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use punktfunk_core::audio::{
    apply_gain, crossfade_drop, crossfade_insert, AvSync, AvSyncObservation, JitterPolicy,
    JitterTuning,
};
use punktfunk_core::client::NativeClient;

use crate::core::media::{AudioFormat, AudioSink, Samples};
use crate::platform::AudioPort;

/// The base is the policy's floor, one 5 ms `AudioOut` grain plus a packet, so a clean link
/// plays at it and the first step of growth already deepens the ring. Underruns and packets
/// late for concealed audio grow it. The ceilings and the de-prime stay WASAPI's, so a Wi-Fi
/// link has room to grow.
const TUNING: JitterTuning = JitterTuning {
    base_target_ms: 10,
    headroom_ms: 15,
    ..JitterTuning::WASAPI
};

pub(super) fn playout(channels: u8) -> punktfunk_core::audio::AudioPlayout {
    punktfunk_core::audio::AudioPlayout {
        tuning: TUNING,
        format: punktfunk_core::audio::plane::PlaneFormat::from_welcome(
            punktfunk_core::quic::AUDIO_CODEC_OPUS,
            crate::session::audio::SAMPLE_RATE,
            16,
            channels,
            0,
            0,
        ),
    }
}

/// How often the route logs its window.
const WINDOW: Duration = Duration::from_secs(10);
/// A packet this far below full scale is silence, so an underrun after it cannot be heard:
/// −50 dBFS.
const SILENT_PEAK: f32 = 0.003_16;
/// No packet for this long is the host pausing, not jitter.
const PAUSE: Duration = Duration::from_millis(100);

/// Core's cells the route reads and writes: the clock skew and the video's capture-to-glass
/// time in, the smoothed A/V offset and the ring's depth out (the stats line shows both).
#[derive(Clone, Default)]
pub struct SyncCells {
    pub clock_offset_ns: Arc<AtomicI64>,
    pub video_e2e_ns: Arc<AtomicU64>,
    pub av_offset_ms: Arc<AtomicI64>,
    pub buffer_ms: Arc<AtomicU32>,
}

impl SyncCells {
    pub fn of(client: &NativeClient) -> Self {
        Self {
            clock_offset_ns: client.clock_offset_shared(),
            video_e2e_ns: client.video_e2e_shared(),
            av_offset_ms: client.audio_av_offset_shared(),
            buffer_ms: client.audio_buffer_ms_shared(),
        }
    }
}

struct Ring {
    samples: VecDeque<f32>,
    policy: JitterPolicy,
    depth_ms: u32,
    sync: AvSync,
    /// The peak of the last packet fed, which tells a silent underrun from an audible one.
    last_peak: f32,
    last_fed: Option<Instant>,
    window: Window,
}

impl Ring {
    fn new(channels: u8) -> Self {
        let rate = crate::session::audio::SAMPLE_RATE;
        Self {
            samples: VecDeque::with_capacity(rate as usize * usize::from(channels) / 5),
            policy: playout(channels).jitter(),
            depth_ms: 0,
            sync: playout(channels).sync(),
            last_peak: 0.0,
            last_fed: None,
            window: Window::default(),
        }
    }

    /// The ring was too shallow for a quiet whose packets came after all: the policy grows its
    /// target, and those packets stay in the ring as the depth that covers the next one.
    fn late_packets(&mut self) {
        self.window.late += 1;
        self.policy.note_late_packets();
    }
}

/// One [`WINDOW`] of what the route did, filled by both threads under the ring's lock.
#[derive(Default)]
struct Window {
    grains: u32,
    /// Grains of silence while the ring primed or re-primed: not underruns.
    priming: u32,
    silent_underruns: u32,
    audible_underruns: u32,
    sheds: u32,
    inserts: u32,
    depth_min_ms: Option<u32>,
    depth_max_ms: u32,
    packets: u32,
    /// Frames concealed for a quiet wire: audio no packet carried.
    concealed: u32,
    /// Quiets whose packets came after all: the concealment over them was not needed.
    late: u32,
    pauses: u32,
    longest_gap: Duration,
    /// Unsmoothed A/V offsets, ms: positive is audio late.
    av_sum_ms: i64,
    av_n: u32,
    av_min_ms: Option<i64>,
    av_max_ms: Option<i64>,
}

struct Shared {
    ring: Mutex<Ring>,
    fed: Condvar,
    stop: AtomicBool,
    underruns: AtomicU64,
    /// The port's queue after the last write, in frames: audio that plays before anything fed now.
    port_queued: AtomicUsize,
    cells: SyncCells,
}

/// An [`AudioSink`] over one open port, plus the thread that plays it.
pub struct AudioOutSink {
    shared: Arc<Shared>,
    channels: u8,
    writer: Option<std::thread::JoinHandle<()>>,
}

impl AudioOutSink {
    pub fn start(port: Box<dyn AudioPort>, channels: u8, cells: SyncCells) -> Result<Self> {
        let shared = Arc::new(Shared {
            ring: Mutex::new(Ring::new(channels)),
            fed: Condvar::new(),
            stop: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
            port_queued: AtomicUsize::new(0),
            cells,
        });
        let thread_shared = shared.clone();
        let writer = std::thread::Builder::new()
            .name("pf-audio-out".into())
            .spawn(move || write_loop(&thread_shared, port, usize::from(channels)))
            .context("spawn audio writer")?;
        Ok(Self {
            shared,
            channels,
            writer: Some(writer),
        })
    }

    pub fn underruns(&self) -> u64 {
        self.shared.underruns.load(Ordering::Relaxed)
    }
}

impl Drop for AudioOutSink {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.fed.notify_all();
        if let Some(writer) = self.writer.take() {
            crate::services::join::join_with_timeout(
                writer,
                crate::services::join::SHUTDOWN_JOIN_TIMEOUT,
                "audio-out",
                || (),
            );
        }
    }
}

impl AudioSink for AudioOutSink {
    fn name(&self) -> &'static str {
        "AudioOut"
    }

    fn format(&self) -> AudioFormat {
        AudioFormat::PcmF32 {
            channels: self.channels,
            sample_rate: crate::session::audio::SAMPLE_RATE,
        }
    }

    fn feed(&self, samples: Samples<'_>, host_pts_ns: u64) -> Result<()> {
        let Samples::F32(pcm) = samples else {
            bail!("the port plays PCM, not Opus");
        };
        let peak = pcm.iter().fold(0f32, |m, s| m.max(s.abs()));
        let now = Instant::now();
        let shared = &self.shared;
        let mut ring = shared.ring.lock().expect("audio ring poisoned");
        let r = &mut *ring;
        if let Some(gap) = r.last_fed.map(|t| now - t) {
            r.window.pauses += u32::from(gap >= PAUSE);
            r.window.longest_gap = r.window.longest_gap.max(gap);
        }
        r.last_fed = Some(now);
        r.last_peak = peak;
        r.window.packets += 1;
        // Everything that plays before this packet: the ring, and the port's queue.
        let ahead = r.samples.len()
            + shared.port_queued.load(Ordering::Relaxed) * usize::from(self.channels);
        let cells = &shared.cells;
        let video_e2e_ns = cells.video_e2e_ns.load(Ordering::Relaxed);
        let o = AvSyncObservation {
            pts_ns: host_pts_ns,
            now_local_ns: punktfunk_core::client::now_realtime_ns(),
            clock_offset_ns: cells.clock_offset_ns.load(Ordering::Relaxed),
            buffered_ahead: ahead,
            // What audout adds past its queue is not known here: a constant, so drift still shows.
            output_latency_ns: 0,
            video_e2e_ns: (video_e2e_ns > 0).then_some(video_e2e_ns),
        };
        if let Some(ms) = raw_offset_ms(&o, self.channels) {
            let w = &mut r.window;
            w.av_sum_ms += ms;
            w.av_n += 1;
            w.av_min_ms = Some(w.av_min_ms.map_or(ms, |m| m.min(ms)));
            w.av_max_ms = Some(w.av_max_ms.map_or(ms, |m| m.max(ms)));
        }
        r.sync.observe(o);
        cells
            .av_offset_ms
            .store(i64::from(r.sync.offset_ms()), Ordering::Relaxed);
        r.samples.extend(pcm.iter().copied());
        drop(ring);
        shared.fed.notify_one();
        Ok(())
    }

    /// Into the ring like a packet, but leaves the window's packets, gaps and A/V placement to
    /// the wire, so a concealed stall still shows as one.
    fn conceal(&self, samples: Samples<'_>) -> Result<()> {
        let Samples::F32(pcm) = samples else {
            bail!("the port plays PCM, not Opus");
        };
        let mut ring = self.shared.ring.lock().expect("audio ring poisoned");
        ring.window.concealed += 1;
        ring.samples.extend(pcm.iter().copied());
        drop(ring);
        self.shared.fed.notify_one();
        Ok(())
    }

    fn late_packets(&self) {
        self.shared
            .ring
            .lock()
            .expect("audio ring poisoned")
            .late_packets();
    }

    fn depth_ms(&self) -> Option<i64> {
        Some(i64::from(
            self.shared
                .ring
                .lock()
                .expect("audio ring poisoned")
                .depth_ms,
        ))
    }

    fn underruns(&self) -> Option<u64> {
        Some(self.shared.underruns.load(Ordering::Relaxed))
    }
}

/// Plays grains until stopped, each at the port's stream gain with its peaks rounded off. A
/// grain the ring cannot fill plays the policy's silence or the short read padded with zeros,
/// so the port's clock never stalls.
fn write_loop(shared: &Shared, mut port: Box<dyn AudioPort>, channels: usize) {
    let want = port.grain_frames() * channels;
    let mut grain = vec![0f32; want];
    let mut since = Instant::now();
    while !shared.stop.load(Ordering::Relaxed) {
        let window = {
            let mut ring = shared.ring.lock().expect("audio ring poisoned");
            if ring.samples.is_empty() && !ring.policy.is_primed() {
                // Nothing to play yet: wait for the decoder rather than spinning on silence.
                ring = shared
                    .fed
                    .wait_timeout(ring, Duration::from_millis(20))
                    .expect("audio ring poisoned")
                    .0;
            }
            fill(&mut ring, &mut grain, &shared.underruns);
            shared
                .cells
                .buffer_ms
                .store(ring.depth_ms, Ordering::Relaxed);
            (since.elapsed() >= WINDOW).then(|| {
                let (target_ms, offset_ms) = (ring.policy.target_ms(), ring.sync.offset_ms());
                (std::mem::take(&mut ring.window), target_ms, offset_ms)
            })
        };
        apply_gain(&mut grain, port.stream_gain());
        if let Err(e) = port.write(&grain) {
            tracing::warn!("audio out: {e:#}");
            std::thread::sleep(Duration::from_millis(5));
        }
        shared
            .port_queued
            .store(port.queued_frames(), Ordering::Relaxed);
        // Off the lock and after the grain is queued, so the port has its queue to play.
        if let Some((w, target_ms, offset_ms)) = window {
            log_window(
                &w,
                since.elapsed(),
                target_ms,
                offset_ms,
                port.queued_frames(),
            );
            since = Instant::now();
        }
    }
}

/// Where the audio in `o` will play against its picture, in ms (positive is audio late): the
/// arithmetic of [`AvSync::observe`] without the smoothing, for the window's spread. `None`
/// before a picture reached the glass.
fn raw_offset_ms(o: &AvSyncObservation, channels: u8) -> Option<i64> {
    let video = i128::from(o.video_e2e_ns?);
    let per_ms =
        i128::from(crate::session::audio::SAMPLE_RATE / 1000) * i128::from(channels.max(1));
    let buffered_ns = o.buffered_ahead as i128 * 1_000_000 / per_ms;
    let audio = o.now_local_ns + buffered_ns + i128::from(o.clock_offset_ns) - i128::from(o.pts_ns);
    i64::try_from((audio - video) / 1_000_000).ok()
}

fn log_window(w: &Window, took: Duration, target_ms: u32, offset_ms: i32, queued_frames: usize) {
    let av = match (w.av_min_ms, w.av_max_ms) {
        (Some(min), Some(max)) => format!(
            "a/v {offset_ms:+} ms smoothed, {:+} mean, {min:+} to {max:+} over {} packets",
            w.av_sum_ms / i64::from(w.av_n.max(1)),
            w.av_n
        ),
        _ => "a/v not measured, no picture on the glass".to_string(),
    };
    tracing::info!(
        "audio[{:.0}s]: {} grains, {} priming; underruns {} silent, {} audible; {} sheds, {} inserts; depth {}-{} ms, target {target_ms} ms, device queue {} ms; {} packets, {} concealed, {} quiets late, {} pauses over {} ms, longest gap {} ms; {av}",
        took.as_secs_f64(),
        w.grains,
        w.priming,
        w.silent_underruns,
        w.audible_underruns,
        w.sheds,
        w.inserts,
        w.depth_min_ms.unwrap_or(0),
        w.depth_max_ms,
        queued_frames / (crate::session::audio::SAMPLE_RATE / 1000) as usize,
        w.packets,
        w.concealed,
        w.late,
        w.pauses,
        PAUSE.as_millis(),
        w.longest_gap.as_millis(),
    );
}

/// One policy step and one read into `grain`.
fn fill(ring: &mut Ring, grain: &mut [f32], underruns: &AtomicU64) {
    let want = grain.len();
    let step = ring.policy.step(ring.samples.len(), want);
    ring.window.grains += 1;
    ring.window.sheds += u32::from(step.drop_front > 0);
    ring.window.inserts += u32::from(step.insert_front > 0);
    if step.drop_front > 0 {
        crossfade_drop(&mut ring.samples, step.drop_front, step.crossfade);
    }
    if step.insert_front > 0 {
        crossfade_insert(&mut ring.samples, step.insert_front, step.crossfade);
    }
    if step.silence {
        grain.fill(0.0);
        ring.window.priming += 1;
        ring.policy.note_read(false);
    } else {
        let take = want.min(ring.samples.len());
        for (dst, src) in grain.iter_mut().zip(ring.samples.drain(..take)) {
            *dst = src;
        }
        grain[take..].fill(0.0);
        let short = take < want;
        if short {
            underruns.fetch_add(1, Ordering::Relaxed);
            if ring.last_peak < SILENT_PEAK {
                ring.window.silent_underruns += 1;
            } else {
                ring.window.audible_underruns += 1;
            }
        }
        ring.policy.note_read(short);
    }
    ring.depth_ms = ring.policy.depth_ms(ring.samples.len());
    let (depth, w) = (ring.depth_ms, &mut ring.window);
    w.depth_min_ms = Some(w.depth_min_ms.map_or(depth, |m| m.min(depth)));
    w.depth_max_ms = w.depth_max_ms.max(depth);
}

#[cfg(test)]
mod tests {
    use punktfunk_core::audio::AudioLayout;

    use super::*;
    use crate::platform::fake::FakeAudio;
    use crate::platform::AudioOut;
    use crate::session::audio::AudioStage;

    /// The console's grain: one 5 ms frame, stereo.
    const GRAIN: usize = 240 * 2;

    /// [`AudioOutSink`]'s ring without its writer thread, so a test reads each grain itself.
    struct Stepped {
        ring: Mutex<Ring>,
        underruns: AtomicU64,
    }

    impl AudioSink for Stepped {
        fn name(&self) -> &'static str {
            "stepped"
        }

        fn format(&self) -> AudioFormat {
            AudioFormat::PcmF32 {
                channels: 2,
                sample_rate: crate::session::audio::SAMPLE_RATE,
            }
        }

        fn feed(&self, samples: Samples<'_>, _host_pts_ns: u64) -> Result<()> {
            let Samples::F32(pcm) = samples else {
                bail!("the port plays PCM, not Opus");
            };
            self.ring
                .lock()
                .unwrap()
                .samples
                .extend(pcm.iter().copied());
            Ok(())
        }

        fn conceal(&self, samples: Samples<'_>) -> Result<()> {
            let Samples::F32(pcm) = samples else {
                bail!("the port plays PCM, not Opus");
            };
            let mut ring = self.ring.lock().unwrap();
            ring.window.concealed += 1;
            ring.samples.extend(pcm.iter().copied());
            Ok(())
        }

        fn late_packets(&self) {
            self.ring.lock().unwrap().late_packets();
        }

        fn depth_ms(&self) -> Option<i64> {
            Some(i64::from(self.ring.lock().unwrap().depth_ms))
        }
    }

    /// What one run left behind.
    struct Run {
        underruns: u64,
        concealed: u32,
        /// Samples in the ring after each step.
        depths: Vec<usize>,
        /// Frames concealed and grains shed up to each step.
        patched: Vec<(u32, u32)>,
        target_ms: u32,
    }

    impl Run {
        /// Frames concealed and grains shed from `step` to the end.
        fn patched_from(&self, step: usize) -> (u32, u32) {
            let (concealed, sheds) = self.patched[self.patched.len() - 1];
            (
                concealed - self.patched[step].0,
                sheds - self.patched[step].1,
            )
        }
    }

    /// `steps` of 5 ms: one grain read, then the packets `arrivals` gives for that step (by
    /// sequence), or, with `ticks`, the pump's quiet tick when none came.
    fn run(steps: u32, arrivals: impl Fn(u32) -> Vec<u32>, ticks: bool) -> Run {
        let sink = Arc::new(Stepped {
            ring: Mutex::new(Ring::new(2)),
            underruns: AtomicU64::new(0),
        });
        let mut stage = AudioStage::new(sink.clone(), 2, AudioLayout::Standard.wire()).unwrap();
        let mut encoder =
            opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::LowDelay)
                .unwrap();
        let mut out = [0u8; 1500];
        let tone = [0.25f32; GRAIN];
        let mut grain = [0f32; GRAIN];
        let start = Instant::now();
        let (mut depths, mut patched) = (Vec::new(), Vec::new());
        for step in 0..steps {
            fill(&mut sink.ring.lock().unwrap(), &mut grain, &sink.underruns);
            let now = start + Duration::from_millis(5 * u64::from(step));
            let packets = arrivals(step);
            for &seq in &packets {
                let n = encoder.encode_float(&tone, &mut out).unwrap();
                let pts_ns = 1_000_000_000 + u64::from(seq) * 5_000_000;
                stage.play(seq, pts_ns, &out[..n], now).unwrap();
            }
            if packets.is_empty() && ticks {
                stage.quiet(now).unwrap();
            }
            let ring = sink.ring.lock().unwrap();
            depths.push(ring.samples.len());
            patched.push((ring.window.concealed, ring.window.sheds));
        }
        let ring = sink.ring.lock().unwrap();
        Run {
            underruns: sink.underruns.load(Ordering::Relaxed),
            concealed: ring.window.concealed,
            depths,
            patched,
            target_ms: ring.policy.target_ms(),
        }
    }

    /// A packet every 5 ms but for a 100 ms stall, whose packets are lost or, with `late`, all
    /// arrive when it ends.
    fn stall(late: bool) -> impl Fn(u32) -> Vec<u32> {
        move |step| match step {
            40..60 => vec![],
            60 if late => (40..=60).collect(),
            _ => vec![step],
        }
    }

    /// A stall of lost packets is concealed rather than underrun, and the ring leaves it no
    /// deeper; left to drain, the same stall underruns and the ring stays deeper.
    #[test]
    fn a_stall_is_concealed_and_leaves_the_ring_no_deeper() {
        let concealed = run(2_000, stall(false), true);
        assert_eq!(concealed.underruns, 0);
        // The first 5 ms of quiet is under core's threshold.
        assert_eq!(concealed.concealed, 19);
        assert!(concealed.depths[1_999] <= concealed.depths[39]);
        let drained = run(2_000, stall(false), false);
        assert!(drained.underruns > 0);
        assert!(drained.depths[1_999] > drained.depths[39]);
    }

    /// A concealed stall whose packets all arrive when it ends: no underrun, and the target
    /// takes one step for half a minute. The surplus is shed to the top of the band over the
    /// target, so the ring rests two steps over its depth before the stall, then one.
    #[test]
    fn a_late_stall_deepens_the_ring_for_half_a_minute() {
        let concealed = run(8_000, stall(true), true);
        assert_eq!(concealed.underruns, 0);
        assert!(run(2_000, stall(true), false).underruns > 0);
        let step = GRAIN * 2;
        assert_eq!(concealed.depths[1_999], concealed.depths[39] + 2 * step);
        assert_eq!(concealed.depths[7_999], concealed.depths[39] + step);
        assert_eq!(concealed.target_ms, TUNING.base_target_ms);
    }

    /// A packet every 5 ms, but every 2 s the wire holds 25 ms of them and delivers them
    /// together. Nothing is lost.
    fn clumps(step: u32) -> Vec<u32> {
        match step % 400 {
            100..105 => vec![],
            105 => (step - 5..=step).collect(),
            _ => vec![step],
        }
    }

    /// A link that delivers in clumps is concealed and shed while the ring learns it. After
    /// that the ring holds a clump, and the second minute's thirty clumps cost a shrink probe
    /// or two.
    #[test]
    fn a_link_that_delivers_in_clumps_stops_being_patched() {
        let learned = run(24_000, clumps, true);
        assert_eq!(learned.underruns, 0);
        assert!(learned.target_ms > TUNING.base_target_ms);
        let (concealed, sheds) = learned.patched_from(12_000);
        assert!(
            concealed <= 6 && sheds <= 6,
            "{concealed} concealed, {sheds} sheds"
        );
    }

    /// A steady stream, or one arriving in pairs, never goes quiet long enough to conceal.
    #[test]
    fn ordinary_streams_are_untouched() {
        let steady = |step| vec![step];
        let pairs = |step: u32| match step {
            0 => vec![0],
            s if s % 2 == 1 => vec![],
            s => vec![s - 1, s],
        };
        for wire in [&steady as &dyn Fn(u32) -> Vec<u32>, &pairs] {
            let ticked = run(400, wire, true);
            assert_eq!((ticked.concealed, ticked.underruns), (0, 0));
            assert_eq!(ticked.depths, run(400, wire, false).depths);
        }
    }

    /// Fed audio comes out of the port in whole grains, primed before the first non-silent one.
    #[test]
    fn fed_audio_reaches_the_port_in_grains() {
        let audio = FakeAudio::default();
        let sink =
            AudioOutSink::start(audio.open(2, 48_000).unwrap(), 2, SyncCells::default()).unwrap();
        let tone = vec![0.5f32; 240 * 2];
        for _ in 0..40 {
            sink.feed(Samples::F32(&tone), 0).unwrap();
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if audio
                .grains
                .lock()
                .unwrap()
                .iter()
                .any(|g| g.contains(&0.5))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(sink);
        let grains = audio.grains.lock().unwrap();
        assert!(grains.iter().all(|g| g.len() == 512));
        assert!(
            grains.iter().any(|g| g.contains(&0.5)),
            "no fed sample reached the port"
        );
    }

    /// A port that plays a stream at twice its level until `docked`.
    struct Handheld {
        docked: Arc<AtomicBool>,
        peaks: Arc<Mutex<Vec<f32>>>,
    }

    impl AudioPort for Handheld {
        fn grain_frames(&self) -> usize {
            GRAIN / 2
        }

        fn write(&mut self, pcm: &[f32]) -> Result<()> {
            std::thread::sleep(Duration::from_millis(1));
            let peak = pcm.iter().fold(0f32, |m, s| m.max(s.abs()));
            self.peaks.lock().unwrap().push(peak);
            Ok(())
        }

        fn stream_gain(&self) -> f32 {
            if self.docked.load(Ordering::Relaxed) {
                1.0
            } else {
                2.0
            }
        }
    }

    /// The stream plays at the port's gain, follows it when the console docks, and a peak the
    /// gain would push over full scale stays under it.
    #[test]
    fn a_stream_plays_at_the_ports_gain() {
        let (docked, peaks) = (Arc::new(AtomicBool::new(false)), Arc::default());
        let port = Handheld {
            docked: docked.clone(),
            peaks: Arc::clone(&peaks),
        };
        let sink = AudioOutSink::start(Box::new(port), 2, SyncCells::default()).unwrap();
        let hears = |level: f32, want: &dyn Fn(f32) -> bool| {
            peaks.lock().unwrap().clear();
            for _ in 0..400 {
                sink.feed(Samples::F32(&[level; GRAIN]), 0).unwrap();
                std::thread::sleep(Duration::from_millis(1));
                if peaks.lock().unwrap().iter().any(|p| want(*p)) {
                    return true;
                }
            }
            false
        };
        assert!(hears(0.25, &|p| p == 0.5), "handheld");
        assert!(
            hears(0.9, &|p| p > 0.95 && p < 1.0),
            "a peak over full scale"
        );
        docked.store(true, Ordering::Relaxed);
        assert!(hears(0.25, &|p| p == 0.25), "docked");
    }
}
