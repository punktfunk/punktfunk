//! What the connect path hands the tokio worker, plus typed close-code
//! classification.
//!
//! [`WorkerArgs`] holds the dial's [`ConnectParams`], the worker's plane
//! endpoints, and the [`ClientShared`] cells both sides read and write.
//! [`reject_from_close`] maps a QUIC application close onto
//! [`crate::reject::RejectReason`]; transport and local closes keep the original error.

use super::*;
use crate::clipboard::ClipCommand;
use crate::config::Mode;
use crate::error::Result;
use crate::input::InputEvent;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU16, AtomicU32, AtomicU64, AtomicU8};
use std::sync::{Arc, Mutex};

/// What the host says the session may do: its answer to the connect, then each
/// [`SessionCaps`](crate::quic::SessionCaps).
#[derive(Clone, Copy, Default)]
pub(crate) struct HostCaps {
    pub(crate) compositor: crate::config::CompositorPref,
    pub(crate) host_caps: u8,
    pub(crate) host_caps2: u8,
    /// The native features in force (`ServerHello::features`).
    pub(crate) features: crate::quic::v2::features::FeatureSet,
    /// How many `SessionCaps` it took.
    pub(crate) seq: u32,
}

/// Cells [`NativeClient`] and the worker's tasks share, one `Arc` per dial.
///
/// `clock_offset` stays an `Arc`: the HUD and embedders hold that cell on their own
/// ([`NativeClient::clock_offset_shared`]).
pub(crate) struct ClientShared {
    pub(crate) frames: FrameChannel,
    pub(crate) shutdown: Arc<AtomicBool>,
    /// [`PunktfunkEndReason`] as `u8`, latched beside `shutdown`.
    pub(crate) end_reason: AtomicU8,
    /// [`NativeClient::disconnect_quit`] → [`crate::quic::QUIT_CLOSE_CODE`] (skip keep-alive
    /// linger). A plain drop leaves this false → close code 0.
    pub(crate) quit: AtomicBool,
    /// Welcome mode, then each switch the host delivers.
    pub(crate) mode: Mutex<Mode>,
    pub(crate) probe: Mutex<ProbeState>,
    /// Unrecoverable AUs. Watch for increases to request a keyframe: infinite GOP conceals
    /// reference-missing frames, so a decode-error trigger misses them.
    pub(crate) frames_dropped: AtomicU64,
    /// Parity-repaired shards. HUD windows by diffing successive reads.
    pub(crate) fec_recovered: AtomicU64,
    /// The pinned rate this client could not hold, kbps; `0` until it sheds its backlog
    /// [`super::frame_channel::PIN_SHEDS_TO_WARN`] times.
    pub(crate) unsustainable_pin_kbps: AtomicU32,
    /// The pump counts wire sends and stale-shed drops; the producer counts queue-full drops.
    pub(crate) mic_stats: MicUplinkCounters,
    /// Pump tid plus [`NativeClient::register_hot_thread`] ids. Android feeds ADPF.
    pub(crate) hot_tids: Mutex<Vec<i32>>,
    /// Live host−client offset (ns). Seeded at connect, refreshed by the control task's
    /// re-syncs.
    pub(crate) clock_offset: Arc<AtomicI64>,
    /// Smoothed QUIC round trip (µs), sampled by the worker. `0` until the first sample.
    pub(crate) rtt_us: AtomicU32,
    /// Embedder decode-latency samples. The pump drains a window mean into ABR.
    pub(crate) decode_lat: Mutex<DecodeLatAcc>,
    /// The embedder's decoder declares spare capacity ([`NativeClient::report_decoder_spare`]).
    pub(crate) decoder_spare: AtomicBool,
    /// Closed ABR windows, newest last ([`NativeClient::take_abr_windows`]).
    pub(crate) abr_windows: Mutex<std::collections::VecDeque<crate::abr::WindowRecord>>,
    /// What the bring-up ramp measured, once it stopped.
    pub(crate) abr_ramp: Mutex<Option<crate::abr::RampRecord>>,
    /// What the host said about its end of the path in its latest `StreamConfig`.
    pub(crate) host_link: Mutex<crate::quic::HostLink>,
    /// The feedback datagram's numbering, its open ask and the levels it carries.
    pub(crate) feedback: Mutex<super::feedback::FeedbackOut>,
    /// Where feedback datagrams leave: the session's connection, from when the pump has one.
    pub(crate) feedback_tx: std::sync::OnceLock<FeedbackTx>,
    /// What the frame report's next datagram carries.
    frame_report: Mutex<super::frame_report::FrameReport>,
    /// Where frame reports leave. Set only when both ends set
    /// [`FEATURE_FRAME_REPORT`](crate::quic::v2::registry::FEATURE_FRAME_REPORT).
    pub(crate) frame_report_tx: std::sync::OnceLock<super::frame_report::FrameReportTx>,
    /// Capture time to frame index, for [`super::NativeClient::report_picture_out_by_pts`].
    pub(crate) pts_index: Mutex<super::frame_report::PtsIndex>,
    /// Re-picks the source address of the socket the session runs on after the device's path
    /// changed. Every dial replaces it: a redirect dials twice and keeps the second.
    pub(crate) reconnect: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// Ends the data pump's wait between datagrams ([`Self::wake_pump`]). Every dial replaces it.
    pub(crate) pump_wake: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// Set once the host answers `Pending`, usually because its operator is deciding about this
    /// device: the device code to show.
    pub(crate) pending: std::sync::OnceLock<String>,
    /// Keyframe asks sent; the pump drains them per report window as the ABR recovery signal.
    pub(crate) recovery_kf: AtomicU32,
    /// Keyframe asks no lost frame stands behind: a starved, rebuilt or shed decoder's.
    /// Logged, never judged.
    pub(crate) starved_kf: AtomicU32,
    /// This device's end of the path, as the dial read it.
    pub(crate) client_link: Mutex<crate::quic::LinkFacts>,
    /// The link rate the host paces at and where it came from, as last told.
    pub(crate) link: Mutex<(u32, crate::abr::LinkSource)>,
    /// The wake shape is on.
    pub(crate) wake_shape: AtomicBool,
    /// The last window's socket dropped packets: the drain signature holds.
    pub(crate) draining: AtomicBool,
    /// This dial asked for probes only ([`crate::quic::EXT_DELIVERY_PROBE_ONLY`]).
    pub(crate) probe_only: AtomicBool,
    /// The embedder wants no video ([`super::NativeClient::set_video_paused`]). The pump follows
    /// it.
    pub(crate) video_paused: AtomicBool,
    /// A clone of the data socket: the same socket as the pump's, so its receive drops and
    /// buffer grant can be read on demand without touching the pump.
    pub(crate) data_sock: Mutex<Option<std::net::UdpSocket>>,
    /// The demux thread's counters for that socket: its full queue drops packets here too.
    pub(crate) demux: Mutex<Option<Arc<crate::transport::shared::SharedStats>>>,
    /// The address the host's packets arrive at, where `data_sock` is unconnected
    /// (`punktfunk/2`'s shared socket) and its own address names no interface.
    pub(crate) local_ip: Mutex<Option<std::net::IpAddr>>,
    /// The watch on this device's Wi-Fi scans; `None` on a wired path and where the OS
    /// doesn't announce them.
    pub(crate) wifi_scan: Mutex<Option<crate::transport::wifi_scan::ScanWatch>>,
    /// The `punktfunk/2` session id the host issued, kept for a resume if the link is lost.
    pub(crate) v2_session: Mutex<Option<[u8; 16]>>,
    /// Moves [`Self::mode`] at the first frame of each configured epoch, and books each
    /// epoch's video format.
    pub(crate) anchor: Mutex<super::pump::anchor::EpochAnchor>,
    /// The format of the newest frame handed to the embedder: the Welcome's, then each
    /// [`crate::session::Frame::new_format`].
    pub(crate) video_format: Mutex<crate::quic::VideoFormat>,
    /// `CODEC_*` bits of the last codec ask the host refused; `0` while none was.
    pub(crate) codec_refused: AtomicU8,
    /// The host's answer to the last HDR ask: `0` none yet, `1` taken, `2` refused.
    pub(crate) hdr_answer: AtomicU8,
    /// Mode switches the host refused; the control task counts them.
    pub(crate) mode_refusals: AtomicU32,
    /// The desktop audio stream's live format and the `AudioConfig` that moves it next.
    pub(crate) audio_anchor: Mutex<super::pump::anchor::AudioAnchor>,
    /// The audio format of the newest packet handed to the embedder; `None` = the Welcome's.
    pub(crate) audio_out: Mutex<Option<crate::audio::plane::PlaneFormat>>,
    /// Live encoder target (kbps): the Welcome seed, then every `BitrateChanged` ack, or every
    /// `RateLine` of a host that decides.
    pub(crate) live_bitrate_kbps: AtomicU32,
    /// The newest [`RateLine`](crate::quic::RateLine) of a host that decides the rate.
    pub(crate) rate_line: Mutex<Option<crate::quic::RateLine>>,
    /// The host's newest report of its load. A host that sends none leaves both figures unset.
    pub(crate) host_load: Mutex<crate::quic::HostLoad>,
    /// [`crate::hud::RateCut`] code the pump publishes each window; `0` = no standing cut.
    pub(crate) rate_cut: AtomicU8,
    /// Automatic PyroWave's floor (kbps) while the session is held there; `0` = not held.
    pub(crate) quality_floor_kbps: AtomicU32,
    /// RFIs the control task sent, aged at each overlay read.
    pub(crate) recent_rfis: Mutex<RecentRfis>,
    /// What each frame the pump skipped past still lacked, for the RFI line.
    pub(crate) short_frames: Mutex<ShortFrames>,
    /// Loss recovery: the freeze gate, the asks and their one window, fed by the decode
    /// side's reports and the pump's ticks.
    pub(crate) recovery: Mutex<RecoveryDriver>,
    /// Per-pad render caps (bit0 haptics, bit1 speaker). OR'd into GamepadArrival flags
    /// (bits 8/9) toward a `HOST_CAP_PAD_AUDIO` host only.
    pub(crate) pad_audio_caps: [AtomicU8; crate::input::MAX_PADS],
    /// Pads the embedder switched to controller mouse.
    pub(crate) pad_mouse: super::pad_mouse::PadMouseShared,
    /// Live invert-scroll toggle; the input task applies it once at the outbound seam.
    pub(crate) scroll_invert: AtomicBool,
    /// [`AUDIO_MUTE_LOCAL`] | [`AUDIO_MUTE_HOST`]. The embedder owns its bit, the control task
    /// the host's; clearing one leaves the other standing.
    pub(crate) audio_mute: AtomicU8,
    /// OS pad slots this session holds, one bit each ([`crate::quic::PadSlots`]).
    pub(crate) pad_slots: AtomicU16,
    /// Latest launch verdict the host sent ([`crate::quic::LaunchOutcome`]).
    pub(crate) launch_outcome: Mutex<Option<crate::quic::LaunchOutcome>>,
    /// What the host last said it waits on before the first picture ([`crate::quic::StartStatus`]).
    pub(crate) start_status: Mutex<Option<crate::quic::StartStatus>>,
    /// Live grants: the Welcome seed, then every `AccessUpdate` (latest wins).
    pub(crate) access_grants: AtomicU32,
    /// Client-wall unix seconds; `0` = permanent. Re-anchored by every `AccessUpdate`.
    pub(crate) access_deadline_unix: AtomicU64,
    /// One lock over all of it, so a reader never sees half of a change.
    pub(crate) host_caps: Mutex<HostCaps>,
    /// Mid-session [`crate::reject::RejectReason`] close code; `0` = none.
    pub(crate) end_reject_code: AtomicU32,
    /// What the host said with that close. Set once, only when it said something.
    pub(crate) end_reject_said: std::sync::OnceLock<crate::quic::Refused>,
    /// A whole video frame arrived, whether or not a decoder exists.
    pub(crate) frame_arrived: AtomicBool,
    /// A frame reached the embedder: the host got as far as streaming.
    pub(crate) streamed: AtomicBool,
    /// AU memory the embedder installed and the pump has not yet handed its session
    /// ([`NativeClient::set_au_memory`](super::NativeClient::set_au_memory)).
    pub(crate) au_memory: Mutex<Option<Arc<dyn crate::au::AuMemory>>>,
    /// Screens past the first: their lanes and the host's layout.
    pub(crate) screens: super::screens::Screens,
    /// Set at the handshake when VR is in force, never otherwise.
    pub(crate) vr: std::sync::OnceLock<super::vr::VrLink>,
}

