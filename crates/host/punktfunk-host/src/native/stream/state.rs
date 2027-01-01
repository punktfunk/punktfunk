//! The virtual-display stream loop's state. [`StreamState::new`] is bring-up (display,
//! pipeline, launch, game lease, send thread); [`StreamState::run`] is the tick loop, one
//! method per concern:
//!
//! - `rebuild.rs`: session switch, mode switch, topology re-assert, capture loss, source-mode
//!   follow — everything that swaps the pipeline under the loop.
//! - `swap.rs`: the swap itself, and what restarts with an encoder.
//! - `recovery.rs`: FEC/bitrate re-derivation and the keyframe/RFI coalescing.
//! - `encode.rs`: capture tick, submit, poll, stall watch, depth adaptation, pacing sleep.
//! - `cursor.rs`: cursor forwarding, host composite, the seat-pointer park.
//! - `resize.rs`: the Windows in-place resize.
//!
//! Fields group by lifetime: `facts`, `shared` and `ends` (`facts.rs`) are fixed for the session,
//! `live` is what a swap replaces, `display` what a rebuild reopens with, `diag` only logs, and
//! the rest is the loop's own bookkeeping. Field order is teardown order. A per-tick value
//! (`repeat`, `t_cap`) travels in [`Tick`], not here; `tick_stamps` outlives its tick into the
//! wait after it.

use super::cursor::composite_plan;
#[cfg(target_os = "linux")]
use super::cursor::settle_portal_cursor;
use super::facts::{LoopEnds, SessionFacts, Shared};
use super::pipeline::{build_pipeline_with_retry, resolve_plan, BuildRequest, Pipeline};
use super::*;
use crate::native::bitrate::{pyrowave_mode_kbps, EncDerive};
use crate::session_status::pack_mode;

/// (capture_ns, submit_ns, repeat) per frame handed to the encoder and not yet polled.
pub(super) type Inflight = std::collections::VecDeque<(u64, u64, bool)>;

/// What one tick's capture phase hands to its encode phase.
#[derive(Clone, Copy)]
pub(super) struct Tick {
    pub(super) t_cap: std::time::Instant,
    pub(super) cap_us: u32,
    /// `try_latest` had nothing: the previous frame is re-encoded.
    pub(super) repeat: bool,
    pub(super) measure: bool,
}

/// After the encode phase: `Next` runs the tail of the tick, the others skip it.
#[derive(Debug)]
pub(super) enum Flow {
    Next,
    Continue,
    Break,
}

/// What the wire is owed and when the encoder last answered.
pub(super) struct AuClock {
    /// The wire index the next polled AU carries; a submit predicts its own as
    /// `au_seq + inflight.len()`. Encoder-internal counters desync on the first ABR rebuild.
    pub(super) au_seq: u32,
    /// A chunked AU's FIRST went out and its LAST has not: `au_seq` still names that frame.
    pub(super) wire_frame_open: bool,
    pub(super) inflight: Inflight,
    pub(super) watchdog: crate::encode_recovery::EncoderWatchdog,
    /// The last IDR the loop forced or opened on, or the last keyframe the encoder put out.
    /// The keyframe cooldown counts from it.
    pub(super) last_forced_idr: Option<std::time::Instant>,
    /// The wire index of the last keyframe the encoder put out. A loss after it is one that
    /// keyframe cannot have repaired.
    pub(super) last_key_idx: Option<u32>,
}

impl AuClock {
    /// The clock of a pipeline that opened on an IDR at `now`: nothing owed, and the cold-GOP
    /// keyframe asks coalesce into that IDR.
    fn opened(now: std::time::Instant) -> Self {
        AuClock {
            au_seq: 0,
            wire_frame_open: false,
            inflight: Inflight::new(),
            watchdog: crate::encode_recovery::EncoderWatchdog::new(),
            last_forced_idr: Some(now),
            last_key_idx: None,
        }
    }

    /// The wire index a replacement encoder's first AU takes: past a frame still open on the
    /// wire, which closes when that encoder takes over.
    pub(super) fn next_au(&self) -> u32 {
        self.au_seq.wrapping_add(u32::from(self.wire_frame_open))
    }

    /// The encoder was rebuilt in place, as a swap rebuilds one: what it owed is gone, a frame
    /// whose tail never came is closed on the wire (the next AU is a new frame, or the client
    /// sees the off-by-one `close_open_frame` exists for), and its forced IDR starts the
    /// keyframe cooldown, so the client's echo of the same freeze forces no second one.
    pub(super) fn after_reset(&mut self) {
        self.inflight.clear();
        if std::mem::take(&mut self.wire_frame_open) {
            self.au_seq = self.au_seq.wrapping_add(1);
        }
        self.last_forced_idr = Some(std::time::Instant::now());
    }

    /// The keyframe at `au_seq` left the encoder. One the encoder made unasked starts the
    /// keyframe cooldown as a forced one does, so the client's echo of the same loss forces
    /// no second one.
    pub(super) fn keyframe_out(&mut self) {
        self.last_forced_idr = Some(std::time::Instant::now());
        self.last_key_idx = Some(self.au_seq);
    }

    /// The wire index the next submitted frame takes.
    pub(super) fn next_submit(&self) -> u32 {
        self.au_seq.wrapping_add(self.inflight.len() as u32)
    }
}

/// The escalation `adapt_to_cadence` makes when encode cannot hold cadence: the encoder's idle
/// engine first, then its pipelined retrieve, wound back after a clean run. Where its queue
/// delivers no more frames, it is held to one frame in flight until then.
pub(super) struct Pipelining {
    /// `PUNKTFUNK_IDD_ADAPTIVE`: off, `adapt_to_cadence` runs the headroom alone.
    pub(super) adaptive: bool,
    pub(super) behind_score: u32,
    pub(super) depth_frames: u64,
    /// This encoder was asked for its idle engine ([`crate::encode::Encoder::widen`]).
    pub(super) widen_asked: bool,
    pub(super) pipeline_asked: bool,
    pub(super) pipelined_active: bool,
    pub(super) deescalating: bool,
    /// Since when every tick held cadence and sync retrieve would have fitted
    /// ([`punktfunk_core::abr::headroom::EncodeHeadroom::sync_fits`]). A wind-back needs
    /// `DEESCALATE_CLEAN` of it.
    pub(super) clean_since: Option<std::time::Instant>,
    pub(super) deescalate_not_before: Option<std::time::Instant>,
    pub(super) deescalate_backoff: std::time::Duration,
    /// This tick's frame waits behind another: its submit found two or more frames still in
    /// flight or filled the encoder, or the encoder had no room for it. The encoder is behind
    /// the loop, and each frame waits for the ones before it.
    pub(super) queued: bool,
    /// The encoder had no room for this tick's frame after a poll, and the tick was skipped.
    pub(super) submission_blocked: bool,
    /// The current run. While the retrieve queues, a run is every submit `queued`. Otherwise
    /// it is the behind score above zero.
    pub(super) run: Option<Run>,
    /// The escalated encoder is held to one frame in flight (`Encoder::hold_to_one`).
    pub(super) held_to_one: bool,
    /// The fastest second of the queue before it was held to one frame, and when that was.
    /// One frame in flight is judged against it.
    pub(super) queued_fps: Option<(f64, std::time::Instant)>,
    /// Frames per second of the form of retrieve the last verdict chose, queue or one frame.
    /// The verdict holds while the rate stays near it.
    pub(super) verdict_fps: Option<f64>,
    /// The last queue bought no frames: the backoff step without another escalation, and when
    /// encode was last behind since.
    pub(super) no_gain: Option<(std::time::Duration, std::time::Instant)>,
    /// When the behind score last stood at the degrade line. Climbs stay refused for
    /// `VERDICT_HOLD` after it.
    pub(super) degraded_at: Option<std::time::Instant>,
}

/// A run of ticks in one state, with its fastest whole second. A hiccup slows a second, and
/// no second outruns what the encoder sustains, so one slow second does not read as the rate.
pub(super) struct Run {
    pub(super) began: std::time::Instant,
    /// The start of the second in progress, and the frames sent by then.
    pub(super) mark: (std::time::Instant, u64),
    pub(super) best_fps: f64,
}

impl Pipelining {
    /// Nothing escalated yet.
    fn new(adaptive: bool) -> Self {
        Pipelining {
            adaptive,
            behind_score: 0,
            depth_frames: 0,
            widen_asked: false,
            pipeline_asked: false,
            pipelined_active: false,
            deescalating: false,
            clean_since: None,
            deescalate_not_before: None,
            deescalate_backoff: super::encode::DEESCALATE_BACKOFF_START,
            queued: false,
            submission_blocked: false,
            run: None,
            held_to_one: false,
            queued_fps: None,
            verdict_fps: None,
            no_gain: None,
            degraded_at: None,
        }
    }
}

/// Adaptive FEC as the encode loop holds it: the control task proposes, and parity is applied
/// behind the encoder rate it leaves room for.
pub(super) struct FecState {
    /// The control task's proposal.
    pub(super) requested: Arc<AtomicU8>,
    /// Applied FEC: what the packetizer and [`StreamState::enc_now`] run at.
    pub(super) target: Arc<AtomicU8>,
    /// `target` as this loop last published it.
    pub(super) last: u8,
    /// A proposal an asynchronous encoder was asked to make room for: the parity and the
    /// encoder rate it implies, kbps. Parity waits for the encoder to settle.
    pub(super) pending: Option<(u8, u32)>,
    /// The proposal a hold was last logged for, so one the control task re-proposes every
    /// window logs once.
    pub(super) hold_logged: u8,
}

/// What the loop only logs: the capture split and stage timings under `PUNKTFUNK_PERF`, the
/// host-composite outcomes, and the cadence verdict's flips with the chains behind them.
pub(super) struct Diag {
    /// NEW source frames / REPEATS / cursor REGENS since `diag_at`. Logged every 2 s under `PUNKTFUNK_PERF`.
    pub(super) diag_new: u64,
    pub(super) diag_repeat: u64,
    pub(super) diag_regen: u64,
    pub(super) diag_at: std::time::Instant,
    /// Each host-composite outcome is logged once.
    #[cfg_attr(windows, allow(dead_code, reason = "Windows never composites"))]
    pub(super) composite_log: super::cursor::CompositeLog,
    pub(super) st_cap: Vec<u32>,
    pub(super) st_submit: Vec<u32>,
    pub(super) st_wait: Vec<u32>,
    pub(super) st_queue: Vec<u32>,
    /// The first degraded verdict logs the stage histograms once; until then they sample
    /// without `PUNKTFUNK_PERF` too.
    pub(super) stages_owed: bool,
    pub(super) was_degraded: bool,
    /// The headroom's zone as last logged, and when.
    pub(super) zone: Option<(punktfunk_core::abr::headroom::Zone, std::time::Instant)>,
    /// The headroom's last answer, for the stage log.
    pub(super) room: Option<punktfunk_core::abr::headroom::Outcome>,
    pub(super) last_cadence_log: Option<std::time::Instant>,
    pub(super) cadence_flips_suppressed: u32,
    pub(super) chain: super::encode::ChainWindow,
}

impl Diag {
    pub(super) fn new(now: std::time::Instant) -> Self {
        Diag {
            diag_new: 0,
            diag_repeat: 0,
            diag_regen: 0,
            diag_at: now,
            composite_log: Default::default(),
            st_cap: Vec::new(),
            st_submit: Vec::new(),
            st_wait: Vec::new(),
            st_queue: Vec::new(),
            stages_owed: true,
            was_degraded: false,
            zone: None,
            room: None,
            last_cadence_log: None,
            cadence_flips_suppressed: 0,
            chain: Default::default(),
        }
    }
}

/// The running pipeline and what a swap replaces with it. Field order is drop order: the
/// capturer goes before the encoder, as on every swap.
pub(super) struct Live {
    pub(super) capturer: Box<dyn crate::capture::Capturer>,
    pub(super) enc: Box<dyn crate::encode::Encoder>,
    /// The latest frame the capture handed the loop.
    pub(super) frame: crate::capture::CapturedFrame,
    /// What the running build delivers and encodes, and the intent a rebuild reopens at: the
    /// client's latest ask, or the source's delivered mode.
    pub(super) geometry: crate::native::geometry::Geometry,
    pub(super) cur_node_id: u32,
    pub(super) cur_display_gen: Option<u64>,
    /// The `punktfunk/2` stream epoch every AU from now on carries. It moves whenever the
    /// pipeline or the mode under it changes, so a client drops what was encoded before. A
    /// rate rebuild keeps it: the same picture at the same mode.
    pub(super) epoch: u8,
    /// The live output's metadata for a capture-only rebuild (`on_capture_lost`).
    #[cfg(target_os = "linux")]
    pub(super) lease: Option<crate::capture::OutputLease>,
    /// Source stamps moved off a display faster than the stream onto the content's cadence.
    /// `None` at 1x. The Windows driver corrects its own stamps.
    #[cfg(target_os = "linux")]
    pub(super) restamp: Option<super::encode::SourceStamps>,
    /// Source can change format/size with no client Reconfigure; in-place encoder reset cannot follow.
    pub(super) enc_src: (pf_frame::PixelFormat, u32, u32),
    /// Total wire budget (kbps). An encoder takes the rate [`EncDerive`] derives from it.
    pub(super) bitrate_kbps: u32,
    /// A rate was handed to this encoder after it opened, so a later read-back
    /// is about that retarget. What a pipeline opened at is the build's own
    /// business (`Pipeline::bitrate_kbps`), and is not re-litigated here.
    pub(super) retargeted: bool,
    /// What the capturer raised and this loop has not answered: the parked rung after the
    /// grab, the outage and the torn reference with the next recovery asks.
    pub(super) asks: crate::encode_recovery::SourceAsks,
    /// The first screen's share of the video, as its encoder last took it.
    pub(super) applied_share: u16,
}

/// The display this session streams, the request its displays open with, and the cursor plan
/// that follows the compositor. A rebuild that moves the compositor, the route or the HDR
/// verdict writes it here. `vd` drops after the pipeline that captures it.
pub(super) struct DisplayRequest {
    pub(super) vd: Box<dyn crate::vdisplay::VirtualDisplay>,
    pub(super) compositor: crate::vdisplay::Compositor,
    /// How the session holds this display; `vd_params.join_live` is its request.
    pub(super) tenure: crate::native::geometry::Tenure,
    pub(super) cursor_fwd: Option<super::super::cursor_fwd::CursorForwarder>,
    /// Starts true so the first composite request triggers the capturer hook.
    pub(super) cursor_client_drew: bool,
    pub(super) gamescope_composite: bool,
    pub(super) metadata_composite: bool,
    /// An encoder of this session drew no pointer: every display after it paints the pointer
    /// into the picture, on a compositor that would else send it beside the picture.
    pub(super) pointer_painted: bool,
    #[cfg(target_os = "linux")]
    pub(super) no_overlay_means_off_output: bool,
    /// What every display of this session opens with. Bring-up's launch rides it; a rebuild
    /// opens without it.
    pub(super) vd_params: crate::vdisplay::SessionParams,
    /// The seat-pointer park schedule, per (re)built display.
    #[cfg(target_os = "linux")]
    pub(super) parked_display: Option<(u32, Option<u64>)>,
    #[cfg(target_os = "linux")]
    pub(super) park_attempts: u32,
    #[cfg(target_os = "linux")]
    pub(super) next_park_at: std::time::Instant,
    /// `SessionCounters::pointer_moves` when this display's first frame armed the schedule.
    #[cfg(target_os = "linux")]
    pub(super) moves_at_arm: u64,
}

