//! Native mid-stream control task.
//!
//! After handshake the control stream stays open. This task is its sole writer:
//! inbound client requests share a `select!` with outbound probe results, mode
//! corrections, bitrate retargets, pipeline gaps, shard-payload changes, cursor
//! shapes, clipboard offers, dragged files, host load, and access updates. Validated changes go to the
//! data-plane thread over the session's mpsc bridges.
//!
//! `run` is the `select!` over a `ControlTask`: one method per arm here, one per inbound
//! message in `inbound.rs`, the `SetBitrate` answer in `rate.rs`. Every loss report, RFI and
//! keyframe ask lands here, so the per-minute `link health` line ([`crate::link_health`]) is
//! counted and emitted here too.
//!
//! `select!` drops the inbound read future whenever a sibling fires, so framing uses a
//! [`FrameReader`](punktfunk_core::quic::v2::io::FrameReader). An arm whose sender can drop
//! mid-session is disabled on `None` (`Closed`), or a closed mpsc busy-spins.
//!
//! Evidence: `design/shard-payload-reneg.md`, `design/per-client-access.md`,
//! `design/clipboard-and-file-transfer.md`.

mod drag;
mod inbound;
mod rate;

use super::*;
use crate::native::bitrate::{fec_pct, pyrowave_bounds_kbps, UnrecoveredRun, FEC_WHOLE_FRAME};
use crate::native::caps::{LiveCaps, ModeGates, ToldCaps};
use crate::native::geometry::Picture;
use pf_clipboard::ClipCoordCmd;
use punktfunk_core::abr::governor::{ShareWindow, NO_SHARE_KBPS};
use punktfunk_core::abr::record::AskedBy;
use punktfunk_core::abr::{Shape, ShapeState};
use punktfunk_core::quic::v2::{dgram::Feedback, io as v2io, msg as v2msg};
use punktfunk_core::quic::{AckReason, ClipControl, ClipOffer, ClipState, HostLoad, RateLine};

/// The ack this client can read. The reason byte goes only to a client that
/// asked for it (`EXT_ABR_ACK_REASON`); every other client gets the rate alone,
/// whatever the host knows.
fn bitrate_ack(kbps: u32, why: AckReason, client_reads_reason: bool) -> BitrateChanged {
    BitrateChanged {
        bitrate_kbps: kbps,
        reason: client_reads_reason.then_some(why),
    }
}

/// Least time between two `RateLine`s. What sets the rate may change with every frame.
const LINE_EVERY: std::time::Duration = std::time::Duration::from_millis(250);

/// The next value `told` has for the client, no sooner than `at`. Never, for a session with no
/// `told`.
async fn next_told<T: Copy>(
    told: &mut Option<tokio::sync::watch::Receiver<Option<T>>>,
    at: tokio::time::Instant,
) -> Option<T> {
    if let Some(told) = told {
        tokio::time::sleep_until(at).await;
        if told.changed().await.is_ok() {
            return *told.borrow_and_update();
        }
    }
    std::future::pending().await
}

/// When each of the governor's up-moves may next go out.
struct ShareClocks {
    room: std::time::Instant,
    lift: std::time::Instant,
}

impl ShareClocks {
    fn new(now: std::time::Instant) -> Self {
        ShareClocks {
            room: now + punktfunk_core::abr::governor::SHARE_CLOCK,
            lift: now + punktfunk_core::abr::governor::SHARE_LIFT_CLOCK,
        }
    }

    fn take(&mut self, now: std::time::Instant) -> punktfunk_core::abr::governor::Clocks {
        let out = punktfunk_core::abr::governor::Clocks {
            room: now >= self.room,
            lift: now >= self.lift,
        };
        if out.room {
            self.room = now + punktfunk_core::abr::governor::SHARE_CLOCK;
        }
        if out.lift {
            self.lift = now + punktfunk_core::abr::governor::SHARE_LIFT_CLOCK;
        }
        out
    }
}

/// What a client's report window leaves this session: the share of the path it is on, if
/// the governor has one to send.
///
/// The report is the boundary both figures are read over, so closing the window
/// and asking are one step ([`crate::session_status::share_for`]). A group of
/// one never has a share. The id is `0` until the video loop registers the
/// session, and before that there is nothing for a sibling to share with.
#[allow(clippy::too_many_arguments)]
fn delivery_share(
    now: std::time::Instant,
    packets_received: u64,
    counters: &crate::session_status::SessionCounters,
    window: &mut ShareWindow,
    clocks: &mut ShareClocks,
    automatic: bool,
    wire_bytes: u64,
) -> Option<u32> {
    let (offered, delivered, streaming) = window.close(
        now,
        counters.link.egress_bytes(),
        packets_received,
        wire_bytes,
    );
    counters
        .share
        .publish(now, automatic, offered, delivered, streaming);
    let id = counters.link.session_id();
    (id != 0)
        .then(|| crate::session_status::share_for(id, clocks.take(now)))
        .flatten()
}

/// Whether feedback number `n` is one this task has not acted on: ahead of `last` in wrap
/// order over `0..=max`. Moves `last` when it is. `0` carries nothing.
fn take_newer(n: u32, last: &mut u32, max: u32) -> bool {
    let ahead = n.wrapping_sub(*last) & max;
    if n == 0 || ahead == 0 || ahead > max / 2 {
        return false;
    }
    *last = n;
    true
}

/// The shape the client asks for, or the host where its rule decides, for the send loop; logged
/// when it moves. Either asks for the wake shape or nothing: line rate and the smooth spread are
/// the operator's. Returns whether the wake shape is on.
fn apply_shape(slot: &std::sync::atomic::AtomicU8, asked: u8) -> bool {
    use crate::send_pacing::Shape;
    let shape = match Shape::from_u8(asked) {
        Shape::Wake => Shape::Wake,
        _ => Shape::Auto,
    };
    if slot.swap(shape as u8, Ordering::Relaxed) != shape as u8 {
        tracing::info!(?shape, "delivery shape changed");
    }
    shape == Shape::Wake
}

/// Report windows running with a frame lost that refute an unmeasured link.
const DEAD_WINDOWS: u32 = 2;

/// The report windows' evidence for [`crate::send_pacing::Refutation`]: an
/// [`UnrecoveredRun`] of [`DEAD_WINDOWS`], unless this window's loss is the client's own head
/// signature.
fn refute_on_dead_windows(
    refuted: &crate::send_pacing::Refutation,
    unrecovered_run: u32,
    fb: &Feedback,
) {
    if unrecovered_run >= DEAD_WINDOWS
        && !punktfunk_core::abr::shows_head_loss(fb.head, fb.mid, fb.tail, fb.sock_drops)
    {
        refuted.raise(crate::send_pacing::Evidence::DeadWindows);
    }
}

/// A report window that showed loss: an ask landed in it, a frame died in it, or its lost
/// shards fell at the frames' heads or tails. A client whose frames lean on confirmed
/// references asks for nothing when one dies, so the dead frame's own share has to count.
fn window_shows_loss(unrecovered_run: u32, fb: &Feedback) -> bool {
    unrecovered_run > 0
        || fb.dead_ppm > 0
        || punktfunk_core::abr::shows_loss_shape(fb.head, fb.mid, fb.tail, fb.sock_drops)
}

/// The loss of a report window: what the client says, or since `mark` what the host counted where
/// its rule decides the rate.
fn window_loss_ppm(
    decided: Option<&crate::native::abr::Decided>,
    mark: &mut u64,
    fb: &Feedback,
) -> u32 {
    decided.map_or(fb.loss_ppm, |decided| decided.lost_ppm(mark))
}

/// Takes a report window into the host's own choice of shape, by the client's rule: loss at the
/// frames' heads wakes it.
fn wake_shape(state: &mut ShapeState, fb: &Feedback, now: std::time::Instant) -> Shape {
    let at_heads = punktfunk_core::abr::shows_head_loss(fb.head, fb.mid, fb.tail, fb.sock_drops);
    state.note(at_heads, fb.head <= fb.mid.saturating_add(fb.tail), now);
    if state.on() {
        Shape::Wake
    } else {
        Shape::Auto
    }
}

/// A probe's target, the bring-up ramp's steps included, under 0.9 `L_hard` when a port is
/// known. The result reports what was offered, so a bounded round says so itself.
fn probe_bound(target_kbps: u32, ports: crate::send_pacing::Ports) -> u32 {
    match ports.hard_kbps() {
        0 => target_kbps,
        p => target_kbps.min(p / 10 * 9),
    }
}

/// Whether this probe request is as short as a bring-up ramp step.
///
/// The length bound is the ramp's exemption from the spacing. Without it a
/// client could hold the window open with `MAX_PROBE_MS` bursts at the probe
/// ceiling, which is the uplink-pinning the spacing exists against.
fn is_ramp_length(req: &ProbeShaped) -> bool {
    req.duration_ms <= super::stream::RAMP_STEP_MAX_MS
}

/// One speed-test burst per 10 s. Each burst is already clamped (`MAX_PROBE_MS`,
/// `MAX_PROBE_KBPS`); without a count cap a client can pause video and pin the uplink.
///
/// A ramp step neither waits on the spacing nor starts it: a ramp cut short
/// by the first frame asks for its burst two seconds later, and that burst is
/// the only measurement the session gets. A short step just after the window
/// closed is still the ramp's — the client asks each step once the last one
/// drained, and a re-ask can cross the close.
#[derive(Default)]
struct ProbeSpacing {
    last: Option<std::time::Instant>,
    /// When a short step last arrived with the ramp window open.
    last_ramp_step: Option<std::time::Instant>,
}

