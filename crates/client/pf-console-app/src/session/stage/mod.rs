//! The video stage: the single place that talks to the video decoder, on any backend.
//!
//! Everything between "an access unit arrived" and "the decoder has been fed" lives here: host-PTS
//! mapping on the negotiated stream's frame interval, backlog sampling, and which access units the
//! decoder takes after a loss. The video pump keeps only the parts that are wire-shaped — pulling
//! frames, reporting them to core's recovery, and *how* a keyframe is asked for, which it answers
//! to [`SinkResult::NeedKeyframe`] with `NativeClient::request_keyframe`.
//!
//! The pump hands each delivery over as a [`WireFrame`], with the gap core reported for it. Which
//! AUs the decoder takes after a loss is `recovery`'s; slice-progressive reassembly sits in
//! `parts` and the feed's cost in `timing`, each on its own so it stays testable.

use std::sync::Arc;
use std::time::{Duration, Instant};

use pf_client_core::trust::PresentPriority;
use punktfunk_core::config::{hz_label, millihz_period_ns, Mode};
use punktfunk_core::quic;

use crate::core::media::{AudioPlane, FeedFlags, VideoSink, VideoSinkCaps};
use crate::session::timeline::{ms, CadenceTrace, Pacing, PacingHealth};
use crate::session::StreamStats;

mod parts;
mod recovery;
mod timing;

use parts::{AuParts, PartStep};
use recovery::{HoldGate, Recovery};
use timing::FeedTiming;

/// One delivery off the transport, as the pump sees it — the stage decides what it means.
pub struct WireFrame<'a> {
    pub data: &'a [u8],
    /// Host capture-clock PTS.
    pub pts_ns: u64,
    pub index: u32,
    /// Slice-progressive piece info, `None` for a whole-AU delivery
    /// (`punktfunk_core::session::FramePart`).
    pub part: Option<punktfunk_core::session::FramePart>,
    /// The frame's wire flags: `FLAG_SOF` and the host's recovery marks.
    pub flags: u32,
    /// Frames lost ahead of this one, 0 for none (`NativeClient::recovery_on_au`).
    pub gap: u32,
    pub feed: FeedFlags,
}

/// What the stage worked out about one delivery before feeding it.
#[derive(Clone, Copy)]
struct FrameFlags {
    wire: u32,
    /// AUs lost ahead of this one: on the link, or to a decoder left on a truncated AU.
    gap: u32,
    /// Not a later piece of a sliced AU. The loss rule decides here; later pieces follow.
    head: bool,
    index: u32,
    /// One piece of a slice-progressive AU; decoder takes it but can't present. Reference points
    /// hang off the piece that completes the AU. `false` on whole-AU path.
    partial: bool,
}

/// Outcome of one [`VideoStage::submit`].
#[derive(Debug, PartialEq, Eq)]
pub enum SinkResult {
    /// Fed to the decoder. `decode_us` is the latency figure for the host's ABR
    /// controller, present only when the sink was built with `report_decode_latency`.
    Presented { decode_us: Option<u32> },
    /// Nothing reached the decoder: the AU is withheld after a loss, or belongs to one that is.
    Held,
    /// Nothing reached the decoder, and only a keyframe restarts it. Core spaces the asks.
    NeedKeyframe,
    /// The decoder is gone and no frame will present again on it — see
    /// [`crate::core::media::VideoSink::is_dead`]. The pump ends the session on this rather than
    /// re-anchoring, which is the response to lost FRAMES and does nothing for a lost PIPELINE.
    Dead,
}

/// Everything the sink needs to know up front.
#[derive(Clone, Copy)]
pub struct SinkConfig {
    /// The mode the host delivers, never the panel's. One period of its exact rate is what
    /// [`Pacing`] runs at: the adaptive cushion's ceiling, and one frame of Smoothness.
    pub mode: Mode,
    pub present_priority: PresentPriority,
    /// Whether the host asked for decode-latency reports (its ABR controller).
    pub report_decode_latency: bool,
}

/// What a decoder needs changed in the stream after a hold. A decoder that derives each picture's
/// order from the picture fed before it can need the skipped stretch walked, and one that binds
/// references strictly needs the skipped pictures out of every later reference set. The client
/// whose decoder does supplies one ([`VideoStage::with_bridge`]). The stage is built on the thread
/// that feeds it, so a bridge never crosses threads.
pub trait ResumeBridge {
    /// The bytes to feed in place of `au`, which the decoder is about to get. Called on every
    /// whole AU, ahead of [`Self::bridges`]. `None` feeds it as it came.
    fn recode(&mut self, _au: &[u8]) -> Option<Vec<u8>> {
        None
    }
    /// Every whole AU the decoder took, as fed, in feed order.
    fn note_fed(&mut self, au: &[u8], index: u32);
    /// The AUs to feed ahead of `au`, oldest first. Empty when it needs none.
    fn bridges(&mut self, au: &[u8], index: u32) -> Vec<Vec<u8>>;
}

/// Sampling cadence for the backlog diagnostic: one sink call each.
const BACKLOG_SAMPLE: Duration = Duration::from_millis(500);

/// How far each bridge's stamp leads the next. A bridge decodes to the resuming AU's own
/// picture, so any order-preserving stamp does.
const BRIDGE_LEAD_NS: u64 = 1_000_000;