pub(super) struct StreamState {
    // ---- loop bookkeeping ----
    pub(super) next: std::time::Instant,
    pub(super) sent: u64,
    /// Survives in-loop rebuilds: a rebuild must not reopen the overshoot.
    pub(super) pace: CaptureCredit,
    pub(super) clock: AuClock,
    /// Capture losses since a source frame was last delivered and encoded.
    pub(super) capture_rebuilds: u32,
    /// Topology re-assert generation this loop last saw. Only Windows IDD-push moves it.
    pub(super) seen_reassert_gen: u64,
    /// The screen news this loop last read, and what its mirror followed then. `None` until
    /// the first tick reads both.
    pub(super) followed: Option<(u64, crate::vdisplay::Followed)>,
    pub(super) last_hdr_meta: Option<pf_frame::HdrMeta>,
    /// `last_hdr_meta` changed and its datagram has not gone out: it rides the next AU,
    /// whichever tick polls one.
    pub(super) hdr_meta_owed: bool,
    pub(super) diag: Diag,
    /// Never re-anchors the IDR cooldown: sustained loss + RFI would swallow IDR pleas forever.
    pub(super) last_rfi: Option<std::time::Instant>,
    /// A host-origin repair IDR (a torn reference, an operator's force) waiting out the base
    /// cooldown after the last IDR. It never rides the client's echo gate.
    pub(super) owed_idr: bool,
    /// The wire index of the first frame coded after the last RFI the encoder anchored: a
    /// keyframe ask that names a frame from there on says that anchor failed.
    pub(super) rfi_answer_idx: Option<u32>,
    /// The next wire index when the keyframe gate first held a client ask back as owed. A
    /// frame the client confirms from there on says it has its picture back.
    pub(super) kf_owed_idx: Option<u32>,
    pub(super) loss_mode: super::recovery::LossMode,
    pub(super) kf_gate: super::recovery::KeyframeGate,
    pub(super) recovery_cadence: pf_frame::metronome::Metronome,
    pub(super) ir_wave_pos: u32,
    /// A recovery wave's start went out and its close has not: the picture heals with each
    /// submit.
    pub(super) wave_open: bool,
    pub(super) pipelining: Pipelining,
    /// What the rate costs the encoder inside its frame interval: how far a climb may go.
    pub(super) headroom: punktfunk_core::abr::headroom::EncodeHeadroom,
    /// When the last access unit left the encoder, [`now_ns`]. The next one's service time
    /// starts no earlier.
    pub(super) au_done_ns: u64,
    /// The rate the host's rule decided that the loop last acted on, and the epoch it did in.
    pub(super) asked: Option<(u32, u8)>,
    /// When the encoder was rebuilt for its last rate. `None`: it took that rate in place.
    pub(super) rate_rebuilt: Option<std::time::Instant>,
    pub(super) fec: FecState,
    /// EMA of real-frame arrivals. Negotiated refresh is the wrong deadline when the game is slower.
    pub(super) src_period_ns: Option<u64>,
    /// Longest host submit+poll chain observed this tick, independent of perf sampling.
    pub(super) encode_chain_ns: u64,
    /// The last submit's stamps, for the AUs the wait after it collects.
    pub(super) tick_stamps: Option<super::encode::Stamps>,
    /// A tick a full encoder skipped captured `live.frame`: the next submit sends it as new.
    pub(super) frame_unsent: bool,
    /// This encoder has ended a tick wait with a finished access unit. Until it has, a wait
    /// counts on no ring.
    pub(super) au_rings: bool,
    /// When the live capture last delivered a source frame. `None` until it delivers one past
    /// the frame its pipeline was built on.
    pub(super) last_real_cap: Option<std::time::Instant>,

    // ---- teardown order, which is field order: the send thread before the registration, so
    // the summary it emits holds the thread's last counters; then game policy, capture,
    // encoder, display ----
    pub(super) _watcher: Option<std::thread::JoinHandle<()>>,
    /// `Some(joined)` on the seat's own session, which follows the seat's mode.
    #[cfg(target_os = "linux")]
    pub(super) seat_join: Option<bool>,
    /// The session's place among the seat's followers, left when it ends.
    #[cfg(target_os = "linux")]
    pub(super) following: Option<crate::seats::session_switch::Following>,
    /// The watch on what the session's gamescope shows, for a session that follows its source.
    #[cfg(target_os = "linux")]
    pub(super) content: Option<super::session_watch::ContentFollow>,
    /// The client asked for SDR: HDR content on its gamescope is captured in SDR.
    #[cfg(target_os = "linux")]
    pub(super) sdr_asked: bool,
    /// Screens past the first, when the session negotiated them. Before `send`: their loops
    /// hold senders the send thread waits out.
    pub(super) screens: Option<super::screens::ScreenSet>,
    pub(super) send: super::send::SendThread,
    pub(super) live_session: crate::session_status::LiveSessionGuard,
    pub(super) health_published_at: std::time::Instant,
    pub(super) game_life: Option<crate::gamelease::SessionGuard>,
    pub(super) live: Live,
    pub(super) paused: super::pause::Paused,
    pub(super) display: DisplayRequest,
    /// The VR session this stream sends: the trailers of its frames. `None` on every other.
    /// Declared after `live`, so the source drops first and the driver's slot is free before
    /// the session's holder record clears.
    pub(super) vr: Option<super::vr::VrSession>,

    // ---- for the session ----
    /// What the session encodes: a codec change re-resolves both, a compositor change the
    /// plan's cursor fields, each before it builds.
    pub(super) plan: crate::session_plan::SessionPlan,
    pub(super) bit_depth: u8,
    pub(super) facts: SessionFacts,
    pub(super) shared: Shared,
    pub(super) ends: LoopEnds,
}

/// The video format `plan` encodes at `bit_depth` over `capturer` now, as a `StreamConfig` names
/// it: an HDR session whose source composes SDR is 8-bit BT.709 (`session_plan::live_depth`).
pub(super) fn format_of(
    plan: &crate::session_plan::SessionPlan,
    capturer: &dyn crate::capture::Capturer,
    bit_depth: u8,
) -> punktfunk_core::quic::VideoFormat {
    let (hdr, bit_depth) =
        crate::session_plan::live_depth(plan.hdr, capturer.colour().hdr_meta.is_some(), bit_depth);
    let color = punktfunk_core::quic::ColorInfo::for_session(hdr, plan.full_range(hdr, bit_depth));
    video_format(plan.codec, bit_depth, color, plan.chroma)
}

/// The format as a `StreamConfig` names it. `color` is `ColorInfo::for_session`'s: the HDR
/// verdict at the plan's range.
pub(in crate::native) fn video_format(
    codec: crate::encode::Codec,
    bit_depth: u8,
    color: punktfunk_core::quic::ColorInfo,
    chroma: crate::encode::ChromaFormat,
) -> punktfunk_core::quic::VideoFormat {
    punktfunk_core::quic::VideoFormat {
        codec,
        bit_depth,
        color,
        chroma_format: crate::encode::chroma_idc(chroma),
    }
}

impl StreamState {
    /// The encoder-rate derivation for an adaptive-FEC target.
    pub(super) fn enc_derive(&self, fec: u8) -> EncDerive {
        self.enc_derive_at(self.live.geometry.intent().mode().refresh_hz, fec)
    }

    /// [`Self::enc_derive`] for an encoder that runs at `hz`: a build at another mode.
    fn enc_derive_at(&self, hz: u32, fec: u8) -> EncDerive {
        EncDerive::new(
            &self.facts.terms,
            hz,
            fec,
            self.shared
                .screen_wire
                .primary_share
                .load(Ordering::Relaxed),
        )
    }

    /// Follow the further screens: the client's list, their layout, and the first screen's
    /// share of the video at the size it encodes, which its encoder retargets to in place. A VR
    /// session's shows only while a flat game does.
    pub(super) fn on_screens(&mut self) {
        let g = &self.live.geometry;
        if let Some(set) = self.screens.as_mut() {
            if let Some(vr) = &self.vr {
                set.show(vr.room_screen_shows(set.wanted()));
            }
            set.poll(g.delivered(), g.picture());
        }
        let share = self
            .shared
            .screen_wire
            .primary_share
            .load(Ordering::Relaxed);
        if share == self.live.applied_share {
            return;
        }
        self.live.applied_share = share;
        let kbps = self.enc_now().enc_kbps(self.live.bitrate_kbps);
        if self.live.enc.reconfigure_bitrate(u64::from(kbps) * 1000) {
            tracing::info!(
                share_permille = share,
                encoder_kbps = kbps,
                "first screen's share of the video moved"
            );
        } else {
            tracing::info!(
                share_permille = share,
                "first screen's share moves at its next rate change"
            );
        }
    }

    /// The further screens `asked` names, on threads of their own once the send thread takes
    /// frames. They open on the first screen's display request, plan and depth, each at the
    /// share of the video the set gives it.
    fn screen_set(
        &self,
        asked: Vec<punktfunk_core::quic::v2::msg::Screen>,
        rx: std::sync::mpsc::Receiver<Vec<punktfunk_core::quic::v2::msg::Screen>>,
        tell: tokio::sync::mpsc::UnboundedSender<crate::native::wiring::ScreenTell>,
        send: Arc<std::sync::mpsc::SyncSender<SendMsg>>,
    ) -> super::screens::ScreenSet {
        let base = super::screens::ScreenBase {
            terms: self.facts.terms.clone(),
            compositor: self.display.compositor,
            plane: self.facts.conn.plane(),
            params: self.display.vd_params.clone(),
            plan: self.plan,
            bit_depth: self.bit_depth,
            hz: self.live.geometry.intent().mode().refresh_hz,
            fec_target: self.fec.target.clone(),
            live_bitrate: self.shared.live_bitrate.clone(),
            send,
            tell,
            wire: self.shared.screen_wire.clone(),
            counters: self.facts.counters.clone(),
            life: self.facts.life.clone(),
            desk: self.vr.as_ref().map(super::vr::VrSession::desk),
        };
        super::screens::ScreenSet::new(base, rx, asked)
    }

    /// Further screens open on the session's plan and display request: after either moved,
    /// restart them on the new ones.
    pub(super) fn rebase_screens(&mut self) {
        let (compositor, params, plan, bit_depth) = (
            self.display.compositor,
            self.display.vd_params.clone(),
            self.plan,
            self.bit_depth,
        );
        let hz = self.live.geometry.intent().mode().refresh_hz;
        if let Some(set) = self.screens.as_mut() {
            set.rebase(|b| {
                (b.compositor, b.params, b.plan, b.bit_depth, b.hz) =
                    (compositor, params, plan, bit_depth, hz);
            });
        }
    }

    /// The rate and the bytes it gives one frame, to the headroom. The encoder's rate control
    /// spends the rate over the mode's frames, whatever the source delivers.
    pub(super) fn note_headroom_rate(&mut self) {
        let kbps = self.live.bitrate_kbps;
        let per_frame = u128::from(self.enc_now().enc_kbps(kbps))
            * self.live.geometry.interval().as_micros()
            / 8_000;
        self.headroom.note_rate(kbps, per_frame as u32);
    }

    /// [`Self::enc_derive`] at the FEC target in force now.
    pub(super) fn enc_now(&self) -> EncDerive {
        self.enc_derive(self.fec.target.load(Ordering::Relaxed))
    }

    /// A rebuild's [`BuildRequest`] at `intent` and `bitrate_kbps`: this session's plan, encode
    /// resolution, depth and HDR metadata, the derivation in force now at the intent's refresh
    /// (a PyroWave frame's head parity is per frame), and the wire index its encoder continues at.
    pub(super) fn build_request(
        &self,
        intent: crate::native::geometry::Intent,
        bitrate_kbps: u32,
    ) -> BuildRequest {
        let hz = intent.mode().refresh_hz;
        BuildRequest {
            terms: self.facts.terms.clone(),
            intent,
            bitrate_kbps,
            bitrate_auto: self.facts.terms.bitrate_auto(),
            bit_depth: self.bit_depth,
            enc_of: self.enc_derive_at(hz, self.fec.target.load(Ordering::Relaxed)),
            plan: self.plan,
            wire_seq_base: self.clock.next_au(),
            screen: 0,
            who: self.display.vd_params.client_fp,
            glass: self.display.vd_params.glass(),
        }
    }

    /// Close a frame whose tail never came, as the loop does at the next first chunk, before a
    /// replacement encoder opens at `au_seq`. Left to the loop, that close would land after the
    /// new encoder numbered its first AU, one behind the wire for the rest of the session.
    pub(super) fn close_open_frame(&mut self) {
        if std::mem::take(&mut self.clock.wire_frame_open) {
            if self.clock.inflight.len() > 1 {
                self.clock.inflight.pop_front();
            }
            self.clock.au_seq = self.clock.au_seq.wrapping_add(1);
        }
    }

    /// A rebuild re-resolved what it encodes. Noted for the summary's bitrate span: the
    /// rate the session runs at moved, whoever decided it.
    pub(super) fn adopt_built_bitrate(&mut self, built: u32) {
        if built != self.live.bitrate_kbps {
            self.facts.counters.note_bitrate(built);
        }
        adopt_built_bitrate(
            &mut self.live.bitrate_kbps,
            built,
            &self.shared.live_bitrate,
            &self.ends.retarget_tx,
        );
    }

    /// Tell what the current epoch delivers and encodes, off the live geometry: the control
    /// task, which sends the client what it does not hold and, when `corrects`, a correction to
    /// a client that takes no configs; `/status` the mode and format; the admission row the
    /// mode a later joiner is admitted at.
    pub(super) fn tell(&self, corrects: bool) {
        let g = &self.live.geometry;
        let delivered = g.delivered();
        let packed = pack_mode(delivered.width, delivered.height, delivered.refresh_hz);
        self.shared.live_mode.store(packed, Ordering::Relaxed);
        let m = g.intent().mode();
        let admitted = (m.width, m.height, m.refresh_hz);
        crate::vdisplay::admission::publish_mode(self.facts.life.stop_flag(), admitted);
        let format = format_of(&self.plan, &*self.live.capturer, self.bit_depth);
        crate::session_status::set_format(
            self.live_session.id,
            self.plan.codec,
            format.color.is_hdr(),
            format.bit_depth,
            self.plan.chroma,
        );
        let _ = self
            .ends
            .reconfig_result_tx
            .send(crate::native::wiring::Delivered {
                intent: g.intent(),
                delivered,
                picture: g.picture(),
                format,
                epoch: self.live.epoch,
                corrects,
            });
    }

    /// Put what the live pipeline delivers and encodes into the session's record.
    pub(super) fn record_format(&self) {
        let Some(record) = &self.shared.record else {
            return;
        };
        // The host's newest encoder: another session that opens one at this moment names its own.
        let encoder = pf_gpu::active().map_or("", |(gpu, _)| gpu.backend);
        let mode = self.live.geometry.delivered();
        let format = format_of(&self.plan, &*self.live.capturer, self.bit_depth);
        let picture = self.live.geometry.picture();
        let bounds_kbps = self.facts.terms.pyrowave_bounds_kbps(&picture, format);
        record.streams(mode, format, encoder, bounds_kbps);
    }