impl ClientShared {
    /// Pre-handshake state. `GRANT_ALL` / permanent is a placeholder the pump overwrites from
    /// Welcome before the embedder can read it.
    pub(crate) fn new(mode: Mode) -> Self {
        ClientShared {
            frames: FrameChannel::new(),
            shutdown: Arc::new(AtomicBool::new(false)),
            end_reason: AtomicU8::new(PunktfunkEndReason::None as u8),
            quit: AtomicBool::new(false),
            mode: Mutex::new(mode),
            probe: Mutex::default(),
            frames_dropped: AtomicU64::new(0),
            fec_recovered: AtomicU64::new(0),
            unsustainable_pin_kbps: AtomicU32::new(0),
            mic_stats: MicUplinkCounters::default(),
            hot_tids: Mutex::default(),
            clock_offset: Arc::new(AtomicI64::new(0)),
            rtt_us: AtomicU32::new(0),
            decode_lat: Mutex::default(),
            decoder_spare: AtomicBool::new(false),
            abr_windows: Mutex::default(),
            abr_ramp: Mutex::default(),
            host_link: Mutex::default(),
            feedback: Mutex::default(),
            feedback_tx: std::sync::OnceLock::new(),
            frame_report: Mutex::default(),
            frame_report_tx: std::sync::OnceLock::new(),
            pts_index: Mutex::default(),
            reconnect: Mutex::new(None),
            pump_wake: Mutex::new(None),
            pending: std::sync::OnceLock::new(),
            recovery_kf: AtomicU32::new(0),
            starved_kf: AtomicU32::new(0),
            client_link: Mutex::default(),
            link: Mutex::new((crate::abr::LINK_FLOOR_KBPS, crate::abr::LinkSource::Floor)),
            wake_shape: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            probe_only: AtomicBool::new(false),
            video_paused: AtomicBool::new(false),
            data_sock: Mutex::default(),
            demux: Mutex::default(),
            local_ip: Mutex::default(),
            wifi_scan: Mutex::default(),
            v2_session: Mutex::default(),
            anchor: Mutex::default(),
            video_format: Mutex::default(),
            codec_refused: AtomicU8::new(0),
            hdr_answer: AtomicU8::new(0),
            mode_refusals: AtomicU32::new(0),
            audio_anchor: Mutex::default(),
            audio_out: Mutex::default(),
            live_bitrate_kbps: AtomicU32::new(0),
            rate_line: Mutex::default(),
            host_load: Mutex::default(),
            rate_cut: AtomicU8::new(0),
            quality_floor_kbps: AtomicU32::new(0),
            recent_rfis: Mutex::default(),
            short_frames: Mutex::default(),
            recovery: Mutex::default(),
            pad_audio_caps: std::array::from_fn(|_| AtomicU8::new(0)),
            pad_mouse: Default::default(),
            scroll_invert: AtomicBool::new(false),
            audio_mute: AtomicU8::new(0),
            pad_slots: AtomicU16::new(0),
            launch_outcome: Mutex::default(),
            start_status: Mutex::default(),
            access_grants: AtomicU32::new(crate::quic::GRANT_ALL),
            access_deadline_unix: AtomicU64::new(0),
            host_caps: Mutex::default(),
            end_reject_code: AtomicU32::new(0),
            end_reject_said: std::sync::OnceLock::new(),
            frame_arrived: AtomicBool::new(false),
            streamed: AtomicBool::new(false),
            au_memory: Mutex::default(),
            screens: Default::default(),
            vr: std::sync::OnceLock::new(),
        }
    }

