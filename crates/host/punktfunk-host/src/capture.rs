//! Frame-capture facade over `pf-capture`, at the historical `crate::capture::*` paths.
//!
//! The Linux opens derive [`pf_capture::ZeroCopyPolicy`] here from the session's
//! [`crate::encode::Resolved`], so capture never reaches back into encode. The Windows opens
//! live in `crate::windows::idd`, beside the display manager whose control device they send
//! through.

use anyhow::Result;

pub use pf_frame::{CapturedFrame, OutputFormat};
// Named only by the GameStream media path and the Linux modifier plumbing below.
// Off both, a native-only Windows build would trip -D warnings.
#[cfg(any(target_os = "linux", feature = "gamestream"))]
pub use pf_frame::PixelFormat;
// `capturer_supports_hdr` is not re-exported: on Linux that name is the platform
// floor and would silently miss the gamescope arm. Use [`capturer_supports_hdr_for`].
#[cfg(feature = "gamestream")]
pub use pf_capture::FastSyntheticCapturer;
pub use pf_capture::{capturer_supports_444, Capturer, SyntheticCapturer};
#[cfg(target_os = "windows")]
pub use pf_capture::{gpu_pref, synthetic_nv12};

/// Where a session keeps its running capturer's poke, shared by its stream and control threads.
pub type PokeSlot =
    std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>>;

/// Hand a control thread `capturer`'s poke: its feed's, or its remote encoder's, which reaches
/// every proxy the capturer opens. `None` from a source with neither: an ask then waits for the
/// next tick. A poke kept from before a swap only pokes a capturer that is gone.
pub(crate) fn publish_poke(capturer: &mut dyn Capturer, slot: &PokeSlot) {
    let poke = (capturer.feed().and_then(|f| f.arrival_poke()))
        .or_else(|| capturer.remote_encoder().and_then(|r| r.arrival_poke()));
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = poke;
}

/// Fire the running capturer's poke, so an ask stored first ends the stream tick's wait.
pub(crate) fn fire_poke(slot: &PokeSlot) {
    let poke = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(poke) = poke {
        poke();
    }
}

/// What the session's encoder proved it can import, per capture fourcc. SDR
/// asks the packed-RGB pair, HDR the packed 10-bit pair; empty verdicts carry
/// no entry, so an unproved fourcc stays LINEAR-only. `None` (portal/diagnostic
/// opens) advertises no encoder-proved tiled modifiers.
#[cfg(target_os = "linux")]
fn encoder_modifiers(
    encoder: &crate::encode::Resolved,
    codec: Option<crate::encode::Codec>,
    bit_depth: u8,
    hdr: bool,
    full_range: bool,
) -> Vec<(u32, Vec<u64>)> {
    codec.map_or_else(Vec::new, |codec| {
        let formats = if hdr {
            [PixelFormat::X2Bgr10, PixelFormat::X2Rgb10]
        } else {
            [PixelFormat::Bgrx, PixelFormat::Bgra]
        };
        formats
            .into_iter()
            .filter_map(|fmt| {
                let fourcc = pf_frame::drm_fourcc(fmt)?;
                let mods = encoder.capture_modifiers(codec, fourcc, bit_depth, hdr, full_range);
                (!mods.is_empty()).then_some((fourcc, mods))
            })
            .collect()
    })
}

/// Ask the box's fused-convert verdict and packed-RGB modifiers on a helper thread, so a first
/// session's probe runs while its display comes up. The session's own ask waits on that probe's
/// lock instead of starting a second. Once per process, and only where [`zero_copy_policy`]
/// would probe: direct-SDK NVENC off the VA plane (`hdr_cuda_ok`) with the raw lane on.
#[cfg(target_os = "linux")]
pub(crate) fn prewarm_fused_convert(encoder: &std::sync::Arc<crate::encode::Resolved>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !encoder.hdr_cuda_ok()
        || !pf_zerocopy::nvenc_raw_enabled()
        || STARTED.swap(true, Ordering::Relaxed)
    {
        return;
    }
    let encoder = encoder.clone();
    let spawned = std::thread::Builder::new()
        .name("pf-fused-probe".into())
        .spawn(move || {
            if encoder.nvenc_raw_dmabuf_ok() {
                for fourcc in [pf_zerocopy::drm::XR24, pf_zerocopy::drm::AR24] {
                    pf_zerocopy::fused_convert_modifiers(fourcc);
                }
            }
        });
    if let Err(e) = spawned {
        tracing::debug!(error = %e, "fused convert probe thread did not start");
    }
}