    /// Epoch 0 is told when bring-up adopted an ask, or when the first build delivers or
    /// encodes other than the Welcome said. Only an adopted ask the display missed corrects a
    /// client that takes no configs.
    fn tell_connect(&self, adopted: bool) {
        let (g, t) = (&self.live.geometry, &self.facts.terms);
        let delivered = g.delivered();
        let built = (delivered, g.picture().wire(delivered));
        let welcome = (t.hello.mode, t.intent.picture().wire(t.hello.mode));
        if adopted || built != welcome {
            self.tell(adopted && delivered != g.intent().mode());
        }
    }

    /// Bring the session up in phases. What the context settles comes first: the plan, the
    /// display and wire requests, a mode queued meanwhile, the facts and the shared handles.
    /// Then the bring-up ramp, the display and its first pipeline, whose capture settles the
    /// plan ([`SessionPlan::captured_by`](crate::session_plan::SessionPlan::captured_by)), the
    /// launch and game lease, the send thread, the registration, and the further screens on the
    /// assembled state. A phase's result is a local until the struct is assembled, so one that
    /// fails drops what the phases before it started: the lease, the pipeline, the display, the
    /// ramp.
    pub(super) fn new(mut ctx: SessionContext, prepared: Option<PreparedDisplay>) -> Result<Self> {
        let mut vr = ctx.vr.take();
        let compositor = match vr {
            Some(_) => super::vr::STAND_IN,
            None => ctx
                .terms
                .compositor
                .expect("the Virtual source resolves a compositor during the handshake"),
        };
        let mut plan = session_plan(&ctx, compositor, vr.is_some());
        let (cursor, mut vd_params) = display_request(&ctx, &plan, compositor, vr.is_some());
        let (streamed_wire, slice_wire) = wire_request(&ctx);
        let (intent, bitrate_kbps, adopted) = settle_mode(&ctx, &plan, prepared.is_some());
        // A mode queued meanwhile brings what it says of the glass its picture is on.
        if prepared.is_none() {
            let asks = ctx.common.ends.glass.try_iter();
            crate::native::wiring::SizesOnGlass::settle(asks, &mut vd_params);
        }
        let mut facts = session_facts(&ctx, streamed_wire);
        let (shared, fec) = shared_handles(&ctx);
        let c = ctx.common;
        // The data plane is bound and idle until the send thread starts. Answer the client's
        // bring-up ramp on it meanwhile: it measures the link with no video to damage.
        let ramp = ramp::RampServer::start(
            c.session,
            c.ends.probe_rx,
            c.ends.probe_result_tx.clone(),
            c.probe_seq,
            facts.life.stop_flag().clone(),
            c.shared.ramp_open.clone(),
            // Explicit-rate PyroWave: the client's ramp closes with one lower pin, so the
            // window lingers past pipeline-ready for it to cross. No ramp where the host decides.
            !facts.terms.bitrate_auto()
                && !facts.terms.host_decides
                && c.codec == crate::encode::Codec::PyroWave,
        );
        let tenure = ctx.terms.tenure;
        let (mut display, pipe) = match vr {
            Some(_) => {
                let vd = Box::new(super::vr::NoDisplay);
                (display(vd, compositor, tenure, vd_params, cursor), None)
            }
            None => open_display(prepared, compositor, tenure, vd_params, cursor)?,
        };
        let pipe = match (pipe, vr.as_mut()) {
            (Some(pipe), _) => pipe,
            (None, Some(vr)) => {
                let asked = ctx.screens.as_deref().unwrap_or_default();
                let room =
                    super::screens::room_mode(asked, intent.mode(), &ctx.terms.encoder, plan.codec);
                if let Some(room) = room {
                    vr.size_kept_display(room);
                }
                let req = first_request(
                    &display,
                    &facts,
                    intent,
                    plan,
                    c.bit_depth,
                    bitrate_kbps,
                    &fec,
                );
                vr.start(&req, || facts.life.stopping())?
            }
            (None, None) => build_first(
                &mut display,
                &facts,
                intent,
                plan,
                c.bit_depth,
                bitrate_kbps,
                &fec,
            )?,
        };
        plan = plan.captured_by(&*pipe.capturer);
        let live = first_live(
            pipe,
            &mut display,
            &shared,
            bitrate_kbps,
            &c.ends.retarget_tx,
        );
        // A VR session launches nothing: its handshake dropped the client's launch.
        let (game_shared, game_life) = match vr {
            Some(_) => (None, None),
            None => start_launch(
                ctx.launch,
                &display,
                live.cur_display_gen,
                &ctx.launch_outcome,
            ),
        };
        let (send, frame_tx) = start_send(
            ramp,
            &facts,
            &shared,
            &c.shared,
            c.ends.probe_result_tx,
            c.ends.shard_rx,
            c.timing_conn,
            c.probe_seq,
            c.wire_sock,
            &c.client_label,
            plan.codec,
            slice_wire,
        )?;
        let live_session = register_session(
            &facts,
            &shared,
            &plan,
            c.bit_depth,
            tenure.join_live(),
            c.client_label,
            c.client_name,
            c.controls,
            game_shared,
        );
        let now = std::time::Instant::now();
        // The `seconds` cap counts from a stream that is up.
        facts.deadline = now + std::time::Duration::from_secs(u64::from(c.seconds));
        let kf_gate = super::recovery::KeyframeGate::new(c.shared.refuted.clone());
        let headroom =
            punktfunk_core::abr::headroom::EncodeHeadroom::new(live.geometry.interval(), now);
        let mut st = Self {
            plan,
            facts,
            bit_depth: c.bit_depth,
            display,
            shared,
            live,
            ends: LoopEnds {
                cursor_shape_tx: c.ends.cursor_shape_tx,
                #[cfg(target_os = "linux")]
                input_tx: ctx.input_tx,
                #[cfg(target_os = "linux")]
                input_route: ctx.input_route,
                #[cfg(target_os = "linux")]
                inj_shared_tx: ctx.inj_shared_tx,
                #[cfg(target_os = "linux")]
                inj_session_tx: ctx.inj_session_tx,
                reconfig: c.ends.reconfig,
                glass: c.ends.glass,
                keyframe: c.ends.keyframe,
                rfi: c.ends.rfi,
                bitrate_rx: c.ends.bitrate_rx,
                // Disconnected until `spawn_session_watcher` replaces it inside the session span.
                session_rx: std::sync::mpsc::channel().1,
                reconfig_result_tx: c.ends.reconfig_result_tx,
                retarget_tx: c.ends.retarget_tx,
                gap_tx: c.ends.gap_tx,
                caps: c.ends.caps,
                format_rx: c.ends.format_rx,
                format_result_tx: c.ends.format_result_tx,
            },
            screens: None,
            paused: Default::default(),
            send,
            health_published_at: now,
            next: now,
            sent: 0,
            pace: CaptureCredit::new(now),
            clock: AuClock::opened(now),
            capture_rebuilds: 0,
            seen_reassert_gen: crate::windows::idd::topology_reassert_gen(),
            followed: None,
            last_hdr_meta: None,
            hdr_meta_owed: false,
            diag: Diag::new(now),
            last_rfi: None,
            owed_idr: false,
            rfi_answer_idx: None,
            kf_owed_idx: None,
            loss_mode: super::recovery::LossMode::new(ctx.host_knobs.acked_refs),
            kf_gate,
            recovery_cadence: pf_frame::metronome::Metronome::new(),
            ir_wave_pos: 0,
            wave_open: false,
            pipelining: Pipelining::new(ctx.host_knobs.idd_adaptive),
            headroom,
            au_done_ns: 0,
            asked: None,
            rate_rebuilt: None,
            fec,
            src_period_ns: None,
            encode_chain_ns: 0,
            tick_stamps: None,
            frame_unsent: false,
            au_rings: false,
            last_real_cap: None,
            live_session,
            _watcher: None,
            #[cfg(target_os = "linux")]
            seat_join: (ctx.follows_seat && vr.is_none()).then_some(tenure.join_live()),
            #[cfg(target_os = "linux")]
            following: None,
            #[cfg(target_os = "linux")]
            content: None,
            #[cfg(target_os = "linux")]
            sdr_asked: false,
            game_life,
            vr,
        };
        st.tell_connect(adopted);
        st.record_format();
        let (rx, tell) = (c.ends.screens_rx, c.ends.screen_tell_tx);
        st.screens = ctx
            .screens
            .map(|asked| st.screen_set(asked, rx, tell, frame_tx));
        Ok(st)
    }

    /// Follow a mid-stream Gaming↔Desktop switch: the seat's own, else the box's when the
    /// session's `PUNKTFUNK_SESSION_WATCH` allows and `PUNKTFUNK_COMPOSITOR` does not pin the
    /// backend. A device joined to a seat's screen ends instead; its reconnect joins the new one.
    fn spawn_session_watcher(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(joined) = self.seat_join {
            let (session_tx, session_rx) = std::sync::mpsc::channel::<SessionSwitch>();
            self.ends.session_rx = session_rx;
            let life = self.facts.life.clone();
            let catch_up = session_tx.clone();
            let (following, game) = crate::seats::session_switch::follow(Box::new(move |game| {
                if joined {
                    life.end(crate::events::SessionEndReason::HostEnded);
                    return false;
                }
                session_tx.send(SessionSwitch::seat(game)).is_ok()
            }));
            self.following = Some(following);
            // A switch while this session was starting went by unheard.
            let built_in_game = self.display.compositor.session().is_game_mode();
            if game != built_in_game {
                if joined {
                    self.facts
                        .life
                        .end(crate::events::SessionEndReason::HostEnded);
                } else {
                    let _ = catch_up.send(SessionSwitch::seat(game));
                }
            }
            return;
        }
        if !(session_watch_enabled(self.facts.knobs.session_watch)
            && pf_host_config::config().compositor.is_none())
        {
            return;
        }
        tracing::info!("session watcher on — following a mid-stream Gaming↔Desktop switch");
        let (session_tx, session_rx) = std::sync::mpsc::channel::<SessionSwitch>();
        self.ends.session_rx = session_rx;
        let stop = self.facts.life.stop_flag().clone();
        // A switch while this session was starting went by unheard.
        let left_game_mode = self.display.compositor.session().is_game_mode()
            && crate::vdisplay::box_left_game_mode();
        self._watcher = std::thread::Builder::new()
            .name("punktfunk1-watcher".into())
            .spawn(move || session_watcher_loop(session_tx, stop, left_game_mode))
            .ok();
    }

    /// The tick loop, then [`Self::finish`]. Every phase is a method; the order is the contract.
    pub(super) fn run(mut self) -> Result<()> {
        // Concurrent sessions interleave in one log; this stamps every line below with
        // the id `/status` reports. Sync body, so the guard never straddles an await.
        let _session_span = tracing::info_span!("session", id = self.live_session.id).entered();
        self.facts.life.enter(crate::lifecycle::Phase::Streaming);
        // A VR session's source is the driver: no desktop switch or content change moves it.
        if self.vr.is_none() {
            self.spawn_session_watcher();
        }
        #[cfg(target_os = "linux")]
        if self.facts.format_facts.follows && self.vr.is_none() {
            let stop = self.facts.life.stop_flag().clone();
            self.content = Some(super::session_watch::ContentFollow::spawn(stop));
        }
        self.publish_arrival_poke();
        let result = self.tick_loop();
        self.finish(result.is_ok());
        result
    }

    pub(super) fn tick_loop(&mut self) -> Result<()> {
        while !self.facts.life.stopping() && std::time::Instant::now() < self.facts.deadline {
            self.on_session_switch();
            self.on_screen_news();
            self.on_mode_switch()?;
            self.on_screens();
            self.on_format_change()?;
            self.on_content()?;
            self.on_topology_reassert()?;
            self.on_fec_moved();
            self.on_bitrate_request();
            self.on_recovery_requests();
            #[cfg(target_os = "linux")]
            self.on_undrawn_pointer();
            let Some(tick) = self.capture_tick()? else {
                break;
            };
            self.tick_cursor();
            #[cfg(target_os = "linux")]
            self.park_seat_pointer();
            self.log_diag();
            if !self.follow_source_mode()? {
                continue;
            }
            match self.follow_pause()? {
                Flow::Next => {}
                Flow::Continue => continue,
                Flow::Break => break,
            }
            let (t_cap, repeat) = (tick.t_cap, tick.repeat);
            match self.encode_and_send(tick)? {
                Flow::Next => {}
                Flow::Continue => continue,
                Flow::Break => break,
            }
            self.adapt_to_cadence(t_cap);
            if let Flow::Break = self.sleep_to_next(t_cap, repeat)? {
                break;
            }
        }
        Ok(())
    }

    /// Both ends reach this: the clean tail and a `?` out of the loop. A clean loop drains
    /// the encoder (an errored one is not polled); then the send thread is joined, the
    /// registry gets this session's totals, and the reason is latched. Only a panic skips
    /// it, which the summary reads as `host_error`; the send thread's own drop joins it then.
    pub(super) fn finish(mut self, clean: bool) {
        self.facts.life.enter(crate::lifecycle::Phase::Ending);
        if clean {
            self.drain();
        }
        if let Some(set) = self.screens.as_mut() {
            set.shutdown();
        }
        self.send.join();
        // Source against wire: `source_seq` is what DWM composed into the driver's pool,
        // `dropped` what the pool refused. A source under the refresh rate is the desktop.
        let src = self.live.capturer.supervised().map(|s| s.health());
        tracing::info!(
            sent = self.sent,
            source_seq = src.as_ref().map_or(0, |h| h.source_seq),
            published = src.as_ref().map_or(0, |h| h.published_total),
            dropped = src.as_ref().map_or(0, |h| h.dropped_total),
            "punktfunk/1 virtual stream complete"
        );
        crate::session_status::record_tally(
            self.live_session.id,
            crate::session_status::SessionTally {
                frames_sent: self.sent,
                frames_dropped: src.as_ref().map(|h| h.dropped_total),
                path_mtu: self.facts.conn.current_mtu(),
            },
        );
        self.facts.life.end(if clean {
            crate::events::SessionEndReason::HostEnded
        } else {
            crate::events::SessionEndReason::HostError
        });
        // Before the display goes with `self`, which brings the monitors back.
        #[cfg(target_os = "linux")]
        crate::hostsys::desk_lock::settle();
    }
}

/// Store the encoder's opened rate and tell the client. Silent when nothing changed.
pub(super) fn adopt_built_bitrate(
    current: &mut u32,
    built: u32,
    live: &Arc<AtomicU32>,
    retarget: &tokio::sync::mpsc::UnboundedSender<(u32, AckReason)>,
) {
    if built == *current {
        return;
    }
    tracing::info!(
        from_kbps = *current,
        to_kbps = built,
        "adopted the rebuilt pipeline's bitrate (re-resolved for what it actually encodes)"
    );
    *current = built;
    live.store(built, Ordering::Relaxed);
    // The host re-resolved what it encodes; nothing refused the client a rate.
    let _ = retarget.send((built, AckReason::Granted));
}