    /// What the host says the session may do, as it stands now.
    pub(crate) fn host_caps(&self) -> HostCaps {
        *self.host_caps.lock().unwrap()
    }

    /// Take what `new` may move, and return the count of updates so far.
    pub(crate) fn update_host_caps(&self, new: &crate::quic::SessionCaps) -> u32 {
        let mut now = self.host_caps.lock().unwrap();
        let old = (now.host_caps, now.host_caps2, now.features);
        (now.host_caps, now.host_caps2, now.features) = crate::quic::apply_live(old, new);
        now.compositor = new.compositor;
        now.seq = now.seq.wrapping_add(1);
        now.seq
    }

    /// The host decides the video rate, so this client runs no controller and measures no link.
    /// Never in a diagnostic session: its ramp is the measurement the user asked for.
    pub(crate) fn host_decides(&self) -> bool {
        self.host_caps().features.host_decides() && !self.probe_only()
    }

    /// A diagnostic session: the dial asked for probes only, so no video ever comes.
    pub(crate) fn probe_only(&self) -> bool {
        self.probe_only.load(Ordering::Relaxed)
    }

    /// Send `fb` on the session's connection; nothing goes before the pump has one.
    pub(crate) fn send_feedback(&self, fb: &crate::quic::v2::dgram::Feedback) {
        if let Some(tx) = self.feedback_tx.get() {
            tx(fb);
        }
    }

