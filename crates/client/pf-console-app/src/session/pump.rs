//! The threads that drain the transport into the pipeline: access units into the video stage,
//! packets into the audio stage. Everything wire-shaped lives here and nothing else — what a
//! delivery MEANS is the stages' business.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use punktfunk_core::client::{AudioPacket, NativeClient};
use punktfunk_core::config::Mode;
use punktfunk_core::session::Frame;
use punktfunk_core::PunktfunkError;

use crate::core::media::{FeedFlags, VideoSink};
use crate::session::stage::{SinkResult, VideoStage, WireFrame};
use crate::session::timeline::{CadenceTrace, Deltas};
use crate::session::StreamStats;

/// Longest a `next_frame` call parks before the loop re-checks `stop`.
const FRAME_WAIT: Duration = Duration::from_millis(500);
/// Pump liveness check cadence; refreshes overlay backlog and logs "nothing arriving".
const HEARTBEAT: Duration = Duration::from_secs(2);
/// Cadence for verbose heartbeat detail logging (trend line).
const VIDEO_LOG_INTERVAL: Duration = Duration::from_secs(15);

/// Now on the clock `Frame::pts_ns` is stamped against — Unix-epoch ns, `CLOCK_REALTIME` — which
/// is what core's HUD differences a capture time with. A monotonic stamp would read as nonsense.
fn realtime_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

/// A stamp that fires once per `interval` and re-arms itself.
struct Tick {
    interval: Duration,
    last: Instant,
}

impl Tick {
    fn new(interval: Duration) -> Self {
        Self {
            interval,
            last: Instant::now(),
        }
    }

    /// Elapsed span when due; allows reporting actual window coverage vs. nominal interval.
    fn due(&mut self) -> Option<Duration> {
        let elapsed = self.last.elapsed();
        if elapsed < self.interval {
            return None;
        }
        self.last = Instant::now();
        Some(elapsed)
    }
}

/// Opens a decoder for the stream's format as core reports it now, with the frame that starts
/// it if opening pulled one. The old decoder is closed before this runs.
pub type Reopen = Box<
    dyn FnMut(&NativeClient, &AtomicBool) -> Result<(Box<dyn VideoSink>, Option<Frame>)> + Send,
>;

/// How the pipeline answers a frame that needs a new decoder.
pub enum Reformat {
    /// Open it on the video thread; the pump goes on with the new decoder.
    Reopen(Reopen),
    /// End the pump and leave the frame here, for the code that rebuilds the decoder and starts
    /// the next pump with it.
    HandOver(Arc<Mutex<Option<Frame>>>),
}

/// Drives the video thread: transport → [`VideoStage`], plus the counters, the reports core's
/// loss recovery runs on, and the HDR side-channel that rides the same loop.
pub struct VideoPump {
    client: Arc<NativeClient>,
    stage: VideoStage,
    reformat: Reformat,
    stats: Arc<StreamStats>,
    /// Core's shared HUD, held rather than fetched per frame. Its endpoint is the submit to the
    /// decoder: where nothing past that call is observable, the capture-to-decoded figure is a
    /// lower bound on glass latency.
    hud: Arc<punktfunk_core::hud::Stats>,
    /// Whether to drain host HDR metadata (false for SDR or H.264).
    is_hdr: bool,
    /// True when real audio rides the decoder's audio plane; false when the plane only primes,
    /// or there is none.
    audio_rides_plane: bool,
    /// The AU core refused last: its later pieces are dropped with its head.
    refused: Option<u32>,
    /// The picture mode core reported at the last delivery: what the open decoder runs at.
    mode: Mode,
    heartbeat: Tick,
    video_log: Tick,
    /// Session totals as of the last heartbeat, so the line can report this window's change.
    last_dropped: u64,
    last_holds: u64,
    last_held: Duration,
}