/// Everything between "an access unit arrived" and "the decoder has been fed", on any backend.
///
/// Backend-blind by construction: it holds a [`VideoSink`] and asks it what it can do
/// ([`VideoSinkCaps`]) rather than which one it is.
pub struct VideoStage {
    sink: Box<dyn VideoSink>,
    /// What this backend can be asked to do — read instead of matching on which backend it is.
    caps: VideoSinkCaps,
    /// The audio plane this decoder produced, if any — kept for its depth reading. The stage
    /// publishes nothing to it: the plane stamps off the player clock on its own.
    audio_plane: Option<Arc<dyn AudioPlane>>,
    /// Slice-progressive reassembly state — a pass-through on a backend that doesn't take parts
    /// (see [`AuParts`]).
    parts: AuParts,
    stats: Arc<StreamStats>,
    /// Host-PTS→decoder-clock mapping — see `session::timeline::Pacing`.
    pacing: Pacing,
    /// The intent the pacing runs, after the unpaced fallback.
    priority: PresentPriority,
    /// The extra lead the audio plane holds. Only ever raised: monotonic stamps cannot give depth
    /// back once taken.
    plane_lead_ms: i64,
    /// AU's mapped timestamp, held open across its pieces. Mapped once per AU; repeated mapping
    /// per piece teaches the mapping the AU's tail arrival and inflates jitter.
    au_base_ns: Option<u64>,
    /// Which AUs the decoder takes after a loss — see [`Recovery`].
    recovery: Recovery,
    /// Whether the feed path reads a clock, and the open picture's submit cost — see [`FeedTiming`].
    timing: FeedTiming,
    /// Pieces fed this session. Ratio to `frames` shows whether slice-progressive delivery is
    /// active (core only emits early parts for AU spanning >1 FEC block).
    parts_fed: u64,
    /// When the backlog depth was last sampled — see [`Self::sample_backlog`].
    backlog_sampled: Option<Instant>,
    /// The depth that sampling last saw, read by the heartbeat — see [`Self::backlog_depth`].
    last_backlog: Option<u32>,
    /// Completed access units fed this session. A plain counter, mirrored into the overlay's cell
    /// by the pump — nothing else writes it.
    frames: u64,
    /// What the decoder needs changed in the stream — see [`ResumeBridge`].
    bridge: Option<Box<dyn ResumeBridge>>,
}

impl VideoStage {
    pub fn new(sink: Box<dyn VideoSink>, stats: Arc<StreamStats>, cfg: &SinkConfig) -> Self {
        let audio_plane = sink.audio_plane();
        let caps = sink.caps();
        // A decoder that paces on its audio plane paces nothing without one.
        let paced = sink.clock().is_some() && (!caps.plane_paced || audio_plane.is_some());
        let priority = match cfg.present_priority {
            PresentPriority::Smooth { .. } if !paced => {
                tracing::warn!("smoothness unavailable: decoder has no paced audio/video timeline");
                PresentPriority::Latency
            }
            p => p,
        };
        let pacing = Pacing::new(millihz_period_ns(cfg.mode.millihz()), priority, caps);
        let timing = FeedTiming::new(cfg.report_decode_latency);
        let recovery = Recovery::new(Arc::clone(&stats));
        tracing::info!(?priority, stream_hz = %hz_label(cfg.mode.millihz()), "video presentation");
        Self {
            parts: AuParts::default(),
            caps,
            sink,
            audio_plane,
            stats,
            pacing,
            priority,
            // What the media assembly gave a plane carrying the stream's audio.
            plane_lead_ms: crate::session::timeline::smooth_cushion_ms(
                cfg.mode.refresh_hz,
                cfg.present_priority,
            ),
            au_base_ns: None,
            recovery,
            backlog_sampled: None,
            last_backlog: None,
            timing,
            parts_fed: 0,
            frames: 0,
            bridge: None,
        }
    }

    /// Feed each AU as `bridge` recodes it, and what it asks ahead of one that resumes the decoder
    /// after a hold.
    pub fn with_bridge(mut self, bridge: Box<dyn ResumeBridge>) -> Self {
        self.bridge = Some(bridge);
        self
    }

    pub fn set_color_info(
        &self,
        meta: Option<&quic::HdrMeta>,
        color: quic::ColorInfo,
    ) -> anyhow::Result<()> {
        self.sink.set_color(meta, color)
    }

    /// Drops the decoder. Until [`Self::replace_sink`], every delivery answers [`SinkResult::Dead`].
    pub fn close_sink(&mut self) {
        self.sink = Box::new(Closed);
    }

    /// Feeds `sink` from here on. Its clock counts from its own open and it holds no picture, so
    /// the mapping and any open AU start over.
    pub fn replace_sink(&mut self, sink: Box<dyn VideoSink>) {
        self.caps = sink.caps();
        self.sink = sink;
        self.parts = AuParts::default();
        self.pacing.restart();
        self.abandon_open_au();
    }

    /// Drop everything derived from a mapping that no longer holds: the host anchor and the open
    /// AU's stamp. The audio plane has nothing to reset — it stamps off the player clock on its own.
    fn reset_timeline(&mut self) {
        self.pacing.reset();
        self.au_base_ns = None;
    }

    /// This AU's stamp: computed on the piece that opens it and repeated for the rest — see
    /// [`Self::au_base_ns`]. `partial` is whether this piece leaves the AU open.
    fn au_stamp_ns(&mut self, frame_pts_ns: u64, partial: bool) -> u64 {
        let base = match self.au_base_ns {
            Some(open) => open,
            None => self.pts_base_ns(frame_pts_ns),
        };
        self.au_base_ns = partial.then_some(base);
        base
    }

    /// This frame's stamp in the sink's own clock domain.
    ///
    /// A sink with a clock has no PTS clock of its own (it counts from its open), so the host's
    /// capture PTS is mapped onto it (`session::timeline::Pacing`) — which is also what keeps
    /// video and any audio plane in ONE timeline. A sink without one presents in feed order and
    /// the stamp is discarded at the feed, so the host PTS passes through untouched.
    fn pts_base_ns(&mut self, frame_pts_ns: u64) -> u64 {
        match self.sink.clock() {
            Some(clock) => {
                let now = clock.now_ns();
                self.pacing.map(frame_pts_ns, now)
            }
            None => frame_pts_ns,
        }
    }

    /// What the live mapping has to say for itself — see [`PacingHealth`].
    pub fn pacing_health(&self) -> PacingHealth {
        self.pacing.health()
    }

    /// Window's tightest complete-AU deadline margin. `Some` only while feed is timed.
    pub fn take_pacing_slack_us(&mut self) -> Option<i32> {
        self.pacing.take_min_slack_us()
    }

