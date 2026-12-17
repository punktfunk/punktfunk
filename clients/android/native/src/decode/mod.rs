//! Android video decode (android-only): pull H.264, HEVC or AV1 access units from the connector
//! into NDK `AMediaCodec` — hardware decode, zero per-frame JNI.
//!
//! The decoded frames reach glass through one of two present sinks ([`sink`]), both driven by the
//! pure policy in [`crate::present`]. The default is the **ASurfaceControl** sink: the codec
//! renders into an `AImageReader` and each frame is composited onto an `ASurfaceControl` layer via
//! a transaction carrying a desired present time, scheduling against the panel's real present
//! clock. The **SurfaceView** sink — `releaseOutputBufferAtTime` straight to the SurfaceView's
//! window — is the fallback for API < 29, ChromeOS, an ASC init failure, or the
//! `present_backend=surfaceview` sysprop.
//!
//! The **hand-back** is the instant the codec returns a decoded output buffer, its output
//! callback. Most decoders hand back written pixels. A Qualcomm decoder given its output-fence
//! keys hands back once it has taken the input, with an acquire fence that signals when the
//! pixels are written; the decode stage then ends at that fence.
//!
//! One-in/one-out: the host opens every stream with an IDR carrying its parameter sets (HEVC:
//! VPS/SPS/PPS) **in-band**, so the decoder needs no out-of-band codec-specific data — we
//! configure with mime + the negotiated WxH (from [`NativeClient::mode`]) and feed each access
//! unit as it arrives. The decode thread owns the codec + surface for its whole life;
//! [`crate::session`] signals it to stop via the shared flag.

mod async_loop;
mod display;
mod latency;
mod realtek;
mod setup;
mod sink;
pub(crate) mod surface_control;
mod vsync;

pub(crate) use crate::codec_format::codec_mime;
use async_loop::run_async;
// Shared with the PyroWave lane (`crate::pyro`).
pub(crate) use async_loop::start_hint;
// The PyroWave lane's `ASurfaceControl` present.
pub(crate) use async_loop::DecodeEvent;
pub(crate) use latency::{note_received_frame, now_realtime_ns};
pub(crate) use setup::boost_thread_priority;
pub(crate) use sink::asc_backend_selected;

use crate::bring_up::ranked_for;
use crate::input_stall::NoOutput;
use ndk::native_window::NativeWindow;
use punktfunk_core::client::NativeClient;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

/// Cap on each pts-keyed ledger the loop keeps (receipt stamps, queued stamps, recovery flags):
/// MediaCodec holds only a handful of frames in flight, so anything beyond this is stale (codec
/// flushed / HUD toggled) and gets evicted.
const IN_FLIGHT_CAP: usize = 64;

/// Cap on rendered frames parked in [`DisplayTracker`] awaiting their `OnFrameRendered` render
/// timestamp: the callback trails its release by at most a vsync or two, so anything this deep
/// means the platform stopped delivering render callbacks (allowed under load, per the docs) and
/// gets evicted.
const RENDERED_CAP: usize = 64;

/// How long a session may deliver NO access unit at all before we ask for a keyframe and say so.
/// [`NoOutput`] needs AUs to have arrived, so it cannot see a session that receives nothing:
/// connected, audio alive, a black surface. Under infinite GOP the ask fetches the IDR this
/// client never saw; when the host sends nothing, the log line beside it says so.
pub(crate) const NO_VIDEO_PATIENCE: std::time::Duration = std::time::Duration::from_millis(1500);

/// Re-ask cadence once [`NO_VIDEO_PATIENCE`] has elapsed with still nothing received. Slow, because
/// this state is either self-healing on the first ask or not ours to heal — and each pass logs.
///
/// ⚠ Taken from core, NOT a local number. The host classifies a keyframe-recovery cadence by
/// matching its period (±10 %) to this value or to `FLUSH_COOLDOWN` (the jump-to-live rate limit)
/// to decide WHICH client failure it is looking at. The two are opposites — "I have received
/// nothing" versus "I am drowning in frames I cannot drain" — so the values must stay apart.
const NO_VIDEO_RETRY: std::time::Duration = punktfunk_core::client::NO_VIDEO_RETRY;