impl VideoPump {
    pub fn new(
        client: Arc<NativeClient>,
        stage: VideoStage,
        reformat: Reformat,
        stats: Arc<StreamStats>,
        is_hdr: bool,
        audio_rides_plane: bool,
    ) -> Self {
        let last_dropped = client.frames_dropped();
        // 0 is a real slack reading, so the sentinel goes in before the first heartbeat, or the
        // overlay shows `slack +0.0 ms` until one arrives.
        stats.pacing_min_slack_us.store(i32::MIN, Ordering::Relaxed);
        let hud = client.hud_shared();
        Self {
            stage,
            reformat,
            stats,
            hud,
            is_hdr,
            audio_rides_plane,
            refused: None,
            mode: client.picture_mode(),
            client,
            heartbeat: Tick::new(HEARTBEAT),
            video_log: Tick::new(VIDEO_LOG_INTERVAL),
            // Read at the start: the first window covers the pump's own run, not every drop the
            // host made while the decoder was still opening.
            last_dropped,
            last_holds: 0,
            last_held: Duration::ZERO,
        }
    }

    /// The video thread's body: feed `first`, then pump until `stop`, a closed session, or a frame
    /// handed over for a new decoder. The decoder was opened for `first`, so it starts it even
    /// when it announces a new format: asking for another decoder there never ends.
    pub fn run(mut self, first: Option<Frame>, stop: &AtomicBool) {
        if let Some(frame) = first {
            self.on_frame(&frame);
        }
        let mut ended = false;
        while !ended && !stop.load(Ordering::Relaxed) {
            match self.client.next_frame(FRAME_WAIT) {
                Ok(frame) => ended = !self.deliver(frame, stop),
                // The same heartbeat as the frame path: an idle stretch still closes its windows.
                Err(PunktfunkError::NoFrame) => self.heartbeat(true),
                // A teardown the user asked for reaches both pumps as `Closed`; not an error.
                Err(PunktfunkError::Closed) => {
                    tracing::info!("video pump ending: session closed");
                    break;
                }
                Err(e) => {
                    tracing::error!("video pump: {e:#}");
                    break;
                }
            }
            self.forward_hdr_meta();
            // The connector matches each 0xCF timing to its frame for the overlay. Drained here
            // so the bounded plane never fills.
            while self.client.next_host_timing(Duration::ZERO).is_ok() {}
        }
        // This decoder reports no more: a freeze left up would ask for a keyframe every half
        // second through the rebuild.
        self.client.recovery_reset();
    }

    /// Feed `frame`, after moving the decoder to the stream's mode. `false` ends the pump: the
    /// frame was handed over for a new decoder.
    fn deliver(&mut self, frame: Frame, stop: &AtomicBool) -> bool {
        // Core points `picture_mode()` at a delivered switch before that switch's first frame
        // arrives.
        let live = self.client.picture_mode();
        let step = mode_step(self.mode, live, frame.new_format.is_some());
        self.mode = live;
        let frame = if step.reopen {
            match self.reformat(frame, stop) {
                Some(frame) => frame,
                None => return false,
            }
        } else {
            frame
        };
        if step.repace {
            self.stage.set_mode(live, self.audio_rides_plane);
        }
        self.on_frame(&frame);
        true
    }

    /// The stream needs a new decoder from `frame` on. Returns the frame that starts it, or
    /// `None` when the frame was handed over. A failed open leaves the stage closed, which ends
    /// the session on that frame.
    fn reformat(&mut self, frame: Frame, stop: &AtomicBool) -> Option<Frame> {
        let open = match &mut self.reformat {
            Reformat::HandOver(slot) => {
                tracing::info!("video pump ending: the host changed the stream format");
                *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(frame);
                return None;
            }
            Reformat::Reopen(open) => open,
        };
        tracing::info!("video: the host changed the stream format — reopening the decoder");
        // Closed first, so the new decoder opens with the old one's memory free.
        self.stage.close_sink();
        self.client.recovery_reset();
        match open(&self.client, stop) {
            Ok((sink, first)) => {
                self.stage.replace_sink(sink);
                Some(first.unwrap_or(frame))
            }
            Err(e) => {
                tracing::error!("video decoder did not reopen: {e:#}");
                Some(frame)
            }
        }
    }

