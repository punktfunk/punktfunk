//! The channels and shared values one session's control task and stream thread talk over.
//!
//! [`SessionWiring::new`] makes each pair once: the control task takes the [`ControlEnds`], the
//! stream thread the [`StreamEnds`], the wire-MTU watcher the [`ShardEnds`], and the first two a
//! clone each of [`SessionShared`]. A new per-session value is added here, not at every hand-off.

use super::*;
use crate::native::bitrate::EncoderCeiling;
use crate::native::caps::{CapsLane, LiveCaps, SinkOffers};
use crate::native::geometry::{Intent, Picture, Tenure, TenureCell};

/// What epoch `epoch` delivers, from the stream thread's geometry, and its video format.
/// `corrects`: the mode is not what the client was last told, so a client without
/// `StreamConfig` gets a second `Reconfigured`.
pub(crate) struct Delivered {
    /// What the epoch runs: the client's ask, or the mode the source delivered.
    pub(crate) intent: Intent,
    /// The display's mode, as captured: what the client asked for, not what is encoded.
    pub(crate) delivered: punktfunk_core::Mode,
    /// The size the encoder takes the picture to, at the rate delivered: a view, a mirror's fit,
    /// or the captured size.
    pub(crate) picture: Picture,
    pub(crate) format: punktfunk_core::quic::VideoFormat,
    pub(crate) epoch: u8,
    pub(crate) corrects: bool,
}

/// A format ask the control task vetted, for the stream thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FormatAsk {
    /// Stream on in this codec.
    Codec(crate::encode::Codec),
    /// Stream on in SDR (`false`), or in the HDR the connect asked for (`true`).
    Hdr(bool),
}

/// The stream thread's answer to a format ask: the codec it now encodes, or `None` when the
/// rebuild failed or was refused and the old pipeline streams on.
pub(crate) type FormatOutcome = Option<crate::encode::Codec>;

/// What the screens past the first tell the client, on the control stream.
pub(crate) enum ScreenTell {
    /// One epoch of a further screen's stream, before its first packet.
    Config(punktfunk_core::quic::v2::msg::StreamConfig),
    /// Every screen built, after any change.
    Layout(Vec<punktfunk_core::quic::v2::msg::Screen>),
}

/// Whether the client wants video ([`VideoPause`](punktfunk_core::quic::v2::msg::VideoPause)).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pause {
    /// The client wants none now.
    pub(crate) on: bool,
    /// The pauses so far, so that a loop which was busy during a short one hears of it.
    pub(crate) count: u32,
    /// [`Self::count`] when the first screen last started after a pause.
    first_started: u32,
}

impl Pause {
    /// The pause of a further screen, which lasts until the first screen has started: a frame
    /// that leaves before would run into the train that measures the link.
    pub(crate) fn of_further_screen(self) -> Pause {
        Pause {
            on: self.on || self.first_started != self.count,
            ..self
        }
    }
}

/// The client's pauses, for the loop of each screen.
#[derive(Default)]
pub(crate) struct PauseCell {
    state: std::sync::Mutex<Pause>,
    changed: std::sync::Condvar,
}

impl PauseCell {
    /// The client asked for no video (`on`), or for video again. The same ask twice is one.
    pub(crate) fn set(&self, on: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.count = state.count.wrapping_add(u32::from(on && !state.on));
        state.on = on;
        self.changed.notify_all();
    }

    /// The first screen starts after the pause `now` counts.
    pub(crate) fn first_started(&self, now: Pause) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.first_started = now.count;
        self.changed.notify_all();
    }

    pub(crate) fn get(&self) -> Pause {
        *self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Returns once the state is no longer `seen`, or after `most`.
    pub(crate) fn wait(&self, seen: Pause, most: std::time::Duration) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.changed.wait_timeout_while(state, most, |s| *s == seen);
    }
}

/// What the control task and the screen loops share about the screens past the first, and the
/// client's pauses, which stop every screen.
pub(crate) struct ScreenWire {
    pub(crate) pause: PauseCell,
    /// A keyframe the client asked of a stream ([`Feedback::stream`]), by stream id.
    ///
    /// [`Feedback::stream`]: punktfunk_core::quic::v2::dgram::Feedback::stream
    keyframe: [AtomicBool; 16],
    /// Each further screen's running capturer's poke, by stream id: an ask ends its loop's wait.
    poke: [crate::capture::PokeSlot; 16],
    /// The first screen's share of the video, per mille.
    pub(crate) primary_share: std::sync::atomic::AtomicU16,
}