    /// The window's source/mapped/assigned cadence — see [`CadenceTrace`]. Take-and-re-arm, so it
    /// belongs on the heartbeat next to the slack figure and nowhere else.
    pub fn take_cadence_trace(&mut self) -> CadenceTrace {
        self.pacing.take_trace()
    }

    /// The host now delivers `mode` on this decoder: a refresh change keeps the format, so
    /// nothing reopens. Re-paces the video to its exact rate and, for a plane carrying the
    /// stream's audio, raises its lead to the new Smoothness budget when that is larger.
    pub fn set_mode(&mut self, mode: Mode, audio_rides_plane: bool) {
        self.pacing
            .set_source_interval(millihz_period_ns(mode.millihz()));
        tracing::info!(stream_hz = %hz_label(mode.millihz()), "video presentation re-paced");
        let lead = crate::session::timeline::smooth_cushion_ms(mode.refresh_hz, self.priority);
        if let Some(plane) = self.audio_plane.as_deref().filter(|_| audio_rides_plane) {
            if lead > self.plane_lead_ms {
                plane.set_extra_lead_ms(lead);
                self.plane_lead_ms = lead;
            }
        }
    }

    /// Audio plane queue depth (ms). Published here because plane depth paces the video.
    pub fn audio_plane_lead_ms(&self) -> Option<i64> {
        self.audio_plane.as_deref().map(AudioPlane::lead_ms)
    }

    /// Completed access units fed this session — see the `frames` field.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Latch whether anything reads the diagnostic figures — see [`FeedTiming`].
    pub fn set_diagnostics(&mut self, on: bool) {
        self.timing.set_diagnostics(on);
    }

    /// Pieces fed this session — see [`Self::parts_fed`]. Read against the completed-AU count.
    pub fn parts_fed(&self) -> u64 {
        self.parts_fed
    }

    /// Whether AUs are being withheld after a loss right now (stats/logging). A SNAPSHOT — for
    /// whether one happened at all, see [`Self::hold_totals`].
    pub fn holding(&self) -> bool {
        self.recovery.holding()
    }

    /// Holds begun and total time held this session, for the heartbeat to difference into a window.
    pub fn hold_totals(&self) -> (u64, Duration) {
        self.recovery.hold_totals()
    }

    /// What the pump hands core (`NativeClient::recovery_on_decoded`) once the decoder took a
    /// whole AU with these wire flags.
    pub fn decoded(&self, wire: u32) -> punktfunk_core::client::Decoded {
        recovery::decoded(wire, self.caps)
    }

    /// Decoder backlog depth for heartbeat/overlay, `None` before first sample or if backend
    /// has no queue. Reads [`Self::sample_backlog`]'s last reading; re-querying the decoder would
    /// double-lock the video thread. Figure is ≤1 sample interval old. A hold stales it.
    pub fn backlog_depth(&self) -> Option<i32> {
        self.last_backlog
            .map(|d| i32::try_from(d).unwrap_or(i32::MAX))
    }

    /// Sample decoder backlog for the heartbeat, at most once per [`BACKLOG_SAMPLE`], behind
    /// each feed: a query ahead of it would delay the frame's release to the decoder.
    ///
    /// **Diagnostic only** — it steers nothing: smooth and stuttery sessions both read 0-1. The
    /// heartbeat reads `last_backlog`, which only this updates. Skipped while holding: a held
    /// stage feeds nothing, so the depth means nothing.
    fn sample_backlog(&mut self) {
        if self.holding()
            || self
                .backlog_sampled
                .is_some_and(|t| t.elapsed() < BACKLOG_SAMPLE)
        {
            return;
        }
        self.backlog_sampled = Some(Instant::now());
        self.last_backlog = self.sink.queue_depth();
    }

    /// Whether the sink times its own decoder, so its picture is out when a feed returns.
    pub fn times_decode(&self) -> bool {
        self.sink.decode_us().is_some()
    }

    /// Whether the decoder asks for a keyframe with nothing lost ([`VideoSink::keyframe_due`]).
    pub fn keyframe_due(&self) -> bool {
        self.sink.keyframe_due()
    }

    /// Present one delivery or skip it, then sample the backlog. Owns AU reassembly, timeline,
    /// and timestamp mapping.
    pub fn submit(&mut self, frame: &WireFrame<'_>) -> SinkResult {
        let PartStep::Feed {
            partial,
            lost_parts,
        } = self.parts.step(frame, self.caps.partial_au)
        else {
            self.abandon_open_au();
            return SinkResult::Held;
        };
        let flags = FrameFlags {
            wire: frame.flags,
            gap: frame.gap.max(u32::from(lost_parts)),
            head: frame.part.is_none_or(|part| part.first),
            index: frame.index,
            partial,
        };
        let result = self.feed(frame.data, frame.pts_ns, flags, frame.feed);
        if matches!(result, SinkResult::Presented { .. }) {
            // Count once decoded, not on arrival. Overlay reads frames as pictures/sec.
            if partial {
                self.parts_fed += 1;
            } else {
                self.frames += 1;
            }
        } else {
            // Piece didn't reach decoder; can't complete AU. Truncating it prevents holes.
            self.parts.drop_open();
            self.abandon_open_au();
        }
        self.sample_backlog();
        result
    }

    /// Forget the AU currently open: its accumulated submission time must not be charged to
    /// whatever AU comes next, and its stamp must not be repeated onto one — the next AU is a new
    /// picture and maps itself.
    fn abandon_open_au(&mut self) {
        self.timing.abandon();
        self.au_base_ns = None;
    }