    /// Pictures the decoder took this session: the heartbeat log's figure.
    fn frames(&self) -> u64 {
        self.stage.frames()
    }

    fn on_frame(&mut self, frame: &Frame) {
        // Core hears of each AU once, on its head: slice-progressive pieces repeat the index. It
        // asks the host to repair a gap, and refuses an AU that arrives behind a newer one.
        let arrival = frame.part.is_none_or(|part| part.first).then(|| {
            self.client
                .recovery_on_au(frame.frame_index, frame.complete, 0)
        });
        if let Some(arrival) = arrival {
            self.refused = (!arrival.admit).then_some(frame.frame_index);
            if !arrival.admit {
                tracing::info!(
                    "late frame {} dropped: a newer one came first",
                    frame.frame_index
                );
            }
        }
        if self.refused == Some(frame.frame_index) {
            return;
        }
        let gap = arrival.map_or(0, |arrival| arrival.gap);
        if gap > 0 {
            tracing::warn!("loss: {gap} frame(s) ahead of frame {}", frame.frame_index);
        }
        // Everything wire-shaped, and nothing else: whether this delivery is decodable at all,
        // and how one AU's pieces fit together, is the stage's bookkeeping.
        let wire = WireFrame {
            data: &frame.data,
            pts_ns: frame.pts_ns,
            index: frame.frame_index,
            part: frame.part,
            flags: frame.flags,
            gap,
            feed: FeedFlags {
                chunk_aligned: frame.flags & punktfunk_core::packet::USER_FLAG_CHUNK_ALIGNED != 0,
                complete: frame.complete,
                host_pts_ns: frame.pts_ns,
            },
        };
        match self.stage.submit(&wire) {
            SinkResult::Presented { decode_us } => {
                if let Some(us) = decode_us {
                    self.client.report_decode_us(us);
                }
                // Once per picture: a slice-progressive piece is not a frame.
                if frame.part.is_none_or(|part| part.last) {
                    let decoded_ns = realtime_ns();
                    self.hud.note_decoded(frame.pts_ns, decoded_ns);
                    // A sink that only queues in `feed` has no picture out to report.
                    if self.stage.times_decode() {
                        self.client
                            .report_picture_out(frame.frame_index, decoded_ns);
                    }
                    self.client
                        .recovery_on_decoded(self.stage.decoded(frame.flags));
                }
                if self.stage.keyframe_due() {
                    self.ask_keyframe();
                }
            }
            SinkResult::Held => {}
            SinkResult::NeedKeyframe => self.ask_keyframe(),
            // Nothing in this loop can revive the decoder, so the session ends here.
            SinkResult::Dead => {
                // Once, not per frame: the stage answers `Dead` to every delivery until the stream
                // loop notices.
                if !self.stats.decoder_dead.swap(true, Ordering::Relaxed) {
                    tracing::error!("decoder failed for good — ending the session");
                }
            }
        }
        // After the feed: the heartbeat's lines would otherwise delay the frame's release to the
        // decoder.
        self.heartbeat(false);
    }

    /// Core spaces the asks.
    fn ask_keyframe(&self) {
        if let Err(e) = self.client.request_keyframe() {
            tracing::warn!("request_keyframe: {e:#}");
        }
    }

    /// Close the measurement window: take-and-re-arm all figures and difference all session
    /// counters in one place. Dropping the return resets the accumulators.
    fn close_window(&mut self) -> WindowFigures {
        let dropped = self.client.frames_dropped();
        let (holds, held) = self.stage.hold_totals();
        let figures = WindowFigures {
            dropped: dropped.saturating_sub(self.last_dropped),
            holds: holds.saturating_sub(self.last_holds),
            held: held.saturating_sub(self.last_held),
            // A minimum rather than a mean, so one bad frame stays visible.
            min_slack_us: self.stage.take_pacing_slack_us(),
            cadence: self.stage.take_cadence_trace(),
        };
        self.last_dropped = dropped;
        self.last_holds = holds;
        self.last_held = held;
        figures
    }