impl ScreenWire {
    pub(crate) fn new() -> Self {
        ScreenWire {
            pause: PauseCell::default(),
            keyframe: std::array::from_fn(|_| AtomicBool::new(false)),
            poke: Default::default(),
            primary_share: std::sync::atomic::AtomicU16::new(super::bitrate::SHARE_ALL),
        }
    }

    pub(crate) fn ask_keyframe(&self, stream: u8) {
        if let Some(f) = self.keyframe.get(usize::from(stream)) {
            f.store(true, Ordering::Relaxed);
        }
        if let Some(slot) = self.poke(stream) {
            crate::capture::fire_poke(slot);
        }
    }

    /// Where the loop of `stream` puts its capturer's poke.
    pub(crate) fn poke(&self, stream: u8) -> Option<&crate::capture::PokeSlot> {
        self.poke.get(usize::from(stream))
    }

    /// Whether a keyframe of `stream` was asked since the last take.
    pub(crate) fn take_keyframe(&self, stream: u8) -> bool {
        self.keyframe
            .get(usize::from(stream))
            .is_some_and(|f| f.swap(false, Ordering::Relaxed))
    }
}

/// Values the control task and the stream thread both read or write. A clone shares them.
#[derive(Clone)]
pub(crate) struct SessionShared {
    /// The encoder-applied rate, not the request. With [`Self::encoder_ceiling`] and
    /// [`Self::encode_limit_kbps`], the encoder truth a `SetBitrate` resolves against.
    pub(crate) live_bitrate: Arc<AtomicU32>,
    /// A ceiling the encoder taught and re-tests. The data plane learns it; the
    /// control task is the one place it decides an ask.
    pub(crate) encoder_ceiling: Arc<std::sync::Mutex<EncoderCeiling>>,
    /// The most a climb may be granted by the encoder's frame budget
    /// ([`punktfunk_core::abr::headroom`]). `u32::MAX` is no bound; the live rate refuses.
    pub(crate) encode_limit_kbps: Arc<AtomicU32>,
    /// The limit stands for want of full frames at the live rate, not for a measured cost.
    pub(crate) encode_unproven: Arc<AtomicBool>,
    /// Client-received packet count, `u32::MAX` until the first feedback window. Tells a clean
    /// link from a dead one: `loss_ppm = 0` means both.
    pub(crate) client_packets_received: Arc<AtomicU32>,
    /// FEC in force: what the packetizer runs. Only the stream loop writes it.
    pub(crate) fec_target: Arc<AtomicU8>,
    /// Adaptive-FEC proposals, published to `fec_target` only once the encoder accepts the
    /// matching rate.
    pub(crate) fec_requested: Arc<AtomicU8>,
    /// The client's link rate (kbps) from its feedback, `0` until its ramp proved one. The
    /// send loop paces a pinned stream against it.
    pub(crate) link_kbps: Arc<AtomicU32>,
    /// Raised by the stream loop's IDR storm or the control task's dead windows, read per
    /// frame by the send loop's pacer.
    pub(crate) refuted: Arc<crate::send_pacing::Refutation>,
    /// The shape the client asked for (`Shape as u8`), read per frame by the send loop.
    /// `PUNKTFUNK_DELIVERY` overrides it.
    pub(crate) shape: Arc<AtomicU8>,
    /// Both ends' ports, from the handshake: the pacer's floor and hard ceiling, and the
    /// bound on every probe.
    pub(crate) ports: crate::send_pacing::Ports,
    /// Queues a resend of `(frame, shards)` ahead of the frames on the send thread; `false`
    /// once the thread is gone. `None` until the send thread exists.
    pub(crate) resend: Arc<std::sync::Mutex<Option<ResendFn>>>,
    /// The newest frame the client confirmed it decoded and the sixteen before it,
    /// `last << 16 | mask`; [`NONE_ACKED`] until the first.
    pub(crate) acked: Arc<AtomicU64>,
    /// A report window showed loss. The stream loop takes it and holds the encoder on
    /// confirmed references until ten seconds past the last.
    pub(crate) lossy_window: Arc<AtomicBool>,
    /// No wave heals the client's decoder (`Feedback::no_wave`): the encoder starts none.
    pub(crate) no_wave: Arc<AtomicBool>,
    /// The bring-up ramp's window: probe requests are served on the bound data plane without
    /// the control task's spacing until the send thread takes the session (`stream::ramp`).
    /// Open from the handshake, because the client asks as soon as its session starts.
    pub(crate) ramp_open: Arc<AtomicBool>,
    /// `true` = the client draws the cursor (exclude + forward), `false` = the host composites.
    /// Stays `true`, and inert, for a session without the cursor cap.
    pub(crate) cursor_client_draws: Arc<AtomicBool>,
    /// The capturer's arrival poke ([`pf_capture::Feed::arrival_poke`]), set by the
    /// stream loop for each capturer it runs; the control task fires it with a recovery ask.
    pub(crate) arrival_poke: crate::capture::PokeSlot,
    /// UDP send offload for the media sender. The control task's loss guard clears it once
    /// for the session; a cleared switch sends every packet on its own.
    pub(crate) offload_switch: Arc<AtomicBool>,
    /// Screens past the first: their keyframe asks and the first screen's share of the video.
    pub(crate) screens: Arc<ScreenWire>,
    /// The display the stream last adopted: the control task refuses a switch while it is
    /// held. A joiner's is held until its stream knows the display it joined.
    pub(crate) tenure: Arc<TenureCell>,
    /// The pen and the touchpad the client may drive, for the input thread.
    pub(crate) sinks: SinkOffers,
    /// The session's record; `None` for a session that leaves none.
    pub(crate) record: Option<crate::native::abr::Recorder>,
    /// What the host's rule decided; `None` where the client's controller asks for the rate.
    pub(crate) decided: Option<Arc<crate::native::abr::Decided>>,
}