impl ProbeSpacing {
    const INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);
    /// How long after the last in-window step a short step still counts as the
    /// ramp's. A step settles within a round trip of its answer; only in-window
    /// steps restart this clock, so it cannot be chained past the window.
    const RAMP_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

    /// Whether to serve this request. `short` is ramp length
    /// ([`is_ramp_length`]); `open` is the ramp window.
    fn admit(&mut self, now: std::time::Instant, short: bool, open: bool) -> bool {
        if short && open {
            self.last_ramp_step = Some(now);
            return true;
        }
        let in_grace = self
            .last_ramp_step
            .is_some_and(|t| now.duration_since(t) < Self::RAMP_GRACE);
        if short && in_grace {
            return true;
        }
        if self
            .last
            .is_some_and(|t| now.duration_since(t) < Self::INTERVAL)
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// Named fields, not a 30-argument spawn: `client_codecs` and `host_codecs` are both bare
/// `u8`, so a positional swap would compile and fail at runtime.
pub(super) struct Task {
    pub(super) ctrl_send: super::link::CtlSend,
    pub(super) ctrl_recv: super::link::CtlReader,
    /// What the handshake settled.
    pub(super) terms: Arc<super::handshake::SessionTerms>,
    /// The session's media clock: clock echoes leave in its time.
    pub(super) clock: std::sync::Arc<punktfunk_core::quic::v2::clock::SessionClock>,
    /// The input thread's queue, shared with the datagram loop: a key edge off the
    /// control stream lands in the same order-preserving line as the pointer.
    pub(super) input_tx: std::sync::mpsc::SyncSender<super::input::ClientInput>,
    /// Epoch 0's `StreamConfig` with this host's link facts, sent as the task starts.
    pub(super) stream_config: v2msg::StreamConfig,
    /// The client moves its mode on configs (`FEATURE_STREAM_CONFIG`). Otherwise a switch is
    /// corrected with a second `Reconfigured`.
    pub(super) anchored: bool,
    pub(super) codec: crate::encode::Codec,
    /// Whether a mode switch is taken, and whether its rate keeps a fraction, by compositor.
    pub(super) gates: ModeGates,
    /// What the client holds of the session's capabilities. Its Welcome's at first.
    pub(super) told: ToldCaps,
    /// The client's decodable codecs, its preference and what this source encodes: what a
    /// codec ask picks among.
    pub(super) client_codecs: u8,
    pub(super) preferred_codec: punktfunk_core::quic::CodecPreference,
    pub(super) host_codecs: u8,
    /// The client rebuilds its decoder on a format epoch, and this session owns its capture.
    pub(super) format_change_ok: bool,
    pub(super) adaptive_fec: bool,
    /// PyroWave session whose client asked Automatic (`Hello.bitrate_kbps ==
    /// 0`): it adapts between its floor and the pin. An explicit one runs at
    /// the pin, which its bring-up ramp may lower once while `ramp_open` holds.
    pub(super) pyrowave_automatic: bool,
    /// One wire packet, bytes. Turns the client's delivery count into the rate
    /// the governor divides, and the shard the parity rule sizes against.
    pub(super) wire_bytes: u64,
    /// Client set `EXT_ABR_ACK_REASON` in its `ClientHello`: its `BitrateChanged`
    /// may carry the reason byte. Core sets it for every embedder; a client that
    /// leaves it clear gets the rate alone ([`bitrate_ack`]).
    pub(super) ack_reason: bool,
    /// The client's feedback datagrams, from the session's datagram reader.
    pub(super) feedback_rx: tokio::sync::mpsc::Receiver<punktfunk_core::quic::v2::dgram::Feedback>,
    /// Weak, so the channel still closes with the datagram reader. An older client's
    /// control-stream reports join the datagram's feedback through it.
    pub(super) feedback_tx:
        tokio::sync::mpsc::WeakSender<punktfunk_core::quic::v2::dgram::Feedback>,
    /// A diagnostic session (`EXT_DELIVERY_PROBE_ONLY`): every probe is served, with no
    /// spacing. The session holds no pipeline, and the stream thread bounds what it costs.
    pub(super) probe_only: bool,
    /// The control halves of the session's channels to the stream thread.
    pub(super) ends: super::wiring::ControlEnds,
    /// Encoder truth read at `SetBitrate`, so the ack never exceeds what the encoder will run,
    /// and the FEC, link, ramp and cursor values this task shares with the stream thread.
    pub(super) shared: super::wiring::SessionShared,
    pub(super) clip_enabled: Arc<AtomicBool>,
    pub(super) clip: pf_clipboard::ClipCoord,
    /// A gamescope session's Xwayland, for a clipboard that moves there.
    pub(super) gamescope_xwayland: pf_clipboard::GamescopeXwayland,
    /// LIVE grant mask, same atomic the datagram filter reads. Deadline/watch
    /// folds console edits in, so a later `ClipControl`/`ClipOffer` sees them.
    pub(super) session_grants: Arc<AtomicU32>,
    /// Sole writer for `AccessUpdate`s: the deadline/watch task and the per-session
    /// management route both send here, so both clear the clipboard the same way.
    pub(super) access_rx: tokio::sync::mpsc::UnboundedReceiver<punktfunk_core::quic::AccessUpdate>,
    /// Operator mute for this session (mgmt `PUT /session/{id}/audio`), so the client
    /// can name the silence rather than conceal a gap.
    pub(super) audio_rx: tokio::sync::mpsc::UnboundedReceiver<punktfunk_core::quic::AudioState>,
    /// The audio thread's format changes, each before its first datagram.
    pub(super) audio_config_rx: tokio::sync::mpsc::UnboundedReceiver<v2msg::AudioConfig>,
    /// OS pad slots this session holds, from the input thread. The client names the
    /// player it is from this; wire indices are per client and say nothing about it.
    /// And the feature reports Steam set on them, for the physical pads.
    pub(super) pad_rx: tokio::sync::mpsc::UnboundedReceiver<super::input::PadToClient>,
    /// What became of this session's library launch, from the launch site and
    /// from the lease when the game dies on the spot.
    pub(super) launch_outcome_rx:
        tokio::sync::mpsc::UnboundedReceiver<punktfunk_core::quic::LaunchOutcome>,
    /// The host's load, for a client that shows it (`FEATURE_HOST_LOAD`). Holding a receiver is
    /// what keeps the host measuring.
    pub(super) load: Option<tokio::sync::watch::Receiver<Option<HostLoad>>>,
    /// Both ends agreed on pauses of the video (`FEATURE_VIDEO_PAUSE`).
    pub(super) takes_pause: bool,
    /// Named on the per-minute `link health` line, so a journal sorts by client.
    pub(super) peer: std::net::IpAddr,
    /// Which plane carries this session; named on grant-drop warnings.
    pub(super) plane: crate::events::Plane,
    /// Shared block the encode and send threads bump; this task drains its link half.
    pub(super) counters: Arc<crate::session_status::SessionCounters>,
    /// Armed capture the per-minute line is also written into, so a bug report is one file.
    pub(super) stats: Arc<crate::stats_recorder::StatsRecorder>,
    /// Closed when the client stops reading the control stream ([`SEND_WAIT`]).
    pub(super) conn: super::link::SessionLink,
}

/// How long one control-stream write waits for the client's credit, as `start_for_dial` bounds
/// its own. A reading client frees credit within a round trip and a dead path closes at the
/// default QUIC idle timeout first, so only a client whose reader stopped waits it out.
const SEND_WAIT: std::time::Duration = super::PENDING_EVERY;

/// What the client hears about a delivered mode.
#[derive(Debug, PartialEq)]
enum Tell {
    /// The epoch's config, to a client that takes them.
    Config(v2msg::StreamConfig),
    /// A second `Reconfigured`, to a client that does not.
    Correct(Reconfigured),
}

/// A config for an epoch, mode, encoded picture or format the client does not hold yet, else a
/// correction when the client was told another mode. `stream_config` is what the client holds.
fn tell(
    stream_config: &mut Option<v2msg::StreamConfig>,
    d: &super::wiring::Delivered,
) -> Option<Tell> {
    let picture = d.picture.wire(d.delivered);
    match stream_config {
        Some(cfg)
            if (cfg.epoch, cfg.mode, cfg.picture, cfg.format())
                != (d.epoch, d.delivered, picture, d.format) =>
        {
            (cfg.epoch, cfg.mode, cfg.picture) = (d.epoch, d.delivered, picture);
            cfg.set_format(d.format);
            Some(Tell::Config(*cfg))
        }
        Some(_) => None,
        None => d.corrects.then_some(Tell::Correct(Reconfigured {
            accepted: true,
            mode: d.delivered,
            exclude_codecs: 0,
            hdr: None,
        })),
    }
}

/// The codec a codec ask moves to: the client's preference among what it has left that this
/// host encodes, never PyroWave, whose wire framing is another shape. `None` keeps the stream.
fn next_codec(
    current: crate::encode::Codec,
    left: u8,
    host: u8,
    preferred: punktfunk_core::quic::CodecPreference,
) -> Option<crate::encode::Codec> {
    if current == crate::encode::Codec::PyroWave {
        return None;
    }
    // `resolve_codec` reads an empty set as an older client's HEVC; here it is nothing left.
    let left = left & !punktfunk_core::quic::CODEC_PYROWAVE;
    if left == 0 {
        return None;
    }
    punktfunk_core::quic::resolve_codec(left, host, preferred).filter(|to| *to != current)
}

/// Backstop against Reconfigure spam. Data-plane drain-to-newest already coalesces a resize
/// drag; 500 ms is half the client's 1 s self-limit.
const MIN_SWITCH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// The control stream or a data-plane channel is gone: the task ends.
struct Ended;

/// What every arm and message handler returns: go on, or end the task.
type Step = Result<(), Ended>;

impl From<std::io::Error> for Ended {
    fn from(_: std::io::Error) -> Self {
        Ended
    }
}

impl<T> From<std::sync::mpsc::SendError<T>> for Ended {
    fn from(_: std::sync::mpsc::SendError<T>) -> Self {
        Ended
    }
}

/// The arms whose sender may drop mid-session. A closed mpsc is perpetually ready with `None`,
/// so its arm is disabled once it reads one.
#[derive(Default)]
struct Closed {
    /// The wire-MTU watcher's bounded lifetime, not session end.
    shard_change: bool,
    /// The launch site drops its sender when the session ends.
    launch_outcome: bool,
    audio: bool,
    /// The audio thread drops its sender when it ends; so does a client without epochs.
    audio_config: bool,
    /// The stream thread holds the sender and ends first.
    screen_tell: bool,
    /// The session has no screen set to take a layout ask; logged once.
    screens_ask: bool,
    /// The input thread is the only sender, and it ends with the session.
    pad_slots: bool,
    /// Deadline/watch and the management route hold the senders; an anonymous session
    /// spawns no deadline/watch.
    access: bool,
    /// The clipboard coordinator is gone.
    clip_offer: bool,
    /// The clipboard coordinator is gone, or never ran.
    clip_available: bool,
    /// The stream thread holds the sender and ends first.
    caps: bool,
    /// The stream and the display's Steam watch hold the senders; the watch may outlive the stream.
    start: bool,
}

/// One session's control task: the [`Task`] it was handed and what the `select!` keeps
/// between arms. One method per arm here, one per inbound message in `inbound.rs`.
struct ControlTask {
    task: Task,
    closed: Closed,
    /// The compositor the stream runs on: the handshake's, then each [`LiveCaps`]'s.
    compositor: Option<crate::vdisplay::Compositor>,
    /// The display it streams keeps its mode ([`LiveCaps::mode_fixed`]).
    mode_fixed: bool,
    /// The client's clipboard ask while it wants sync on. Answered again as a clipboard comes
    /// and goes.
    clip_ask: Option<ClipControl>,
    /// First-of-class `warn!` for grant drops: a revoked client spamming the gated messages
    /// must not flood the log.
    denied: crate::session_status::GrantDrops,
    /// The intent the client holds: the stream's last told one, or an accepted ask in flight.
    /// Every `Reconfigured` this task sends carries its mode, adaptive FEC sizes a frame at its
    /// refresh, and the next ask keeps its view while the size stays.
    held: crate::native::geometry::Intent,
    /// The epoch of the last `Delivered`, and the one an ask in flight was accepted at.
    told_epoch: u8,
    asked_at: Option<u8>,
    /// What the client holds; `None` for a client that takes no configs.
    held_config: Option<v2msg::StreamConfig>,
    pyrowave_pin: rate::PyroWavePin,
    last_accepted_switch: Option<std::time::Instant>,
    /// Codecs this session's client asked off, and the codec or HDR ask the stream thread has
    /// not answered.
    excluded: u8,
    asked: u8,
    asked_hdr: Option<bool>,
    hdr_turn: inbound::HdrTurn,
    probe_spacing: ProbeSpacing,
    /// An RFI ask is a frame parity could not repair; the report that closes the window
    /// carries only what parity did repair.
    unrecovered: UnrecoveredRun,
    /// `None` when `PUNKTFUNK_GSO` pins the offload on: an A/B run must not downshift itself.
    offload_guard: Option<OffloadGuard>,
    /// The link's loss over a horizon one report window cannot see, which is what sizes
    /// parity against the frame this session's budget buys.
    fec_horizon: punktfunk_core::abr::budget::LossHorizon,
    /// The loss this task last read off the rule's count ([`crate::native::abr::Decided`]).
    lost_mark: u64,
    /// The shape where the host's rule decides. Its client asks for none.
    shape: ShapeState,
    /// What this session offered and what reached it over the last window, read at one
    /// boundary so a shortfall describes one stretch of link, and the clocks an up-move rides.
    window: ShareWindow,
    share_clocks: ShareClocks,
    /// One `link health` line a minute, ticking whether or not anything arrived: a reader
    /// must be able to tell a clean minute from a host that stopped logging.
    link: crate::link_health::LinkWindow,
    link_tick: tokio::time::Interval,
    /// What the host's rule has to say to the client, and when the next of it may leave.
    lines: Option<tokio::sync::watch::Receiver<Option<RateLine>>>,
    line_at: tokio::time::Instant,
    /// When the next `HostLoad` may leave.
    load_at: tokio::time::Instant,
    /// Feedback numbers acted on so far; a repeat or a reordered older copy is skipped.
    last_window: u32,
    last_ask: u32,
    retired: punktfunk_core::quic::v2::dgram::RetiredFeedback,
    /// The device's open ask about a drag, with the covers over the screens.
    drag: Option<drag::Drag>,
}

impl Task {
    /// PyroWave's floor and pin at `picture`, at the session's bits per pixel and cap. The
    /// Welcome resolved the pin for the first picture; the floor comes from the same rule.
    fn pyrowave_bounds(&self, picture: &Picture) -> (u32, u32) {
        let chroma = if self.stream_config.chroma_format == punktfunk_core::quic::CHROMA_IDC_444 {
            crate::encode::ChromaFormat::Yuv444
        } else {
            crate::encode::ChromaFormat::Yuv420
        };
        pyrowave_bounds_kbps(
            picture,
            chroma,
            self.stream_config.bit_depth,
            self.terms.pyrowave_bpp,
            self.terms.pyrowave_max_kbps,
        )
    }

    /// The display the stream last adopted is not this session's to change now, read off the
    /// display registry at each ask.
    fn held(&self) -> bool {
        self.shared.tenure.held(crate::vdisplay::registry::shared)
    }
}

/// Ends when the control stream closes or a data-plane channel drops. Each arm's future is
/// cancel-safe: `select!` drops the losers every turn and the next turn makes them again.
pub(super) async fn run(task: Task) {
    let mut c = ControlTask::new(task);
    // `interval` fires immediately; the first tick would close an empty window at 0 s.
    c.link_tick.tick().await;
    // The client reads this host's link facts off the first config, anchored or not.
    let first = c.task.stream_config;
    if c.send(&first).await.is_err() {
        return;
    }
    loop {
        let hdr_due = c.hdr_turn.deadline();
        let hdr_at =
            tokio::time::Instant::from_std(hdr_due.unwrap_or_else(std::time::Instant::now));
        let step = tokio::select! {
            fb = c.task.feedback_rx.recv() => c.on_feedback(fb).await,
            // The reader keeps a partial frame for the next call.
            frame = c.task.ctrl_recv.read_frame() => c.on_frame(frame).await,
            result = c.task.ends.probe_result_rx.recv() => c.on_probe_result(result).await,
            n = c.task.ends.shard_change_rx.recv(), if !c.closed.shard_change => {
                c.on_shard_change(n).await
            }
            changed = c.task.ends.cursor_shape_rx.changed() => c.on_cursor_shape(changed).await,
            outcome = c.task.launch_outcome_rx.recv(), if !c.closed.launch_outcome => {
                c.on_launch_outcome(outcome).await
            }
            start = c.task.ends.start_rx.recv(), if !c.closed.start => c.on_start_status(start).await,
            state = c.task.audio_rx.recv(), if !c.closed.audio => c.on_audio_state(state).await,
            cfg = c.task.audio_config_rx.recv(), if !c.closed.audio_config => {
                c.on_audio_config(cfg).await
            }
            tell = c.task.ends.screen_tell_rx.recv(), if !c.closed.screen_tell => {
                c.on_screen_tell(tell).await
            }
            msg = c.task.pad_rx.recv(), if !c.closed.pad_slots => c.on_pad(msg).await,
            update = c.task.access_rx.recv(), if !c.closed.access => c.on_access(update).await,
            offer = c.task.clip.offer_rx.recv(), if !c.closed.clip_offer => {
                c.on_host_clip_offer(offer).await
            }
            moved = c.task.clip.available.changed(), if !c.closed.clip_available => {
                c.on_clip_available(moved.is_ok()).await
            }
            caps = c.task.ends.caps_rx.recv(), if !c.closed.caps => c.on_caps(caps).await,
            next = drag::next(&mut c.drag) => c.on_drag_next(next).await,
            retarget = c.task.ends.retarget_rx.recv() => c.on_retarget(retarget).await,
            gap = c.task.ends.gap_rx.recv() => c.on_gap(gap).await,
            line = next_told(&mut c.lines, c.line_at) => c.on_line(line).await,
            load = next_told(&mut c.task.load, c.load_at) => c.on_load(load).await,
            _ = c.link_tick.tick() => {
                c.emit_link();
                Ok(())
            }
            _ = tokio::time::sleep_until(hdr_at), if hdr_due.is_some() => c.on_hdr_due().await,
            outcome = c.task.ends.format_result_rx.recv() => c.on_format_result(outcome).await,
            delivered = c.task.ends.reconfig_result_rx.recv() => c.on_delivered(delivered).await,
        };
        if step.is_err() {
            break;
        }
    }
    // A session that ends mid-minute still reports what it had.
    c.emit_link();
}

impl ControlTask {
    fn new(task: Task) -> Self {
        let now = std::time::Instant::now();
        // The Welcome's rate: PyroWave retarget-refusals ack this pin.
        let session_kbps = task.terms.bitrate_kbps;
        let pyrowave_pin = rate::PyroWavePin {
            kbps: session_kbps,
            floor: if task.codec == crate::encode::Codec::PyroWave {
                task.pyrowave_bounds(&task.terms.intent.picture())
                    .0
                    .min(session_kbps)
            } else {
                0
            },
            automatic: task.pyrowave_automatic,
            fit_taken: false,
        };
        let offload_guard =
            (!punktfunk_core::transport::shared::offload_pinned()).then(|| OffloadGuard {
                switch: task.shared.offload_switch.clone(),
                over: 0,
                send_dropped: 0,
            });
        let mut link_tick = tokio::time::interval(std::time::Duration::from_secs(60));
        link_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ControlTask {
            closed: Closed::default(),
            compositor: task.terms.compositor,
            mode_fixed: task.terms.caps.mode_fixed,
            clip_ask: None,
            denied: crate::session_status::GrantDrops::new(task.plane),
            held: task.terms.intent,
            told_epoch: 0,
            asked_at: None,
            held_config: task.anchored.then_some(task.stream_config),
            pyrowave_pin,
            last_accepted_switch: None,
            excluded: 0,
            asked: 0,
            asked_hdr: None,
            hdr_turn: Default::default(),
            probe_spacing: ProbeSpacing::default(),
            unrecovered: UnrecoveredRun::default(),
            offload_guard,
            fec_horizon: Default::default(),
            lost_mark: 0,
            shape: ShapeState::default(),
            window: ShareWindow::new(now, task.counters.link.egress_bytes()),
            share_clocks: ShareClocks::new(now),
            link: crate::link_health::LinkWindow::new(&task.counters.link),
            link_tick,
            lines: task.shared.decided.as_ref().map(|d| d.lines()),
            line_at: tokio::time::Instant::now(),
            load_at: tokio::time::Instant::now(),
            last_window: 0,
            last_ask: 0,
            retired: Default::default(),
            drag: None,
            task,
        }
    }

    /// Every write to the control stream. One the client leaves without credit for [`SEND_WAIT`]
    /// closes the session, so no lane into this task grows behind a client that stopped reading.
    async fn send<M: v2msg::V2Message>(&mut self, msg: &M) -> Step {
        let sent = v2io::send(&mut self.task.ctrl_send, msg);
        match tokio::time::timeout(SEND_WAIT, sent).await {
            Ok(sent) => sent.map_err(Ended::from),
            Err(_) => {
                tracing::warn!(peer = %self.task.peer, "control stream unread, session closed");
                self.task.conn.close(1, b"error");
                Err(Ended)
            }
        }
    }

    /// One feedback datagram: a further screen's keyframe ask, else the first screen's link
    /// facts, then its recovery ask and its report window, each number acted on once.
    async fn on_feedback(&mut self, fb: Option<Feedback>) -> Step {
        // The datagram reader ends with the connection.
        let fb = fb.ok_or(Ended)?;
        let shared = &self.task.shared;
        // A further screen's datagram carries its keyframe ask and nothing of the first
        // screen's window. Its loop coalesces repeats.
        if fb.stream != punktfunk_core::packet::V2_STREAM_VIDEO {
            if fb.keyframe {
                shared.screens.ask_keyframe(fb.stream);
            }
            return Ok(());
        }
        if fb.link_kbps != 0
            && shared.link_kbps.swap(fb.link_kbps, Ordering::Relaxed) != fb.link_kbps
        {
            tracing::info!(link_kbps = fb.link_kbps, "client's link rate");
        }
        if let Some((last, mask)) = fb.acked {
            shared
                .acked
                .store(u64::from(last) << 16 | u64::from(mask), Ordering::Relaxed);
        }
        if shared.no_wave.swap(fb.no_wave, Ordering::Relaxed) != fb.no_wave {
            tracing::info!(
                no_wave = fb.no_wave,
                "client's decoder and intra-refresh waves"
            );
        }
        let wake = match shared.decided {
            Some(_) => self.shape.on(),
            None => apply_shape(&shared.shape, fb.shape),
        };
        self.link.note_link(fb.link_kbps, wake);
        // The ask before the window: an RFI raised in a window counts in its report.
        if take_newer(u32::from(fb.ask), &mut self.last_ask, u16::MAX.into()) {
            self.on_recovery_ask(&fb)?;
        }
        if take_newer(fb.window, &mut self.last_window, u32::MAX) {
            self.on_report_window(&fb).await?;
        }
        Ok(())
    }

    /// The client's recovery ask: a keyframe, a reference-frame invalidation, or a resend.
    fn on_recovery_ask(&mut self, fb: &Feedback) -> Step {
        let task = &self.task;
        if fb.keyframe {
            // Encode loop coalesces: a wedge fires several requests before the IDR lands.
            tracing::debug!("client requested keyframe (decode recovery)");
            self.link.note_keyframe_req();
            // The frame a keyframe ask names is the anchor that did not repair the client.
            task.ends
                .keyframe_tx
                .send(fb.invalidate.map(|(first, _)| first))?;
            crate::capture::fire_poke(&task.shared.arrival_poke);
        } else if let Some((first, last)) = fb.invalidate {
            // Encode loop falls back to a coalesced IDR when the range is too old or the
            // encoder has no RFI.
            tracing::debug!(
                first,
                last,
                "client requested reference-frame invalidation (loss recovery)"
            );
            self.unrecovered.rfi();
            self.link.note_rfi();
            task.ends.rfi_tx.send((first, last))?;
            crate::capture::fire_poke(&task.shared.arrival_poke);
        } else if let Some(n) = fb.nack {
            let queued = task
                .shared
                .resend
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|send| send(n.frame, n.shards().to_vec()));
            if !queued {
                tracing::debug!(frame = n.frame, "nack dropped: no send thread");
            }
        }
        Ok(())
    }

    /// A report window, newly closed: the offload guard, the dead-window refutation, the loss
    /// and link notes, adaptive FEC, the delivery count, then the share of the path this
    /// session is on. Link health and the hold on confirmed references read the dead frames'
    /// share too; the guard and FEC read `loss_ppm` alone ([`Feedback::dead_ppm`]). Where the
    /// host's rule decides, those two read the packets the host itself counted as lost, and the
    /// host picks the shape.
    async fn on_report_window(&mut self, fb: &Feedback) -> Step {
        if self.task.shared.decided.is_some() {
            let shape = wake_shape(&mut self.shape, fb, std::time::Instant::now());
            apply_shape(&self.task.shared.shape, shape as u8);
        }
        let decided = self.task.shared.decided.as_deref();
        let loss_ppm = window_loss_ppm(decided, &mut self.lost_mark, fb);
        // Before FEC: the send mode is not FEC's business, pinned or adaptive.
        if let Some(g) = self.offload_guard.as_mut() {
            g.on_report(loss_ppm, self.task.counters.link.send_dropped());
        }
        let unrecovered_run = self.unrecovered.report(std::time::Instant::now());
        let shared = &self.task.shared;
        refute_on_dead_windows(&shared.refuted, unrecovered_run, fb);
        if window_shows_loss(unrecovered_run, fb) {
            shared.lossy_window.store(true, Ordering::Relaxed);
        }
        let lost_ppm = fb.loss_ppm.saturating_add(fb.dead_ppm).min(1_000_000);
        self.link.note_loss(lost_ppm, unrecovered_run);
        self.link
            .note_positions(fb.head, fb.mid, fb.tail, fb.sock_drops);
        self.link.sample_bands(
            fec_pct(shared.fec_target.load(Ordering::Relaxed)),
            shared.live_bitrate.load(Ordering::Relaxed),
        );
        // No-op when FEC is pinned (`PUNKTFUNK_FEC_PCT`).
        if self.task.adaptive_fec {
            self.adapt_fec(loss_ppm, fb.dead_ppm, unrecovered_run);
        }
        // Unconditional: stall diagnosis needs `loss_ppm = 0` even when FEC is pinned or
        // adaptive FEC is off. Saturate into the u32 bridge; the value only matters near zero.
        self.task.shared.client_packets_received.store(
            fb.packets_received.min(u32::MAX as u64 - 1) as u32,
            Ordering::Relaxed,
        );
        let share = delivery_share(
            std::time::Instant::now(),
            fb.packets_received,
            &self.task.counters,
            &mut self.window,
            &mut self.share_clocks,
            // Automatic, so negotiable: the shared-path governor may move it. A client-set
            // rate is never touched, and the host's rule moves its own.
            self.task.terms.bitrate_auto() && !self.task.terms.host_decides,
            self.task.wire_bytes,
        );
        match share {
            Some(share) => self.on_share(share).await,
            None => Ok(()),
        }
    }

    /// Adaptive FEC's proposal for a window that lost `loss_ppm`: the percent, and
    /// [`FEC_WHOLE_FRAME`] while the link reads lossy. It lands on `fec_requested`; the stream loop
    /// publishes it to `fec_target` (what the send loop reads per frame) once the encoder accepts
    /// the matching rate.
    fn adapt_fec(&mut self, loss_ppm: u32, dead_ppm: u32, unrecovered_run: u32) {
        let shared = &self.task.shared;
        let prev = fec_pct(shared.fec_target.load(Ordering::Relaxed));
        let target = punktfunk_core::abr::budget::fec_target(
            loss_ppm,
            prev,
            unrecovered_run,
            punktfunk_core::abr::budget::FrameBudget {
                budget_kbps: shared.live_bitrate.load(Ordering::Relaxed),
                // With `wire_bytes` and the live mode: the frame adaptive FEC has to protect.
                audio_kbps: self.task.terms.audio_kbps,
                shard_payload: self
                    .task
                    .wire_bytes
                    .saturating_sub(punktfunk_core::abr::budget::SHARD_WIRE_OVERHEAD)
                    .try_into()
                    .unwrap_or(u16::MAX),
                fps: self.held.mode().refresh_hz,
            },
            &mut self.fec_horizon,
        );
        let whole = if self.fec_horizon.lossy() {
            FEC_WHOLE_FRAME
        } else {
            0
        };
        let asked = shared.fec_requested.swap(target | whole, Ordering::AcqRel);
        if asked & FEC_WHOLE_FRAME != whole && self.task.codec == crate::encode::Codec::PyroWave {
            tracing::info!(
                whole_frame = whole != 0,
                loss_ppm,
                unrecovered_run,
                "PyroWave parity span moved (whole frame while the link loses, head once clean)"
            );
        }
        if prev != target {
            tracing::debug!(
                loss_ppm,
                dead_ppm,
                unrecovered_run,
                fec_pct = target,
                prev_fec_pct = prev,
                "adaptive FEC adjusted"
            );
        }
    }

    /// The governor's share of the path, never under PyroWave's floor. Under the live rate it
    /// is a retarget the encoder takes now; above it, a ceiling the client still has to earn.
    /// A hand-back binds nothing: the path goes as a ceiling, and the release follows it.
    async fn on_share(&mut self, share: u32) -> Step {
        let share = share.max(self.pyrowave_pin.floor);
        let binds = self.task.counters.share.share_kbps() > 0;
        let live = self.task.shared.live_bitrate.load(Ordering::Relaxed);
        if binds && live > share {
            self.record_rate(share, AskedBy::Share);
            self.task.ends.bitrate_tx.send(share)?;
        }
        let ack = bitrate_ack(share, AckReason::Governor, self.task.ack_reason);
        self.send(&ack).await?;
        if !binds && self.task.ack_reason {
            let release = bitrate_ack(NO_SHARE_KBPS, AckReason::Governor, true);
            self.send(&release).await?;
        }
        Ok(())
    }

    /// Every rate the session is given passes here: the client's ask, the share, and what the
    /// stream thread tells the client of its own.
    fn record_rate(&self, kbps: u32, by: AskedBy) {
        if let Some(record) = &self.task.shared.record {
            record.rate(kbps, by);
        }
    }

    async fn on_probe_result(&mut self, result: Option<ProbeResult>) -> Step {
        let result = result.ok_or(Ended)?;
        self.send(&result).await
    }

    /// The wire-MTU watcher's new shard payload, to the client.
    async fn on_shard_change(&mut self, n: Option<u16>) -> Step {
        let Some(n) = n else {
            self.closed.shard_change = true;
            return Ok(());
        };
        self.send(&punktfunk_core::quic::ShardPayloadChanged { shard_payload: n })
            .await
    }

    /// The encode loop's newest cursor shape; an error is the encode loop gone. A shape at
    /// most `CURSOR_SHAPE_MAX_SIDE` a side fits the u16 frame (`cursor_fwd` downscales).
    async fn on_cursor_shape(
        &mut self,
        changed: Result<(), tokio::sync::watch::error::RecvError>,
    ) -> Step {
        changed.map_err(|_| Ended)?;
        let shape = self.task.ends.cursor_shape_rx.borrow_and_update().clone();
        match shape {
            Some(shape) => self.send(&shape).await,
            None => Ok(()),
        }
    }

    async fn on_launch_outcome(
        &mut self,
        outcome: Option<punktfunk_core::quic::LaunchOutcome>,
    ) -> Step {
        let Some(outcome) = outcome else {
            self.closed.launch_outcome = true;
            return Ok(());
        };
        tracing::info!(
            outcome = outcome.kind.as_str(),
            message_id = %outcome.message_id,
            said = %outcome.message,
            "told the client how its launch turned out"
        );
        self.send(&outcome).await
    }

    /// What the display waits on before the first picture, for the client's waiting screen.
    async fn on_start_status(&mut self, status: Option<punktfunk_core::quic::StartStatus>) -> Step {
        let Some(status) = status else {
            self.closed.start = true;
            return Ok(());
        };
        tracing::info!(
            stage = status.stage.as_str(),
            percent = status.percent,
            "told the client what the display waits on"
        );
        self.send(&status).await
    }

    /// The operator's mute, so the client can name the silence rather than conceal a gap.
    async fn on_audio_state(&mut self, state: Option<punktfunk_core::quic::AudioState>) -> Step {
        let Some(state) = state else {
            self.closed.audio = true;
            return Ok(());
        };
        self.send(&state).await
    }

    async fn on_audio_config(&mut self, cfg: Option<v2msg::AudioConfig>) -> Step {
        let Some(cfg) = cfg else {
            self.closed.audio_config = true;
            return Ok(());
        };
        self.send(&cfg).await
    }

    async fn on_screen_tell(&mut self, tell: Option<super::wiring::ScreenTell>) -> Step {
        match tell {
            None => {
                self.closed.screen_tell = true;
                Ok(())
            }
            Some(super::wiring::ScreenTell::Config(cfg)) => self.send(&cfg).await,
            Some(super::wiring::ScreenTell::Layout(built)) => {
                tracing::info!(screens = ?built, "screen layout");
                self.send(&v2msg::ScreenLayout { screens: built }).await
            }
        }
    }

    async fn on_pad(&mut self, msg: Option<super::input::PadToClient>) -> Step {
        match msg {
            None => {
                self.closed.pad_slots = true;
                Ok(())
            }
            Some(super::input::PadToClient::Slots(s)) => self.send(&s).await,
            Some(super::input::PadToClient::Feature(f)) => self.send(&f).await,
        }
    }

    /// A grant change. Without CLIPBOARD the device's selection leaves the host clipboard; every
    /// clipboard gate reads the live grant itself (`pf_clipboard::sync_permitted`).
    async fn on_access(&mut self, update: Option<punktfunk_core::quic::AccessUpdate>) -> Step {
        let Some(u) = update else {
            self.closed.access = true;
            return Ok(());
        };
        if u.grants & punktfunk_core::quic::GRANT_CLIPBOARD == 0 {
            let _ = self.task.clip.cmd_tx.send(ClipCoordCmd::SetEnabled(false));
        }
        self.send(&u).await
    }

    /// A host clipboard offer, forwarded only while sync is permitted, read at send time.
    async fn on_host_clip_offer(&mut self, offer: Option<ClipOffer>) -> Step {
        let Some(offer) = offer else {
            self.closed.clip_offer = true;
            return Ok(());
        };
        if pf_clipboard::sync_permitted(&self.task.session_grants, &self.task.clip_enabled) {
            self.send(&offer).await?;
        }
        Ok(())
    }

    /// A clipboard backend opened or closed: the client's standing ask is answered again.
    async fn on_clip_available(&mut self, running: bool) -> Step {
        self.closed.clip_available = !running;
        match self.clip_ask {
            Some(ask) if running => self.answer_clip(ask).await,
            _ => Ok(()),
        }
    }

    /// What the session may do on the compositor its stream moved to: mode asks, the clipboard,
    /// the pen and the touchpad follow it, then the client hears of it.
    async fn on_caps(&mut self, caps: Option<LiveCaps>) -> Step {
        let Some(caps) = caps else {
            self.closed.caps = true;
            return Ok(());
        };
        self.mode_fixed = caps.mode_fixed;
        if caps.compositor != self.compositor {
            self.compositor = caps.compositor;
            let target = clip_target(caps.compositor, &self.task.gamescope_xwayland);
            let _ = self.task.clip.cmd_tx.send(ClipCoordCmd::Retarget(target));
        }
        let Some(update) = self.task.told.update(&caps) else {
            return Ok(());
        };
        let sinks = self.task.told.sinks();
        self.task.shared.sinks.store(sinks, Ordering::Relaxed);
        tracing::info!(
            compositor = update.compositor.as_str(),
            caps = ?caps,
            "told the client what the session may do on its new compositor"
        );
        self.send(&update).await
    }

    /// The rate a pipeline rebuild settled on, as the `BitrateChanged` a `SetBitrate` gets: a
    /// mode switch re-resolves PyroWave's rate, and the live-rate display would otherwise
    /// stay on the old number.
    async fn on_retarget(&mut self, retarget: Option<(u32, AckReason)>) -> Step {
        let (kbps, why) = retarget.ok_or(Ended)?;
        self.record_rate(kbps, AskedBy::Host);
        // An explicit re-resolve is the pin itself moving: the verdict bound follows it, or a
        // queued mode switch would let a stale pin admit a raise. Automatic bounds follow the
        // delivered mode.
        if self.task.codec == crate::encode::Codec::PyroWave && !self.pyrowave_pin.automatic {
            self.pyrowave_pin.kbps = kbps;
        }
        tracing::info!(
            kbps,
            "encoder re-targeted by a pipeline rebuild — telling the client"
        );
        let ack = bitrate_ack(kbps, why, self.task.ack_reason);
        self.send(&ack).await
    }

    /// The rate the host's rule decided and what sets it.
    async fn on_line(&mut self, line: Option<RateLine>) -> Step {
        let Some(line) = line else {
            return Ok(());
        };
        self.line_at = tokio::time::Instant::now() + LINE_EVERY;
        self.send(&line).await
    }

    /// How busy the host is now. `None` before the sampler's first reading.
    async fn on_load(&mut self, load: Option<HostLoad>) -> Step {
        let Some(load) = load else {
            return Ok(());
        };
        self.load_at = tokio::time::Instant::now() + crate::telemetry::host_load::EVERY;
        self.send(&load).await
    }

    /// A rebuild's measured gap, after the fact: the client's bitrate controller drops the
    /// straddling report window rather than read the stall as congestion.
    async fn on_gap(&mut self, gap: Option<u32>) -> Step {
        let gap_ms = gap.ok_or(Ended)?;
        self.link.note_gap();
        tracing::info!(
            gap_ms,
            "pipeline rebuilt in place — telling the client the stream had a gap"
        );
        self.send(&PipelineGap { gap_ms }).await
    }

    /// Close the minute's window, log it, and append it to an armed capture. The FEC and ABR
    /// bands are sampled here as well as per report window, so the line names the rates a
    /// silent minute ran at rather than a zero it never measured.
    fn emit_link(&mut self) {
        let task = &self.task;
        let line = task.shared.decided.as_ref().and_then(|d| d.line());
        emit_link_window(
            &mut self.link,
            &task.counters,
            fec_pct(task.shared.fec_target.load(Ordering::Relaxed)),
            task.shared.live_bitrate.load(Ordering::Relaxed),
            task.peer,
            line,
            task.codec,
            &task.stats,
        );
    }

    /// The stream thread's answer to a codec or HDR ask, acked with the ask it answers. A yes
    /// reached the client as the new epoch's config already.
    async fn on_format_result(&mut self, outcome: Option<super::wiring::FormatOutcome>) -> Step {
        let outcome = outcome.ok_or(Ended)?;
        let ack = Reconfigured {
            accepted: outcome.is_some(),
            mode: self.held.mode(),
            exclude_codecs: std::mem::take(&mut self.asked),
            hdr: self.asked_hdr.take(),
        };
        self.send(&ack).await
    }

    /// What an epoch delivers. Keeps the held intent truthful for later asks and refusal echoes
    /// ([`held_after`]), an Automatic PyroWave session's bounds on the size it encodes, and the
    /// codec a mode is checked for; then tells the client what it does not hold.
    async fn on_delivered(&mut self, delivered: Option<super::wiring::Delivered>) -> Step {
        let d = delivered.ok_or(Ended)?;
        (self.held, self.asked_at) = held_after(self.held, self.asked_at, &d);
        self.told_epoch = d.epoch;
        self.task.codec = d.format.codec;
        if self.pyrowave_pin.automatic {
            (self.pyrowave_pin.floor, self.pyrowave_pin.kbps) =
                self.task.pyrowave_bounds(&d.picture);
        }
        match tell(&mut self.held_config, &d) {
            Some(Tell::Config(cfg)) => self.send(&cfg).await,
            Some(Tell::Correct(ack)) => self.send(&ack).await,
            None => Ok(()),
        }
    }
}