    fn feed(&mut self, au: &[u8], pts_ns: u64, flags: FrameFlags, feed: FeedFlags) -> SinkResult {
        // Check before gate; otherwise hold re-decides this on every frame.
        if self.sink.is_dead() {
            return SinkResult::Dead;
        }
        let resumes = match self.recovery.gate(&flags, self.caps) {
            HoldGate::Feed => false,
            // The real timeline just jumped over the lost frames — nothing about the accumulator
            // from before them is worth continuing.
            HoldGate::Resume => {
                self.reset_timeline();
                true
            }
            HoldGate::Skip(result) => return result,
        };
        let recoded = match &mut self.bridge {
            Some(bridge) if !flags.partial => bridge.recode(au),
            _ => None,
        };
        let au = recoded.as_deref().unwrap_or(au);
        let bridges = match &mut self.bridge {
            Some(bridge) if resumes => bridge.bridges(au, flags.index),
            _ => Vec::new(),
        };

        let base_ns = self.au_stamp_ns(pts_ns, flags.partial);
        for (i, bridge) in bridges.iter().enumerate() {
            let lead = (bridges.len() - i) as u64 * BRIDGE_LEAD_NS;
            if let Err(e) = self.sink.feed(bridge, base_ns.saturating_sub(lead), feed) {
                tracing::warn!("resume bridge refused (frame {}): {e:#}", flags.index);
                break;
            }
        }
        let started = self.timing.begin();
        let play_result = self.sink.feed(au, base_ns, feed);
        if let Some(slow) = self.timing.end(started) {
            tracing::warn!(
                "decoder slow: {:.1}ms (frame {}, pts {:.2}ms)",
                slow.as_secs_f32() * 1000.0,
                flags.index,
                ms(base_ns),
            );
        }
        // Read before AU closes; both consumers are per-picture: overlay and ABR.
        let au_feed_us = if flags.partial {
            self.timing.open_au_us()
        } else {
            self.timing.finish_au(&self.stats)
        };

        match play_result {
            Ok(()) if flags.partial => SinkResult::Presented { decode_us: None },
            Ok(()) => {
                if let Some(bridge) = &mut self.bridge {
                    bridge.note_fed(au, flags.index);
                }
                // Clock read is per-picture vDSO; guarded by timing gate.
                if self.timing.timed() {
                    if let Some(clock) = self.sink.clock() {
                        self.pacing.note_submitted(base_ns, clock.now_ns());
                    }
                }
                // No decoded-output callback; the decoder's own time where the sink knows it,
                // else feed latency, proxies decoder pressure for ABR.
                SinkResult::Presented {
                    decode_us: self
                        .timing
                        .reports_decode()
                        .then(|| self.sink.decode_us().unwrap_or(au_feed_us)),
                }
            }
            Err(e) => {
                self.recovery
                    .on_play_error(&e, &flags, base_ns, self.sink.as_ref(), self.caps);
                SinkResult::NeedKeyframe
            }
        }
    }
}

/// The stage's sink between [`VideoStage::close_sink`] and [`VideoStage::replace_sink`].
struct Closed;