    /// Take one entry of the frame report. Nothing is kept or sent while the report is off.
    pub(crate) fn report(&self, entry: crate::quic::v2::report::Entry) {
        if let Some(tx) = self.frame_report_tx.get() {
            let due = self
                .frame_report
                .lock()
                .unwrap()
                .note(entry, Instant::now());
            due.into_iter().for_each(tx);
        }
    }

    /// Send the entries no frame's report came to carry.
    pub(crate) fn report_overdue(&self, now: Instant) {
        if let Some(tx) = self.frame_report_tx.get() {
            let due = self.frame_report.lock().unwrap().overdue(now);
            due.into_iter().for_each(tx);
        }
    }

    /// End the data pump's wait, so a timer armed on another thread runs on its 1 ms clock
    /// from now: an ask's next copy, a freeze, a deferred RFI.
    pub(crate) fn wake_pump(&self) {
        if let Some(wake) = self.pump_wake.lock().unwrap().as_ref() {
            wake();
        }
    }

    /// Fold one recovery event under the lock and send what it asks for. A `report` makes the
    /// driver's gate live from the first one; the pump's tick then asks for it. A step that
    /// leaves the tick something to do by a deadline wakes the pump.
    pub(crate) fn recovery_step(
        &self,
        ev: super::RecoveryEvent,
        report: bool,
    ) -> super::RecoveryStep {
        use crate::packet::{FLAG_SOF, USER_FLAG_RECOVERY_ANCHOR as ANCHOR};
        let restart = matches!(ev, super::RecoveryEvent::Decoded(d)
            if d.keyframe || d.flags & (u32::from(FLAG_SOF) | ANCHOR) != 0);
        let (step, armed, held) = {
            let mut r = self.recovery.lock().unwrap();
            if report {
                r.engage(self.frames_dropped.load(Ordering::Relaxed));
            }
            let was = r.pending();
            let held = r.holding();
            let step = r.step(ev, Instant::now());
            (step, !was && r.pending(), held)
        };
        if armed {
            self.wake_pump();
        }
        // An IDR or an anchor that leaves the freeze up is one the decoder could not use.
        if restart && held {
            let ack = self.feedback.lock().unwrap().lifted(!step.hold);
            if let Some(fb) = ack {
                self.send_feedback(&fb);
            }
        }
        super::send_recovery(self, step.ask);
        step
    }