/// Encode route and per-fourcc import verdicts for one Linux capture session, read off the
/// session's `encoder` so pf-capture never reaches back into encode.
#[cfg(target_os = "linux")]
fn zero_copy_policy(
    encoder: &crate::encode::Resolved,
    pyrowave_session: bool,
    native_nv12_session: bool,
    codec: Option<crate::encode::Codec>,
    bit_depth: u8,
    hdr: bool,
    full_range: bool,
) -> pf_capture::ZeroCopyPolicy {
    let backend_is_vaapi = encoder.zero_copy_is_vaapi();
    // Raw-dmabuf passthrough serves PyroWave on any vendor: the wavelet encoder
    // imports the dmabuf on its own Vulkan device.
    #[cfg(not(feature = "pyrowave"))]
    let pyrowave_session = {
        let _ = pyrowave_session;
        false
    };
    let modifier_codec = if pyrowave_session {
        Some(crate::encode::Codec::PyroWave)
    } else {
        codec
    };
    let encoder_modifiers = if backend_is_vaapi || pyrowave_session {
        encoder_modifiers(encoder, modifier_codec, bit_depth, hdr, full_range)
    } else {
        Vec::new()
    };
    pf_capture::ZeroCopyPolicy {
        backend_is_vaapi,
        backend_is_gpu: encoder.is_gpu(),
        pyrowave_session,
        native_nv12_session,
        // Only the direct-SDK NVENC backend takes a packed 10-bit PQ CUDA payload.
        // Without it HDR capture stays on the CPU path.
        hdr_cuda_ok: encoder.hdr_cuda_ok(),
        nvenc_raw_dmabuf: encoder.nvenc_raw_dmabuf_ok(),
        gamescope_tiled: false,
        encoder_modifiers,
        planar_modifiers: None,
        cpu_copy: false,
        va_rounds_linear_pitch: encoder.on_intel(),
    }
}

/// Live capturer for a client-sized monitor via the xdg ScreenCast portal.
/// Pass `want_hdr` only when the session negotiated HDR and the mirrored monitor
/// is in HDR mode ([`pf_capture::gnome_hdr_monitor_active`]). Pass
/// `want_metadata_cursor` only when the encode backend composites
/// `CapturedFrame::cursor`; otherwise the portal embeds the pointer and no
/// backend × cursor-mode pair streams cursorless. `full_range` is the range the encoder
/// signals. `encoder` is the session's resolution.
#[cfg(target_os = "linux")]
pub fn open_portal_monitor(
    want_hdr: bool,
    want_metadata_cursor: bool,
    full_range: bool,
    encoder: &crate::encode::Resolved,
) -> Result<Box<dyn Capturer>> {
    // RemoteDesktop-capable desktops (KWin/GNOME) inherit that grant headlessly.
    // wlroots/Sway has no RemoteDesktop portal, so use a plain ScreenCast session.
    let anchored = crate::inject::default_backend() == crate::inject::Backend::Libei;
    let policy = portal_policy(encoder, want_hdr, full_range);
    pf_capture::open_portal_monitor(anchored, want_hdr, want_metadata_cursor, full_range, policy)
}

/// The zero-copy facts of a portal monitor mirror. The mirrored head is the box compositor's: on
/// another GPU than the encoder's its frames are copied. For a software encoder, which reads CPU
/// frames only, they always are.
#[cfg(target_os = "linux")]
fn portal_policy(
    encoder: &crate::encode::Resolved,
    want_hdr: bool,
    full_range: bool,
) -> pf_capture::ZeroCopyPolicy {
    let off_gpu = crate::session_gpu::cpu_copy_reason(None, encoder).is_some();
    // Monitor mirrors never carry the native PyroWave plane (GameStream protocol).
    // Native NV12 stays off: this path does not resolve the codec, and GNOME/KWin
    // do not produce NV12 anyway.
    pf_capture::ZeroCopyPolicy {
        cpu_copy: off_gpu || !encoder.is_gpu(),
        ..zero_copy_policy(encoder, false, false, None, 8, want_hdr, full_range)
    }
}

#[cfg(not(target_os = "linux"))]
pub fn open_portal_monitor(
    _want_hdr: bool,
    _want_metadata_cursor: bool,
    _full_range: bool,
    _encoder: &crate::encode::Resolved,
) -> Result<Box<dyn Capturer>> {
    anyhow::bail!("portal capture requires Linux (xdg-desktop-portal + PipeWire)")
}

/// One [`capture_virtual_output`] request, shared by every platform
/// implementation so the facade takes two arguments. A session builds it from its plan
/// ([`Self::for_session`]); a tool brings its own values ([`Self::outside_session`]).
/// `codec` and `encoder` are the session's codec and encode resolution — Linux reads them for
/// the zero-copy policy and the gamescope tiled offer, other platforms ignore them; `encoder`
/// is owned because the direct-capture policy runs lazily. `producer` (Linux) carries the
/// PipeWire producer contract node ids and remote fds cannot reveal. `stream_hz` is the wire
/// rate, which a display created at a multiple of it cannot tell the capture. `screen` is the
/// session's screen the output shows, `0` the first: absolute input for it aims at this head.
/// `gamescope_cursor` reads the pointer from the output's nested Xwaylands (Linux; ignored
/// elsewhere). `mirrored` is a session that streams a host monitor, whose capture worker
/// encodes for it (Windows). `gives_way` is [`Self::giving_way`]'s. `framing` is the encoder's: a
/// macOS mirror's stream scales the head to its fitted size.
pub(crate) struct VirtualCaptureRequest {
    output: OutputFormat,
    codec: Option<crate::encode::Codec>,
    encoder: std::sync::Arc<crate::encode::Resolved>,
    capture: crate::session_plan::CaptureBackend,
    #[cfg(target_os = "linux")]
    producer: pf_capture::Producer,
    stream_hz: u32,
    screen: u8,
    gamescope_cursor: bool,
    mirrored: bool,
    #[cfg(target_os = "linux")]
    gives_way: bool,
    #[cfg(target_os = "linux")]
    joins: bool,
    #[cfg(target_os = "macos")]
    framing: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>,
}