/// Bring-up's first phase: what the session encodes, as the handshake settled it. A VR session
/// (`vr`) plans off any display.
fn session_plan(
    ctx: &SessionContext,
    compositor: crate::vdisplay::Compositor,
    vr: bool,
) -> crate::session_plan::SessionPlan {
    let t = &ctx.terms;
    // The driver's frames carry no pointer, and no compositor is asked.
    let plan = match vr {
        true => super::pipeline::plan_off_display(t, t.codec, &t.verdict, &t.tenure, false),
        false => resolve_plan(t, compositor, t.gamescope_route.as_ref()),
    };
    tracing::info!(?plan, "resolved session plan");
    plan
}

/// The cursor plan the session's display opens with: the forwarder when the client draws the
/// pointer, else whether the video composites gamescope's XFixes pointer or the metadata cursor.
type CursorPlan = (
    Option<super::super::cursor_fwd::CursorForwarder>,
    bool,
    bool,
);

/// The display request: the cursor plan, and what every display of this session opens with.
/// Bring-up's launch rides the params; a rebuild swaps in its own cursor and route, and drops
/// the launch. `hdr` is the display's HDR verdict, not the depth or what the stream carries:
/// a 10-bit SDR session leaves the output SDR, and SDR content leaves it lit in HDR. The screens
/// the client asks for are noted, unless the session is `vr`: its room screen makes no display to
/// arrange.
fn display_request(
    ctx: &SessionContext,
    plan: &crate::session_plan::SessionPlan,
    compositor: crate::vdisplay::Compositor,
    vr: bool,
) -> (CursorPlan, crate::vdisplay::SessionParams) {
    let terms = &ctx.terms;
    let cursor_fwd = terms
        .caps
        .cursor_forward
        .then(super::super::cursor_fwd::CursorForwarder::new);
    if terms.caps.cursor_forward {
        tracing::info!("cursor channel negotiated — forwarding shape/state, encoder blend off");
    }
    let (gamescope_composite, metadata_composite) = composite_plan(
        plan,
        cursor_fwd.is_some(),
        !compositor.pointer().carries_metadata(),
    );
    if gamescope_composite {
        tracing::info!("gamescope cursor: compositing the XFixes-sourced pointer into the video");
    }
    if metadata_composite {
        tracing::info!(
            "no cursor channel — compositing the metadata cursor into the video (this \
             compositor never embeds a pointer on a virtual stream)"
        );
    }
    if let Some(fp) = ctx.conn.peer_fingerprint().filter(|_| !vr) {
        super::screens::note_screens(fp, ctx.screens.as_deref().unwrap_or_default());
    }
    let game_kept = terms.kept_hdr.is_some();
    // With a launch only this look counts: the game the connect found can have quit since.
    #[cfg(target_os = "linux")]
    let game_kept = match ctx.launch.command() {
        Some(_) => {
            let isolation = ctx.isolation.as_ref().map(|i| i.key());
            let (route, mode) = (terms.gamescope_route.as_ref(), terms.intent.mode());
            (ctx.launch).finds_a_kept_game(compositor, route, isolation, mode)
        }
        None => game_kept,
    };
    let params = crate::vdisplay::SessionParams {
        screen: terms.wanted.clone(),
        topology: terms.topology,
        client_fp: ctx.conn.peer_fingerprint(),
        screen_of: None,
        client_hdr: terms.client_hdr(),
        display_mm: terms.display_mm,
        monitor_mm: terms.monitor_mm,
        hdr: terms.verdict.display_hdr,
        hw_cursor: terms.caps.cursor_forward || metadata_composite,
        join_live: terms.tenure.join_live(),
        quit: ctx.common.life.lease_quit(),
        launch: ctx.launch.command().map(str::to_owned),
        game_kept,
        route: terms.gamescope_route.clone(),
        #[cfg(target_os = "linux")]
        isolation: ctx.isolation.clone(),
        #[cfg(not(target_os = "linux"))]
        isolation: None,
        start_report: Some(start_report(&ctx.common.ends.start_tx)),
    };
    (
        (cursor_fwd, gamescope_composite, metadata_composite),
        params,
    )
}

/// The display's report of what it waits on before the first picture, sent on to the client.
/// A repeat of the last report is not sent.
fn start_report(
    tx: &tokio::sync::mpsc::UnboundedSender<punktfunk_core::quic::StartStatus>,
) -> crate::vdisplay::StartReport {
    let (tx, said) = (tx.clone(), std::sync::Mutex::new(None));
    std::sync::Arc::new(move |status| {
        let mut said = said.lock().unwrap_or_else(|e| e.into_inner());
        if said.replace(status) != Some(status) {
            let _ = tx.send(status);
        }
    })
}

/// Whether AUs go out streamed, then sliced: the client accepts streamed AUs and the session's
/// knobs leave them on (`PUNKTFUNK_STREAMED_AU=0` reverts to whole-AU sends). Encoder chunking
/// is per AU.
fn wire_request(ctx: &SessionContext) -> (bool, bool) {
    // Sentinel-headed streamed blocks: ship early FEC while the AU tail still encodes.
    let accepted = ctx.terms.hello.video_caps & punktfunk_core::quic::VIDEO_CAP_STREAMED_AU != 0;
    let streamed = accepted && ctx.knobs.streamed_au;
    if streamed {
        tracing::info!(
            "client accepts streamed AUs (VIDEO_CAP_STREAMED_AU) — used if this session's \
             encoder supports chunked output"
        );
    }
    (
        streamed,
        streamed && ctx.terms.slices > 1 && ctx.knobs.slice_stream,
    )
}

/// The intent and total wire budget (kbps) bring-up builds at, and whether it adopted a mode ask
/// the control task accepted meanwhile. Adopting builds once: two RecordVirtual monitors
/// ~400 ms apart segfault Mutter 50.4 inside `meta_monitor_manager_rebuild`. A prepared pipeline
/// stays as built. PyroWave's pin follows an adopted ask's picture.
fn settle_mode(
    ctx: &SessionContext,
    plan: &crate::session_plan::SessionPlan,
    prepared: bool,
) -> (crate::native::geometry::Intent, u32, bool) {
    let c = &ctx.common;
    let (mut intent, mut bitrate_kbps) = (ctx.terms.intent, c.bitrate_kbps);
    let queued = if prepared {
        None
    } else {
        c.ends.reconfig.try_iter().last()
    };
    let adopted = queued.filter(|a| (a.mode(), a.view()) != (intent.mode(), intent.view()));
    if let Some(ask) = adopted {
        tracing::info!(
            stale = ?intent.mode(),
            adopted = ?ask.mode(),
            view = ?ask.view(),
            "a mode switch was accepted before bring-up finished — building at the new mode \
             instead of building twice"
        );
        intent = ask;
        if plan.codec == crate::encode::Codec::PyroWave {
            let running = ctx.terms.bitrate_auto().then_some(bitrate_kbps);
            let picture = ask.picture();
            bitrate_kbps = pyrowave_mode_kbps(running, &picture, plan, ctx.knobs.pyrowave_max_kbps);
        }
    }
    tracing::info!(
        compositor = ctx.terms.compositor.map_or("none", |c| c.id()),
        mode = ?intent.mode(),
        bitrate_kbps,
        bit_depth = c.bit_depth,
        "punktfunk/1 virtual display"
    );
    (intent, bitrate_kbps, adopted.is_some())
}

/// The session's facts at the mode it builds, on handles of their own. `new` stamps the
/// deadline once the stream is up.
fn session_facts(ctx: &SessionContext, streamed_wire: bool) -> SessionFacts {
    let c = &ctx.common;
    SessionFacts {
        deadline: std::time::Instant::now(),
        terms: ctx.terms.clone(),
        knobs: ctx.knobs,
        life: c.life.clone(),
        counters: c.counters.clone(),
        conn: ctx.conn.clone(),
        streamed_wire,
        perf: pf_host_config::config().perf,
        bringup: c.bringup.clone(),
        stats: c.stats.clone(),
        format_facts: ctx.format_facts.clone(),
    }
}

/// The loop's handles on what other threads read, and the FEC it applies. The send thread's
/// counters and the registry's handles start here, before either holds them.
fn shared_handles(ctx: &SessionContext) -> (Shared, FecState) {
    let s = &ctx.common.shared;
    let shared = Shared {
        acked: s.acked.clone(),
        lossy_window: s.lossy_window.clone(),
        no_wave: s.no_wave.clone(),
        arrival_poke: s.arrival_poke.clone(),
        driver_dropped: Default::default(),
        screen_wire: s.screens.clone(),
        send_spread_us: Default::default(),
        keyframe_left: Default::default(),
        wire_rekeys: Default::default(),
        live_mode: Default::default(),
        force_idr: Default::default(),
        capture_health: Default::default(),
        frame_map: ctx.frame_map.clone(),
        #[cfg(target_os = "linux")]
        gamescope_xwayland: ctx.gamescope_xwayland.clone(),
        resize_ms: ctx.resize_ms.clone(),
        live_bitrate: s.live_bitrate.clone(),
        encoder_ceiling: s.encoder_ceiling.clone(),
        encode_limit_kbps: s.encode_limit_kbps.clone(),
        encode_unproven: s.encode_unproven.clone(),
        client_packets_received: s.client_packets_received.clone(),
        cursor_client_draws: s.cursor_client_draws.clone(),
        tenure: s.tenure.clone(),
        record: s.record.clone(),
        decided: s.decided.clone(),
    };
    let fec = FecState {
        requested: s.fec_requested.clone(),
        target: s.fec_target.clone(),
        last: s.fec_target.load(Ordering::Relaxed),
        pending: None,
        hold_logged: 0,
    };
    (shared, fec)
}

/// The session's display, held as `tenure`, and its request: the Welcome-time prep's display
/// with the pipeline it built, or one opened now with no pipeline yet.
fn open_display(
    prepared: Option<PreparedDisplay>,
    compositor: crate::vdisplay::Compositor,
    tenure: crate::native::geometry::Tenure,
    vd_params: crate::vdisplay::SessionParams,
    (cursor_fwd, gamescope_composite, metadata_composite): CursorPlan,
) -> Result<(DisplayRequest, Option<Pipeline>)> {
    let (vd, pipe) = match prepared {
        Some(p) => (p.vd, Some(p.pipeline)),
        None => {
            // Open first: Windows `open` inits the manager; `vdm()` before that panics.
            let mut vd = crate::vdisplay::open_for(
                compositor,
                vd_params.client_fp,
                vd_params.screen.clone(),
            )?;
            vd_params.apply(&mut *vd);
            (vd, None)
        }
    };
    let cursor = (cursor_fwd, gamescope_composite, metadata_composite);
    Ok((display(vd, compositor, tenure, vd_params, cursor), pipe))
}

/// The display request around `vd`, its park schedule not yet armed.
fn display(
    vd: Box<dyn crate::vdisplay::VirtualDisplay>,
    compositor: crate::vdisplay::Compositor,
    tenure: crate::native::geometry::Tenure,
    vd_params: crate::vdisplay::SessionParams,
    (cursor_fwd, gamescope_composite, metadata_composite): CursorPlan,
) -> DisplayRequest {
    DisplayRequest {
        vd,
        compositor,
        tenure,
        cursor_fwd,
        cursor_client_drew: true,
        gamescope_composite,
        metadata_composite,
        pointer_painted: false,
        // Settled against the portal once the first pipeline is up.
        #[cfg(target_os = "linux")]
        no_overlay_means_off_output: false,
        vd_params,
        #[cfg(target_os = "linux")]
        parked_display: None,
        #[cfg(target_os = "linux")]
        park_attempts: 0,
        #[cfg(target_os = "linux")]
        next_park_at: std::time::Instant::now(),
        #[cfg(target_os = "linux")]
        moves_at_arm: 0,
    }
}

/// Build the first pipeline on the session's display at `intent` and `bitrate_kbps`, over
/// bring-up's eight attempts. PyroWave's parity rides each frame's head at the mode built, and
/// the first screen takes the whole video until further screens move its share. Windows holds
/// the slot's IDD setup guard across the build: it preempts only a prior session on this
/// client's slot.
fn build_first(
    display: &mut DisplayRequest,
    facts: &SessionFacts,
    intent: crate::native::geometry::Intent,
    plan: crate::session_plan::SessionPlan,
    bit_depth: u8,
    bitrate_kbps: u32,
    fec: &FecState,
) -> Result<Pipeline> {
    let mode = intent.mode();
    let _idd_setup_guard = crate::windows::idd::setup_guard(
        plan.capture,
        display.vd_params.client_fp,
        (mode.width, mode.height),
        facts.life.stop_flag(),
    )?;
    let req = first_request(display, facts, intent, plan, bit_depth, bitrate_kbps, fec);
    build_pipeline_with_retry(
        &mut display.vd,
        &req,
        &facts.life.lease_quit(),
        facts.life.stop_flag(),
        None,
        1..=8,
        Some(facts.bringup.as_ref()),
    )
}

/// What the session's first pipeline is built to: screen 0 at `intent`, its rate derived at
/// the FEC share now.
fn first_request(
    display: &DisplayRequest,
    facts: &SessionFacts,
    intent: crate::native::geometry::Intent,
    plan: crate::session_plan::SessionPlan,
    bit_depth: u8,
    bitrate_kbps: u32,
    fec: &FecState,
) -> BuildRequest {
    let mode = intent.mode();
    BuildRequest {
        terms: facts.terms.clone(),
        intent,
        bitrate_kbps,
        bitrate_auto: facts.terms.bitrate_auto(),
        bit_depth,
        enc_of: EncDerive::new(
            &facts.terms,
            mode.refresh_hz,
            fec.target.load(Ordering::Relaxed),
            crate::native::bitrate::SHARE_ALL,
        ),
        plan,
        wire_seq_base: 0,
        screen: 0,
        who: display.vd_params.client_fp,
        glass: display.vd_params.glass(),
    }
}

/// The first pipeline as the loop's live one. The input thread's framing, the clipboard's
/// gamescope and the portal's cursor verdict follow it, the rate it opened at is adopted, the
/// control task's tenure cell takes its display, and `/status` gets the mode it delivers.
fn first_live(
    pipe: Pipeline,
    display: &mut DisplayRequest,
    shared: &Shared,
    mut bitrate_kbps: u32,
    retarget: &tokio::sync::mpsc::UnboundedSender<(u32, AckReason)>,
) -> Live {
    let Pipeline {
        capturer,
        enc,
        frame,
        geometry,
        node_id,
        display_gen,
        bitrate_kbps: built,
        #[cfg(target_os = "linux")]
        lease,
    } = pipe;
    *shared.frame_map.framing() = geometry.reframe();
    #[cfg(target_os = "linux")]
    {
        publish_gamescope_xwayland(&shared.gamescope_xwayland, lease.as_ref());
        display.no_overlay_means_off_output =
            settle_portal_cursor(&*display.vd, &mut display.metadata_composite);
    }
    shared.tenure.adopt(&display.tenure, display_gen);
    adopt_built_bitrate(&mut bitrate_kbps, built, &shared.live_bitrate, retarget);
    // Stats slot only — an ordinary connect is not owed a corrective Reconfigured.
    let delivered = geometry.delivered();
    shared.live_mode.store(
        pack_mode(delivered.width, delivered.height, delivered.refresh_hz),
        Ordering::Relaxed,
    );
    Live {
        enc_src: (frame.format, frame.width, frame.height),
        capturer,
        enc,
        frame,
        geometry,
        cur_node_id: node_id,
        cur_display_gen: display_gen,
        epoch: 0,
        #[cfg(target_os = "linux")]
        lease,
        #[cfg(target_os = "linux")]
        restamp: geometry
            .panel_tick_ns()
            .map(super::encode::SourceStamps::new),
        bitrate_kbps,
        retargeted: false,
        asks: Default::default(),
        applied_share: crate::native::bitrate::SHARE_ALL,
    }
}