/// What the control task holds after `d`, and the epoch an ask still in flight was accepted
/// at. A `Delivered` of that epoch predates the ask: it moves the held mode and the ask stands.
/// Any other tells what the stream runs, its view and framing with it.
pub(super) fn held_after(
    held: crate::native::geometry::Intent,
    asked_at: Option<u8>,
    d: &super::wiring::Delivered,
) -> (crate::native::geometry::Intent, Option<u8>) {
    if asked_at == Some(d.epoch) {
        return (held.delivered_at(d.delivered), asked_at);
    }
    (d.intent.delivered_at(d.delivered), None)
}

/// Effective clipboard policy for a session. Copied files stay on QUIC, so a browser gets the
/// policy without them.
fn session_clip_policy(policy: Option<u8>, is_web: bool) -> Option<u8> {
    policy.map(|p| {
        if is_web {
            p & punktfunk_core::quic::CLIP_POLICY_TEXT
        } else {
            p
        }
    })
}

/// Operator policy (`None` = off), then CLIPBOARD grant (AND, never override),
/// then backend availability. Returns `(enabled, resolved_policy, reason)`.
///
/// A grant refusal still reports the operator policy bits so the client can
/// say "not permitted for this device" without greying the file toggle.
fn resolve_clip_control(
    policy: Option<u8>,
    granted: bool,
    clip_available: bool,
    ctl: ClipControl,
) -> (bool, u8, u8) {
    match policy {
        None => (false, 0, punktfunk_core::quic::CLIP_REASON_POLICY_DISABLED),
        Some(p) if !granted => (false, p, punktfunk_core::quic::CLIP_REASON_NOT_PERMITTED),
        Some(p) if ctl.enabled && !clip_available => (
            false,
            p,
            punktfunk_core::quic::CLIP_REASON_BACKEND_UNAVAILABLE,
        ),
        Some(p) => {
            let files_ok = p & punktfunk_core::quic::CLIP_POLICY_FILES != 0;
            let wants_files = ctl.flags & punktfunk_core::quic::CLIP_FLAG_FILES != 0;
            let reason = if wants_files && !files_ok {
                punktfunk_core::quic::CLIP_REASON_NO_FILES
            } else {
                punktfunk_core::quic::CLIP_REASON_OK
            };
            (ctl.enabled, p, reason)
        }
    }
}