impl VideoSink for Closed {
    fn name(&self) -> &'static str {
        "closed"
    }
    fn caps(&self) -> VideoSinkCaps {
        VideoSinkCaps::FEED_ONLY
    }
    fn feed(&self, _au: &[u8], _pts_ns: u64, _flags: FeedFlags) -> anyhow::Result<()> {
        anyhow::bail!("decoder closed")
    }
    fn is_dead(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Mutex;

    use punktfunk_core::packet::{FLAG_SOF, USER_FLAG_RECOVERY_ANCHOR, USER_FLAG_RECOVERY_POINT};

    use crate::core::media::{AudioFormat, AudioSink, MediaClock, NotReady, Samples};
    use SinkResult::{Dead, Held, NeedKeyframe};

    /// What a fed frame answers here: no sink reports its decode time to the host.
    const PRESENTED: SinkResult = SinkResult::Presented { decode_us: None };

    const SIXTY: Mode = Mode::exact(1920, 1080, 60_000);
    const FRACTIONAL: Mode = Mode::exact(1920, 1080, 59_940);

    /// Hand-driven clock for deterministic mapping. Without it, sink reports no clock.
    #[derive(Default)]
    struct FakeClock {
        now: AtomicU64,
        /// Clock reads count [`Pacing::map`] calls — observable form of once-per-picture invariant.
        reads: AtomicU64,
    }

    impl FakeClock {
        fn set(&self, ns: u64) {
            self.now.store(ns, Ordering::Relaxed);
        }
        fn maps(&self) -> u64 {
            self.reads.load(Ordering::Relaxed)
        }
    }

    impl MediaClock for FakeClock {
        fn now_ns(&self) -> u64 {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.now.load(Ordering::Relaxed)
        }
    }

    /// An audio plane that only exists: the stage reads its presence and its lead.
    struct FakePlane;

    impl AudioSink for FakePlane {
        fn name(&self) -> &'static str {
            "fake-plane"
        }
        fn format(&self) -> AudioFormat {
            AudioFormat::Opus { channels: 2 }
        }
        fn feed(&self, _samples: Samples<'_>, _host_pts_ns: u64) -> anyhow::Result<()> {
            Ok(())
        }
    }

    impl AudioPlane for FakePlane {
        fn lead_ms(&self) -> i64 {
            0
        }
        fn run_keepalive(&self, _stop: &AtomicBool, _route: &'static str) {}
    }

    /// Test decoder. Takes pieces, accepts/refuses per test config, reports depth, records stamps.
    struct FakeSink {
        depth: Cell<Option<u32>>,
        refuse: bool,
        /// Fail every feed with a real decode error (not [`NotReady`]) while set.
        broken: Arc<AtomicBool>,
        clock: Arc<FakeClock>,
        /// Whether the sink offers its clock; without one Smoothness falls back to Latency.
        clocked: bool,
        intra_only: bool,
        plane_paced: bool,
        plane: Option<Arc<dyn AudioPlane>>,
    }

    impl Default for FakeSink {
        fn default() -> Self {
            Self {
                depth: Cell::new(None),
                refuse: false,
                broken: Arc::new(AtomicBool::new(false)),
                clock: Arc::new(FakeClock::default()),
                clocked: true,
                intra_only: false,
                plane_paced: false,
                plane: None,
            }
        }
    }

    // `Cell` is `!Sync`; the trait wants `Send` only and the test never shares it.
    impl VideoSink for FakeSink {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn caps(&self) -> VideoSinkCaps {
            VideoSinkCaps {
                pts: true,
                partial_au: true,
                intra_only: self.intra_only,
                plane_paced: self.plane_paced,
                ..VideoSinkCaps::FEED_ONLY
            }
        }
        fn feed(&self, _au: &[u8], _pts_ns: u64, _flags: FeedFlags) -> anyhow::Result<()> {
            if self.refuse {
                return Err(NotReady.into());
            }
            if self.broken.load(Ordering::Relaxed) {
                anyhow::bail!("decode error");
            }
            Ok(())
        }
        fn queue_depth(&self) -> Option<u32> {
            self.depth.get()
        }
        fn clock(&self) -> Option<&dyn MediaClock> {
            self.clocked
                .then_some(self.clock.as_ref() as &dyn MediaClock)
        }
        fn audio_plane(&self) -> Option<Arc<dyn AudioPlane>> {
            self.plane.clone()
        }
    }

    /// Stage + references test needs after handing the sink over.
    struct Harness {
        stage: VideoStage,
        clock: Arc<FakeClock>,
        fed: Arc<Mutex<Vec<u64>>>,
    }

    /// Distinct stamps in feed order. Slice-progressive pieces collapse to one mapping.
    impl Harness {
        fn distinct_stamps(&self) -> Vec<u64> {
            let fed = self.fed.lock().expect("fed");
            let mut out: Vec<u64> = Vec::new();
            for &s in fed.iter() {
                if out.last() != Some(&s) {
                    out.push(s);
                }
            }
            out
        }
    }

    fn stage(depth: Option<u32>) -> VideoStage {
        harness_on(FakeSink {
            depth: Cell::new(depth),
            ..FakeSink::default()
        })
        .stage
    }

    fn stage_on(sink: FakeSink) -> VideoStage {
        harness_on(sink).stage
    }

    fn harness() -> Harness {
        harness_on(FakeSink::default())
    }

    fn harness_on(sink: FakeSink) -> Harness {
        harness_with(sink, PresentPriority::Latency)
    }

    fn harness_with(sink: FakeSink, present_priority: PresentPriority) -> Harness {
        harness_at(SIXTY, sink, present_priority)
    }

    fn harness_at(mode: Mode, sink: FakeSink, present_priority: PresentPriority) -> Harness {
        let clock = Arc::clone(&sink.clock);
        // Recorder outlives the boxed sink; kept as Arc before sink transfer.
        let fed = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::clone(&fed);
        let sink = RecordingSink {
            inner: sink,
            recorder,
        };
        let stage = VideoStage::new(
            Box::new(sink),
            Arc::new(StreamStats::default()),
            &SinkConfig {
                mode,
                present_priority,
                report_decode_latency: false,
            },
        );
        Harness { stage, clock, fed }
    }

    /// Wraps `FakeSink` to keep a handle on stamps post-ownership transfer.
    struct RecordingSink {
        inner: FakeSink,
        recorder: Arc<Mutex<Vec<u64>>>,
    }

    impl VideoSink for RecordingSink {
        fn name(&self) -> &'static str {
            self.inner.name()
        }
        fn caps(&self) -> VideoSinkCaps {
            self.inner.caps()
        }
        fn feed(&self, au: &[u8], pts_ns: u64, flags: FeedFlags) -> anyhow::Result<()> {
            self.inner.feed(au, pts_ns, flags)?;
            self.recorder.lock().expect("fed").push(pts_ns);
            Ok(())
        }
        fn queue_depth(&self) -> Option<u32> {
            self.inner.queue_depth()
        }
        fn clock(&self) -> Option<&dyn MediaClock> {
            self.inner.clock()
        }
        fn audio_plane(&self) -> Option<Arc<dyn AudioPlane>> {
            self.inner.audio_plane()
        }
        fn is_dead(&self) -> bool {
            self.inner.is_dead()
        }
    }

    fn frame(
        index: u32,
        part: Option<(bool, bool, u32)>,
        reanchor: bool,
        loss: bool,
    ) -> WireFrame<'static> {
        WireFrame {
            data: &[0u8; 4],
            pts_ns: u64::from(index) * 16_666_667,
            index,
            part: part.map(|(first, last, offset)| punktfunk_core::session::FramePart {
                offset,
                first,
                last,
            }),
            flags: if reanchor {
                USER_FLAG_RECOVERY_ANCHOR
            } else {
                0
            },
            gap: u32::from(loss),
            feed: FeedFlags::default(),
        }
    }

    /// A bridge that asks one AU ahead of every resume.
    struct OneBridge;

    impl ResumeBridge for OneBridge {
        fn note_fed(&mut self, _au: &[u8], _index: u32) {}
        fn bridges(&mut self, _au: &[u8], _index: u32) -> Vec<Vec<u8>> {
            vec![vec![0; 4]]
        }
    }

    /// The AU that resumes the decoder goes in behind what the bridge asks, stamped after it.
    #[test]
    fn a_resuming_au_is_fed_behind_its_bridge() {
        let mut h = harness();
        h.stage = h.stage.with_bridge(Box::new(OneBridge));
        assert_eq!(h.stage.submit(&frame(112, None, false, true)), Held);
        let result = h.stage.submit(&frame(120, None, true, false));
        assert_eq!(result, PRESENTED);
        let fed = h.fed.lock().expect("fed");
        assert_eq!(fed.len(), 2, "one bridge, then the anchor");
        assert!(fed[0] < fed[1]);
    }

    /// The bridge recodes what the decoder is about to get and nothing a hold keeps back, and is
    /// told of the bytes that went in.
    #[test]
    fn only_a_fed_au_is_recoded() {
        type Calls = Vec<(&'static str, Vec<u8>)>;
        struct Recoder(Arc<Mutex<Calls>>);
        impl ResumeBridge for Recoder {
            fn recode(&mut self, au: &[u8]) -> Option<Vec<u8>> {
                self.0.lock().expect("calls").push(("recode", au.to_vec()));
                Some(vec![7])
            }
            fn note_fed(&mut self, au: &[u8], _index: u32) {
                self.0.lock().expect("calls").push(("fed", au.to_vec()));
            }
            fn bridges(&mut self, au: &[u8], _index: u32) -> Vec<Vec<u8>> {
                self.0.lock().expect("calls").push(("bridges", au.to_vec()));
                Vec::new()
            }
        }
        let mut h = harness();
        let calls = Arc::new(Mutex::new(Vec::new()));
        h.stage = h.stage.with_bridge(Box::new(Recoder(Arc::clone(&calls))));
        assert_eq!(h.stage.submit(&frame(112, None, false, true)), Held);
        assert!(calls.lock().expect("calls").is_empty());
        assert_eq!(h.stage.submit(&frame(120, None, true, false)), PRESENTED);
        let calls = calls.lock().expect("calls").clone();
        let order: Vec<_> = calls.iter().map(|(call, _)| *call).collect();
        assert_eq!(order, ["recode", "bridges", "fed"]);
        assert!(calls[1..].iter().all(|(_, au)| *au == [7]));
    }

    /// A closed stage answers `Dead`; the sink that replaces it takes the next frame, mapped
    /// on its own clock rather than the old decoder's.
    #[test]
    fn a_replaced_sink_takes_the_next_frame_on_its_own_clock() {
        let mut h = harness();
        h.clock.set(5_000_000_000);
        assert_eq!(h.stage.submit(&frame(1, None, true, false)), PRESENTED);
        h.stage.close_sink();
        assert_eq!(h.stage.submit(&frame(2, None, true, false)), Dead);

        let sink = FakeSink::default();
        sink.clock.set(1_000);
        let fed = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::clone(&fed);
        h.stage.replace_sink(Box::new(RecordingSink {
            inner: sink,
            recorder,
        }));
        assert_eq!(h.stage.submit(&frame(3, None, true, false)), PRESENTED);
        assert_eq!(
            h.fed.lock().expect("fed").len(),
            1,
            "the old decoder took nothing more"
        );
        let stamps = fed.lock().expect("fed").clone();
        assert_eq!(stamps.len(), 1);
        assert!(
            stamps[0] < 1_000_000_000,
            "stamped on the new clock: {}",
            stamps[0]
        );
    }

    /// A decoder whose queue depth is the number of AUs fed to it so far.
    #[derive(Default)]
    struct CountingSink(std::sync::atomic::AtomicU32);

    impl VideoSink for CountingSink {
        fn name(&self) -> &'static str {
            "counting"
        }
        fn caps(&self) -> VideoSinkCaps {
            VideoSinkCaps::FEED_ONLY
        }
        fn feed(&self, _au: &[u8], _pts_ns: u64, _flags: FeedFlags) -> anyhow::Result<()> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        fn queue_depth(&self) -> Option<u32> {
            Some(self.0.load(Ordering::Relaxed))
        }
    }

    /// The backlog is sampled behind the feed of the same delivery, never ahead of it.
    #[test]
    fn the_backlog_is_sampled_after_the_feed() {
        let mut s = VideoStage::new(
            Box::new(CountingSink::default()),
            Arc::new(StreamStats::default()),
            &SinkConfig {
                mode: SIXTY,
                present_priority: PresentPriority::Latency,
                report_decode_latency: false,
            },
        );
        assert_eq!(s.submit(&frame(1, None, true, false)), PRESENTED);
        assert_eq!(s.backlog_depth(), Some(1));
    }

    /// The sampler feeds the heartbeat and steers nothing: a deep queue only updates the reading,
    /// and a backend with no queue still reports `None` rather than an empty one.
    #[test]
    fn the_backlog_sampler_only_reports() {
        let mut s = stage(Some(64));
        assert_eq!(s.backlog_depth(), None, "nothing sampled yet");
        s.sample_backlog();
        assert_eq!(s.backlog_depth(), Some(64));
        assert!(!s.holding(), "a deep queue does not freeze the feed");
        assert_eq!(s.submit(&frame(1, None, true, false)), PRESENTED);

        let mut none = stage(None);
        none.sample_backlog();
        assert_eq!(none.backlog_depth(), None, "no queue is not an empty queue");
    }

    /// A lost frame withholds every AU behind it until the host's anchor: none of them reaches
    /// the decoder, and none asks for a keyframe. Core asks, from the gap it was told of.
    #[test]
    fn a_loss_withholds_until_the_anchor() {
        let mut s = stage(None);
        for index in 1..40 {
            assert_eq!(
                s.submit(&frame(index, None, false, index == 1)),
                Held,
                "frame {index} reached the decoder or asked for a keyframe"
            );
        }
        assert!(s.holding());
        assert_eq!(s.submit(&frame(40, None, true, false)), PRESENTED);
        assert!(!s.holding());
    }

    /// A strict decoder stays withheld through a refresh wave and asks for the keyframe instead.
    #[test]
    fn a_wave_is_withheld_and_asks_for_a_keyframe() {
        let mut s = stage(None);
        assert_eq!(s.submit(&frame(1, None, false, true)), Held);
        let start = WireFrame {
            flags: USER_FLAG_RECOVERY_POINT,
            ..frame(2, None, false, false)
        };
        assert_eq!(s.submit(&start), NeedKeyframe);
        assert_eq!(s.submit(&frame(3, None, false, false)), NeedKeyframe);
        let idr = WireFrame {
            flags: u32::from(FLAG_SOF),
            ..frame(4, None, false, false)
        };
        assert_eq!(s.submit(&idr), PRESENTED);
        assert!(!s.holding());
    }

    /// Resuming keyframe is fed whole across its pieces without re-arming the hold.
    #[test]
    fn the_resume_keyframe_keeps_its_au_open() {
        let mut s = stage(None);
        assert_eq!(s.submit(&frame(1, None, false, true)), Held);
        assert!(s.holding());
        let before = s.frames();
        assert_eq!(
            s.submit(&frame(2, Some((true, false, 0)), true, false)),
            PRESENTED
        );
        assert!(!s.holding());
        assert_eq!(
            s.submit(&frame(2, Some((false, true, 4)), true, false)),
            PRESENTED
        );
        assert_eq!(s.frames(), before + 1, "two pieces, one picture");
        assert_eq!(s.submit(&frame(3, None, false, false)), PRESENTED);
        assert!(
            !s.holding(),
            "the next AU must not read the resumed one as lost"
        );
    }

    /// A refused resume frame is lost to the decoder: the hold stands, a keyframe is asked for,
    /// and the P-frames behind it stay off a decoder that never got their reference.
    #[test]
    fn a_refused_resume_frame_rearms_the_hold() {
        let broken = Arc::new(AtomicBool::new(false));
        let mut s = stage_on(FakeSink {
            broken: Arc::clone(&broken),
            ..FakeSink::default()
        });
        assert_eq!(s.submit(&frame(1, None, false, true)), Held);
        broken.store(true, Ordering::Relaxed);
        assert_eq!(s.submit(&frame(2, None, true, false)), NeedKeyframe);
        assert!(s.holding(), "a refused resume frame re-arms the hold");
        broken.store(false, Ordering::Relaxed);
        assert_ne!(
            s.submit(&frame(3, None, false, false)),
            PRESENTED,
            "a P-frame after the refused keyframe is skipped, not fed"
        );
        assert_eq!(s.submit(&frame(4, None, true, false)), PRESENTED);
        assert!(!s.holding());
    }

    /// A loss right after the frame that lifted the last one withholds again at once.
    #[test]
    fn a_loss_after_the_lift_withholds_at_once() {
        let mut s = stage(None);
        assert_eq!(s.submit(&frame(1, None, false, true)), Held);
        assert_eq!(s.submit(&frame(2, None, true, false)), PRESENTED);
        assert_eq!(s.submit(&frame(3, None, false, true)), Held);
        assert!(s.holding());
    }

    /// Only decoded pictures increment `frames`. Held and refused deliveries don't.
    #[test]
    fn only_a_fed_picture_counts() {
        let mut s = stage(None);
        assert_eq!(s.submit(&frame(1, None, false, true)), Held);
        assert_eq!(s.frames(), 0, "held on arrival");
        assert_eq!(s.submit(&frame(2, None, true, false)), PRESENTED);
        assert_eq!(s.frames(), 1);

        let mut r = stage_on(FakeSink {
            refuse: true,
            ..FakeSink::default()
        });
        assert_eq!(r.submit(&frame(1, None, false, false)), NeedKeyframe);
        assert_eq!(r.submit(&frame(2, None, false, false)), NeedKeyframe);
        assert_eq!(r.frames(), 0, "refused twice");
    }

    /// Picture maps once per arrival, regardless of piece count. Pinned control-flow invariant.
    #[test]
    fn a_picture_maps_exactly_once_however_many_pieces_it_has() {
        let h = &mut harness();
        for (i, index) in (1u32..=4).enumerate() {
            h.clock.set(i as u64 * 16_666_667);
            for piece in 0..3u32 {
                let part = Some((piece == 0, piece == 2, piece * 4));
                assert_eq!(
                    h.stage.submit(&frame(index, part, index == 1, false)),
                    PRESENTED
                );
            }
        }
        assert_eq!(h.stage.frames(), 4);
        assert_eq!(h.stage.parts_fed(), 8, "two non-final pieces per picture");
        assert_eq!(h.clock.maps(), 4, "one mapping per picture, not per piece");
        assert_eq!(
            h.distinct_stamps().len(),
            4,
            "every piece of an AU shares its stamp"
        );
    }

    /// Abandoned AU stamps don't leak to next picture. Discarded remainder doesn't re-map.
    #[test]
    fn an_abandoned_au_maps_once_and_leaves_no_stamp_behind() {
        let h = &mut harness();
        assert_eq!(
            h.stage
                .submit(&frame(1, Some((true, false, 0)), true, false)),
            PRESENTED
        );
        // Wrong offset kills AU; successors are discarded.
        assert_eq!(
            h.stage
                .submit(&frame(1, Some((false, false, 99)), false, false)),
            Held
        );
        assert_eq!(
            h.stage
                .submit(&frame(1, Some((false, true, 8)), false, false)),
            Held
        );
        assert_eq!(h.clock.maps(), 1, "the abandoned remainder never re-maps");

        h.clock.set(16_666_667);
        // Next AU reports loss; needs reanchor to feed (decoder has truncated input).
        assert_eq!(
            h.stage
                .submit(&frame(2, Some((true, true, 0)), true, false)),
            PRESENTED
        );
        assert_eq!(h.clock.maps(), 2, "the new picture maps for itself");
        let stamps = h.distinct_stamps();
        assert_eq!(stamps.len(), 2);
        assert!(
            stamps[1] > stamps[0],
            "the new picture did not reuse the dead AU's stamp"
        );
    }

    /// Held frames don't map. Reanchor resets timeline, doesn't continue pre-hold mapping.
    #[test]
    fn a_held_stretch_maps_nothing_and_the_reanchor_resets_the_timeline() {
        let h = &mut harness();
        assert_eq!(h.stage.submit(&frame(1, None, true, false)), PRESENTED);
        assert_eq!(h.clock.maps(), 1);
        assert_eq!(h.stage.submit(&frame(2, None, false, true)), Held);
        for index in 3..20 {
            h.clock.set(u64::from(index) * 16_666_667);
            assert_ne!(h.stage.submit(&frame(index, None, false, false)), PRESENTED);
        }
        assert_eq!(h.clock.maps(), 1, "nothing mapped while frozen");

        let before = h.stage.pacing_health().reanchors;
        h.clock.set(20 * 16_666_667);
        assert_eq!(h.stage.submit(&frame(20, None, true, false)), PRESENTED);
        assert_eq!(h.clock.maps(), 2);
        assert!(
            h.stage.pacing_health().reanchors > before,
            "the resume re-anchored the mapping"
        );
    }

    /// Timestamps are monotonic across holds. No flush means pre-hold timestamps are live.
    #[test]
    fn stamps_are_monotonic_across_a_hold() {
        let h = &mut harness();
        for index in 1..6u32 {
            h.clock.set(u64::from(index) * 16_666_667);
            let _ = h.stage.submit(&frame(index, None, index == 1, false));
        }
        assert_eq!(h.stage.submit(&frame(6, None, false, true)), Held);
        // The host's capture clock jumps backwards on the re-anchor; the player clock does not.
        h.clock.set(6 * 16_666_667);
        let _ = h.stage.submit(&WireFrame {
            pts_ns: 0,
            ..frame(6, None, true, false)
        });
        let stamps = h.distinct_stamps();
        assert!(
            stamps.windows(2).all(|w| w[1] >= w[0]),
            "stamps went backwards: {stamps:?}"
        );
    }

    /// Smoothness needs a decoder clock. With one, the budget becomes real lead; without, Latency.
    #[test]
    fn smoothness_needs_a_clock_and_then_adds_its_budget() {
        let budget = PresentPriority::Smooth { buffer: 2 };
        let bare = harness_with(
            FakeSink {
                clocked: false,
                ..FakeSink::default()
            },
            budget,
        );
        let paced = harness_with(FakeSink::default(), budget);
        let cushion = |mut h: Harness| {
            h.stage.submit(&frame(1, None, true, false));
            h.stage.pacing_health().cushion_ns
        };
        let (bare, paced) = (cushion(bare), cushion(paced));
        assert!(
            paced > bare,
            "the clocked stage reserved the budget: {paced} vs {bare}"
        );
        assert!(
            paced - bare >= 16_666_666,
            "the second frame is a stream period of extra lead"
        );
    }

    /// A one-frame budget is the adaptive cushion alone: no whole period on top of it.
    #[test]
    fn a_one_frame_budget_adds_no_period() {
        let cushion = |budget| {
            let mut h = harness_with(FakeSink::default(), budget);
            h.stage.submit(&frame(1, None, true, false));
            h.stage.pacing_health().cushion_ns
        };
        let latency = cushion(PresentPriority::Latency);
        assert_eq!(cushion(PresentPriority::Smooth { buffer: 1 }), latency);
    }

    /// A decoder that paces on its audio plane paces nothing without one: Smoothness needs the
    /// plane there, and then adds its budget.
    #[test]
    fn smoothness_on_a_plane_paced_sink_needs_its_plane() {
        let budget = PresentPriority::Smooth { buffer: 2 };
        let bare = harness_with(
            FakeSink {
                plane_paced: true,
                ..FakeSink::default()
            },
            budget,
        );
        let paced = harness_with(
            FakeSink {
                plane_paced: true,
                plane: Some(Arc::new(FakePlane)),
                ..FakeSink::default()
            },
            budget,
        );
        let cushion = |mut h: Harness| {
            h.stage.submit(&frame(1, None, true, false));
            h.stage.pacing_health().cushion_ns
        };
        let (bare, paced) = (cushion(bare), cushion(paced));
        assert!(
            paced > bare,
            "the plane-backed stage reserved the budget: {paced} vs {bare}"
        );
        assert!(
            paced - bare >= 2 * 16_666_666,
            "two stream periods of extra lead"
        );
    }

    /// A stage that lines `buffer` frames of Smoothness up on slots of the stream's period.
    fn harness_on_slots(mode: Mode, buffer: u8) -> Harness {
        let sink = FakeSink {
            plane_paced: true,
            plane: Some(Arc::new(FakePlane)),
            ..FakeSink::default()
        };
        harness_at(mode, sink, PresentPriority::Smooth { buffer })
    }

    /// One Smoothness frame lasts one period of the stream's exact rate.
    #[test]
    fn a_smoothness_frame_lasts_one_exact_period() {
        for (mode, period_ns) in [(FRACTIONAL, 16_683_350), (SIXTY, 16_666_667)] {
            let cushion = |buffer| {
                let h = harness_on_slots(mode, buffer);
                h.stage.pacing_health().cushion_ns
            };
            assert_eq!(cushion(2) - cushion(1), period_ns, "{mode:?}");
        }
    }

    /// Every picture of a steady stream gets the slot after its predecessor's for 20 s, on a
    /// stage opened at the stream's rate or moved to it. Paced at 60 Hz, a 59.94 Hz stream
    /// skips a slot about every 17 s: one stamp then steps two periods.
    #[test]
    fn a_fractional_rate_skips_no_slot() {
        for (open, live) in [
            (SIXTY, SIXTY),
            (FRACTIONAL, FRACTIONAL),
            (SIXTY, FRACTIONAL),
            (FRACTIONAL, SIXTY),
        ] {
            let mut h = harness_on_slots(open, 2);
            if live != open {
                h.stage.set_mode(live, false);
            }
            for index in 0..1_200 {
                let pts_ns = u64::from(index) * millihz_period_ns(live.millihz());
                h.clock.set(pts_ns);
                let picture = WireFrame {
                    pts_ns,
                    ..frame(index, None, index == 0, false)
                };
                assert_eq!(h.stage.submit(&picture), PRESENTED);
            }
            let longest = h.stage.take_cadence_trace().assigned.max_ns;
            assert_eq!(longest, 17_000_000, "opened at {open:?}, live {live:?}");
        }
    }

    /// An intra-only sink never holds for a re-anchor: the frame after a loss decodes alone.
    #[test]
    fn intra_only_frames_are_their_own_anchors() {
        let mut h = harness_on(FakeSink {
            intra_only: true,
            ..FakeSink::default()
        });
        assert_eq!(h.stage.submit(&frame(1, None, true, false)), PRESENTED);
        assert_eq!(h.stage.submit(&frame(2, None, false, true)), PRESENTED);
        assert!(!h.stage.holding());
    }
}