/// Start the send thread on the data plane the ramp hands back, and the hook that queues the
/// control task's NACKs ahead of its frames. A ramp step in flight finishes first, within
/// `RAMP_STEP_MAX_MS`, and then what is left of the opening train's hold ([`super::train`]).
/// Depth 3: encode blocks if send falls behind, rather than drop a frame (infinite GOP freeze).
/// Returns the thread and a sender for the further screens.
#[allow(clippy::too_many_arguments)]
fn start_send(
    ramp: ramp::RampServer,
    facts: &SessionFacts,
    shared: &Shared,
    wiring: &SessionShared,
    probe_result_tx: tokio::sync::mpsc::UnboundedSender<ProbeResult>,
    shard_rx: std::sync::mpsc::Receiver<usize>,
    timing_conn: Option<crate::native::link::SessionLink>,
    probe_seq: bool,
    wire_sock: Option<std::net::UdpSocket>,
    client_label: &str,
    codec: crate::encode::Codec,
    slice_wire: bool,
) -> Result<(
    super::send::SendThread,
    Arc<std::sync::mpsc::SyncSender<SendMsg>>,
)> {
    let (frame_tx, frame_rx) = std::sync::mpsc::sync_channel::<SendMsg>(3);
    let frame_tx = Arc::new(frame_tx);
    let (hook, asks) = super::send::resend_hook(&frame_tx);
    *wiring.resend.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
    let stats = SendStats {
        rec: facts.stats.clone(),
        mode: shared.live_mode.clone(),
        codec: codec.as_str(),
        client: client_label.to_owned(),
        plane: facts.conn.plane(),
        bitrate_kbps: shared.live_bitrate.clone(),
        link_kbps: wiring.link_kbps.clone(),
        ports: wiring.ports,
        link_paced: facts.terms.codec == crate::encode::Codec::PyroWave
            && !facts.terms.bitrate_auto(),
        refuted: wiring.refuted.clone(),
        shape: wiring.shape.clone(),
        bringup: facts.bringup.clone(),
        wire_sock,
        driver_dropped: shared.driver_dropped.clone(),
        keyframe_left: shared.keyframe_left.clone(),
        counters: facts.counters.clone(),
        record: shared.record.clone(),
        decided: shared.decided.clone(),
    };
    let (session, probe_rx) = ramp.finish()?;
    let stop = facts.life.stop_flag().clone();
    super::train::wait(shared.decided.as_deref(), &stop);
    let perf = facts.perf;
    let send_spread_us = shared.send_spread_us.clone();
    let wire_rekeys = shared.wire_rekeys.clone();
    let fec_target = wiring.fec_target.clone();
    let thread = std::thread::Builder::new()
        .name("punktfunk-send".into())
        .spawn(move || {
            send_loop(
                session,
                frame_rx,
                asks,
                probe_rx,
                probe_result_tx,
                stop,
                perf,
                send_spread_us,
                wire_rekeys,
                slice_wire,
                fec_target,
                shard_rx,
                stats,
                timing_conn,
                probe_seq,
            )
        })
        .context("spawn send thread")?;
    Ok((
        super::send::SendThread::new(frame_tx.clone(), thread),
        frame_tx,
    ))
}

/// Publish the session to `/status` with the handles its routes act on.
#[allow(clippy::too_many_arguments)]
fn register_session(
    facts: &SessionFacts,
    shared: &Shared,
    plan: &crate::session_plan::SessionPlan,
    bit_depth: u8,
    join: bool,
    client: String,
    client_name: Option<String>,
    controls: crate::session_status::SessionControls,
    game: Option<Arc<crate::gamelease::LeaseShared>>,
) -> crate::session_status::LiveSessionGuard {
    crate::session_status::register(crate::session_status::Registration {
        mode: shared.live_mode.clone(),
        bitrate_kbps: shared.live_bitrate.clone(),
        codec: plan.codec,
        life: facts.life.clone(),
        force_idr: shared.force_idr.clone(),
        client,
        client_name,
        plane: facts.conn.plane(),
        hdr: plan.hdr,
        ttff_ms: facts.bringup.total_slot(),
        last_resize_ms: shared.resize_ms.clone(),
        game,
        capture_health: shared.capture_health.clone(),
        join,
        controls,
        bit_depth,
        chroma: plan.chroma,
        counters: facts.counters.clone(),
        peer: Some(facts.conn.remote_address().ip()),
    })
}

/// Start the session's launch on the display it just opened (generation `cur_display_gen`): the
/// verdict goes to the client's launch channel `outcome`, the lease watches the game's window on
/// the head capture published and looks for it under this session's gamescope, and a dedicated
/// Steam title ends on gamescope's atoms where gamescope sets them. Returns the lease's shared
/// view for the registry and the guard that ends it with the session.
fn start_launch(
    launch: crate::session_launch::SessionLaunch,
    display: &DisplayRequest,
    cur_display_gen: Option<u64>,
    outcome: &crate::gamelease::OutcomeTx,
) -> (
    Option<Arc<crate::gamelease::LeaseShared>>,
    Option<crate::gamelease::SessionGuard>,
) {
    let (vd, params, compositor) = (&*display.vd, &display.vd_params, display.compositor);
    let route = params.route.as_ref();
    let at =
        crate::session_launch::Landed::of(vd, compositor, route, cur_display_gen, params.join_live);
    let extras = crate::session_launch::LeaseExtras {
        outcome: Some(outcome.clone()),
        window: true,
        // Read before the launch, while no later session can have re-pointed the injector's
        // one-per-process slot.
        #[cfg(target_os = "linux")]
        head: crate::inject::stream_output()
            .map(|output| crate::session_status::StreamedHead { compositor, output }),
        scoped: true,
        steam_exit: true,
    };
    let guard = launch.start(&at, extras);
    (
        guard.as_ref().map(crate::gamelease::SessionGuard::shared),
        guard,
    )
}

/// Point the clipboard at the gamescope behind `lease`. A lease with no seat is the box's own
/// gamescope, which the unscoped lookup finds; a non-gamescope session never reads this.
#[cfg(target_os = "linux")]
pub(super) fn publish_gamescope_xwayland(
    xwayland: &pf_clipboard::GamescopeXwayland,
    lease: Option<&crate::capture::OutputLease>,
) {
    let seat = lease.and_then(|l| l.seat()).map(str::to_owned);
    xwayland.set(move || {
        pf_vdisplay::gamescope_xwayland_cursor_targets(seat.as_deref())
            .into_iter()
            .map(|(display, _)| display)
            .collect()
    });
}

/// Announce a host-local rebuild gap so the client does not score a straddling window as congestion.
pub(super) fn announce_pipeline_gap(gap: &tokio::sync::mpsc::UnboundedSender<u32>, gap_ms: u32) {
    if gap_ms == 0 {
        return;
    }
    let _ = gap.send(gap_ms);
}