/// Close the minute's `link health` window, emit the `encoder qp` line beside it when the
/// encoder reported quantizers, and append to an armed capture.
#[allow(clippy::too_many_arguments)]
fn emit_link_window(
    link: &mut crate::link_health::LinkWindow,
    counters: &crate::session_status::SessionCounters,
    fec_percent: u8,
    bitrate_kbps: u32,
    peer: std::net::IpAddr,
    line: Option<RateLine>,
    fallback_codec: crate::encode::Codec,
    stats: &crate::stats_recorder::StatsRecorder,
) {
    let m = link.close(&counters.link, fec_percent, bitrate_kbps);
    crate::link_health::emit(&m, peer, line);
    if let Some((codec_bit, q)) = counters.encoder_qp.take() {
        let codec = crate::encode::Codec::from_bit(codec_bit).unwrap_or(fallback_codec);
        crate::telemetry::encoder_qp::emit(m.session_id, codec, &q);
    }
    if stats.is_armed() {
        stats.push_link(m);
    }
}

/// An edge off the control stream joins the datagram plane's queue: the same grant gate
/// and count, and a press drops when the input thread is behind. A release and a typed
/// character wait up to [`MUST_ARRIVE_WAIT`] for room: a lost release holds the key down,
/// a lost character is missing text, and this lane exists so neither is lost. The lane
/// keeps its order; the queue keeps it too.
async fn offer_edge(
    ev: InputEvent,
    grants: &AtomicU32,
    input_tx: &std::sync::mpsc::SyncSender<super::input::ClientInput>,
    counters: &crate::session_status::SessionCounters,
    denied: &mut crate::session_status::GrantDrops,
) {
    let class = punktfunk_core::quic::classify(ev.kind);
    if grants.load(Ordering::Relaxed) & class.bit() == 0 {
        denied.note(class);
        return;
    }
    counters.input_events.fetch_add(1, Ordering::Relaxed);
    let mut ev = ev;
    // KEY_FLAG_SEMANTIC_VK is in-process (GameStream ingest). Strip it from the wire.
    if matches!(ev.kind, InputKind::KeyDown | InputKind::KeyUp) {
        ev.flags &= !crate::inject::KEY_FLAG_SEMANTIC_VK;
    }
    let must_arrive = matches!(
        ev.kind,
        InputKind::KeyUp | InputKind::MouseButtonUp | InputKind::TouchUp | InputKind::TextInput
    );
    let deadline = tokio::time::Instant::now() + MUST_ARRIVE_WAIT;
    let mut msg = super::input::ClientInput::Event(ev);
    loop {
        match input_tx.try_send(msg) {
            Err(std::sync::mpsc::TrySendError::Full(back))
                if must_arrive && tokio::time::Instant::now() < deadline =>
            {
                msg = back;
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                counters.input_dropped.fetch_add(1, Ordering::Relaxed);
                return;
            }
            Ok(()) | Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return,
        }
    }
}