/// Whether the capture of `out`, a display of kind `shown`, is planned for an encoder that cuts
/// or scales its picture as `framing` says. An output that names no mode counts as reframed. A
/// capture others may join never does: its viewers share one stream only when they ask for the
/// same frames, whatever each of them scales. An encoder that can't scale those frames has the
/// stream rebuilt for all of them.
pub(crate) fn reframes(
    framing: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>,
    out: &crate::vdisplay::VirtualOutput,
    shown: crate::vdisplay::DisplayKind,
) -> bool {
    #[cfg(target_os = "linux")]
    if joinable(producer_of(shown)) {
        return false;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = shown;
    framing.is_some_and(|(fit, view)| {
        out.preferred_mode.is_none_or(|(w, h, _)| {
            !punktfunk_core::video_fit::Reframe::plan(fit, (w, h), view).is_full()
        })
    })
}

/// Whether a capture of `producer` that opens now takes a second viewer: gamescope has one stream
/// for every session on its screen. A capture opened without this can't be joined later.
#[cfg(target_os = "linux")]
fn joinable(producer: pf_capture::Producer) -> bool {
    producer == pf_capture::Producer::Gamescope
        && (crate::vdisplay::policy::prefs().get().any_join()
            || crate::invites::sharing_invite_open())
}

impl VirtualCaptureRequest {
    /// This request for a display that is another's when `yes`
    /// ([`VirtualDisplay::gives_way`](crate::vdisplay::VirtualDisplay::gives_way)).
    #[cfg(target_os = "linux")]
    pub(crate) fn giving_way(self, yes: bool) -> Self {
        VirtualCaptureRequest {
            gives_way: yes,
            ..self
        }
    }

    /// This request for a session admitted to join another's display when `yes`.
    #[cfg(target_os = "linux")]
    pub(crate) fn joining(self, yes: bool) -> Self {
        VirtualCaptureRequest { joins: yes, ..self }
    }

    /// The request of a session's display of kind `shown`: the format, codec, capture, pointer
    /// source and mirroring `plan` names, on `encoder`, the session's resolution, at the wire
    /// rate `stream_hz`, for the session's screen `screen`, framed as `framing`. `reframes` is
    /// [`reframes`]' answer for that display.
    pub(crate) fn for_session(
        plan: &crate::session_plan::SessionPlan,
        encoder: &std::sync::Arc<crate::encode::Resolved>,
        shown: crate::vdisplay::DisplayKind,
        stream_hz: u32,
        screen: u8,
        framing: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>,
        reframes: bool,
    ) -> Self {
        #[cfg(not(target_os = "linux"))]
        let _ = shown;
        #[cfg(not(target_os = "macos"))]
        let _ = framing;
        VirtualCaptureRequest {
            output: plan.output_format(encoder, reframes),
            codec: Some(plan.codec),
            encoder: encoder.clone(),
            capture: plan.capture,
            #[cfg(target_os = "linux")]
            producer: producer_of(shown),
            stream_hz,
            screen,
            gamescope_cursor: plan.gamescope_cursor,
            mirrored: plan.mirrored,
            #[cfg(target_os = "linux")]
            gives_way: false,
            #[cfg(target_os = "linux")]
            joins: false,
            #[cfg(target_os = "macos")]
            framing,
        }
    }

    /// The request of a tool or a hardware test, which brings its own format, codec and
    /// capture: the first screen of a display on `compositor`, no pointer read from gamescope,
    /// no framing.
    pub(crate) fn outside_session(
        output: OutputFormat,
        codec: Option<crate::encode::Codec>,
        encoder: std::sync::Arc<crate::encode::Resolved>,
        capture: crate::session_plan::CaptureBackend,
        compositor: crate::vdisplay::Compositor,
        stream_hz: u32,
        mirrored: bool,
    ) -> Self {
        #[cfg(not(target_os = "linux"))]
        let _ = compositor;
        VirtualCaptureRequest {
            output,
            codec,
            encoder,
            capture,
            #[cfg(target_os = "linux")]
            producer: pf_capture::Producer::of(compositor),
            stream_hz,
            screen: 0,
            gamescope_cursor: false,
            mirrored,
            #[cfg(target_os = "linux")]
            gives_way: false,
            #[cfg(target_os = "linux")]
            joins: false,
            #[cfg(target_os = "macos")]
            framing: None,
        }
    }

    /// What the Windows capture reads: the format, the wire rate, the screen, and whether the
    /// session mirrors.
    #[cfg(target_os = "windows")]
    pub(crate) fn windows_parts(self) -> (OutputFormat, u32, u8, bool) {
        let VirtualCaptureRequest {
            output,
            // Linux-only (encoder-proved tiled offer); IDD-push negotiates no dmabuf modifiers.
            codec: _codec,
            encoder: _encoder,
            capture: _capture,
            stream_hz,
            screen,
            // gamescope is Linux-only.
            gamescope_cursor: _gamescope_cursor,
            mirrored,
        } = self;
        (output, stream_hz, screen, mirrored)
    }
}

/// The producer a `kind` display is captured as. A mirrored KWin head is still KWin's stream:
/// its id 0 hides the pointer. A mirrored gamescope head is captured as Other.
#[cfg(target_os = "linux")]
fn producer_of(kind: pf_vdisplay::DisplayKind) -> pf_capture::Producer {
    match pf_capture::Producer::of(kind.compositor()) {
        pf_capture::Producer::Gamescope if kind.mirrors() => pf_capture::Producer::Other,
        producer => producer,
    }
}

/// A live output's metadata without its keepalive: what [`capture_virtual_output`] needs to
/// attach a second time, once the old capturer hands the keepalive back.
#[cfg(target_os = "linux")]
#[derive(Clone)]
pub(crate) struct OutputLease {
    node_id: u32,
    preferred_mode: Option<(u32, u32, u32)>,
    refresh_mhz: Option<u32>,
    ownership: pf_vdisplay::DisplayOwnership,
    pool_gen: Option<u64>,
    output_name: Option<String>,
    input_output: Option<String>,
    seat: Option<String>,
    pid: Option<u32>,
    gpu: Option<std::path::PathBuf>,
}

#[cfg(target_os = "linux")]
impl OutputLease {
    /// `None` on the portal path, live or deferred: a portal's fd cannot be re-derived from the
    /// metadata.
    pub(crate) fn of(vout: &crate::vdisplay::VirtualOutput) -> Option<OutputLease> {
        let portal = vout.remote_fd.is_some() || vout.deferred_cast.is_some();
        (!portal).then(|| OutputLease {
            node_id: vout.node_id,
            preferred_mode: vout.preferred_mode,
            refresh_mhz: vout.refresh_mhz,
            ownership: vout.ownership,
            pool_gen: vout.pool_gen,
            output_name: vout.output_name.clone(),
            input_output: vout.input_output.clone(),
            seat: vout.seat.clone(),
            pid: vout.pid,
            gpu: vout.gpu.clone(),
        })
    }

    /// The gamescope instance this output belongs to; `None` for the box's own session.
    pub(crate) fn seat(&self) -> Option<&str> {
        self.seat.as_deref()
    }

    /// The registry's generation of the output; `None` for one it does not pool.
    pub(crate) fn pool_gen(&self) -> Option<u64> {
        self.pool_gen
    }

    /// Whether this gamescope is the session's alone to move to another mode. A Game Mode two
    /// streams show is not, and neither is one that somebody else started.
    pub(crate) fn moves_alone(&self) -> bool {
        match self.ownership {
            pf_vdisplay::DisplayOwnership::SessionManaged => crate::vdisplay::game_mode_alone(),
            ownership => ownership == pf_vdisplay::DisplayOwnership::Spawned,
        }
    }

    /// The same output, moved to `mode` in place and running at `mhz`.
    pub(crate) fn moved_to(self, mode: punktfunk_core::Mode, mhz: u32) -> Self {
        OutputLease {
            preferred_mode: Some((mode.width, mode.height, mode.refresh_hz)),
            refresh_mhz: Some(mhz),
            ..self
        }
    }

    /// The output as a fresh capture sees it. Never a birth-size gate: the output already
    /// sits at its mode.
    pub(crate) fn into_output(self, keepalive: Box<dyn Send>) -> crate::vdisplay::VirtualOutput {
        crate::vdisplay::VirtualOutput {
            node_id: self.node_id,
            remote_fd: None,
            preferred_mode: self.preferred_mode,
            refresh_mhz: self.refresh_mhz,
            keepalive,
            ownership: self.ownership,
            reused_gen: None,
            pool_gen: self.pool_gen,
            expect_exact_dims: false,
            output_name: self.output_name,
            input_output: self.input_output,
            seat: self.seat,
            pid: self.pid,
            deferred_cast: None,
            gpu: self.gpu,
        }
    }
}

/// Capturer from an already-created [`crate::vdisplay::VirtualOutput`], which it owns. A
/// named output is offered to direct capture first; `pf_capture::open_virtual_output` picks.
/// Direct capture probes its consumer. On raw-dmabuf passthrough, PipeWire offers the
/// encoder-proved tiled modifiers to level-21 gamescope, to any other producer's VAAPI encode,
/// and to non-gamescope PyroWave; older gamescope keeps its LINEAR offer.
/// The YUV it asks for or converts takes the session's range. A test thread that called
/// `asked::keep` gets its request kept and no capturer.
#[cfg(target_os = "linux")]
pub fn capture_virtual_output(
    vout: crate::vdisplay::VirtualOutput,
    request: VirtualCaptureRequest,
) -> Result<Box<dyn Capturer>> {
    #[cfg(test)]
    if asked::kept(&request) {
        anyhow::bail!("a test keeps the request");
    }
    #[cfg(test)]
    if let Some(desk) = crate::native::fake_desk::capture(&vout, request.gives_way)? {
        return Ok(desk);
    }
    let VirtualCaptureRequest {
        output: want,
        codec,
        encoder,
        capture: _capture,
        producer,
        stream_hz,
        screen,
        gamescope_cursor,
        // The portal path has no capture worker.
        mirrored: _mirrored,
        gives_way,
        joins,
    } = request;
    // Frames stay on one GPU: a producer elsewhere, or one that did not say where, is copied.
    let cpu_copy = crate::session_gpu::cpu_copy_reason(vout.gpu.as_deref(), &encoder).is_some();
    // `want.hdr` was resolved by [`capturer_supports_hdr_for`] before the Welcome.
    // Aim absolute input at THIS head: EXTEND backends sit beside the operator's
    // screens. `None` (Mutter/gamescope) CLEARS a stale name, e.g. after a Game-Mode
    // switch Hyprland → gamescope has removed `PF-…`. The aim is the whole host's: a picture
    // that is another's leaves it to the session whose display it is.
    if !gives_way {
        crate::inject::aim_at_head(
            screen,
            vout.output_name.clone().or(vout.input_output.clone()),
            vout.preferred_mode,
        );
    }
    // The encoder modifier probe keys on bit depth: HDR and 10-bit SDR both ride
    // the packed 10-bit fourccs.
    let bit_depth = if want.hdr || want.ten_bit_sdr { 10 } else { 8 };
    let gamescope = producer == pf_capture::Producer::Gamescope;
    let gamescope_tiled = gamescope && pf_vdisplay::gamescope_tiled_capture(None);
    let planar_tiled = gamescope && pf_vdisplay::gamescope_tiled_planar_capture(None);
    // NVENC copies a producer's planar frame; an older gamescope composites it through system
    // RAM, which costs more than the conversion it saves. VAAPI keeps its own rule.
    let nv12_native = want.nv12_native
        && (!gamescope
            || encoder.zero_copy_is_vaapi()
            || pf_vdisplay::gamescope_planar_capture(None));
    // A compositor on the encoder's GPU allocates what the encoder proved it imports. Left
    // on LINEAR it packs rows a VA driver reads at a rounded pitch.
    let modifier_codec = if gamescope {
        gamescope_tiled.then_some(codec).flatten()
    } else if want.pyrowave || encoder.zero_copy_is_vaapi() {
        codec
    } else {
        None
    };
    // Direct capture's modifier lists come from the session codec, PipeWire's from
    // `modifier_codec`.
    let (pyrowave, hdr, full_range) = (want.pyrowave, want.hdr, want.full_range);
    let direct_encoder = encoder.clone();
    let direct = vout
        .output_name
        .clone()
        .map(|output_name| pf_capture::DirectOutput {
            output_name,
            policy: Box::new(move || {
                zero_copy_policy(
                    &direct_encoder,
                    pyrowave,
                    nv12_native,
                    codec,
                    bit_depth,
                    hdr,
                    full_range,
                )
            }),
        });
    // A compositor that sends a new cast's first frame only once the output renders is asked
    // to render it while that frame is late.
    let asks = pf_vdisplay::renders_on_request();
    let render_request = vout.output_name.clone().filter(|_| asks).map(|name| {
        Box::new(move || {
            if let Err(e) = pf_vdisplay::request_render(&name) {
                tracing::debug!(output = %name, error = %format!("{e:#}"), "render not requested");
            }
        }) as Box<dyn Fn() + Send>
    });
    let on_silence = vout.pid.map(|pid| {
        Box::new(move || pf_vdisplay::log_silent_gamescope(pid)) as Box<dyn Fn() + Send>
    });
    let seat = vout.seat.clone();
    // The plan answered before this gamescope ran. One that paints the pointer itself would
    // show a second one beside the host's.
    let gamescope_cursor = gamescope_cursor
        .then(|| pf_vdisplay::gamescope_captured_pointer(vout.node_id))
        .filter(|pointer| {
            if pointer.painted {
                tracing::info!("this gamescope paints the pointer itself; the host draws none");
            }
            !pointer.painted
        })
        .map(|pointer| pf_capture::GamescopeCursor {
            targets: std::sync::Arc::new(move || {
                pf_vdisplay::gamescope_xwayland_cursor_targets(seat.as_deref())
            }),
            scale_height: pointer.scale_height,
        });
    pf_capture::open_virtual_output(
        vout.remote_fd,
        vout.node_id,
        vout.preferred_mode,
        vout.keepalive,
        pf_capture::VirtualOutputOpts {
            allow_zerocopy: want.gpu && !cpu_copy,
            want_444: want.chroma_444,
            want_hdr: want.hdr,
            ten_bit_sdr: want.ten_bit_sdr,
            sdr10_native: want.sdr10_native,
            studio_range: !want.full_range,
            expect_exact_dims: vout.expect_exact_dims,
            producer,
            stream_hz,
            gamescope_cursor,
            direct,
            render_request,
            on_silence,
            deferred_cast: vout.deferred_cast,
            share: !gives_way && joinable(producer),
            gives_way,
            joins,
            ..Default::default()
        },
        // No route here. A wrong "foreign" only keeps the LINEAR offer.
        move || {
            // What the encoder reads a producer's NV12/P010 from. An older gamescope lists
            // LINEAR alone, so its offer keeps what is LINEAR.
            let planar = codec.filter(|_| nv12_native).map(|codec| {
                let mut offer = encoder.planar_capture_modifiers(codec, bit_depth, hdr);
                offer.retain(|&m| m == 0 || planar_tiled);
                offer
            });
            pf_capture::ZeroCopyPolicy {
                gamescope_tiled,
                planar_modifiers: planar,
                cpu_copy,
                ..zero_copy_policy(
                    &encoder,
                    pyrowave,
                    nv12_native,
                    modifier_codec,
                    bit_depth,
                    hdr,
                    full_range,
                )
            }
        },
    )
}

/// Can the native-plane source this session will drive deliver 10-bit PQ/BT.2020?
/// Capture half of the punktfunk/1 bit-depth gate (`native::handshake`).
///
/// Must be truthful before spawn: `bit_depth` is decided before the display
/// exists, and PQ frames to an 8-bit encoder are a hard error (`pf-encode`
/// Linux encoder). `pf_capture::capturer_supports_hdr()` cannot answer this on
/// Linux — it depends on the resolved compositor and the installed gamescope.
///
/// Windows: IDD-push enables advanced colour, so the platform answer.
/// macOS: the capture composes PQ from any display, so the display decides: a virtual one
/// must take an HDR mode, a mirrored one is captured as it stands.
/// The compositor's row says where the answer comes from. On Linux, our own build (gamescope):
/// host knob, `packaging/gamescope` 10-bit BT.2020/PQ, a spawned (not attached-foreign)
/// sub-mode, a capture that takes 10-bit (no `PUNKTFUNK_FORCE_SHM`), and no earlier
/// virtual-output HDR downgrade latched. Direct capture (Hyprland,
/// wlroots): a head lit in BT.2020 PQ ([`direct_capture_hdr`], which asks `encoder`). Anything
/// else on Linux is 8-bit; a GNOME 50+ portal monitor answers for itself
/// ([`crate::session_plan::SourceKind::Portal`]).
pub fn capturer_supports_hdr_for(
    compositor: Option<crate::vdisplay::Compositor>,
    gamescope_route: Option<&crate::vdisplay::GamescopeRoute>,
    encoder: &crate::encode::Resolved,
) -> bool {
    #[cfg(target_os = "linux")]
    {
        match compositor {
            Some(c) if c.hdr().is_own_build() => {
                return pf_host_config::config().gamescope_hdr
                    && pf_vdisplay::gamescope_hdr_available(gamescope_route)
                    && pf_capture::virtual_output_takes_ten_bit()
                    && !pf_capture::hdr_capture_failed(pf_capture::HdrSource::VirtualOutput);
            }
            Some(c) if c.hdr().captured_directly() => {
                return direct_capture_hdr(encoder, c);
            }
            _ => {}
        }
    }
    let _ = (compositor, gamescope_route, encoder);
    #[cfg(target_os = "macos")]
    if !pf_vdisplay::hdr_displays() {
        return false;
    }
    pf_capture::capturer_supports_hdr()
}

/// Direct capture's HDR answer. A pinned head must already be lit in BT.2020 PQ (its
/// `wp_color_management_v1` description); a headless output is in HDR where the row says
/// its backend makes it so (Hyprland). Needs an encoder that reads packed 10-bit RGB off a
/// dmabuf, and no virtual-output latch from a rule or offer that did not take. Where the
/// row says so (Hyprland), it also needs our capture plugin, asked last: the ask changes
/// what this host's captures receive.
///
/// The compositor must advertise the globals an HDR capture binds: the portal a failed
/// open falls back to is SDR, and the client already renders by the Welcome's colour.
#[cfg(target_os = "linux")]
fn direct_capture_hdr(
    encoder: &crate::encode::Resolved,
    compositor: crate::vdisplay::Compositor,
) -> bool {
    if !pf_capture::direct_capture()
        || pf_capture::hdr_capture_failed(pf_capture::HdrSource::VirtualOutput)
    {
        return false;
    }
    let ingests_rgb10 =
        encoder.zero_copy_is_vaapi() || encoder.hdr_cuda_ok() || encoder.nvenc_raw_dmabuf_ok();
    if !ingests_rgb10 || !pf_capture::direct_hdr_globals() {
        return false;
    }
    let lit_in_pq = match pf_vdisplay::capture_monitor() {
        Some(head) => pf_capture::output_hdr(&head) == Some(true),
        None => compositor.hdr().headless_in_pq(),
    };
    if !lit_in_pq {
        return false;
    }
    if compositor.hdr().needs_capture_plugin() && !pf_vdisplay::hyprland_capture_keeps_head_colour()
    {
        tracing::info!("hyprland capture plugin did not answer, so the session is SDR");
        return false;
    }
    true
}

/// Does the source composite 10-bit SDR itself? As the row says: our own gamescope build from
/// `+pfhdr26`, which offers its 10-bit formats under BT.709 to a capture that takes them, and
/// a capturer that composes it, Windows composing the virtual display in SDR wide colour
/// (FP16). Such a session needs no widening opt-in.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
pub fn capturer_delivers_sdr10_for(
    compositor: Option<crate::vdisplay::Compositor>,
    gamescope_route: Option<&crate::vdisplay::GamescopeRoute>,
) -> bool {
    match compositor {
        #[cfg(target_os = "linux")]
        Some(c) if c.hdr().is_own_build() => {
            pf_vdisplay::gamescope_sdr10_capture(gamescope_route)
                && pf_capture::virtual_output_takes_ten_bit()
        }
        Some(c) if c.hdr().sdr10_from_capturer() => pf_capture::capturer_delivers_sdr10(),
        _ => false,
    }
}

// The Windows opens live with the display manager's other session touch points.
#[cfg(target_os = "windows")]
pub(crate) use crate::windows::idd::{capture_virtual_output, open_driver_encoder};

/// macOS: ScreenCaptureKit on the display the output stands for: a virtual display at its own
/// mode, unscaled, or a mirrored head scaled by the stream to the encoder's fitted size
/// ([`capture_size`]). Absolute input for screen `screen` aims at that display. The client
/// draws the pointer only when the session forwards it. A test thread that called
/// `asked::keep` gets its request kept and no capturer.
#[cfg(target_os = "macos")]
pub fn capture_virtual_output(
    vout: crate::vdisplay::VirtualOutput,
    request: VirtualCaptureRequest,
) -> Result<Box<dyn Capturer>> {
    use anyhow::Context as _;
    #[cfg(test)]
    if asked::kept(&request) {
        anyhow::bail!("a test keeps the request");
    }
    let VirtualCaptureRequest {
        output,
        // Encode resolution is other platforms' concern.
        codec: _codec,
        encoder: _encoder,
        capture: _capture,
        stream_hz,
        screen,
        gamescope_cursor: _gamescope_cursor,
        mirrored,
        framing,
    } = request;
    let display_id = vout
        .cg_display
        .context("the output names no display to capture")?;
    let (w, h, _) = vout.preferred_mode.context("the display reports no mode")?;
    let (width, height) = capture_size(mirrored, framing, (w, h));
    if screen == 0 {
        crate::inject::set_stream_display(Some(display_id));
    } else {
        crate::inject::set_screen_display(screen, Some(display_id));
    }
    pf_capture::open_display(pf_capture::DisplayCaptureOpts {
        display_id,
        width,
        height,
        stream_hz,
        metadata_cursor: output.hw_cursor,
        output,
        keepalive: vout.keepalive,
    })
}

/// The size a macOS stream delivers for a display whose own mode is `mode`: a mirrored head
/// fitted whole to the encoder's view, so the encoder takes it unscaled; anything else, a
/// virtual display among them, at the mode. Scaling here costs nothing on the encode path.
#[cfg(any(target_os = "macos", test))]
fn capture_size(
    mirrored: bool,
    framing: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>,
    mode: (u32, u32),
) -> (u32, u32) {
    use punktfunk_core::video_fit::{Reframe, VideoFit};
    match framing {
        Some((VideoFit::Fit, view)) if mirrored => Reframe::plan(VideoFit::Fit, mode, view).out,
        _ => mode,
    }
}

#[cfg(test)]
mod tests {
    use super::capture_size;
    use punktfunk_core::video_fit::{Reframe, VideoFit};

    /// A software encoder reads CPU frames only, so a portal mirror hands it no GPU frame.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_portal_mirror_copies_for_a_software_encoder() {
        use crate::session_launch::launch_rows::in_scratch_child_with;
        const TEST: &str = "a_portal_mirror_copies_for_a_software_encoder";
        if in_scratch_child_with(module_path!(), TEST, &[("PUNKTFUNK_ENCODER", "software")]) {
            let encoder = crate::encode::resolve();
            assert!(!encoder.is_gpu(), "the child runs on the software row");
            assert!(super::portal_policy(&encoder, false, false).cpu_copy);
        }
    }

    /// A view the display's picture fits in unscaled leaves the capture its planar frames. An
    /// output that names no mode is not trusted to.
    #[test]
    fn a_view_of_the_displays_own_size_reframes_nothing() {
        let out = |mode| crate::vdisplay::VirtualOutput::owned(1, mode, Box::new(()));
        let fhd = Some((1920, 1080, 60));
        let view = |w, h| Some((VideoFit::Fit, (w, h)));
        for (framing, mode, want) in [
            (None, fhd, false),
            (None, None, false),
            (view(1920, 1080), fhd, false),
            (view(3840, 2160), fhd, false),
            (view(1280, 720), fhd, true),
            (Some((VideoFit::Crop, (1080, 1080))), fhd, true),
            (view(1920, 1080), None, true),
        ] {
            let got = super::reframes(
                framing,
                &out(mode),
                crate::vdisplay::Compositor::Kwin.into(),
            );
            assert_eq!(got, want, "{framing:?} on {mode:?}");
        }
    }

    /// A spawned gamescope is its session's to move, and one that somebody else started never is.
    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_gamescope_of_its_own_moves() {
        use crate::vdisplay::VirtualOutput;
        use pf_vdisplay::DisplayOwnership::{External, Spawned};
        let moves = |ownership| {
            let out = VirtualOutput {
                ownership,
                ..VirtualOutput::owned(1, None, Box::new(()))
            };
            let lease = super::OutputLease::of(&out).expect("no portal's stream");
            lease.moves_alone()
        };
        assert!(moves(Spawned));
        assert!(!moves(External));
    }

    /// Two viewers of one gamescope stream ask for the same frames whatever size each has, or
    /// the second one is refused. A compositor with a cast per session is asked for each.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_capture_others_may_join_is_planned_alike_at_every_size() {
        use crate::vdisplay::policy::{prefs, ClientOverlay, ModeConflict};
        use crate::vdisplay::{Compositor, VirtualOutput};
        const TEST: &str = "a_capture_others_may_join_is_planned_alike_at_every_size";
        if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), TEST) {
            return;
        }
        let out = VirtualOutput::owned(1, Some((1920, 1080, 60)), Box::new(()));
        let small = Some((VideoFit::Fit, (1280, 720)));
        let reframes = |c: Compositor| super::reframes(small, &out, c.into());
        assert!(reframes(Compositor::Gamescope), "nobody may join");
        let mut joins = ClientOverlay::default();
        joins.mode_conflict = Some(ModeConflict::Join);
        let stored = prefs().update(|p| {
            p.clients.insert("ab".repeat(32), joins.clone());
            true
        });
        stored.expect("the console's write");
        assert!(!reframes(Compositor::Gamescope));
        assert!(reframes(Compositor::Kwin));
    }

    /// A mirror of a 1080p head is captured at the picture the encoder sends, the head whole
    /// and unstretched, so the encoder frames nothing more; a view wider or taller than the
    /// head leaves it at its own size for the client's bars.
    #[test]
    fn a_mirror_is_captured_at_the_encoders_size() {
        let head = (1920, 1080);
        for (view, want) in [
            ((1280, 720), (1280, 720)),
            ((960, 540), (960, 540)),
            ((1440, 1080), (1440, 810)),
            ((1920, 1200), (1920, 1080)),
        ] {
            let got = capture_size(true, Some((VideoFit::Fit, view)), head);
            assert_eq!(got, want, "view {view:?}");
            assert_eq!(
                got.0 * head.1,
                got.1 * head.0,
                "{got:?} keeps the head's shape"
            );
            let framed = Reframe::plan(VideoFit::Fit, got, view);
            assert!(
                framed.is_full(),
                "{view:?}: the encoder scales nothing more"
            );
        }
        let wide = capture_size(true, Some((VideoFit::Fit, (1920, 1080))), (5120, 1440));
        assert_eq!(wide, (1920, 540));
    }

    /// A virtual display, and a framing the stream can't take, open at the display's mode.
    #[test]
    fn a_virtual_display_opens_at_its_mode() {
        let mode = (2560, 1440);
        for framing in [None, Some((VideoFit::Fit, (1280, 720)))] {
            assert_eq!(capture_size(false, framing, mode), mode);
        }
        let crop = Some((VideoFit::Crop, (1280, 720)));
        assert_eq!(capture_size(true, crop, mode), mode);
        assert_eq!(capture_size(true, None, mode), mode);
    }
}