/// The backstops the decode loop runs once a pass: a decoder that owes output ([`NoOutput`])
/// and a session that never received an AU ([`NO_VIDEO_PATIENCE`]). Each reports to core,
/// which owns the freeze, its overdue re-ask and the one ask window.
pub(super) struct Backstops {
    no_output: NoOutput,
    started: Instant,
    last_no_video_req: Option<Instant>,
}

impl Backstops {
    pub(super) fn new() -> Backstops {
        let now = Instant::now();
        Backstops {
            no_output: NoOutput::new(now),
            started: now,
            last_no_video_req: None,
        }
    }

    /// One pass. `handled` = running total of AUs fed to the codec or withheld from it;
    /// `had_output` = the decoder produced this pass; `au_parked` = an AU is waiting for an
    /// input slot; `losses` = drops this pass that are a loss in their own right (a parked-AU
    /// overflow). A decoder that owes output with no loss this pass reports starved, which the
    /// bitrate controller does not judge.
    pub(super) fn poll(
        &mut self,
        client: &NativeClient,
        handled: u64,
        had_output: bool,
        au_parked: bool,
        losses: u64,
    ) {
        let now = Instant::now();
        // Frozen with the ask, so the concealment a re-anchoring decoder emits stays off the glass.
        let starved = self.no_output.poll(handled, had_output, now);
        if losses > 0 {
            client.recovery_lost();
        } else if starved {
            client.recovery_starved();
        }
        // Nothing has EVER arrived: the no-output window cannot see it.
        if handled == 0
            && !au_parked
            && now.duration_since(self.started) >= NO_VIDEO_PATIENCE
            && self
                .last_no_video_req
                .is_none_or(|t| now.duration_since(t) >= NO_VIDEO_RETRY)
        {
            log::warn!(
                "decode: no video received {} ms into the session — requesting a keyframe",
                now.duration_since(self.started).as_millis()
            );
            self.last_no_video_req = Some(now);
            let _ = client.request_keyframe();
        }
    }
}

/// Per-session decode configuration, resolved by the JNI layer (`nativeStartVideo`) and passed to
/// the decode loop. Bundled so the loop entry points don't sprout a wide argument list.
pub(crate) struct DecodeOptions {
    /// The decoder Kotlin ranked from `MediaCodecList` (`VideoDecoders.pickDecoder`). `None`/empty ⇒
    /// let the platform resolve the default decoder for the MIME.
    pub decoder_name: Option<String>,
    /// The MIME Kotlin ranked `decoder_name` for: a codec the host moved to later takes the
    /// platform's default ([`DecodeOptions::decoder_for`]).
    pub decoder_mime: &'static str,
    /// Whether Kotlin found the chosen decoder advertises `FEATURE_LowLatency` (queryable only via
    /// the Java `CodecCapabilities` API) — surfaced on the HUD next to the decoder name.
    pub ll_feature: bool,
    /// The most pixels a second Kotlin read from the chosen decoder's capabilities; 0 = none.
    pub pixel_rate: u64,
    /// The user's "Low-latency mode" master toggle. On ⇒ the aggressive vendor keys,
    /// pipeline thread boosts, ADPF max-performance and the forced TV mode switch. Off ⇒ the same
    /// loop and presenter with plain keys and no boosts — the per-device escape hatch.
    pub low_latency_mode: bool,
    /// TV form factor (Kotlin's `UiModeManager`): the HDMI mode switch is forced only with
    /// low-latency mode on ([`DecodeOptions::force_rate_switch`]).
    pub is_tv: bool,
    /// ChromeOS (ARC): present through the SurfaceView, never ASurfaceControl — see
    /// [`sink::asc_backend_selected`].
    pub chromeos: bool,
    /// The user's presentation intent (`present_priority` setting): 0 = lowest latency
    /// (newest-wins), 1 = smoothness (a small FIFO). Resolved by
    /// [`crate::present::PresentPriority::resolve`]; anything else = latency.
    pub present_priority: i32,
    /// The smoothness buffer depth (`smooth_buffer` setting): 0 = automatic, else 1..=3, as
    /// [`crate::present::PresentPriority::resolve`] reads it. Only meaningful with
    /// `present_priority` = smooth.
    pub smooth_buffer: i32,
    /// SEED for the panel's refresh period — the latch grid the presenter subdivides onto when
    /// the app's choreographer stream is down-rated below the panel (see `vsync.rs`). Kotlin
    /// resolves it from the display mode TABLE (`Display.streamPanelFps`), not
    /// `display.refreshRate`, which reports a per-uid override rather than the panel. 0 = unknown.
    ///
    /// ⚠ Only a seed: `preferredDisplayModeId` is a REQUEST the system may refuse, so the mode
    /// named here is not necessarily the one the panel ends up in. The measured timeline spacing
    /// corrects it in both directions ([`punktfunk_core::phase::PanelGrid`]).
    pub panel_hz: i32,
    /// What the display states about its refresh, which aims a release where a vsync callback
    /// carries no frame timeline ([`crate::vsync_grid::GridFacts`]).
    pub grid: crate::vsync_grid::GridFacts,
    /// The video `SurfaceView`'s LIVE on-screen pixel size (the aspect-fitted display footprint),
    /// packed by [`crate::session::pack_surface_size`] and re-reported by Kotlin on every
    /// `surfaceChanged`. The ASurfaceControl backend composites its layer in this coordinate space
    /// — NOT the window's buffer geometry, which is rotated/scaled. `0` = Kotlin couldn't read it
    /// yet, and the backend falls back to the window buffer size.
    pub surface_size: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// The visible part of the frame, packed by [`crate::session::pack_src_crop`]; `0` = all of it.
    pub src_crop: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Where the decoder publishes its picture size, packed by [`crate::session::pack_surface_size`].
    pub decoded_size: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// A dual-screen handheld's second picture window and the layers-shown mask. The
    /// ASurfaceControl backend alone reads it; the SurfaceView presenter and PyroWave have one
    /// surface and show the whole picture there.
    pub layers: std::sync::Arc<crate::session::PictureLayers>,
    /// Not the session's first video start: the stream is mid-flight, so the fresh decoder
    /// holds no reference picture the next P-frames lean on.
    pub restart: bool,
}