/// A blocking pad create or the 200 ms "owned elsewhere" wait stalls the input thread; a
/// wait for room outlasts both. Longer, and the session is gone anyway.
const MUST_ARRIVE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Reported loss at which send offload is suspected of costing delivered throughput. 0.4 % is
/// what a Linux GSO A/B produced at a rate `sendmmsg` carried clean; under it the offload is
/// not the discriminator.
const OFFLOAD_LOSS_PPM: u32 = 4_000;
/// Windows over [`OFFLOAD_LOSS_PPM`] before the downshift (~1.5 s), so one Wi-Fi scan or BT
/// coexistence burst cannot strip the offload.
const OFFLOAD_LOSS_WINDOWS: u8 = 2;

/// One-way guard on UDP send offload (Linux GSO, Windows USO). The offload hands the kernel
/// super-buffers that leave at NIC line rate; where the path's bottleneck sits below that,
/// the train overruns a queue the one-packet sends did not. Nothing on the host predicts that
/// path, so the client's own loss reports decide, and the verdict is sticky for the session:
/// the send mode never oscillates mid-stream. Packets the host's own send path refused never
/// reached the path, so a window that lost those is no verdict on it.
struct OffloadGuard {
    /// Cleared to downshift; the media sender reads it per send.
    switch: std::sync::Arc<std::sync::atomic::AtomicBool>,
    over: u8,
    /// The host's refused packets as of the last window.
    send_dropped: u64,
}