/// [`SessionShared::acked`] before the client confirmed a frame.
pub(crate) const NONE_ACKED: u64 = u64::MAX;

/// `ShardPayloadAck`s held for the wire-MTU watcher: one change is in flight at a time, and
/// only a grow drains them, so more are a client's noise and drop.
pub(crate) const SHARD_ACK_DEPTH: usize = 4;

/// [`SessionShared::resend`].
pub(crate) type ResendFn = Box<dyn Fn(u32, Vec<u16>) -> bool + Send>;

/// What a mode ask says of the size its picture has on the client's glass and of the whole
/// monitor it is on, each in millimetres. `None` keeps the size the session holds;
/// `Some(None)` is glass of no known size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SizesOnGlass {
    pub(crate) picture: Option<Option<(u16, u16)>>,
    pub(crate) monitor: Option<Option<(u16, u16)>>,
}

impl SizesOnGlass {
    /// The sizes `params` holds once every `ask`, oldest first, is taken into them.
    pub(crate) fn settle(
        asks: impl Iterator<Item = SizesOnGlass>,
        params: &mut crate::vdisplay::SessionParams,
    ) {
        for ask in asks {
            params.display_mm = ask.picture.unwrap_or(params.display_mm);
            params.monitor_mm = ask.monitor.unwrap_or(params.monitor_mm);
        }
    }
}

/// The control task's halves.
pub(crate) struct ControlEnds {
    pub(crate) reconfig_tx: std::sync::mpsc::Sender<Intent>,
    /// What an accepted mode ask says of the glass its picture is on. Sent before the ask on
    /// `reconfig_tx`, and only for an ask that states a size.
    pub(crate) glass_tx: std::sync::mpsc::Sender<SizesOnGlass>,
    /// A format ask the control task vetted; [`FormatOutcome`] comes back on `format_result_rx`.
    pub(crate) format_tx: std::sync::mpsc::Sender<FormatAsk>,
    pub(crate) format_result_rx: tokio::sync::mpsc::UnboundedReceiver<FormatOutcome>,
    /// A keyframe ask, with the anchor it names as failed when it names one.
    pub(crate) keyframe_tx: std::sync::mpsc::Sender<Option<u32>>,
    /// LTR-RFI: the encode loop prefers `invalidate_ref_frames` over a full IDR when it can.
    pub(crate) rfi_tx: std::sync::mpsc::Sender<(u32, u32)>,
    pub(crate) bitrate_tx: std::sync::mpsc::Sender<u32>,
    pub(crate) probe_tx: std::sync::mpsc::Sender<ProbeShaped>,
    pub(crate) probe_result_rx: tokio::sync::mpsc::UnboundedReceiver<ProbeResult>,
    pub(crate) reconfig_result_rx: tokio::sync::mpsc::UnboundedReceiver<Delivered>,
    pub(crate) retarget_rx: tokio::sync::mpsc::UnboundedReceiver<(u32, AckReason)>,
    pub(crate) gap_rx: tokio::sync::mpsc::UnboundedReceiver<u32>,
    /// Wire-MTU watcher → `ShardPayloadChanged`; this task is the control stream's sole
    /// writer. The client's `ShardPayloadAck`s go back on `shard_ack_tx` and gate a grow.
    pub(crate) shard_change_rx: tokio::sync::mpsc::UnboundedReceiver<u16>,
    pub(crate) shard_ack_tx: tokio::sync::mpsc::Sender<u16>,
    pub(crate) cursor_shape_rx:
        tokio::sync::watch::Receiver<Option<punktfunk_core::quic::CursorShape>>,
    /// The client's `Screens`, to the stream thread.
    pub(crate) screens_tx: std::sync::mpsc::Sender<Vec<punktfunk_core::quic::v2::msg::Screen>>,
    pub(crate) screen_tell_rx: tokio::sync::mpsc::UnboundedReceiver<ScreenTell>,
    /// [`StreamEnds::start_tx`] → `StartStatus`.
    pub(crate) start_rx: tokio::sync::mpsc::UnboundedReceiver<punktfunk_core::quic::StartStatus>,
    /// [`StreamEnds::caps`].
    pub(crate) caps_rx: tokio::sync::mpsc::UnboundedReceiver<LiveCaps>,
}