    /// Refresh the overlay's figures; log pump state on a slower cadence. Closes the window
    /// either way, so the next one starts clean. Backlog is the sampler's last reading.
    fn heartbeat(&mut self, idle: bool) {
        let Some(window) = self.heartbeat.due() else {
            return;
        };
        if idle {
            // "Nothing is arriving at all", a different fault from "arriving but not presenting".
            tracing::info!("video: {} frames (idle)", self.frames());
        }
        // Latched for the feed path, so it reads a field rather than an atomic per AU.
        let overlay = self.stats.wants_diagnostics();
        // DEBUG runs on real deploys; the latch makes the `timed`-gated figures populate.
        let tracing_stats = tracing::enabled!(tracing::Level::DEBUG);
        self.stage.set_diagnostics(overlay || tracing_stats);
        // The pacing lines print every heartbeat: each take-and-re-arm figure covers one window.
        let log_due = self.video_log.due().is_some() && tracing::enabled!(tracing::Level::TRACE);
        // Closed before the early return, so an unread heartbeat still resets the figures.
        let window_figures = self.close_window();
        if !overlay && !tracing_stats {
            return;
        }
        let WindowFigures {
            dropped: dropped_window,
            holds: holds_window,
            held: held_window,
            min_slack_us,
            cadence,
        } = window_figures;
        let backlog = self.stage.backlog_depth();
        let pacing = self.stage.pacing_health();
        let plane_lead = self.stage.audio_plane_lead_ms();
        // Differenced here: both halves in hand, one clock apart by construction.
        let av_offset = self
            .audio_rides_plane
            .then(|| plane_lead.map(|lead| lead - pacing.cushion_ns / 1_000_000))
            .flatten();
        self.stats
            .render_backlog
            .store(backlog.unwrap_or(-1), Ordering::Relaxed);
        self.stats.pacing_jitter_us.store(
            u32::try_from(pacing.jitter_ns.max(0) / 1_000).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
        self.stats
            .pacing_late
            .store(pacing.late_stamps, Ordering::Relaxed);
        self.stats.pacing_cushion_us.store(
            u32::try_from(pacing.cushion_ns.max(0) / 1_000).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
        self.stats
            .pacing_min_slack_us
            .store(min_slack_us.unwrap_or(i32::MIN), Ordering::Relaxed);
        let publish = |cell: &AtomicI32, ms: Option<i64>| {
            if let Some(ms) = ms {
                cell.store(i32::try_from(ms).unwrap_or(i32::MAX), Ordering::Relaxed);
            }
        };
        publish(&self.stats.audio_plane_lead_ms, plane_lead);
        publish(&self.stats.av_offset_ms, av_offset);
        // These are the overlay's figures. Three lines are at DEBUG as well, because the pacing
        // baseline has to be capturable off a normal deploy and is read as one window.
        if tracing_stats {
            // Neither counter measures on-glass cadence; the final submission includes the AU's
            // tail and the decoder call's waits.
            tracing::debug!(
                "pacing[{:.1}s]: late_stamp={}/{} late_submit={}/{} au_span={:.1}ms now(jitter={:.1}ms cushion={:.1}ms) reanchors={} av={} min_slack={} stamp_slack={}",
                window.as_secs_f32(),
                cadence.late_stamps,
                cadence.mapped,
                cadence.late_submissions,
                cadence.submissions,
                // Paired per picture: mapping to completed submission, the window's worst.
                f64::from(cadence.max_au_span_us) / 1000.0,
                pacing.jitter_ns as f64 / 1e6,
                pacing.cushion_ns as f64 / 1e6,
                pacing.reanchors,
                av_offset.map_or_else(|| "n/a".to_string(), |ms| format!("{ms}ms")),
                // Negative here while `jitter` stays healthy: a large AU finishing against a
                // deadline its first piece set.
                min_slack_us.map_or_else(
                    || "n/a".to_string(),
                    |us| format!("{:.1}ms", f64::from(us) / 1000.0)
                ),
                // How deep the arrival tail ran past the cushion — the figure that sizes one.
                cadence.min_stamp_slack_us.map_or_else(
                    || "n/a".to_string(),
                    |us| format!("{:.1}ms", f64::from(us) / 1000.0)
                ),
            );
            // The cadence the mapping was handed, what it produced, and what the decoder got.
            // `src` irregular with `out` matching it is the source; `out` irregular where `src`
            // is clean is ours. A gap or a repeat is an event, not a short frame.
            tracing::debug!(
                "cadence[{:.1}s]: src={} due={} assigned={} repeats={} regressions={} gaps={} grid_clamps={}",
                window.as_secs_f32(),
                fmt_deltas(&cadence.source),
                fmt_deltas(&cadence.due),
                fmt_deltas(&cadence.assigned),
                cadence.repeats,
                cadence.regressions,
                cadence.gaps,
                cadence.grid_clamps,
            );
            // Same window as the cadence line: a hold or a backlog says a gap was ours, and a
            // plane lead sagging towards zero is what a plane-paced decoder stops pacing on.
            // `backlog` and `plane_lead` are snapshots at this instant, not window figures.
            tracing::debug!(
                "feed[{:.1}s]: holds={} held={:.0}ms dropped={} now(backlog={} plane_lead={})",
                window.as_secs_f32(),
                holds_window,
                held_window.as_secs_f32() * 1000.0,
                dropped_window,
                backlog.map_or_else(|| "n/a".to_string(), |b| b.to_string()),
                plane_lead.map_or_else(|| "n/a".to_string(), |ms| format!("{ms}ms")),
            );
        }
        if log_due {
            tracing::trace!(
                "video: {} frames, parts={}",
                self.frames(),
                // 0 against `frames`: slice-progressive delivery never fired on this mode (core
                // sends early parts only for an AU spanning more than one FEC block).
                self.stage.parts_fed(),
            );
        }
    }

    /// Hands the decoder any per-content HDR mastering metadata the host has sent.
    fn forward_hdr_meta(&mut self) {
        if !self.is_hdr {
            return;
        }
        // Collapse startup/keyframe repeats to the newest value. Applying an older queued value
        // first can delay a genuine mastering change by several frames.
        let mut latest = None;
        while let Ok(meta) = self.client.next_hdr_meta(Duration::ZERO) {
            latest = Some(meta);
        }
        let Some(meta) = latest else {
            return;
        };
        tracing::info!(
            "HDR metadata received: primaries={:?} white={:?} max_dml={} min_dml={} max_cll={} max_fall={}",
            meta.display_primaries,
            meta.white_point,
            meta.max_display_mastering_luminance,
            meta.min_display_mastering_luminance,
            meta.max_cll,
            meta.max_fall,
        );
        if let Err(e) = self
            .stage
            .set_color_info(Some(&meta), self.client.video_format().color)
        {
            tracing::warn!("set_color_info: {e:#}");
        }
    }
}

/// What a delivery asks of the decoder, from the picture mode it runs at and the one core
/// reports now.
#[derive(Debug, PartialEq, Eq)]
struct ModeStep {
    /// A new decoder from this frame on: the format moved, or the picture's size did, which a
    /// decoder is opened for.
    reopen: bool,
    /// The host now delivers another exact rate: the open decoder is re-paced, since a refresh
    /// keeps the format.
    repace: bool,
}

fn mode_step(open: Mode, live: Mode, new_format: bool) -> ModeStep {
    ModeStep {
        reopen: new_format || (live.width, live.height) != (open.width, open.height),
        repace: live.millihz() != open.millihz(),
    }
}

/// One audio route's stage, as the audio pump drives it.
pub trait AudioFeed {
    /// The sink's name, for log lines.
    fn sink_name(&self) -> &'static str;
    /// Decode one packet into the sink.
    fn play(&mut self, seq: u32, pts_ns: u64, payload: &[u8]) -> Result<()>;
    /// No packet came for one protocol frame. A stage that conceals a quiet wire does it here.
    fn quiet(&mut self) -> Result<()> {
        Ok(())
    }
    /// The stage's figures for the audio line, every ~15 s: depth, underruns, level.
    fn status(&mut self) -> String;
    /// Whether the speakers stay silent: the player's mute or the host's. Called on every pull.
    fn set_muted(&mut self, muted: bool);
}

/// One protocol frame: how long the audio pump parks on an empty plane, so a quiet wire is
/// judged on the wire's schedule and concealment keeps pace with playout.
const AUDIO_WAIT: Duration = Duration::from_millis(punktfunk_core::audio::FRAME_MS as u64);

/// The audio pump's counts between packets.
#[derive(Default)]
struct AudioTally {
    packets: u32,
    /// Consecutive refused packets, logged once per run: a sink that is gone refuses every one,
    /// 200 a second, until the session ends.
    failing: u32,
}

/// One pull off the audio plane into `feed`, under the session's mute as core reports it.
/// `false` ends the pump: the plane closed.
fn audio_step(
    feed: &mut dyn AudioFeed,
    muted: bool,
    pulled: Result<AudioPacket, PunktfunkError>,
    tally: &mut AudioTally,
) -> bool {
    feed.set_muted(muted);
    let packet = match pulled {
        Ok(packet) => packet,
        Err(PunktfunkError::NoFrame) => {
            if let Err(e) = feed.quiet() {
                tracing::debug!(error = %format!("{e:#}"), "audio concealment refused");
            }
            return true;
        }
        Err(e) => {
            tracing::info!("{} ending: {e:#}", feed.sink_name());
            return false;
        }
    };
    if let Err(e) = feed.play(packet.seq, packet.pts_ns, &packet.data) {
        if tally.failing == 0 {
            tracing::warn!("audio error (seq {}): {e:#}", packet.seq);
        }
        tally.failing = tally.failing.saturating_add(1);
        return true;
    }
    if tally.failing > 0 {
        tracing::warn!(
            "audio: playing again after {} refused packet(s)",
            tally.failing
        );
        tally.failing = 0;
    }
    tally.packets = tally.packets.wrapping_add(1);
    // ~15 s, matching the video heartbeat (packets are 5 ms each).
    if tally.packets % 3_000 == 0 {
        tracing::debug!("audio: {}, {}", feed.sink_name(), feed.status());
    }
    true
}

/// The audio pump: packets off the transport into `feed`, and a concealment tick whenever none
/// came. Its own thread per core's contract (packets arrive every 5 ms), clear of the video
/// pump's blocking and the main loop's raster work.
fn audio_pump(client: &NativeClient, feed: &mut dyn AudioFeed, stop: &AtomicBool) {
    let mut tally = AudioTally::default();
    while !stop.load(Ordering::Relaxed) {
        let muted = client.audio_muted();
        if !audio_step(feed, muted, client.next_audio(AUDIO_WAIT), &mut tally) {
            break;
        }
    }
}

/// Spawns the audio thread feeding `feed`'s sink.
pub fn spawn_audio_feed<F: AudioFeed + Send + 'static>(
    client: Arc<NativeClient>,
    mut feed: F,
    stop: Arc<AtomicBool>,
) -> Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("pf-audio-pump".into())
        .spawn(move || audio_pump(&client, &mut feed, &stop))
        .context("spawn audio thread")
}