impl DecodeOptions {
    /// Whether the stream's frame-rate vote may switch the panel non-seamlessly
    /// (`CHANGE_FRAME_RATE_ALWAYS`). A phone or tablet always may: Android 15+ holds a game at
    /// 60 Hz, and a seamless-only vote cannot leave a 60 Hz mode whose 120 Hz sibling sits in
    /// another mode group. A TV only with low-latency mode on: its HDMI switch blanks the picture.
    pub(crate) fn force_rate_switch(&self) -> bool {
        !self.is_tv || self.low_latency_mode
    }

    /// The decoder to create for `mime` ([`ranked_for`]).
    pub(crate) fn decoder_for(&self, mime: &str) -> Option<&str> {
        let name = ranked_for(self.decoder_name.as_deref(), self.decoder_mime, mime);
        if name.is_none() && self.decoder_name.is_some() {
            log::info!(
                "decode: {mime} takes the platform's default decoder (the ranked pick was for {})",
                self.decoder_mime
            );
        }
        name
    }
}

/// The decode entry point on the `pf-decode` thread: dispatches to the codec's loop, then
/// drains the frame queue. The thread runs until `shutdown` is set or the session closes.
///
/// PyroWave is GPU compute with its own Vulkan present path ([`crate::pyro`]), sharing no
/// MediaCodec machinery — not the codec object, not the sinks. It reuses the `ASurfaceControl`
/// layer and the helpers re-exported above. A lane that ends by itself (no decoder starts, or
/// every rebuild comes up barren) leaves the session without video, and a queue nobody pops
/// makes core flush it and ask the host for a keyframe every
/// [`FLUSH_COOLDOWN`](punktfunk_core::client::FLUSH_COOLDOWN).
pub fn run(
    client: Arc<NativeClient>,
    window: NativeWindow,
    shutdown: Arc<AtomicBool>,
    stats: Arc<crate::stats::VideoStats>,
    opts: DecodeOptions,
) {
    if client.codec == punktfunk_core::quic::Codec::PyroWave {
        crate::pyro::run(client.clone(), window, shutdown.clone(), stats, opts);
    } else {
        run_async(client.clone(), window, shutdown.clone(), stats, opts);
    }
    crate::session::drain_frames(&shutdown, || {
        client.next_frame(std::time::Duration::from_millis(5))
    });
}