/// The stream thread's halves.
pub(crate) struct StreamEnds {
    pub(crate) reconfig: std::sync::mpsc::Receiver<Intent>,
    /// [`ControlEnds::glass_tx`]: what the asks on `reconfig` said, oldest first.
    pub(crate) glass: std::sync::mpsc::Receiver<SizesOnGlass>,
    pub(crate) format_rx: std::sync::mpsc::Receiver<FormatAsk>,
    pub(crate) format_result_tx: tokio::sync::mpsc::UnboundedSender<FormatOutcome>,
    pub(crate) keyframe: std::sync::mpsc::Receiver<Option<u32>>,
    /// Lost-frame range `(first, last)`.
    pub(crate) rfi: std::sync::mpsc::Receiver<(u32, u32)>,
    pub(crate) bitrate_rx: std::sync::mpsc::Receiver<u32>,
    /// Shard re-keys, validated and ack-gated by the wire-MTU watcher. Applied between AUs.
    pub(crate) shard_rx: std::sync::mpsc::Receiver<usize>,
    pub(crate) probe_rx: std::sync::mpsc::Receiver<ProbeShaped>,
    pub(crate) probe_result_tx: tokio::sync::mpsc::UnboundedSender<ProbeResult>,
    /// The accept ack goes out before the rebuild; what each epoch then delivers follows here.
    pub(crate) reconfig_result_tx: tokio::sync::mpsc::UnboundedSender<Delivered>,
    /// The rate the encoder settled on and what settled it, forwarded as `BitrateChanged` so
    /// the client's climb base tracks the encoder: a rebuild re-resolving Automatic is
    /// `Granted`, a short apply `EncoderLimit`.
    pub(crate) retarget_tx: tokio::sync::mpsc::UnboundedSender<(u32, AckReason)>,
    /// Rebuild gap (ms) → `PipelineGap`, so the client discards that ABR window as congestion.
    pub(crate) gap_tx: tokio::sync::mpsc::UnboundedSender<u32>,
    /// Depth-1 latest-wins: the encode loop overwrites a shape the control task has not
    /// drained, so a stalled peer can't grow the host.
    pub(crate) cursor_shape_tx:
        tokio::sync::watch::Sender<Option<punktfunk_core::quic::CursorShape>>,
    pub(crate) screens_rx: std::sync::mpsc::Receiver<Vec<punktfunk_core::quic::v2::msg::Screen>>,
    pub(crate) screen_tell_tx: tokio::sync::mpsc::UnboundedSender<ScreenTell>,
    /// What the display waits on before the first picture. The display's Steam watch holds a
    /// clone and may outlive the stream.
    pub(crate) start_tx: tokio::sync::mpsc::UnboundedSender<punktfunk_core::quic::StartStatus>,
    /// What the session may do, once the stream runs on another compositor.
    pub(crate) caps: CapsLane,
}

/// The wire-MTU watcher's halves of shard renegotiation ([`wire_mtu::ShardReneg`]). A session
/// that does not renegotiate drops them, which closes the ends the others hold.
pub(crate) struct ShardEnds {
    pub(crate) change_tx: tokio::sync::mpsc::UnboundedSender<u16>,
    pub(crate) ack_rx: tokio::sync::mpsc::Receiver<u16>,
    pub(crate) apply_tx: std::sync::mpsc::Sender<usize>,
}

pub(crate) struct SessionWiring {
    pub(crate) control: ControlEnds,
    pub(crate) stream: StreamEnds,
    pub(crate) shard: ShardEnds,
    pub(crate) shared: SessionShared,
}