/// What a session asks of [`capture_virtual_output`], for a test that pins it. Once a thread
/// calls [`keep`], each open on it keeps its request here and fails.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) mod asked {
    use std::cell::RefCell;

    /// Every value of one request. `output` is its `Debug` text, `encoder` its address.
    #[derive(Debug, PartialEq)]
    pub(crate) struct Asked {
        pub output: String,
        pub codec: Option<crate::encode::Codec>,
        pub encoder: usize,
        pub capture: crate::session_plan::CaptureBackend,
        #[cfg(target_os = "linux")]
        pub producer: pf_capture::Producer,
        pub stream_hz: u32,
        pub screen: u8,
        pub gamescope_cursor: bool,
        pub mirrored: bool,
        #[cfg(target_os = "macos")]
        pub framing: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>,
    }

    thread_local! {
        /// `None` until [`keep`]; then the last request kept, if any.
        static KEPT: RefCell<Option<Option<Asked>>> = const { RefCell::new(None) };
    }

    /// From now on, each open on this thread keeps its request and fails.
    pub(crate) fn keep() {
        KEPT.with(|k| *k.borrow_mut() = Some(None));
    }

    /// The request the last open on this thread kept. Opens after it capture again.
    pub(crate) fn take() -> Option<Asked> {
        KEPT.with(|k| k.borrow_mut().take().flatten())
    }

    /// Keeps `request` when this thread asked for it.
    pub(super) fn kept(request: &super::VirtualCaptureRequest) -> bool {
        KEPT.with(|k| {
            let mut k = k.borrow_mut();
            let Some(slot) = k.as_mut() else {
                return false;
            };
            *slot = Some(Asked {
                output: format!("{:?}", request.output),
                codec: request.codec,
                encoder: std::sync::Arc::as_ptr(&request.encoder) as usize,
                capture: request.capture,
                #[cfg(target_os = "linux")]
                producer: request.producer,
                stream_hz: request.stream_hz,
                screen: request.screen,
                gamescope_cursor: request.gamescope_cursor,
                mirrored: request.mirrored,
                #[cfg(target_os = "macos")]
                framing: request.framing,
            });
            true
        })
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn capture_virtual_output(
    _vout: crate::vdisplay::VirtualOutput,
    request: VirtualCaptureRequest,
) -> Result<Box<dyn Capturer>> {
    let VirtualCaptureRequest {
        output: _want,
        codec: _codec,
        encoder: _encoder,
        capture: _capture,
        stream_hz: _stream_hz,
        screen: _screen,
        gamescope_cursor: _gamescope_cursor,
        mirrored: _mirrored,
    } = request;
    anyhow::bail!("virtual-output capture requires Linux or Windows")
}