/// One cadence series for the heartbeat: how many intervals, which way they ran, how irregular
/// they were, and the extremes. `n=0` means the series never advanced in this window.
fn fmt_deltas(d: &Deltas) -> String {
    if d.n == 0 {
        return "n=0".to_string();
    }
    format!(
        "n={} mean{:+.2} mad{:.2} [{:.2},{:.2}]ms",
        d.n,
        d.mean_err_ns() as f64 / 1e6,
        d.mad_ns() as f64 / 1e6,
        d.min_ns as f64 / 1e6,
        d.max_ns as f64 / 1e6,
    )
}

/// Everything on the heartbeat's lines that belongs to ONE window rather than to the session —
/// see [`VideoPump::close_window`].
struct WindowFigures {
    dropped: u64,
    holds: u64,
    held: Duration,
    min_slack_us: Option<i32>,
    cadence: CadenceTrace,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIXTY: Mode = Mode {
        width: 1920,
        height: 1080,
        refresh_hz: 60,
        refresh_mhz: 0,
    };

    /// A new refresh re-paces the open decoder and needs no new one.
    #[test]
    fn a_new_refresh_repaces_the_open_decoder() {
        let thirty = Mode {
            refresh_hz: 30,
            ..SIXTY
        };
        let step = mode_step(SIXTY, thirty, false);
        assert_eq!(
            step,
            ModeStep {
                reopen: false,
                repace: true
            }
        );
        assert_eq!(
            mode_step(SIXTY, SIXTY, false),
            ModeStep {
                reopen: false,
                repace: false
            }
        );
    }