    /// Ask for a keyframe, counted in `recovery_kf`. Every keyframe ask leaves here or through
    /// [`Self::ask_starved_keyframe`], so these two count them. `failed` names the anchor
    /// that did not repair the decoder: the host reads it as no echo of that anchor's loss.
    pub(crate) fn ask_keyframe(&self, failed: Option<u32>) {
        self.recovery_kf.fetch_add(1, Ordering::Relaxed);
        self.send_keyframe_ask(failed);
    }

    /// [`Self::ask_keyframe`] for an ask no lost frame stands behind, counted in `starved_kf`
    /// instead.
    pub(crate) fn ask_starved_keyframe(&self) {
        self.starved_kf.fetch_add(1, Ordering::Relaxed);
        self.send_keyframe_ask(None);
    }

    fn send_keyframe_ask(&self, failed: Option<u32>) {
        let fb = self
            .feedback
            .lock()
            .unwrap()
            .ask(failed.map(|a| (a, a)), true, Instant::now());
        self.send_feedback(&fb);
        self.wake_pump();
    }

    /// Ask the host to send a frame's missing shards again.
    pub(crate) fn ask_nack(&self, nack: crate::quic::v2::dgram::Nack) {
        let ask = self.feedback.lock().unwrap().nack(nack, Instant::now());
        self.send_feedback(&ask);
    }