impl OffloadGuard {
    /// One report window, with the host's cumulative refused packets. Built only when the
    /// offload is not pinned by `PUNKTFUNK_GSO`.
    fn on_report(&mut self, loss_ppm: u32, send_dropped: u64) {
        let refused = std::mem::replace(&mut self.send_dropped, send_dropped) != send_dropped;
        if loss_ppm < OFFLOAD_LOSS_PPM || refused {
            self.over = 0;
            return;
        }
        self.over = self.over.saturating_add(1);
        // `swap` is the once-only latch: only the transition logs.
        if self.over >= OFFLOAD_LOSS_WINDOWS
            && self
                .switch
                .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            tracing::warn!(
                loss_ppm,
                windows = self.over,
                "UDP send offload looks to be costing delivered throughput on this path — \
                 every packet leaves on its own for the rest of the session (PUNKTFUNK_GSO=1 \
                 pins it on)"
            );
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    pub(in crate::native) use super::inbound::tests::control_ask;
    use super::*;
    use punktfunk_core::quic::ProbeRequest;

    /// A session on its own display may switch. A joiner may not until its stream knows the
    /// display, nor off Linux; on Linux, while no other session holds that display, it may.
    #[test]
    fn a_joiner_switches_only_alone_on_linux() {
        use super::super::geometry::{Tenure, TenureCell};
        use crate::vdisplay::registry::shared;
        let own = Tenure::of(None, false);
        let joiner = Tenure::of(Some((Default::default(), (1280, 720))), false);
        let cell = TenureCell::new(&joiner);
        assert!(cell.held(shared), "not known yet");
        cell.adopt(&own, Some(7));
        assert!(!cell.held(|_| true), "its own display");
        // No pool entry holds generation 7, so nobody shares it.
        cell.adopt(&joiner, Some(7));
        assert_eq!(cell.held(shared), !cfg!(target_os = "linux"));
    }

    /// A client whose rate the host decides names no shape. Loss at its frames' heads still wakes
    /// one, after two windows as on the client.
    #[test]
    fn the_host_wakes_the_shape_of_a_client_that_asks_for_none() {
        let slot = std::sync::atomic::AtomicU8::new(0);
        let mut state = ShapeState::default();
        let now = std::time::Instant::now();
        let heads = Feedback {
            head: 40,
            mid: 1,
            ..Feedback::default()
        };
        assert_eq!(heads.shape, 0);
        let mut window = |fb| apply_shape(&slot, wake_shape(&mut state, fb, now) as u8);
        assert!(!window(&heads));
        assert!(window(&heads));
        assert!(window(&Feedback::default()), "a calm minute ends it");
        assert_eq!(slot.load(Ordering::Relaxed), Shape::Wake as u8);
    }

    /// Parity and the offload guard read one number a window: the host's own where it decides.
    #[test]
    fn a_window_loses_what_the_host_counted_where_it_decides() {
        let fb = Feedback {
            loss_ppm: 7_000,
            ..Feedback::default()
        };
        let decided = crate::native::abr::Decided::default();
        let mut mark = 0;
        decided.count(200, 190);
        assert_eq!(window_loss_ppm(Some(&decided), &mut mark, &fb), 50_000);
        assert_eq!(window_loss_ppm(Some(&decided), &mut mark, &fb), 0);
        assert_eq!(window_loss_ppm(None, &mut mark, &fb), 7_000);
    }

    #[test]
    fn offload_guard_downshifts_only_on_sustained_loss() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mk = || {
            let switch = std::sync::Arc::new(AtomicBool::new(true));
            (
                OffloadGuard {
                    switch: switch.clone(),
                    over: 0,
                    send_dropped: 0,
                },
                switch,
            )
        };
        // Loss under the threshold never downshifts, however long it runs.
        let (mut g, sw) = mk();
        for _ in 0..100 {
            g.on_report(OFFLOAD_LOSS_PPM - 1, 0);
        }
        assert!(sw.load(Ordering::Relaxed));
        // One window over is not enough; the second takes the offload away.
        let (mut g, sw) = mk();
        g.on_report(OFFLOAD_LOSS_PPM, 0);
        assert!(sw.load(Ordering::Relaxed));
        g.on_report(OFFLOAD_LOSS_PPM, 0);
        assert!(!sw.load(Ordering::Relaxed));
        // A clean window between two bad ones resets the run: an isolated burst is no verdict.
        let (mut g, sw) = mk();
        g.on_report(OFFLOAD_LOSS_PPM, 0);
        g.on_report(0, 0);
        g.on_report(OFFLOAD_LOSS_PPM, 0);
        assert!(sw.load(Ordering::Relaxed));
        g.on_report(OFFLOAD_LOSS_PPM, 0);
        assert!(!sw.load(Ordering::Relaxed));
        // Loss the host's own send path produced is no verdict, however long it runs; once
        // the refusals stop, the same loss is the path's again.
        let (mut g, sw) = mk();
        for refused in 1..=100 {
            g.on_report(1_000_000, refused);
        }
        assert!(sw.load(Ordering::Relaxed));
        g.on_report(OFFLOAD_LOSS_PPM, 100);
        g.on_report(OFFLOAD_LOSS_PPM, 100);
        assert!(!sw.load(Ordering::Relaxed));
    }
    use punktfunk_core::quic::{
        CLIP_FLAG_FILES, CLIP_POLICY_FILES, CLIP_POLICY_TEXT, CLIP_REASON_BACKEND_UNAVAILABLE,
        CLIP_REASON_NOT_PERMITTED, CLIP_REASON_NO_FILES, CLIP_REASON_OK,
        CLIP_REASON_POLICY_DISABLED,
    };

    /// A probe into a 1 GbE port is served at 900 Mbit/s at most; unknown ports bound nothing.
    #[test]
    fn a_probe_never_asks_more_than_the_ports_carry() {
        let eth = punktfunk_core::transport::IFACE_KIND_ETHERNET;
        let gbe = crate::send_pacing::Ports::of((eth, 2_500), (eth, 1_000));
        assert_eq!(probe_bound(1_200_000, gbe), 900_000);
        assert_eq!(probe_bound(50_000, gbe), 50_000);
        assert_eq!(probe_bound(1_200_000, Default::default()), 1_200_000);
    }

    /// A frame that died counts with or without an ask: on confirmed references the client
    /// skips it and asks for nothing. Loss that parity repaired does not count.
    #[test]
    fn a_dead_frame_makes_a_lossy_window_without_an_ask() {
        let dead = Feedback {
            dead_ppm: 1_000,
            ..Feedback::default()
        };
        let repaired = Feedback {
            loss_ppm: 5_000,
            mid: 6,
            ..Feedback::default()
        };
        assert!(window_shows_loss(0, &dead));
        assert!(window_shows_loss(1, &Feedback::default()), "an ask landed");
        assert!(!window_shows_loss(0, &repaired));
        assert!(!window_shows_loss(0, &Feedback::default()));
    }

    /// Two report windows running with an RFI ask in each refute an unmeasured link; one
    /// window, a clean window between, or a head-shaped window does not.
    #[test]
    fn two_dead_windows_refute_the_link_unless_the_heads_lost() {
        use crate::send_pacing::{Evidence, Refutation};
        let tail = Feedback {
            mid: 3,
            tail: 40,
            ..Feedback::default()
        };
        let head = Feedback {
            head: 9,
            mid: 1,
            tail: 1,
            ..Feedback::default()
        };
        let t0 = std::time::Instant::now();
        let windows = |fbs: &[(bool, Feedback)]| {
            let (mut run, refuted) = (UnrecoveredRun::default(), Refutation::default());
            for (n, (asked, fb)) in (1u32..).zip(fbs) {
                if *asked {
                    run.rfi();
                }
                let at = t0 + punktfunk_core::abr::WINDOW * n;
                refute_on_dead_windows(&refuted, run.report(at), fb);
            }
            refuted.evidence()
        };
        let dead = (true, tail);
        assert_eq!(windows(&[dead, dead]), Some(Evidence::DeadWindows));
        assert_eq!(windows(&[dead]), None, "one window is a blip");
        assert_eq!(
            windows(&[dead, (false, tail), dead]),
            None,
            "healed between"
        );
        assert_eq!(
            windows(&[dead, (true, head)]),
            None,
            "the wake shape's loss"
        );
    }

    /// A client gets the wake shape or the default, never the operator's line rate.
    #[test]
    fn a_client_asks_for_the_wake_shape_or_nothing() {
        let slot = std::sync::atomic::AtomicU8::new(0);
        assert!(apply_shape(&slot, 1));
        assert!(!apply_shape(&slot, 2));
        assert_eq!(
            slot.load(Ordering::Relaxed),
            0,
            "burst is not the client's to ask"
        );
    }

    /// A window or ask number is acted on once: a repeat, an older reordered copy and `0` are
    /// skipped, and the client's wrap past the top (which skips `0`) still reads as newer.
    #[test]
    fn each_feedback_number_is_taken_once() {
        let mut last = 0;
        assert!(!take_newer(0, &mut last, u16::MAX.into()), "0 asks nothing");
        assert!(take_newer(1, &mut last, u16::MAX.into()));
        assert!(!take_newer(1, &mut last, u16::MAX.into()), "a copy");
        assert!(take_newer(3, &mut last, u16::MAX.into()), "one copy lost");
        assert!(
            !take_newer(2, &mut last, u16::MAX.into()),
            "an older copy, reordered"
        );
        last = 65_535;
        assert!(take_newer(1, &mut last, u16::MAX.into()), "past the wrap");
        let mut w = u32::MAX;
        assert!(take_newer(1, &mut w, u32::MAX));
        assert!(!take_newer(u32::MAX, &mut w, u32::MAX));
    }