/// [`announce_pipeline_gap`] for a stall that began at `t0`: every rebuild the loop sits in,
/// failed ones too, since a failed build stalls the stream as long.
pub(super) fn announce_gap_since(
    gap: &tokio::sync::mpsc::UnboundedSender<u32>,
    t0: std::time::Instant,
) {
    announce_pipeline_gap(
        gap,
        t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PyroWave rebuild prices its head parity at the refresh it builds at, not the one the
    /// session ran before the switch.
    #[test]
    fn a_rebuild_prices_parity_at_the_mode_it_builds() {
        let mut f = super::super::swap::tests::fake();
        Arc::get_mut(&mut f.st.facts.terms)
            .expect("the fake holds the only terms")
            .codec = crate::encode::Codec::PyroWave;
        let live = f.st.live.geometry.intent().mode();
        let to = punktfunk_core::Mode {
            refresh_hz: live.refresh_hz * 2,
            ..live
        };
        let to = crate::native::geometry::Intent::of(to, None);
        let req = f.st.build_request(to, f.st.live.bitrate_kbps);
        assert_eq!(req.enc_of.pyrowave_hz(), Some(to.mode().refresh_hz));
    }

    /// A swapped-in encoder opened at the first screen's share in force, whatever the swap's
    /// reason, so the screens' next turn owes it no retarget.
    #[test]
    fn a_swap_takes_the_share_its_encoder_opened_at() {
        use super::super::swap::{Next, SwapReason};
        for why in [
            SwapReason::SessionSwitch,
            SwapReason::ModeSwitch,
            SwapReason::TopologyReassert,
            SwapReason::CaptureLost,
            SwapReason::SourceMode,
            SwapReason::Bitrate,
            SwapReason::Format,
            SwapReason::Pointer,
        ] {
            let mut f = super::super::swap::tests::fake();
            let wire = &f.st.shared.screen_wire;
            wire.primary_share.store(500, Ordering::Relaxed);
            let next = Next::Encoder {
                enc: Box::new(super::super::swap::tests::NullEnc),
                geometry: f.st.live.geometry,
                resized: None,
            };
            f.st.swap_pipeline(next, why);
            assert_eq!(f.st.live.applied_share, 500, "{why:?}");
        }
    }

    /// An epoch says what the source composes: an HDR session over an SDR capture is 8-bit
    /// BT.709, an SDR session is what it negotiated.
    #[test]
    fn an_epoch_tells_the_format_the_source_composes() {
        use crate::encode::{ChromaFormat, Codec};
        use punktfunk_core::quic::ColorInfo;
        let sdr = crate::capture::SyntheticCapturer::new(16, 16, 60);
        let encoder = crate::encode::resolve();
        let plan = |hdr| {
            crate::session_plan::SessionPlan::resolve(
                &encoder,
                10,
                hdr,
                ChromaFormat::Yuv420,
                Codec::H265,
                false,
                false,
                1,
            )
        };
        // VideoToolbox converts packed RGB at studio range, so a macOS session signals that.
        let bt709 = if cfg!(target_os = "macos") {
            ColorInfo::SDR_BT709_STUDIO
        } else {
            ColorInfo::SDR_BT709
        };
        let f = format_of(&plan(true), &sdr, 10);
        assert_eq!((f.bit_depth, f.color), (8, bt709));
        let f = format_of(&plan(false), &sdr, 10);
        assert_eq!((f.bit_depth, f.color), (10, bt709));
    }

    #[test]
    fn adopting_a_rebuilt_rate_tells_the_client() {
        let live = Arc::new(AtomicU32::new(20_000));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(u32, AckReason)>();
        let mut current = 20_000;
        adopt_built_bitrate(&mut current, 20_000, &live, &tx);
        assert_eq!(rx.try_recv().ok(), None);
        adopt_built_bitrate(&mut current, 60_000, &live, &tx);
        assert_eq!(current, 60_000);
        assert_eq!(live.load(Ordering::Relaxed), 60_000);
        // Nobody refused the client anything: the host re-resolved its own rate.
        assert_eq!(rx.try_recv().ok(), Some((60_000, AckReason::Granted)));
    }

    use crate::native::geometry::{Geometry, Intent};
    use crate::native::handshake::tests::mode;

    /// A mode and the view it is shown at, as the rows spell an intent.
    type ModeAsk = (punktfunk_core::Mode, Option<(u32, u32)>);
    use crate::native::geometry::tests::asked;

    /// What a bring-up starts from: the Welcome's mode, rate, codec and view.
    #[derive(Clone, Copy)]
    struct Welcomed {
        mode: punktfunk_core::Mode,
        kbps: u32,
        codec: crate::encode::Codec,
        auto: bool,
        view: Option<(u32, u32)>,
    }

    /// A Mutter session's context for `w` on the fake's link, whose control task accepted
    /// `queued` before bring-up.
    fn context(
        f: &super::super::swap::tests::Fake,
        w: Welcomed,
        queued: &[ModeAsk],
    ) -> SessionContext {
        use std::sync::mpsc::channel;
        use tokio::sync::mpsc::unbounded_channel;
        let (reconfig_tx, reconfig) = channel();
        for ask in queued {
            reconfig_tx
                .send(asked(ask.0, ask.1))
                .expect("the stream's end is open");
        }
        let (host_tp, _) = punktfunk_core::transport::loopback_pair(0, 0);
        let session = punktfunk_core::session::Session::new(
            punktfunk_core::config::Config::defaults(punktfunk_core::config::Role::Host),
            punktfunk_core::session::MediaV2::default(),
            Box::new(host_tp),
        )
        .expect("a host session");
        let shared = crate::native::wiring::SessionShared {
            live_bitrate: Arc::new(AtomicU32::new(w.kbps)),
            encoder_ceiling: Arc::new(std::sync::Mutex::new(
                crate::native::bitrate::EncoderCeiling::new(),
            )),
            encode_limit_kbps: Arc::new(std::sync::atomic::AtomicU32::new(u32::MAX)),
            encode_unproven: Arc::default(),
            client_packets_received: Arc::default(),
            fec_target: Arc::default(),
            fec_requested: Arc::default(),
            link_kbps: Arc::default(),
            refuted: Arc::default(),
            shape: Arc::default(),
            ports: crate::send_pacing::Ports {
                host_kbps: 0,
                client_kbps: 0,
            },
            resend: Arc::default(),
            acked: Arc::default(),
            lossy_window: Arc::default(),
            no_wave: Arc::default(),
            ramp_open: Arc::default(),
            cursor_client_draws: Arc::default(),
            arrival_poke: Arc::default(),
            offload_switch: Arc::default(),
            screens: Arc::new(crate::native::wiring::ScreenWire::new()),
            tenure: Arc::new(crate::native::geometry::TenureCell::new(
                &crate::native::geometry::Tenure::of(None, false),
            )),
            sinks: Arc::default(),
            record: None,
            decided: None,
        };
        let common = StreamCommon {
            session,
            intent: asked(w.mode, w.view),
            seconds: 0,
            life: crate::lifecycle::Lifecycle::new(),
            counters: Default::default(),
            ends: crate::native::wiring::StreamEnds {
                reconfig,
                glass: channel().1,
                format_rx: channel().1,
                format_result_tx: unbounded_channel().0,
                keyframe: channel().1,
                rfi: channel().1,
                bitrate_rx: channel().1,
                shard_rx: channel().1,
                probe_rx: channel().1,
                probe_result_tx: unbounded_channel().0,
                reconfig_result_tx: unbounded_channel().0,
                retarget_tx: unbounded_channel().0,
                gap_tx: unbounded_channel().0,
                caps: crate::native::caps::CapsLane::new().0,
                start_tx: unbounded_channel().0,
                cursor_shape_tx: tokio::sync::watch::channel(None).0,
                screens_rx: channel().1,
                screen_tell_tx: unbounded_channel().0,
            },
            shared,
            bitrate_kbps: w.kbps,
            audio_reserved_kbps: 0,
            shard_payload: 1200,
            timing_conn: None,
            probe_seq: false,
            stats: f.st.facts.stats.clone(),
            client_label: String::new(),
            bringup: f.st.facts.bringup.clone(),
            wire_sock: None,
            codec: w.codec,
            controls: crate::session_status::SessionControls::open(),
            client_name: None,
            hdr: false,
            bit_depth: 8,
            chroma: crate::encode::ChromaFormat::Yuv420,
            color: punktfunk_core::quic::ColorInfo::SDR_BT709,
        };
        let mut terms = crate::native::handshake::tests::terms_for(
            punktfunk_core::quic::Hello {
                bitrate_kbps: if w.auto { 0 } else { w.kbps },
                ..crate::native::handshake::tests::hello_at(w.mode)
            },
            f.st.facts.terms.encoder.clone(),
        );
        (terms.codec, terms.bitrate_kbps) = (w.codec, w.kbps);
        terms.intent = asked(w.mode, w.view);
        terms.pyrowave_max_kbps = f.st.facts.knobs.pyrowave_max_kbps;
        // A session that launches nothing.
        let (launch, ..) = crate::session_launch::SessionLaunch::prepare(
            crate::session_launch::LaunchAsk {
                target: None,
                client: String::new(),
                plane: crate::events::Plane::Native,
                pads: crate::session_launch::PadsAsk::Fixed(Default::default()),
                screen: hermir::Size {
                    width: w.mode.width,
                    height: w.mode.height,
                },
                nests: false,
                prep: Vec::new(),
                prep_env: Vec::new(),
            },
            &common.controls,
            &common.life,
            &|| false,
            Arc::new(|| {}),
        );
        SessionContext {
            common,
            terms: Arc::new(terms),
            format_facts: f.st.facts.format_facts.clone(),
            host_knobs: crate::native::HostKnobs::get(),
            knobs: f.st.facts.knobs,
            conn: f.st.facts.conn.clone(),
            launch,
            launch_outcome: unbounded_channel().0,
            frame_map: Default::default(),
            #[cfg(target_os = "linux")]
            gamescope_xwayland: Default::default(),
            resize_ms: Arc::default(),
            #[cfg(target_os = "linux")]
            input_tx: std::sync::mpsc::sync_channel(1).0,
            #[cfg(target_os = "linux")]
            isolation: None,
            #[cfg(target_os = "linux")]
            input_route: crate::native::input::InputRoute::new(channel().0),
            #[cfg(target_os = "linux")]
            inj_shared_tx: channel().0,
            #[cfg(target_os = "linux")]
            inj_session_tx: None,
            #[cfg(target_os = "linux")]
            follows_seat: false,
            screens: None,
            vr: None,
        }
    }

    /// What bring-up settled: the mode the first build runs at, its rate, whether it adopted an
    /// ask; the view it frames; the ask left for the loop.
    type Settled = (
        (punktfunk_core::Mode, u32, bool),
        Option<(u32, u32)>,
        Option<ModeAsk>,
    );

    /// Bring-up's first phases for `w` with `queued` accepted meanwhile.
    fn settled(w: Welcomed, queued: &[ModeAsk], prepared: bool) -> Settled {
        let f = super::super::swap::tests::fake();
        let ctx = context(&f, w, queued);
        let plan = session_plan(&ctx, crate::vdisplay::Compositor::Mutter, false);
        let (intent, kbps, adopted) = settle_mode(&ctx, &plan, prepared);
        let mode = intent.mode();
        let left = ctx.common.ends.reconfig.try_iter().last();
        let left = left.map(|a| (a.mode(), a.view()));
        ((mode, kbps, adopted), intent.view(), left)
    }

    struct SettleRow {
        name: &'static str,
        welcome: Welcomed,
        queued: Vec<ModeAsk>,
        prepared: bool,
        settled: (punktfunk_core::Mode, u32, bool),
        view: Option<(u32, u32)>,
        left: Option<ModeAsk>,
        verdict: crate::native::tests::Verdict,
    }

    #[rustfmt::skip]
    fn settle_rows() -> Vec<SettleRow> {
        use crate::encode::Codec::{PyroWave, H265};
        use crate::native::tests::Verdict::Wanted;
        let (hd, qhd, uhd) = (mode(1920, 1080, 60), mode(2560, 1440, 60), mode(3840, 2160, 60));
        let hevc = Welcomed { mode: hd, kbps: 20_000, codec: H265, auto: true, view: None };
        let viewed = Welcomed { view: Some((1280, 720)), ..hevc };
        let pyro = Welcomed { kbps: 199_065, codec: PyroWave, auto: false, ..hevc };
        let pyro_auto = Welcomed { kbps: 150_000, auto: true, ..pyro };
        let row = |name, welcome, queued: &[_], prepared, settled, view, left, verdict| SettleRow {
            name, welcome, queued: queued.to_vec(), prepared, settled, view, left, verdict,
        };
        vec![
            row("no ask: the Welcome's mode and rate", hevc, &[], false, (hd, 20_000, false), None,
                None, Wanted),
            row("the Welcome's mode asked again: nothing adopted", hevc, &[(hd, None)], false,
                (hd, 20_000, false), None, None, Wanted),
            row("a new mode asked meanwhile: built at it", hevc, &[(uhd, None)], false,
                (uhd, 20_000, true), None, None, Wanted),
            row("several asks: the last", hevc, &[(uhd, None), (qhd, Some((1280, 720)))], false,
                (qhd, 20_000, true), Some((1280, 720)), None, Wanted),
            row("a view asked at the Welcome's mode: framed at it", hevc,
                &[(hd, Some((1280, 720)))], false, (hd, 20_000, true), Some((1280, 720)), None,
                Wanted),
            row("a viewed Welcome asked again with its view: nothing adopted", viewed,
                &[(hd, Some((1280, 720)))], false, (hd, 20_000, false), Some((1280, 720)), None,
                Wanted),
            row("a viewed Welcome asked its mode with no view: the view cleared", viewed,
                &[(hd, None)], false, (hd, 20_000, true), None, None, Wanted),
            row("PyroWave: re-priced at the adopted mode", pyro, &[(uhd, None)], false,
                (uhd, 796_262, true), None, None, Wanted),
            row("PyroWave: re-priced at the adopted view", pyro, &[(uhd, Some((1280, 720)))], false,
                (uhd, 88_473, true), Some((1280, 720)), None, Wanted),
            row("PyroWave Automatic: the running rate held in the adopted bounds", pyro_auto,
                &[(hd, Some((1280, 720)))], false, (hd, 88_473, true), Some((1280, 720)), None,
                Wanted),
            row("a prepared pipeline: the ask waits for the loop", hevc, &[(uhd, None)], true,
                (hd, 20_000, false), None, Some((uhd, None)), Wanted),
        ]
    }

    /// `settle_mode` over what the control task accepted before bring-up: the mode, rate and
    /// view the first build runs at, and the ask a prepared pipeline leaves for the loop.
    #[test]
    fn geometry_rows() {
        for r in settle_rows() {
            let got = settled(r.welcome, &r.queued, r.prepared);
            let want = (r.settled, r.view, r.left);
            assert_eq!(got, want, "{} ({:?})", r.name, r.verdict);
        }
    }

    /// U3: an ask accepted during bring-up is built once, at its mode and view, and epoch 0
    /// is told at what it delivers and encodes.
    #[test]
    fn an_ask_during_bring_up_is_built_once_and_told() {
        let (live, asked) = (mode(32, 16, 60), mode(64, 32, 60));
        let mut f = super::super::swap::tests::fake();
        let w = Welcomed {
            mode: live,
            kbps: 20_000,
            codec: crate::encode::Codec::H265,
            auto: true,
            view: None,
        };
        let ctx = context(&f, w, &[(asked, Some((32, 16)))]);
        let plan = session_plan(&ctx, crate::vdisplay::Compositor::Mutter, false);
        let (settled, kbps, adopted) = settle_mode(&ctx, &plan, false);
        assert!(adopted);
        assert_eq!(settled.mode(), asked);
        assert!(
            ctx.common.ends.reconfig.try_recv().is_err(),
            "no second build"
        );
        let encoded = (32, 16);
        let pipe = first_pipeline(asked, encoded, kbps);
        let told = connect(&mut f, pipe, (settled, kbps), adopted, &plan);
        assert_eq!(told, (Some((asked, encoded, false)), None));
    }

    /// U3: an ask accepted while a Welcome-time prep built the display is left for the loop,
    /// which rebuilds after bring-up; bring-up tells nothing.
    #[test]
    fn an_ask_during_a_prep_lands_after() {
        let hd = mode(1920, 1080, 60);
        let w = Welcomed {
            mode: hd,
            kbps: 20_000,
            codec: crate::encode::Codec::H265,
            auto: true,
            view: None,
        };
        let ask = (mode(3840, 2160, 60), None);
        let ((settled, _, adopted), _, left) = settled(w, &[ask], true);
        assert_eq!((settled, adopted, left), (hd, false, Some(ask)));
    }

    /// A first pipeline at `mode` whose frames come at `mode`'s rate, encoded at `encoded`,
    /// opened at `kbps`.
    fn first_pipeline(mode: punktfunk_core::Mode, encoded: (u32, u32), kbps: u32) -> Pipeline {
        let size = (mode.width, mode.height);
        let framing = punktfunk_core::video_fit::Reframe {
            source: size,
            crop: [0, 0, size.0, size.1],
            out: encoded,
        };
        let interval = mode.frame_interval();
        Pipeline {
            capturer: Box::new(crate::capture::SyntheticCapturer::new(size.0, size.1, 60)),
            enc: Box::new(super::super::swap::tests::NullEnc),
            frame: super::super::swap::tests::frame(size),
            geometry: Geometry::of(asked(mode, None), size, interval, framing),
            node_id: 2,
            display_gen: Some(2),
            bitrate_kbps: kbps,
            #[cfg(target_os = "linux")]
            lease: None,
        }
    }

    /// What the control task hears at connect: the epoch-0 `Delivered` as
    /// `(mode, encoded, corrects)`, and the rate retargeted.
    type Told = (
        Option<(punktfunk_core::Mode, (u32, u32), bool)>,
        Option<u32>,
    );

    /// `StreamState::new` past its first build: the live pipeline at `(intent, kbps)`, told
    /// when bring-up `adopted` an ask.
    fn connect(
        f: &mut super::super::swap::tests::Fake,
        pipe: Pipeline,
        at: (Intent, u32),
        adopted: bool,
        plan: &crate::session_plan::SessionPlan,
    ) -> Told {
        let (d, rate) = connected(f, pipe, at, adopted, plan);
        let d = d.map(|d| {
            let p = d.picture.mode();
            (d.delivered, (p.width, p.height), d.corrects)
        });
        (d, rate)
    }

    /// [`connect`]: the epoch-0 `Delivered` itself, and the rate retargeted. Without an
    /// adopted ask the Welcome named `intent`.
    fn connected(
        f: &mut super::super::swap::tests::Fake,
        pipe: Pipeline,
        (intent, kbps): (Intent, u32),
        adopted: bool,
        plan: &crate::session_plan::SessionPlan,
    ) -> (Option<crate::native::wiring::Delivered>, Option<u32>) {
        if !adopted {
            let terms = Arc::get_mut(&mut f.st.facts.terms).expect("the fake's own terms");
            (terms.intent, terms.hello.mode) = (intent, intent.mode());
        }
        let (retarget_tx, mut retarget) = tokio::sync::mpsc::unbounded_channel();
        let built = pipe.geometry.reframed(intent, pipe.geometry.reframe());
        let pipe = Pipeline {
            geometry: built,
            ..pipe
        };
        f.st.live = first_live(pipe, &mut f.st.display, &f.st.shared, kbps, &retarget_tx);
        (f.st.plan, f.st.bit_depth) = (*plan, 8);
        f.st.tell_connect(adopted);
        let rate = retarget.try_recv().ok().map(|(kbps, _)| kbps);
        (f.told.try_recv().ok(), rate)
    }

    /// A connect at 3840×2160 with a 1920×1080 view whose first build's framing fell back to
    /// the capture: what epoch 0 tells.
    fn fell_back_at_connect() -> Option<crate::native::wiring::Delivered> {
        let mut f = super::super::swap::tests::fake();
        let (plan, uhd) = (f.st.plan, mode(3840, 2160, 60));
        let pipe = first_pipeline(uhd, (3840, 2160), 20_000);
        let at = asked(uhd, Some((1920, 1080)));
        connected(&mut f, pipe, (at, 20_000), false, &plan).0
    }

    /// U4: a first build whose framing fell back encodes the capture, not the Welcome's view.
    /// Epoch 0 is told: a client that takes configs holds the captured picture, and one that
    /// takes none hears nothing.
    #[test]
    fn a_first_build_that_misses_the_view_is_told() {
        use crate::native::control::tests::{after_connect, older_client_hears};
        let verdict = crate::native::tests::Verdict::Wanted;
        let d = fell_back_at_connect();
        let older = d.as_ref().is_some_and(older_client_hears);
        let (uhd, hd) = (mode(3840, 2160, 60), mode(1920, 1080, 60));
        let (_, picture) = after_connect(uhd, hd, d);
        assert_eq!((picture, older), (None, false), "{verdict:?}");
    }

    /// U16: the control task's PyroWave bounds after that connect follow the captured picture
    /// the stream encodes.
    #[test]
    fn control_bounds_follow_the_first_builds_picture() {
        use crate::native::control::tests::after_connect;
        let verdict = crate::native::tests::Verdict::Wanted;
        let (uhd, hd) = (mode(3840, 2160, 60), mode(1920, 1080, 60));
        let (bounds, _) = after_connect(uhd, hd, fell_back_at_connect());
        assert_eq!(bounds, (248_832, 796_262), "{verdict:?}");
    }

    /// One connect: the Welcome's mode, rate and view, what the first build delivers, encodes
    /// and opened at, and whether bring-up adopted an ask.
    struct ConnectRow {
        name: &'static str,
        mode: punktfunk_core::Mode,
        kbps: u32,
        view: Option<(u32, u32)>,
        delivered: punktfunk_core::Mode,
        encoded: (u32, u32),
        built_kbps: u32,
        adopted: bool,
        told: Told,
        verdict: crate::native::tests::Verdict,
    }

    #[rustfmt::skip]
    fn connects() -> Vec<ConnectRow> {
        use crate::native::tests::Verdict::Wanted;
        let (wide, small) = (mode(64, 32, 60), mode(32, 16, 60));
        let row = |name, (mode, kbps, view), (delivered, encoded, built_kbps), adopted, told,
                   verdict| ConnectRow {
            name, mode, kbps, view, delivered, encoded, built_kbps, adopted, told, verdict,
        };
        vec![
            row("framed as the Welcome said: nothing told", (wide, 20_000, Some((32, 16))),
                (wide, (32, 16), 20_000), false, (None, None), Wanted),
            row("a framing that fell back: epoch 0 told at what it encodes",
                (wide, 20_000, Some((32, 16))), (wide, (64, 32), 20_000), false,
                (Some((wide, (64, 32), false)), None), Wanted),
            row("a mirror fitted inside the Welcome's mode: told, no correction",
                (small, 20_000, None), (wide, (32, 16), 20_000), false,
                (Some((wide, (32, 16), false)), None), Wanted),
            row("a display that runs below the Welcome's rate: told, no correction",
                (wide, 20_000, None), (mode(64, 32, 30), (64, 32), 20_000), false,
                (Some((mode(64, 32, 30), (64, 32), false)), None), Wanted),
            row("a first build that re-pinned its rate: the rate retargeted, the picture told",
                (wide, 20_000, Some((32, 16))), (wide, (64, 32), 40_000), false,
                (Some((wide, (64, 32), false)), Some(40_000)), Wanted),
            row("an adopted ask: epoch 0 told at what it encodes", (wide, 20_000, Some((32, 16))),
                (wide, (32, 16), 20_000), true, (Some((wide, (32, 16), false)), None), Wanted),
            row("an adopted ask the display runs below: told as a correction",
                (wide, 20_000, None), (mode(64, 32, 30), (64, 32), 20_000), true,
                (Some((mode(64, 32, 30), (64, 32), true)), None), Wanted),
        ]
    }

    /// The connect tell: what the control task hears of epoch 0 after bring-up's first build.
    #[test]
    fn connect_rows() {
        for r in connects() {
            let mut f = super::super::swap::tests::fake();
            let plan = f.st.plan;
            let pipe = first_pipeline(r.delivered, r.encoded, r.built_kbps);
            let at = asked(r.mode, r.view);
            let told = connect(&mut f, pipe, (at, r.kbps), r.adopted, &plan);
            assert_eq!(told, r.told, "{} ({:?})", r.name, r.verdict);
        }
    }

    /// U14: a seat's session opens on the route its handshake picked, the seat's own gamescope
    /// in Game Mode or its KWin desktop, a joiner of the seat's screen asks to join, and a game
    /// that runs in the kept gamescope is told to the display. The
    /// pick (`session_switch::connect_route`) reads the host's role and sets the input backend,
    /// and a joiner takes the owner's route inside the handshake: neither runs here.
    #[test]
    fn a_seat_session_opens_on_the_seats_route() {
        use crate::native::geometry::Tenure;
        use crate::vdisplay::Compositor::{Gamescope, Kwin};
        use crate::vdisplay::GamescopeRoute::Spawn;
        let verdict = crate::native::tests::Verdict::Wanted;
        let w = Welcomed {
            mode: mode(1920, 1080, 60),
            kbps: 20_000,
            codec: crate::encode::Codec::H265,
            auto: true,
            view: None,
        };
        let (own, joiner) = (
            Tenure::of(None, false),
            Tenure::of(Some((Default::default(), (1920, 1080))), false),
        );
        for (compositor, route, tenure, kept_hdr) in [
            (Gamescope, Some(Spawn), own, None),
            (Gamescope, Some(Spawn), own, Some(false)),
            (Kwin, None, own, None),
            (Gamescope, Some(Spawn), joiner, None),
        ] {
            let f = super::super::swap::tests::fake();
            let mut ctx = context(&f, w, &[]);
            let terms = Arc::get_mut(&mut ctx.terms).expect("the context's own terms");
            (terms.compositor, terms.gamescope_route) = (Some(compositor), route.clone());
            (terms.tenure, terms.kept_hdr) = (tenure, kept_hdr);
            let plan = session_plan(&ctx, compositor, false);
            let (_, params) = display_request(&ctx, &plan, compositor, false);
            let opens = (params.route, params.join_live, params.game_kept);
            let want = (route, tenure.join_live(), kept_hdr.is_some());
            assert_eq!(opens, want, "{compositor:?} ({verdict:?})");
        }
    }

    /// The game a connect found in the kept gamescope quits before the display opens. A launch
    /// then gets a display of its own kind. A session without one keeps the connect's answer.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_launch_looks_for_the_kept_game_again() {
        let f = super::super::swap::tests::fake();
        let w = Welcomed {
            mode: mode(1920, 1080, 60),
            kbps: 20_000,
            codec: crate::encode::Codec::H265,
            auto: true,
            view: None,
        };
        let mut ctx = context(&f, w, &[]);
        let gamescope = crate::vdisplay::Compositor::Gamescope;
        let terms = Arc::get_mut(&mut ctx.terms).expect("the context's own terms");
        terms.compositor = Some(gamescope);
        terms.gamescope_route = Some(crate::vdisplay::GamescopeRoute::Spawn);
        terms.kept_hdr = Some(false);
        let plan = session_plan(&ctx, gamescope, false);
        let game_kept = |ctx: &SessionContext| {
            let (_, params) = display_request(ctx, &plan, gamescope, false);
            params.game_kept
        };
        assert!(game_kept(&ctx), "it launches nothing");
        let target = crate::library::LaunchTarget {
            game: crate::gamelease::GameRef {
                id: None,
                store: None,
                title: "Steam".into(),
            },
            launcher: true,
            detect: Default::default(),
            command: Some("steam steam://open/main".into()),
            own_workspace: false,
            on_window: Default::default(),
        };
        let (launch, ..) = crate::session_launch::SessionLaunch::prepare(
            crate::session_launch::LaunchAsk {
                target: Some(target),
                client: String::new(),
                plane: crate::events::Plane::Native,
                pads: crate::session_launch::PadsAsk::Fixed(Default::default()),
                screen: hermir::Size {
                    width: w.mode.width,
                    height: w.mode.height,
                },
                nests: false,
                prep: Vec::new(),
                prep_env: Vec::new(),
            },
            &ctx.common.controls,
            &ctx.common.life,
            &|| false,
            Arc::new(|| {}),
        );
        ctx.launch = launch;
        assert!(!game_kept(&ctx), "no gamescope is kept any more");
    }

    /// A seat's session as it starts to follow the seat's switches, built on `built`: whether
    /// it ended, and the compositor of the switch it queued to catch up.
    #[cfg(target_os = "linux")]
    fn seat_start(
        joined: bool,
        built: crate::vdisplay::Compositor,
    ) -> (
        Option<crate::events::SessionEndReason>,
        Option<crate::vdisplay::Compositor>,
    ) {
        let mut f = super::super::swap::tests::fake();
        (f.st.display.compositor, f.st.seat_join) = (built, Some(joined));
        f.st.spawn_session_watcher();
        f.st.following = None;
        let queued = f.st.ends.session_rx.try_recv().ok().map(|s| s.compositor);
        (f.st.facts.life.reason(), queued)
    }

    /// U15: a seat's session started while the seat switched mode catches up. Its own session
    /// queues the seat's switch, which rebuilds it on the seat's compositor. A device joined to
    /// the seat's screen ends as `HostEnded`, and its reconnect joins the new one. A session
    /// already in the seat's mode does neither.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_seat_switch_rebuilds_its_session_and_ends_a_joiner() {
        use super::super::rebuild_plan::DisplayChange;
        use crate::events::SessionEndReason::HostEnded;
        use crate::seats::session_switch::follow;
        use crate::vdisplay::Compositor::{Gamescope, Kwin};
        let verdict = crate::native::tests::Verdict::Wanted;
        for joined in [false, true] {
            // Another test may switch the seat meanwhile: look again until no switch landed.
            let look = || {
                let heard = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let h = heard.clone();
                let (during, game) = follow(Box::new(move |_| {
                    h.store(true, Ordering::Relaxed);
                    true
                }));
                let started = [Gamescope, Kwin].map(|built| seat_start(joined, built));
                let (_, after) = follow(Box::new(|_| false));
                drop(during);
                (!heard.load(Ordering::Relaxed) && after == game).then_some((game, started))
            };
            let (game, started) = (0..50).find_map(|_| look()).expect("a look with no switch");
            let seat = if game { Gamescope } else { Kwin };
            for (built, (ended, queued)) in [Gamescope, Kwin].into_iter().zip(started) {
                let missed = built != seat;
                let want = (
                    (joined && missed).then_some(HostEnded),
                    (!joined && missed).then_some(seat),
                );
                let case = format!("{built:?}, joined {joined} ({verdict:?})");
                assert_eq!((ended, queued), want, "{case}");
                let rebuilds = super::super::rebuild::tests::seat_switch(built, game);
                assert_eq!(
                    rebuilds,
                    missed.then_some(DisplayChange::Switch(seat)),
                    "{case}"
                );
            }
        }
    }

    /// The registry's liveness vocabulary and the wire's are one set, mapped here
    /// and nowhere else. A spawn says nothing; a refusal and a blind adoption
    /// both owe the player a sentence.
    #[test]
    fn the_launch_verdict_follows_what_the_registry_adopted() {
        use punktfunk_core::quic::LaunchOutcomeKind as Kind;

        use crate::session_launch::launch_verdict;
        let spawned = launch_verdict("Quail", None, true);
        assert_eq!(spawned.kind, Kind::Spawned);
        assert!(spawned.message.is_empty());
        assert!(!spawned.kind.needs_telling());

        let refused = launch_verdict("Quail", None, false);
        assert_eq!(refused.kind, Kind::Refused);
        assert!(refused.message.starts_with("Couldn't start Quail"));
        assert!(refused.kind.needs_telling());

        let (fp, app) = (Some("fp-verdict"), Some("custom:verdict"));
        let first = crate::launchreg::claim(fp, app, false, Some(1.0));
        first.launched();
        // Nothing adopted, inside the in-flight window: the host cannot see it.
        let blind = crate::launchreg::claim(fp, app, false, Some(2.0));
        assert!(!blind.must_spawn());
        let out = launch_verdict("Quail", Some(&blind), false);
        assert_eq!(out.kind, Kind::AdoptedUnknown);
        assert!(out.message.contains("start it again"));
        assert!(out.kind.needs_telling());
        blind.abandon();
        drop(first);
    }

    /// How native starts a game, through `launch_session` and `start_launch`, row by
    /// row from the launch table ([`crate::session_launch::launch_rows`]). A session is the
    /// stream loop's fake state, dialled by a device with a certificate of its own. Each test
    /// runs in a child with a scratch config dir.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    mod launch {
        use super::*;
        use crate::events::SessionEndReason;
        use crate::native::scope::SessionScope;
        use crate::session_launch::launch_rows::{self, Setup, Title};
        use crate::session_launch::{seen, SessionLaunch};
        use punktfunk_core::quic::LaunchOutcome;

        /// A dialled session. Field order is drop order: the stream state before the scope that
        /// outlives it, and both before the runtime their links live on.
        struct Session {
            f: super::super::swap::tests::Fake,
            scope: SessionScope,
            /// The device's end of the link.
            client: quinn::Connection,
            outcome: crate::gamelease::OutcomeTx,
            told: tokio::sync::mpsc::UnboundedReceiver<LaunchOutcome>,
            fp: String,
            _endpoints: (quinn::Endpoint, quinn::Endpoint),
            rt: tokio::runtime::Runtime,
        }

        /// A loopback link from a device with a fresh certificate, its end, and its fingerprint.
        fn dial(
            rt: &tokio::runtime::Runtime,
        ) -> (
            crate::native::link::SessionLink,
            quinn::Connection,
            String,
            (quinn::Endpoint, quinn::Endpoint),
        ) {
            use punktfunk_core::quic::endpoint;
            let (cert, key) = endpoint::generate_identity().expect("a device identity");
            let fp = hex::encode(endpoint::fingerprint_of_pem(&cert).expect("its fingerprint"));
            rt.block_on(async {
                let server = endpoint::server("127.0.0.1:0".parse().unwrap()).expect("server");
                let addr = server.local_addr().expect("server address");
                let (client, _) = endpoint::client_pinned_with_identity(
                    None,
                    Some((cert.as_str(), key.as_str())),
                    addr.ip(),
                );
                let client = client.expect("client");
                let (host, device) = tokio::join!(
                    async { server.accept().await.expect("incoming").await },
                    async { client.connect(addr, "punktfunk").expect("dial").await },
                );
                let host = host.expect("host side connects");
                let media = std::net::UdpSocket::bind("127.0.0.1:0").expect("media socket");
                let link = crate::native::link::SessionLink::QuicV2(
                    host.clone(),
                    Arc::new(crate::native::link::V2Link::new(host, Arc::new(media))),
                );
                let device = device.expect("device side connects");
                (link, device, fp, (server, client))
            })
        }

        fn session() -> Session {
            let mut f = super::super::swap::tests::fake();
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("a runtime");
            let (link, client, fp, endpoints) = dial(&rt);
            f.st.facts.conn = link.clone();
            let scope = SessionScope::new(f.st.facts.life.clone(), link);
            let (outcome, told) = tokio::sync::mpsc::unbounded_channel();
            Session {
                f,
                scope,
                client,
                outcome,
                told,
                fp,
                _endpoints: endpoints,
                rt,
            }
        }

        /// What admission settled for this device: the table's profile.
        fn admitted(fp: &str) -> crate::native::Admitted {
            crate::native::Admitted {
                fp_hex: Some(fp.into()),
                grants: punktfunk_core::quic::GRANT_ALL,
                deadline_unix: None,
                access_watch: None,
                expires_in_secs: 0,
                profile_ref: crate::events::ProfileRef {
                    id: launch_rows::PROFILE.into(),
                    display_name: "Kid".into(),
                },
                count: None,
                presence: None,
                knobs: crate::native::SessionKnobs::read(),
                bringup: crate::bringup::Trace::start("launch-test", Arc::default()),
                counters: Default::default(),
                rollover: None,
            }
        }

        /// What the handshake settled: the table's screen and preset, a DualSense, and the
        /// title `launch` names.
        fn agreed(launch: Option<&str>) -> crate::native::Agreed {
            use punktfunk_core::quic::{ColorInfo, Welcome};
            let (width, height) = launch_rows::SCREEN;
            let mode = punktfunk_core::Mode {
                width,
                height,
                refresh_hz: 60,
                refresh_mhz: 0,
            };
            let mut hello = crate::native::handshake::tests::hello_at(mode);
            hello.launch = launch.map(str::to_string);
            let terms = crate::native::handshake::tests::terms_for(hello, crate::encode::resolve());
            let welcome = Welcome {
                mode,
                fec: punktfunk_core::config::FecConfig {
                    scheme: punktfunk_core::config::FecScheme::Gf16,
                    fec_percent: 20,
                    max_data_per_block: 4096,
                },
                shard_payload: 1200,
                frames: 0,
                compositor: punktfunk_core::config::CompositorPref::Auto,
                gamepad: punktfunk_core::config::GamepadPref::DualSense,
                bitrate_kbps: 20_000,
                bit_depth: 8,
                color: ColorInfo::SDR_BT709,
                chroma_format: punktfunk_core::quic::CHROMA_IDC_420,
                audio_channels: 2,
                codec: crate::encode::Codec::H265,
                host_caps: 0,
                mgmt_port: 0,
                grants: punktfunk_core::quic::GRANT_ALL,
                expires_in_secs: 0,
                audio_codec: punktfunk_core::quic::AUDIO_CODEC_OPUS,
                audio_rate_hz: punktfunk_core::audio::SAMPLE_RATE_HZ,
                audio_bits: 16,
                audio_frame_us: 0,
                host_caps2: 0,
                audio_layout: 0,
            };
            crate::native::Agreed {
                n: crate::native::handshake::Negotiated {
                    terms: Arc::new(terms),
                    welcome,
                    client_label: None,
                    client_os: String::new(),
                    preset: Some(crate::events::PresetRef {
                        id: launch_rows::PRESET.into(),
                        name: "Handheld".into(),
                    }),
                    abr_features: 0,
                    client_link: Default::default(),
                    stamp_error_us: None,
                    probe_only: false,
                    host_link: Default::default(),
                    prep: None,
                    isolation: std::sync::Mutex::new(None),
                    reservation: std::sync::Mutex::new(None),
                    features: Default::default(),
                    resolved: crate::profiles::Resolved {
                        id: launch_rows::PROFILE.into(),
                        display_name: "Kid".into(),
                        os_account: crate::profiles::OsAccount::Operator,
                        home: Default::default(),
                        via: crate::profiles::ResolveVia::Asked,
                        owner: true,
                    },
                    launch_dropped: false,
                    vr: None,
                },
                codec: crate::encode::Codec::H265,
                gates: crate::native::caps::ModeGates {
                    per_client_mode: true,
                    mirrors: false,
                    vr: false,
                },
                told: crate::native::caps::ToldCaps::new(Default::default(), Default::default()),
                format_change_ok: false,
                screens: None,
            }
        }

        /// The session's launch, settled before its display opens, under the controls a session
        /// carries: its device, preset and profile.
        fn settle(s: &mut Session, launch: Option<&str>) -> SessionLaunch {
            let (who, agreed) = (admitted(&s.fp), agreed(launch));
            let mut controls = crate::session_status::SessionControls::open();
            controls.fingerprint = who.fp_hex.clone();
            controls.preset = agreed.n.preset.clone();
            controls.profile = Some(who.profile_ref.clone());
            let settled =
                crate::native::launch::launch_session(&mut s.scope, &agreed, &controls, &s.outcome);
            s.rt.block_on(settled).expect("the launch settles")
        }

        /// A display that answers what `spawned_here` says of its gamescope, and runs `at_drop`
        /// when it drops. The rest is the fake's display.
        struct Shown<F: FnMut() + Send> {
            vd: Box<dyn crate::vdisplay::VirtualDisplay>,
            spawned_here: bool,
            at_drop: F,
        }

        impl<F: FnMut() + Send> crate::vdisplay::VirtualDisplay for Shown<F> {
            fn kind(&self) -> crate::vdisplay::DisplayKind {
                self.vd.kind()
            }
            fn create(
                &mut self,
                screen: &crate::vdisplay::Screen,
            ) -> anyhow::Result<crate::vdisplay::VirtualOutput> {
                self.vd.create(screen)
            }
            fn nested_launch_started(&self) -> bool {
                self.spawned_here
            }
        }

        impl<F: FnMut() + Send> Drop for Shown<F> {
            fn drop(&mut self) {
                (self.at_drop)()
            }
        }

        /// Opens the display `setup` describes, as bring-up leaves it, with `at_drop` run when
        /// it drops.
        fn show(
            s: &mut Session,
            setup: &Setup,
            l: &SessionLaunch,
            at_drop: impl FnMut() + Send + 'static,
        ) {
            let d = &mut s.f.st.display;
            d.vd_params.launch = l.command().map(str::to_owned);
            d.vd_params.join_live = setup.joined;
            if setup.mirrored {
                d.tenure = crate::native::geometry::Tenure::of(None, true);
            }
            #[cfg(target_os = "linux")]
            if setup.gamescope.is_some() {
                d.compositor = crate::vdisplay::Compositor::Gamescope;
                d.vd_params.route = Some(crate::vdisplay::GamescopeRoute::Spawn);
            }
            #[cfg(target_os = "linux")]
            let spawned_here = setup.gamescope == Some(true);
            #[cfg(not(target_os = "linux"))]
            let spawned_here = false;
            let vd = std::mem::replace(&mut d.vd, Box::new(NoDisplay));
            d.vd = Box::new(Shown {
                vd,
                spawned_here,
                at_drop,
            });
        }

        /// Stands in for the fake's display while [`show`] wraps it.
        struct NoDisplay;

        impl crate::vdisplay::VirtualDisplay for NoDisplay {
            fn kind(&self) -> crate::vdisplay::DisplayKind {
                crate::vdisplay::DisplayKind::Own(crate::vdisplay::Compositor::Kwin)
            }
            fn create(
                &mut self,
                _screen: &crate::vdisplay::Screen,
            ) -> anyhow::Result<crate::vdisplay::VirtualOutput> {
                anyhow::bail!("never shown")
            }
        }

        /// The launch on the display it just opened, as `StreamState::new` starts it.
        fn start(
            s: &mut Session,
            l: SessionLaunch,
        ) -> (
            Option<Arc<crate::gamelease::LeaseShared>>,
            Option<crate::gamelease::SessionGuard>,
        ) {
            start_launch(l, &s.f.st.display, s.f.st.live.cur_display_gen, &s.outcome)
        }

        /// What the client has been told so far, in order.
        fn told(s: &mut Session) -> Vec<LaunchOutcome> {
            std::iter::from_fn(|| s.told.try_recv().ok()).collect()
        }

        /// A library title for `setup`, named `name`, running `command` with `prep`.
        fn title(
            setup: &Setup,
            name: &str,
            command: &str,
            prep: &[crate::hooks::PrepCmd],
        ) -> Option<String> {
            match setup.title {
                Title::None => None,
                Title::Runs => Some(launch_rows::add_title(name, false, command, prep)),
                Title::FilesNeverCome => Some(launch_rows::add_title(name, true, command, prep)),
            }
        }

        /// The planes of a session whose handshake claimed an isolation id: that id's planes,
        /// and the sink and mic of its own.
        #[cfg(target_os = "linux")]
        fn isolated_planes(
            agreed: &crate::native::Agreed,
            id: &str,
        ) -> crate::native::planes::SessionPlanes {
            let claim = crate::native::IsolationClaim::take(id);
            *agreed.n.isolation.lock().unwrap() = Some(claim);
            let (inj_tx, _) = std::sync::mpsc::channel();
            let mic_tx = std::sync::mpsc::sync_channel(1).0;
            crate::native::planes::SessionPlanes::for_session(&agreed.n, &inj_tx, mic_tx)
        }

        /// The planes take the isolation id the handshake claimed.
        #[cfg(target_os = "linux")]
        #[test]
        fn the_planes_take_the_isolation_id_the_handshake_claimed() {
            let agreed = agreed(None);
            let planes = isolated_planes(&agreed, "feedcaf1");
            let id = planes.isolation.as_ref().map(|i| i.id.as_str());
            assert_eq!(id, Some("feedcaf1"));
            assert!(
                planes.isolated_audio().is_some(),
                "a sink and mic of its own"
            );
            assert!(agreed.n.isolation.lock().unwrap().is_none());
        }

        /// An isolated session's audio plane captures the session's own sink, not the box's.
        #[cfg(target_os = "linux")]
        #[test]
        #[ignore = "needs PipeWire with WirePlumber — run with --ignored"]
        fn an_isolated_sessions_audio_plane_captures_its_own_sink() {
            let mut s = session();
            let agreed = agreed(None);
            s.scope.set_planes(isolated_planes(&agreed, "feedcaf2"));
            let published = Arc::new(std::sync::Mutex::new(None::<String>));
            let controls = crate::session_status::SessionControls::open();
            crate::native::planes::spawn_audio_plane(
                &mut s.scope,
                crate::native::Punktfunk1Source::Virtual,
                &Default::default(),
                &agreed.n.welcome,
                None,
                &published,
                &controls,
                &Default::default(),
                None,
                false,
                false,
            );
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let sink = loop {
                if let Some(sink) = published.lock().unwrap().clone() {
                    break sink;
                }
                assert!(std::time::Instant::now() < until, "no capture opened");
                std::thread::sleep(std::time::Duration::from_millis(50));
            };
            assert_eq!(sink, "punktfunk-speaker-iso-feedcaf2");
            s.f.st
                .facts
                .life
                .stop_flag()
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }

        /// Every row of the launch table, through native's launch.
        #[test]
        fn every_launch_row_runs_through_natives_launch() {
            const TEST: &str = "every_launch_row_runs_through_natives_launch";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            launch_rows::settings(true);
            let unknown = "0".repeat(64);
            for row in launch_rows::cases(&unknown, &unknown)
                .into_iter()
                .map(|c| c.row)
            {
                let mut s = session();
                // The table names the session's fingerprint, which this dial just made.
                let case = launch_rows::cases(&s.fp, &s.fp)
                    .into_iter()
                    .find(|c| c.row == row)
                    .expect("the row");
                let want = case.native;
                let id = title(
                    &case.setup,
                    &format!("{row:?}"),
                    &launch_rows::command(),
                    &[],
                );
                if case.setup.running_already {
                    launch_rows::launched_before(&s.fp, id.as_deref());
                }
                seen::take();
                let l = settle(&mut s, id.as_deref());
                show(&mut s, &case.setup, &l, || {});
                let (published, guard) = start(&mut s, l);
                let steps = seen::take();
                let told = told(&mut s).into_iter().map(|o| o.kind).collect();
                drop(published);
                let guard = guard.is_some_and(|guard| {
                    drop(guard);
                    launch_rows::reclaimable(&s.fp, id.as_deref())
                });
                assert_eq!(launch_rows::answer(steps, guard, told), want, "row {row:?}");
            }
        }

        /// A game's exit ends a native session as `GameExited` and closes its link with the
        /// app-exited code, unless the host keeps the stream up at a game's exit, or the game
        /// went down with a switch of the box's session.
        #[test]
        fn a_native_game_exit_ends_the_session_unless_the_host_keeps_it() {
            const TEST: &str = "a_native_game_exit_ends_the_session_unless_the_host_keeps_it";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            let ends = |name: &str, on_exit: bool, switched: bool| {
                launch_rows::settings(on_exit);
                seen::switch_sessions(switched);
                let setup = launch_rows::plain();
                let id = title(&setup, name, &launch_rows::command(), &[]);
                let mut s = session();
                let l = settle(&mut s, id.as_deref());
                show(&mut s, &setup, &l, || {});
                let _game = start(&mut s, l);
                seen::fire_exit();
                seen::switch_sessions(false);
                // The close reaches the device a round trip later; a second is plenty on loopback.
                let wait = std::time::Duration::from_secs(1);
                let closed = s.rt.block_on(async {
                    match tokio::time::timeout(wait, s.client.closed()).await {
                        Ok(quinn::ConnectionError::ApplicationClosed(c)) => {
                            Some(c.error_code.into_inner())
                        }
                        Ok(other) => panic!("closed otherwise: {other}"),
                        Err(_) => None,
                    }
                });
                (s.f.st.facts.life.reason(), closed)
            };
            assert_eq!(
                ends("Exits", true, false),
                (
                    Some(SessionEndReason::GameExited),
                    Some(punktfunk_core::quic::APP_EXITED_CLOSE_CODE.into())
                )
            );
            assert_eq!(
                ends("Kept", false, false),
                (None, None),
                "the host keeps it"
            );
            #[cfg(target_os = "linux")]
            assert_eq!(
                ends("Switched", true, true),
                (None, None),
                "a session switch"
            );
        }

        /// Native tells the client its launch verdict after the spawn and before the lease, so
        /// a launch that dies at once is told after its verdict, on the same channel.
        #[test]
        fn natives_verdict_comes_before_what_the_lease_reports() {
            const TEST: &str = "natives_verdict_comes_before_what_the_lease_reports";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            launch_rows::settings(true);
            let setup = launch_rows::plain();
            let id = title(&setup, "Dies", "exit 3", &[]);
            let mut s = session();
            let l = settle(&mut s, id.as_deref());
            show(&mut s, &setup, &l, || {});
            let _game = start(&mut s, l);
            let mut kinds = Vec::new();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while kinds.len() < 2 && std::time::Instant::now() < deadline {
                kinds.extend(told(&mut s).into_iter().map(|o| o.kind));
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            use punktfunk_core::quic::LaunchOutcomeKind as Told;
            assert_eq!(kinds, [Told::Spawned, Told::Failed]);
        }

        /// A dedicated Steam title in a gamescope this session spawned ends on gamescope's atoms:
        /// the session takes one exit rule, after the spawn and before the lease, and gives it to
        /// the Steam watcher. The lease's own exit only reports.
        #[cfg(target_os = "linux")]
        #[test]
        fn natives_steam_watcher_takes_the_one_exit_rule() {
            const TEST: &str = "natives_steam_watcher_takes_the_one_exit_rule";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            launch_rows::settings(true);
            let setup = Setup {
                gamescope: Some(true),
                ..launch_rows::plain()
            };
            let id = title(&setup, "Steam", "steam steam://rungameid/4000", &[]);
            let mut s = session();
            seen::take();
            let l = settle(&mut s, id.as_deref());
            show(&mut s, &setup, &l, || {});
            let _game = start(&mut s, l);
            let steps = seen::take();
            let rules: Vec<_> = steps
                .iter()
                .filter(|s| matches!(s, seen::Step::ExitRule { .. }))
                .collect();
            assert_eq!(rules, [&seen::Step::ExitRule { box_session: false }]);
            let answer = launch_rows::answer(steps, false, Vec::new());
            assert!(
                answer.lease.is_some_and(|l| l.nested),
                "the lease follows gamescope"
            );
            seen::fire_exit();
            assert_eq!(
                s.f.st.facts.life.reason(),
                None,
                "the lease's exit only reports"
            );
            s.f.st
                .facts
                .life
                .stop_flag()
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }

        /// Prep runs before the display opens. At the end the session's registration with its
        /// published game drops first, then the guard, then the display, and the session's scope,
        /// which holds prep, undoes it last, in reverse.
        #[test]
        fn native_prep_is_undone_last_in_reverse() {
            const TEST: &str = "native_prep_is_undone_last_in_reverse";
            if !launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            launch_rows::settings(true);
            let log = pf_paths::config_dir().join("prep.log");
            let setup = launch_rows::plain();
            let prep = launch_rows::prep_steps(&log);
            let id = title(&setup, "Prep", &launch_rows::command(), &prep);
            let mut s = session();
            let l = settle(&mut s, id.as_deref());
            assert_eq!(launch_rows::log_lines(&log, 2), ["a", "b"]);
            let at_display_drop = Arc::new(std::sync::Mutex::new(None));
            let seen_at_drop = at_display_drop.clone();
            let watched = log.clone();
            show(&mut s, &setup, &l, move || {
                let seen = (
                    launch_rows::only_grace_row("Prep"),
                    launch_rows::log_lines(&watched, 0),
                );
                *seen_at_drop.lock().unwrap() = Some(seen);
            });
            let (published, guard) = start(&mut s, l);
            let st = &mut s.f.st;
            st.game_life = guard;
            st.live_session = register_session(
                &st.facts,
                &st.shared,
                &st.plan,
                8,
                false,
                "prep-test".into(),
                None,
                crate::session_status::SessionControls::open(),
                published,
            );
            let Session { f, scope, .. } = s;
            drop(f);
            let (grace_only, lines) = at_display_drop.lock().unwrap().take().unwrap();
            assert!(
                grace_only,
                "the published game and the guard drop before the display"
            );
            assert_eq!(lines, ["a", "b"], "prep holds while the display drops");
            drop(scope);
            assert_eq!(
                launch_rows::log_lines(&log, 4),
                ["a", "b", "undo-b", "undo-a"]
            );
        }
    }
}