    /// Two rates that round to the same whole hertz are still two rates.
    #[test]
    fn a_fraction_of_the_same_rate_repaces_the_open_decoder() {
        let step = mode_step(SIXTY, SIXTY.at_millihz(59_940), false);
        assert_eq!(
            step,
            ModeStep {
                reopen: false,
                repace: true
            }
        );
    }

    /// A new picture size opens a new decoder, and a new rate with it re-paces that decoder.
    #[test]
    fn a_new_stream_size_opens_a_new_decoder() {
        let smaller = Mode {
            width: 1280,
            height: 720,
            ..SIXTY
        };
        let step = mode_step(SIXTY, smaller, false);
        assert_eq!(
            step,
            ModeStep {
                reopen: true,
                repace: false
            }
        );
        let smaller_at_thirty = Mode {
            refresh_hz: 30,
            ..smaller
        };
        assert_eq!(
            mode_step(SIXTY, smaller_at_thirty, false),
            ModeStep {
                reopen: true,
                repace: true
            }
        );
        assert!(mode_step(SIXTY, SIXTY, true).reopen, "a new format");
    }

    /// An audio stage that records what the pump asked of it.
    #[derive(Default)]
    struct FakeFeed {
        muted: Option<bool>,
        played: u32,
    }

    impl AudioFeed for FakeFeed {
        fn sink_name(&self) -> &'static str {
            "fake"
        }
        fn play(&mut self, _seq: u32, _pts_ns: u64, _payload: &[u8]) -> Result<()> {
            self.played += 1;
            Ok(())
        }
        fn status(&mut self) -> String {
            String::new()
        }
        fn set_muted(&mut self, muted: bool) {
            self.muted = Some(muted);
        }
    }

    /// The session's mute, the host's included, reaches the audio stage on every pull, with a
    /// packet or without one.
    #[test]
    fn the_audio_stage_follows_the_sessions_mute() {
        let mut feed = FakeFeed::default();
        let mut tally = AudioTally::default();
        assert!(audio_step(
            &mut feed,
            true,
            Err(PunktfunkError::NoFrame),
            &mut tally
        ));
        assert_eq!(feed.muted, Some(true));
        let packet = AudioPacket {
            seq: 1,
            pts_ns: 0,
            data: vec![0; 4],
            new_format: None,
        };
        assert!(audio_step(&mut feed, false, Ok(packet), &mut tally));
        assert_eq!((feed.muted, feed.played), (Some(false), 1));
    }
}