    /// A client that takes configs hears each new epoch, or a new encoded size, once; one that
    /// does not hears only the corrections. Both name the display's mode; a config adds the
    /// smaller size it is encoded at.
    #[test]
    fn a_delivered_mode_is_a_config_or_a_correction() {
        use super::super::wiring::Delivered;
        let mode = |width| punktfunk_core::Mode {
            width,
            height: 720,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let at = |width, size| {
            Picture::of(punktfunk_core::Mode {
                width,
                height: 360,
                ..mode(size)
            })
        };
        let d = |epoch, width: u32, corrects| Delivered {
            intent: asked(mode(width), None),
            delivered: mode(width),
            picture: at(width / 2, width),
            format: Default::default(),
            epoch,
            corrects,
        };
        let mut held = Some(v2msg::StreamConfig {
            epoch: 0,
            mode: mode(1280),
            picture: Some((640, 360)),
            ..Default::default()
        });
        held.as_mut().unwrap().set_format(Default::default());
        assert_eq!(tell(&mut held, &d(0, 1280, true)), None, "a failed rebuild");
        let Some(Tell::Config(cfg)) = tell(&mut held, &d(1, 1920, false)) else {
            panic!("a new epoch is configured")
        };
        assert_eq!((cfg.epoch, cfg.mode.width), (1, 1920));
        assert_eq!(cfg.picture, Some((960, 360)));
        assert_eq!(tell(&mut held, &d(1, 1920, true)), None, "already held");
        let unscaled = Delivered {
            picture: Picture::of(mode(1920)),
            ..d(1, 1920, false)
        };
        let Some(Tell::Config(cfg)) = tell(&mut held, &unscaled) else {
            panic!("a new encoded size is configured")
        };
        assert_eq!(cfg.picture, None);

        let mut none = None;
        assert_eq!(tell(&mut none, &d(1, 1920, false)), None);
        assert_eq!(
            tell(&mut none, &d(2, 800, true)),
            Some(Tell::Correct(Reconfigured {
                accepted: true,
                mode: mode(800),
                exclude_codecs: 0,
                hdr: None,
            }))
        );
    }

    use crate::native::geometry::tests::asked;
    use crate::native::handshake::tests::mode;

    /// A client that takes no configs hears `d`.
    pub(crate) fn older_client_hears(d: &super::super::wiring::Delivered) -> bool {
        tell(&mut None, d).is_some()
    }

    /// An Automatic PyroWave session's task after its connect: the floor and pin it holds and
    /// the picture its config names. It starts at the Welcome's `picture` of `mode`; only an
    /// epoch-0 `Delivered` moves either.
    pub(crate) fn after_connect(
        mode: punktfunk_core::Mode,
        picture: punktfunk_core::Mode,
        delivered: Option<super::super::wiring::Delivered>,
    ) -> ((u32, u32), Option<(u32, u32)>) {
        let bounds = |p: &Picture| {
            pyrowave_bounds_kbps(p, crate::encode::ChromaFormat::Yuv420, 8, 1.6, None)
        };
        let size = (picture.width, picture.height);
        let welcome = asked(mode, (size != (mode.width, mode.height)).then_some(size)).picture();
        let welcome_kbps = bounds(&welcome).1;
        let mut held = (bounds(&welcome).0.min(welcome_kbps), welcome_kbps);
        let mut config = Some(v2msg::StreamConfig {
            mode,
            picture: welcome.wire(mode),
            ..Default::default()
        });
        if let Some(d) = delivered {
            held = bounds(&d.picture);
            let _ = tell(&mut config, &d);
        }
        (held, config.and_then(|c| c.picture))
    }

    /// One connect: the Welcome's mode and picture, what the first build encodes, and whether
    /// the client is told; the bounds and picture the task holds after.
    struct ConnectRow {
        name: &'static str,
        mode: punktfunk_core::Mode,
        picture: punktfunk_core::Mode,
        encoded: (u32, u32),
        told: bool,
        held: ((u32, u32), Option<(u32, u32)>),
        verdict: crate::native::tests::Verdict,
    }

    #[rustfmt::skip]
    fn connect_rows() -> Vec<ConnectRow> {
        use crate::native::tests::Verdict::Wanted;
        let (hd, uhd) = (mode(1920, 1080, 60), mode(3840, 2160, 60));
        let row = |name, mode, picture, encoded, told, held, verdict| ConnectRow {
            name, mode, picture, encoded, told, held, verdict,
        };
        vec![
            row("framed at the Welcome's view: bounds and picture at the view", uhd, hd,
                (1920, 1080), false, ((62_208, 199_065), Some((1920, 1080))), Wanted),
            row("a framing that fell back at connect is told: bounds at the mode it encodes",
                uhd, hd, (3840, 2160), true, ((248_832, 796_262), None), Wanted),
            row("a mirror fitted at connect is told: bounds and picture at the fit",
                mode(1920, 1200, 60), mode(1920, 1200, 60), (1920, 1080), true,
                ((62_208, 199_065), Some((1920, 1080))), Wanted),
            row("an ask adopted at connect is told: bounds and picture follow what it encodes",
                uhd, hd, (1280, 720), true, ((27_648, 88_473), Some((1280, 720))), Wanted),
        ]
    }

    /// The control task's PyroWave bounds and held picture after a connect, re-pinned or not.
    #[test]
    fn geometry_rows() {
        use super::super::wiring::Delivered;
        for r in connect_rows() {
            let (width, height) = r.encoded;
            let d = r.told.then_some(Delivered {
                intent: asked(r.mode, None),
                delivered: r.mode,
                picture: Picture::of(punktfunk_core::Mode {
                    width,
                    height,
                    ..r.mode
                }),
                format: Default::default(),
                epoch: 0,
                corrects: false,
            });
            let got = after_connect(r.mode, r.picture, d);
            assert_eq!(got, r.held, "{} ({:?})", r.name, r.verdict);
        }
    }

    /// An ask accepted between two `Delivered`s stands across the first, which predates it; a
    /// later epoch tells what the stream runs, its view included.
    #[test]
    fn an_ask_stands_until_a_later_epoch_tells() {
        use punktfunk_core::video_fit::VideoFit;
        let (hd, hd120) = (mode(1920, 1080, 60), mode(1920, 1080, 120));
        let framed = crate::native::geometry::Intent::of(hd, Some((VideoFit::Fit, (1280, 720))));
        let d = |epoch| super::super::wiring::Delivered {
            intent: framed,
            delivered: hd,
            picture: Picture::of(mode(1280, 720, 60)),
            format: Default::default(),
            epoch,
            corrects: true,
        };
        let ask = asked(hd120, None);
        assert_eq!(
            held_after(ask, Some(3), &d(3)),
            (ask.delivered_at(hd), Some(3))
        );
        assert_eq!(held_after(ask, Some(3), &d(4)), (framed, None));
        assert_eq!(held_after(asked(hd, None), None, &d(3)), (framed, None));
    }

    /// A format change is told even at the same epoch and mode; the same format twice is not.
    #[test]
    fn a_new_format_is_a_config() {
        use super::super::wiring::Delivered;
        use punktfunk_core::quic::{Codec, VideoFormat};
        let d = |codec| Delivered {
            intent: asked(Default::default(), None),
            delivered: Default::default(),
            picture: Picture::of(Default::default()),
            format: VideoFormat {
                codec,
                ..VideoFormat::default()
            },
            epoch: 3,
            corrects: false,
        };
        let mut held = Some(v2msg::StreamConfig {
            epoch: 3,
            codec: Codec::H265,
            ..Default::default()
        });
        let Some(Tell::Config(cfg)) = tell(&mut held, &d(Codec::H264)) else {
            panic!("a new format is configured")
        };
        assert_eq!(cfg.codec, Codec::H264);
        assert_eq!(tell(&mut held, &d(Codec::H264)), None, "already held");
    }

    /// A codec ask takes the client's preference among what it has left, never PyroWave, and
    /// never off PyroWave.
    #[test]
    fn a_codec_ask_moves_to_the_preferred_codec_left() {
        use crate::encode::Codec;
        use punktfunk_core::quic::CodecPreference::{self, Known};
        use punktfunk_core::quic::{CODEC_AV1, CODEC_H264, CODEC_HEVC, CODEC_PYROWAVE};
        let all = CODEC_H264 | CODEC_HEVC | CODEC_AV1 | CODEC_PYROWAVE;
        let left = CODEC_H264 | CODEC_HEVC | CODEC_PYROWAVE;
        let none = CodecPreference::None;
        assert_eq!(
            next_codec(Codec::Av1, left, all, Known(Codec::H265)),
            Some(Codec::H265)
        );
        assert_eq!(
            next_codec(Codec::Av1, left, all, Known(Codec::PyroWave)),
            Some(Codec::H265),
            "a PyroWave preference is skipped"
        );
        assert_eq!(
            next_codec(Codec::H265, CODEC_H264, all, none),
            Some(Codec::H264)
        );
        assert_eq!(
            next_codec(Codec::H264, CODEC_H264, all, none),
            None,
            "nothing new left"
        );
        assert_eq!(
            next_codec(Codec::H264, 0, all, none),
            None,
            "nothing left at all"
        );
        assert_eq!(
            next_codec(Codec::H265, CODEC_AV1, CODEC_H264, none),
            None,
            "host can't"
        );
        assert_eq!(next_codec(Codec::PyroWave, CODEC_H264, all, none), None);
    }

    const ON: ClipControl = ClipControl {
        enabled: true,
        flags: 0,
    };

    /// One wire packet, and the rate both modelled sessions open at.
    const WIRE: u64 = 1_448;
    const START_KBPS: u32 = 12_000;

    /// One modelled session: the [`punktfunk_core::abr::Driver`] a real client
    /// runs, the registry entry and counters the host keeps for it, and the
    /// share window its reports close.
    struct Peer {
        abr: punktfunk_core::abr::Driver,
        counters: Arc<crate::session_status::SessionCounters>,
        /// Encoder target, the same Arc the governor reads as `current_kbps`.
        rate: Arc<AtomicU32>,
        window: ShareWindow,
        clocks: ShareClocks,
        stats: punktfunk_core::stats::Stats,
        egress: u64,
        arrived: u64,
        /// The share standing over this session, and every one it was told.
        share: u32,
        told: Vec<(u64, u32)>,
        _live: crate::session_status::LiveSessionGuard,
    }

    fn peer(name: &str, at: std::net::IpAddr, base: std::time::Instant) -> Peer {
        let (live, counters, rate) =
            crate::session_status::tests::fake_member(name, at, START_KBPS);
        Peer {
            abr: punktfunk_core::abr::Driver::new(
                punktfunk_core::abr::DriverConfig {
                    start_kbps: START_KBPS,
                    ceiling_cap_kbps: None,
                    stream_cap_kbps: 200_000,
                    refresh_hz: 60,
                    codec: punktfunk_core::quic::Codec::H265,
                    bit_depth: 8,
                    chroma_format: punktfunk_core::quic::CHROMA_IDC_420,
                    audio_reserved_kbps: 256,
                    marks_repeats: true,
                    probe: false,
                    probe_target_kbps: None,
                    ramp: false,
                    probe_only: false,
                    pin_kbps: None,
                    fixed_kbps: None,
                    floor_kbps: None,
                },
                base,
            ),
            counters,
            rate,
            window: ShareWindow::new(base, 0),
            clocks: ShareClocks::new(base),
            stats: punktfunk_core::stats::Stats::default(),
            egress: 0,
            arrived: 0,
            share: 0,
            told: Vec::new(),
            _live: live,
        }
    }

    impl Peer {
        /// One millisecond of this session: the host puts its encoder rate on
        /// the wire, the link carries what it has room for, and whatever the
        /// driver asks to send reaches the host's own handling of it.
        fn step(&mut self, ms: u64, at: std::time::Instant, link_kbps: u32) {
            let offer = u64::from(self.rate.load(Ordering::Relaxed));
            self.egress += offer * 125 / 1_000;
            self.counters.link.publish_egress_bytes(self.egress);
            self.arrived += offer.min(u64::from(link_kbps)) * 125 / 1_000;
            self.stats.packets_received = self.arrived / WIRE;
            self.stats.bytes_received = self.arrived;
            if ms % 16 == 0 {
                self.stats.frames_completed += 1;
                self.abr.on_au(false);
            }
            self.abr.on_stats(&self.stats);
            for action in self.abr.tick(at).actions {
                match action {
                    punktfunk_core::abr::Action::Report {
                        packets_received, ..
                    } => {
                        let Some(share) = delivery_share(
                            at,
                            packets_received,
                            &self.counters,
                            &mut self.window,
                            &mut self.clocks,
                            true,
                            WIRE,
                        ) else {
                            continue;
                        };
                        self.share = share;
                        self.told.push((ms, share));
                        // As the branch does: a share under the live rate is a
                        // retarget the encoder takes now.
                        if share > 0 && self.rate.load(Ordering::Relaxed) > share {
                            self.rate.store(share, Ordering::Relaxed);
                        }
                    }
                    // As the `SetBitrate` branch does: the share binds last.
                    punktfunk_core::abr::Action::SetBitrate(kbps) => {
                        let want = if self.share > 0 {
                            kbps.min(self.share)
                        } else {
                            kbps
                        };
                        self.rate.store(want, Ordering::Relaxed);
                    }
                    _ => {}
                }
            }
        }
    }

    /// Eighteen seconds of a path that falls twice under these sessions: nine
    /// megabits, then five, then three, halved because two of them share it.
    fn falls_twice(peers: &mut [Peer], base: std::time::Instant) {
        for ms in 0..18_000 {
            let link = match ms {
                0..6_000 => 9_000,
                6_000..12_000 => 5_000,
                _ => 3_000,
            } / 2;
            for p in peers.iter_mut() {
                p.step(ms, base + std::time::Duration::from_millis(ms), link);
            }
        }
    }

    /// The sequence a real client sends, through the host's own handling of it:
    /// two sessions at one address over a path that falls twice under them.
    ///
    /// Each is told a share again at every fall, because the driver closes the
    /// host's share window every report window. The third session is alone at
    /// its own address and is never told anything.
    #[test]
    fn a_real_clients_reports_keep_dividing_a_shared_path() {
        let _registry = crate::session_status::tests::registry_lock();
        let base = std::time::Instant::now();
        let shared: std::net::IpAddr = "203.0.113.41".parse().unwrap();
        let mut peers = [
            peer("phone", shared, base),
            peer("pc", shared, base),
            peer("tv", "203.0.113.42".parse().unwrap(), base),
        ];
        falls_twice(&mut peers, base);
        for p in &peers[..2] {
            assert!(
                p.told.len() >= 3,
                "three falls, {} shares: {:?}",
                p.told.len(),
                p.told
            );
            assert!(
                p.told.last().is_some_and(|&(ms, _)| ms > 12_000),
                "the governor stopped early: {:?}",
                p.told
            );
        }
        assert!(
            peers[2].told.is_empty(),
            "a session alone at its address was told {:?}",
            peers[2].told
        );
    }

    /// A client whose `ClientHello` set no `abr_features` gets an ack without a reason,
    /// whatever the host knows about the refusal.
    #[test]
    fn a_client_that_did_not_ask_gets_no_reason() {
        use punktfunk_core::quic::v2::msg::{decode, V2Message};
        let trip = |m: &BitrateChanged| {
            decode::<BitrateChanged>(BitrateChanged::TYPE, &m.fields().into_body()).unwrap()
        };
        for why in [
            AckReason::Granted,
            AckReason::EncoderLimit,
            AckReason::Cadence,
            AckReason::Pinned,
        ] {
            let old = bitrate_ack(41_852, why, false);
            assert_eq!(trip(&old).reason, None);
            let new = bitrate_ack(41_852, why, true);
            assert_eq!(trip(&new).reason, Some(why));
            assert_eq!(new.bitrate_kbps, old.bitrate_kbps);
        }
    }

    #[test]
    fn clip_resolution_three_way() {
        let both = CLIP_POLICY_TEXT | CLIP_POLICY_FILES;

        assert_eq!(
            resolve_clip_control(None, false, true, ON),
            (false, 0, CLIP_REASON_POLICY_DISABLED)
        );
        assert_eq!(
            resolve_clip_control(None, true, true, ON),
            (false, 0, CLIP_REASON_POLICY_DISABLED)
        );

        assert_eq!(
            resolve_clip_control(Some(both), false, true, ON),
            (false, both, CLIP_REASON_NOT_PERMITTED)
        );

        assert_eq!(
            resolve_clip_control(Some(both), true, false, ON),
            (false, both, CLIP_REASON_BACKEND_UNAVAILABLE)
        );
        assert_eq!(
            resolve_clip_control(
                Some(CLIP_POLICY_TEXT),
                true,
                true,
                ClipControl {
                    enabled: true,
                    flags: CLIP_FLAG_FILES,
                }
            ),
            (true, CLIP_POLICY_TEXT, CLIP_REASON_NO_FILES)
        );
        assert_eq!(
            resolve_clip_control(Some(both), true, true, ON),
            (true, both, CLIP_REASON_OK)
        );
        // Browser sessions mask out CLIP_POLICY_FILES: text works, files report NO_FILES.
        assert_eq!(session_clip_policy(None, true), None);
        assert_eq!(
            session_clip_policy(Some(both), true),
            Some(CLIP_POLICY_TEXT)
        );
        assert_eq!(session_clip_policy(Some(both), false), Some(both));
        assert_eq!(
            resolve_clip_control(
                session_clip_policy(Some(both), true),
                true,
                true,
                ClipControl {
                    enabled: true,
                    flags: CLIP_FLAG_FILES,
                }
            ),
            (true, CLIP_POLICY_TEXT, CLIP_REASON_NO_FILES)
        );
    }

    /// The bring-up exemption is bounded twice: the step has to be short, and
    /// it has to be in the window or just after an in-window step. An 800 ms
    /// burst is spaced like any other, open window or not, and a short step
    /// with no ramp behind it is spaced too.
    #[test]
    fn only_a_short_step_of_the_ramp_skips_the_spacing() {
        let req = |duration_ms| -> ProbeShaped {
            ProbeRequest {
                target_kbps: 40_000,
                duration_ms,
            }
            .into()
        };
        assert!(is_ramp_length(&req(25)));
        assert!(is_ramp_length(&req(super::stream::RAMP_STEP_MAX_MS)));
        assert!(!is_ramp_length(&req(super::stream::RAMP_STEP_MAX_MS + 1)));

        let t0 = std::time::Instant::now();
        let at = |ms| t0 + std::time::Duration::from_millis(ms);
        let mut spacing = ProbeSpacing::default();
        assert!(spacing.admit(at(0), false, true), "a long burst: served");
        assert!(
            !spacing.admit(at(10), false, true),
            "and spaced, window or not"
        );
        let mut spacing = ProbeSpacing::default();
        assert!(
            spacing.admit(at(0), true, false),
            "a short step, no ramp: served"
        );
        assert!(
            !spacing.admit(at(10), true, false),
            "and it started the spacing"
        );
    }

    /// A ramp cut short by the first frame asks for its burst two seconds
    /// later. The steps before it — including a re-ask that reached the host
    /// just after the window closed — must not start the spacing, or that
    /// burst is refused and the session gets no measurement at all.
    #[test]
    fn ramp_steps_leave_the_spacing_to_the_burst_after_them() {
        let t0 = std::time::Instant::now();
        let at = |ms| t0 + std::time::Duration::from_millis(ms);
        let mut spacing = ProbeSpacing::default();
        for ms in [0, 72] {
            assert!(spacing.admit(at(ms), true, true), "an in-window step");
        }
        // The window closes at 103 ms; the re-ask arrives at 157 ms.
        assert!(
            spacing.admit(at(157), true, false),
            "a re-ask across the close"
        );
        assert!(
            spacing.admit(at(2_628), false, false),
            "the burst after the ramp"
        );
        assert!(
            !spacing.admit(at(5_000), false, false),
            "spaced from that burst"
        );
        assert!(
            !spacing.admit(at(5_010), true, false),
            "past the grace a short step is spaced"
        );
        assert!(spacing.admit(at(12_629), false, false), "ten seconds on");
    }

    /// A key edge off the control stream takes the datagram path's grant gate, count and
    /// queue; the in-process flag never survives the wire; a full queue drops a press and
    /// counts it, and holds a release until there is room.
    #[tokio::test]
    async fn an_edge_off_the_control_stream_joins_the_input_queue() {
        use punktfunk_core::quic::{GRANT_ALL, GRANT_PRESET_CONTROLLER_ONLY};
        let (tx, rx) = std::sync::mpsc::sync_channel::<super::super::input::ClientInput>(1);
        let counters = crate::session_status::SessionCounters::default();
        let mut denied = crate::session_status::GrantDrops::new(crate::events::Plane::Native);
        let key = InputEvent {
            kind: InputKind::KeyDown,
            _pad: [0; 3],
            code: 0x41,
            x: 0,
            y: 0,
            flags: crate::inject::KEY_FLAG_SEMANTIC_VK | 4,
        };
        offer_edge(
            key,
            &AtomicU32::new(GRANT_PRESET_CONTROLLER_ONLY),
            &tx,
            &counters,
            &mut denied,
        )
        .await;
        assert!(rx.try_recv().is_err(), "no keyboard grant, no event");
        assert_eq!(counters.input_events.load(Ordering::Relaxed), 0);

        let grants = AtomicU32::new(GRANT_ALL);
        offer_edge(key, &grants, &tx, &counters, &mut denied).await;
        match rx.try_recv() {
            Ok(super::super::input::ClientInput::Event(ev)) => {
                assert_eq!((ev.kind, ev.code, ev.flags), (InputKind::KeyDown, 0x41, 4))
            }
            other => panic!("the edge, unflagged: {}", other.is_ok()),
        }
        offer_edge(key, &grants, &tx, &counters, &mut denied).await;
        offer_edge(key, &grants, &tx, &counters, &mut denied).await;
        assert_eq!(counters.input_events.load(Ordering::Relaxed), 3);
        assert_eq!(counters.input_dropped.load(Ordering::Relaxed), 1);

        // The queue is full; a release waits for the input thread instead of dropping.
        let drain = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let _ = rx.recv();
            rx.recv().map(|m| match m {
                super::super::input::ClientInput::Event(ev) => ev.kind,
                _ => InputKind::KeyDown,
            })
        });
        let up = InputEvent {
            kind: InputKind::KeyUp,
            ..key
        };
        offer_edge(up, &grants, &tx, &counters, &mut denied).await;
        assert_eq!(drain.join().unwrap().ok(), Some(InputKind::KeyUp));
        assert_eq!(counters.input_dropped.load(Ordering::Relaxed), 1);
    }

    /// A typed character is a lost syllable if it drops, so a full queue holds it like a
    /// release until the input thread drains.
    #[tokio::test]
    async fn typed_text_waits_for_room_in_a_full_queue() {
        use punktfunk_core::quic::GRANT_ALL;
        let (tx, rx) = std::sync::mpsc::sync_channel::<super::super::input::ClientInput>(1);
        let counters = crate::session_status::SessionCounters::default();
        let mut denied = crate::session_status::GrantDrops::new(crate::events::Plane::Native);
        let grants = AtomicU32::new(GRANT_ALL);
        let ev = |kind, code| InputEvent {
            kind,
            _pad: [0; 3],
            code,
            x: 0,
            y: 0,
            flags: 0,
        };
        let kind_of = |m: super::super::input::ClientInput| match m {
            super::super::input::ClientInput::Event(ev) => (ev.kind, ev.code),
            _ => panic!("an input event"),
        };
        offer_edge(
            ev(InputKind::KeyDown, 0x41),
            &grants,
            &tx,
            &counters,
            &mut denied,
        )
        .await;

        // The queue is full: the text event waits until the input thread takes the press.
        let hangul = '한' as u32;
        let drain = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let first = kind_of(rx.recv().unwrap());
            (first, kind_of(rx.recv().unwrap()))
        });
        offer_edge(
            ev(InputKind::TextInput, hangul),
            &grants,
            &tx,
            &counters,
            &mut denied,
        )
        .await;
        let (first, second) = drain.join().unwrap();
        assert_eq!(first, (InputKind::KeyDown, 0x41));
        assert_eq!(second, (InputKind::TextInput, hangul));
        assert_eq!(counters.input_events.load(Ordering::Relaxed), 2);
        assert_eq!(counters.input_dropped.load(Ordering::Relaxed), 0);
    }

    /// Closing a minute drains `counters.encoder_qp` and emits an `encoder qp` line beside
    /// `link health`; an empty minute emits only `link health`.
    #[test]
    fn emit_link_drains_and_logs_encoder_qp() {
        let counters = crate::session_status::SessionCounters::default();
        counters.link.set_session_id(42);
        let dir = tempfile::tempdir().expect("tempdir");
        let stats = crate::stats_recorder::StatsRecorder::new(dir.path().to_path_buf());
        let peer = std::net::IpAddr::from([127, 0, 0, 1]);
        let mut link = crate::link_health::LinkWindow::new(&counters.link);

        let empty_log = crate::encode_recovery::tests::logged(|| {
            emit_link_window(
                &mut link,
                &counters,
                10,
                20_000,
                peer,
                None,
                crate::encode::Codec::H265,
                &stats,
            );
        });
        assert!(empty_log.contains("link health"), "{empty_log}");
        assert!(
            !empty_log.contains("encoder qp"),
            "no quantizer samples, no encoder qp line: {empty_log}"
        );

        for qp in [18, 22, 26, 30] {
            counters.encoder_qp.add(crate::encode::Codec::Av1.bit(), qp);
        }
        let populated_log = crate::encode_recovery::tests::logged(|| {
            emit_link_window(
                &mut link,
                &counters,
                10,
                20_000,
                peer,
                None,
                crate::encode::Codec::H265,
                &stats,
            );
        });
        assert!(populated_log.contains("link health"), "{populated_log}");
        assert!(populated_log.contains("encoder qp"), "{populated_log}");
        assert!(populated_log.contains("session=42"), "{populated_log}");
        assert!(populated_log.contains("codec=Av1"), "{populated_log}");
        assert!(populated_log.contains("frames=4"), "{populated_log}");
        assert!(populated_log.contains("qp_mean=24"), "{populated_log}");
        assert!(populated_log.contains("qp_p90=30"), "{populated_log}");
        assert!(populated_log.contains("qp_max=30"), "{populated_log}");
        assert_eq!(
            counters.encoder_qp.take(),
            None,
            "emit_link drained the window"
        );
    }
}