impl SessionWiring {
    /// Seeded from what Welcome promised, `sinks` among it ([`SessionShared::sinks`]), and the
    /// session's `tenure`. Synthetic-abr aliases `fec_requested` to `fec_target`: it re-derives
    /// frame bytes from FEC every frame and has no retarget to coordinate.
    pub(crate) fn new(
        welcome: &Welcome,
        sinks: u8,
        tenure: &Tenure,
        source: Punktfunk1Source,
        ports: crate::send_pacing::Ports,
    ) -> SessionWiring {
        let (reconfig_tx, reconfig) = std::sync::mpsc::channel();
        let (glass_tx, glass) = std::sync::mpsc::channel();
        let (format_tx, format_rx) = std::sync::mpsc::channel();
        let (format_result_tx, format_result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (keyframe_tx, keyframe) = std::sync::mpsc::channel();
        let (rfi_tx, rfi) = std::sync::mpsc::channel();
        let (bitrate_tx, bitrate_rx) = std::sync::mpsc::channel();
        let (probe_tx, probe_rx) = std::sync::mpsc::channel();
        let (probe_result_tx, probe_result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (reconfig_result_tx, reconfig_result_rx) = tokio::sync::mpsc::unbounded_channel();
        let (retarget_tx, retarget_rx) = tokio::sync::mpsc::unbounded_channel();
        let (gap_tx, gap_rx) = tokio::sync::mpsc::unbounded_channel();
        let (cursor_shape_tx, cursor_shape_rx) = tokio::sync::watch::channel(None);
        let (change_tx, shard_change_rx) = tokio::sync::mpsc::unbounded_channel();
        let (shard_ack_tx, ack_rx) = tokio::sync::mpsc::channel(SHARD_ACK_DEPTH);
        let (apply_tx, shard_rx) = std::sync::mpsc::channel();
        let (screens_tx, screens_rx) = std::sync::mpsc::channel();
        let (screen_tell_tx, screen_tell_rx) = tokio::sync::mpsc::unbounded_channel();
        let (start_tx, start_rx) = tokio::sync::mpsc::unbounded_channel();
        let (caps, caps_rx) = CapsLane::new();
        let fec_target = Arc::new(AtomicU8::new(welcome.fec.fec_percent));
        let fec_requested = match source {
            Punktfunk1Source::SyntheticAbr(_) => fec_target.clone(),
            _ => Arc::new(AtomicU8::new(welcome.fec.fec_percent)),
        };
        SessionWiring {
            control: ControlEnds {
                reconfig_tx,
                glass_tx,
                format_tx,
                format_result_rx,
                keyframe_tx,
                rfi_tx,
                bitrate_tx,
                probe_tx,
                probe_result_rx,
                reconfig_result_rx,
                retarget_rx,
                gap_rx,
                shard_change_rx,
                shard_ack_tx,
                cursor_shape_rx,
                screens_tx,
                screen_tell_rx,
                start_rx,
                caps_rx,
            },
            stream: StreamEnds {
                reconfig,
                glass,
                format_rx,
                format_result_tx,
                keyframe,
                rfi,
                bitrate_rx,
                shard_rx,
                probe_rx,
                probe_result_tx,
                reconfig_result_tx,
                retarget_tx,
                gap_tx,
                cursor_shape_tx,
                screens_rx,
                screen_tell_tx,
                start_tx,
                caps,
            },
            shard: ShardEnds {
                change_tx,
                ack_rx,
                apply_tx,
            },
            shared: SessionShared {
                live_bitrate: Arc::new(AtomicU32::new(welcome.bitrate_kbps)),
                encoder_ceiling: Arc::new(std::sync::Mutex::new(EncoderCeiling::new())),
                encode_limit_kbps: Arc::new(AtomicU32::new(u32::MAX)),
                encode_unproven: Arc::new(AtomicBool::new(false)),
                client_packets_received: Arc::new(AtomicU32::new(u32::MAX)),
                fec_target,
                fec_requested,
                link_kbps: Arc::new(AtomicU32::new(0)),
                refuted: Arc::default(),
                arrival_poke: Arc::new(std::sync::Mutex::new(None)),
                offload_switch: Arc::new(AtomicBool::new(true)),
                shape: Arc::new(AtomicU8::new(0)),
                ports,
                resend: Arc::default(),
                acked: Arc::new(AtomicU64::new(NONE_ACKED)),
                lossy_window: Arc::default(),
                no_wave: Arc::default(),
                ramp_open: Arc::new(AtomicBool::new(
                    welcome.host_caps2 & punktfunk_core::quic::HOST_CAP2_RAMP != 0,
                )),
                cursor_client_draws: Arc::new(AtomicBool::new(true)),
                screens: Arc::new(ScreenWire::new()),
                tenure: Arc::new(TenureCell::new(tenure)),
                sinks: Arc::new(AtomicU8::new(sinks)),
                record: None,
                decided: None,
            },
        }
    }
}