    /// Tell recovery which frames the all-intra drain skipped, before the embedder reports
    /// the frame it was handed. They arrived: the embedder still hears of the gap, and the
    /// host is not asked for them.
    pub(crate) fn note_drained(&self) {
        let drained = self.frames.take_drained();
        if drained.is_empty() {
            return;
        }
        let mut recovery = self.recovery.lock().unwrap();
        for index in drained {
            recovery.skipped(index);
        }
    }

    /// The decoder took frame `index`. A whole AU decoded clean is acknowledged, unless the
    /// freeze is up; an anchor ends its gap without an ask.
    pub(crate) fn decoder_took(&self, index: u32, flags: u32, whole: bool) {
        let held = {
            let mut r = self.recovery.lock().unwrap();
            if flags & crate::packet::USER_FLAG_RECOVERY_ANCHOR != 0 {
                r.anchored(index);
            }
            r.holding()
        };
        if !whole {
            return;
        }
        let ack = self.feedback.lock().unwrap().decoded(index, flags, held);
        if let Some(fb) = ack {
            self.send_feedback(&fb);
        }
    }

    /// Ask the host to stop referencing frames `first..=last`.
    pub(crate) fn ask_rfi(&self, first: u32, last: u32) {
        self.recent_rfis.lock().unwrap().note(Instant::now());
        let ask = self
            .feedback
            .lock()
            .unwrap()
            .ask(Some((first, last)), false, Instant::now());
        self.send_feedback(&ask);
        self.wake_pump();
    }
}

/// Returns once `shutdown` is set.
pub(crate) async fn cancelled(shutdown: &AtomicBool) {
    while !shutdown.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Sends one feedback datagram ([`ClientShared::feedback_tx`]).
pub(crate) type FeedbackTx = Box<dyn Fn(&crate::quic::v2::dgram::Feedback) + Send + Sync>;

pub(crate) struct WorkerArgs {
    /// The dial's ask. `client_caps` already carries the bits core adds
    /// ([`advertised_client_caps`]); `cancel` stays with the connect call.
    pub(crate) params: ConnectParams,
    pub(crate) shared: Arc<ClientShared>,
    pub(crate) planes: super::planes::PlaneTx,
    pub(crate) input_rx: tokio::sync::mpsc::UnboundedReceiver<InputEvent>,
    pub(crate) mic_rx: tokio::sync::mpsc::Receiver<(u32, u64, Vec<u8>)>,
    /// Pre-encoded `0xCC` datagrams — rich input and pen batches share this queue.
    pub(crate) rich_input_rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    /// Touchpad frames for the touchpad task, which stamps `seq` and repeats them.
    pub(crate) touchpad_rx: tokio::sync::mpsc::UnboundedReceiver<crate::quic::TouchpadFrame>,
    /// Touchpad contacts of controller-mouse pads; the input task turns them into pointer motion.
    pub(crate) pad_touch_rx: tokio::sync::mpsc::UnboundedReceiver<super::pad_touch::Contact>,
    pub(crate) ctrl_rx: tokio::sync::mpsc::Receiver<CtrlRequest>,
    pub(crate) ctrl_tx: tokio::sync::mpsc::Sender<CtrlRequest>,
    pub(crate) clip_cmd_rx: tokio::sync::mpsc::UnboundedReceiver<ClipCommand>,
    pub(crate) file_cmd_rx: tokio::sync::mpsc::UnboundedReceiver<crate::files::FileCommand>,
    /// For the clipboard task: what the host asks about copied files goes to the file task.
    pub(crate) file_cmd_tx: tokio::sync::mpsc::UnboundedSender<crate::files::FileCommand>,
    pub(crate) ready_tx: std::sync::mpsc::Sender<Result<Negotiated>>,
}

/// The host's stated rejection and what it said with it, if the connection closed with a
/// typed application code. `None` for local errors, bare/legacy closes (including our own
/// `LocallyClosed`), and transport failures — those keep their original error.
///
/// The sentence is empty whenever the host had no wording of its own; the caller falls back
/// to ours. See [`sanitize_reason`] for why it is not taken as sent. The message id and its
/// values come from the host's [`refusal_frame`], when it sent one for this code.
pub(crate) async fn reject_from_close(
    conn: &quinn::Connection,
) -> Option<(crate::reject::RejectReason, crate::quic::Refused)> {
    let quinn::ConnectionError::ApplicationClosed(ac) = conn.close_reason()? else {
        return None;
    };
    let code = u32::try_from(u64::from(ac.error_code)).ok()?;
    let r = crate::reject::RejectReason::from_close_code(code)?;
    let said = crate::quic::Refused {
        code,
        reason: said_beyond(r, sanitize_reason(&ac.reason)),
        ..Default::default()
    };
    let Some(frame) = refusal_frame(conn).await.filter(|f| f.code == code) else {
        return Some((r, said));
    };
    let params: Vec<(&str, &str)> = frame
        .reason_params
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    Some((r, said.worded(&frame.reason_id, &params)))
}

/// The `Refused` frame a host sent on its own [`STREAM_REFUSAL`] stream before it closed,
/// when the stream is already here. Read after the close, in one poll: an older host sends
/// none, and nothing waits for it.
///
/// [`STREAM_REFUSAL`]: crate::quic::v2::registry::STREAM_REFUSAL
async fn refusal_frame(conn: &quinn::Connection) -> Option<crate::quic::Refused> {
    use crate::quic::v2::{io, msg, registry};
    let read = async {
        let mut uni = conn.accept_uni().await.ok()?;
        if io::read_stream_type(&mut uni).await.ok()? != registry::STREAM_REFUSAL {
            return None;
        }
        let (ty, body) = io::read_one_frame(&mut uni).await.ok()?;
        msg::decode::<crate::quic::Refused>(ty, &body).ok()
    };
    tokio::time::timeout(std::time::Duration::ZERO, read)
        .await
        .ok()
        .flatten()
}

/// `said` without the stock sentence of `reason`'s code, which the host sends for a plain
/// refusal. A client words the code itself (`RejectReason::message_id`), so only a sentence
/// the code does not carry is the host's own.
fn said_beyond(reason: crate::reject::RejectReason, said: String) -> String {
    if said == reason.to_string() {
        String::new()
    } else {
        said
    }
}

/// Make host-controlled close bytes safe to render. A host we have paired with is
/// not thereby trusted to fill a client's screen: keep printable characters only,
/// and cap at the wire's one-sentence budget.
pub(crate) fn sanitize_reason(bytes: &[u8]) -> String {
    let text: String = String::from_utf8_lossy(bytes)
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let text = text.trim();
    let mut cut = text.len().min(crate::quic::REFUSED_REASON_MAX);
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text[..cut].to_string()
}

#[cfg(test)]
mod drain_tests {
    use super::super::frame_channel::FramePop;
    use super::super::recovery::{FrameOrder, RecoveryAsk};
    use super::ClientShared;
    use crate::session::Frame;
    use std::time::{Duration, Instant};

    fn frame(i: u32) -> Frame {
        Frame {
            data: Vec::new().into(),
            frame_index: i,
            pts_ns: 0,
            flags: 0,
            epoch: 0,
            stream: 0,
            complete: true,
            part: None,
            received_ns: 0,
            new_format: None,
        }
    }

    /// The newest of `waiting` after a frame 1 the decoder took, with the drain's skips noted.
    fn drained_to_newest(waiting: &[u32]) -> (ClientShared, u32) {
        let shared = ClientShared::new(crate::config::Mode::default());
        shared.frames.set_all_intra(true);
        shared.recovery.lock().unwrap().set_all_intra(true);
        shared.recovery.lock().unwrap().observe(1, Instant::now());
        for &i in waiting {
            shared.frames.push(frame(i));
        }
        let FramePop::Frame(f) = shared.frames.pop(Duration::ZERO) else {
            panic!("frames wait");
        };
        shared.note_drained();
        (shared, f.frame_index)
    }

    /// The drain skips two frames that arrived. The decoder hears of the gap, since it never
    /// takes them, and the host is asked for nothing.
    #[test]
    fn a_frame_the_drain_skipped_is_not_asked_of_the_host() {
        let (shared, newest) = drained_to_newest(&[2, 3, 4]);
        let seen = shared
            .recovery
            .lock()
            .unwrap()
            .observe(newest, Instant::now());
        assert_eq!(seen, (FrameOrder::Gap(2), RecoveryAsk::None));
    }

    /// Frame 2 never arrived and frame 3 was skipped: only frame 2 is asked for.
    #[test]
    fn a_frame_lost_ahead_of_a_skipped_one_is_still_asked() {
        let (shared, newest) = drained_to_newest(&[3, 4]);
        let seen = shared
            .recovery
            .lock()
            .unwrap()
            .observe(newest, Instant::now());
        assert_eq!(seen, (FrameOrder::Gap(2), RecoveryAsk::Rfi(2, 2)));
    }
}

#[cfg(test)]
mod reason_tests {
    use super::{reject_from_close, said_beyond, sanitize_reason};
    use crate::quic::Refused;
    use crate::reject::RejectReason;

    const MISSING: &str = "The host is set to stream the monitor DP-9, which isn't connected.";

    /// Refuses one connect with `SetupFailed` and [`MISSING`], first sending `frame` on a
    /// refusal stream as a host does; what the client reads after the close.
    async fn refused_with(frame: Option<Refused>) -> Option<(RejectReason, Refused)> {
        use crate::quic::v2::{io, msg::V2Message, registry};
        let (_s, _c, host, client) = crate::quic::test_util::connect_pair().await;
        if let Some(frame) = frame {
            let mut uni = host.open_uni().await.unwrap();
            io::write_stream_type(&mut uni, registry::STREAM_REFUSAL)
                .await
                .unwrap();
            tokio::io::AsyncWriteExt::write_all(&mut uni, &frame.encode_v2())
                .await
                .unwrap();
            uni.finish().unwrap();
            let acked = uni.stopped();
            let _ = tokio::time::timeout(std::time::Duration::from_millis(300), acked).await;
        }
        let code = RejectReason::SetupFailed.close_code();
        host.close(code.into(), MISSING.as_bytes());
        client.closed().await;
        reject_from_close(&client).await
    }

    fn missing(code: u32, monitor: &str) -> Refused {
        Refused {
            code,
            reason: MISSING.into(),
            ..Default::default()
        }
        .worded("close_monitor_missing", &[("monitor", monitor)])
    }

    #[tokio::test]
    async fn a_refusal_stream_names_the_message_and_its_values() {
        let code = RejectReason::SetupFailed.close_code();
        for _ in 0..10 {
            let (r, said) = refused_with(Some(missing(code, "DP-9"))).await.unwrap();
            assert_eq!(r, RejectReason::SetupFailed);
            assert_eq!(said, missing(code, "DP-9"));
        }
        let hostile = refused_with(Some(missing(code, "DP-9\u{1b}[2J"))).await;
        assert_eq!(hostile.unwrap().1, missing(code, "DP-9[2J"));
    }

    #[tokio::test]
    async fn a_close_without_its_frame_is_read_from_the_close() {
        let code = RejectReason::SetupFailed.close_code();
        let plain = Refused {
            code,
            reason: MISSING.into(),
            ..Default::default()
        };
        let older_host = refused_with(None).await.unwrap();
        assert_eq!(older_host, (RejectReason::SetupFailed, plain.clone()));
        let busy = RejectReason::Busy.close_code();
        let another_code = refused_with(Some(missing(busy, "DP-9"))).await.unwrap();
        assert_eq!(another_code, (RejectReason::SetupFailed, plain));
    }

    #[test]
    fn a_stock_sentence_is_the_codes_not_the_hosts() {
        for &r in RejectReason::ALL {
            assert_eq!(said_beyond(r, r.to_string()), "", "{r:?}");
        }
        let own = "The host is set to capture a monitor that isn't connected.";
        assert_eq!(said_beyond(RejectReason::SetupFailed, own.into()), own);
        // Another code's stock sentence is not this code's.
        let other = RejectReason::Busy.to_string();
        assert_eq!(said_beyond(RejectReason::Denied, other.clone()), other);
    }

    #[test]
    fn a_hostile_reason_cannot_fill_the_screen_or_move_the_cursor() {
        let long = "é".repeat(4000);
        let out = sanitize_reason(long.as_bytes());
        assert!(
            out.len() <= crate::quic::REFUSED_REASON_MAX,
            "{}",
            out.len()
        );
        assert!(out.chars().all(|c| c == 'é'), "kept only the text");

        assert_eq!(sanitize_reason(b"one\x1b[2Jtwo\n"), "one[2Jtwo");
        assert_eq!(sanitize_reason(b"  padded  "), "padded");
        assert_eq!(sanitize_reason(b""), "");
        // Invalid UTF-8 degrades to replacement characters, never a panic.
        assert!(!sanitize_reason(&[0xff, 0xfe]).is_empty());
    }
}
