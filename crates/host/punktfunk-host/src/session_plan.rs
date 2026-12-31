//! Per-session capture, topology, and encoder decision, resolved once from
//! [`HostConfig`](pf_host_config::HostConfig), the session's encode resolution, and handshake-negotiated
//! depth, HDR, chroma, and codec.
//!
//! Capture and topology callers read this artifact instead of re-deriving from config.
//! Every encode answer here reads the session's `Resolved`, which the handshake took and every
//! rebuild reuses, so an Encoder-row change applies at the next session.
//! [`SessionPlan::output_format`] is the one-way edge into capture so the capturer never
//! probes the encode backend again.
//!
//! Platform-neutral so it threads through `virtual_stream` / `build_pipeline`. Linux
//! resolves to portal + single-process; Windows to IDD-push + single-process, or WGC in a
//! capture worker for a mirrored or joined session ([`CaptureBackend::resolve`],
//! [`SessionPlan::sharing_live_display`]).
//!
//! Both planes open their encoder through [`open_session_encoder_with`], GameStream's loop by way
//! of `open_session_encoder`, and price it with [`encoder_bps_for_budget`].
//!
//! See `design/windows-host-rewrite.md`.

use punktfunk_core::abr::budget::encoder_kbps_for_budget;
#[cfg(feature = "gamestream")]
use punktfunk_core::abr::budget::MIN_BITRATE_KBPS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureBackend {
    /// Linux: every capture, PipeWire or direct `ext-image-copy-capture-v1`. The only value
    /// off Windows.
    Portal,
    /// Windows: IDD direct-push from the pf-vdisplay driver's shared ring. The
    /// host runs as SYSTEM in the interactive console session, so it captures
    /// the secure desktop too.
    IddPush,
    /// Windows: a monitor the host did not create, captured with Windows Graphics Capture
    /// by a capture worker that runs as the signed-in user. It does not show the secure
    /// desktop.
    Wgc,
}

impl CaptureBackend {
    /// The capture of a session that streams a monitor (`mirrored`) or a display of its own.
    /// Shared by [`SessionPlan::mirroring`] and the standalone callers (GameStream / spike).
    pub fn resolve(mirrored: bool) -> Self {
        if !cfg!(target_os = "windows") {
            CaptureBackend::Portal
        } else if mirrored {
            CaptureBackend::Wgc
        } else {
            CaptureBackend::IddPush
        }
    }

    /// The session's encoder runs outside this process, behind an AU section: in the driver,
    /// or in the capture worker. The host then opens a proxy, never a backend.
    pub fn encodes_remotely(self) -> bool {
        matches!(self, CaptureBackend::IddPush | CaptureBackend::Wgc)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionTopology {
    /// No capture worker: the Linux portal, or Windows IDD-push, whose driver captures and
    /// encodes for the host's SYSTEM process in the interactive console session.
    SingleProcess,
    /// Windows: a capture worker in the user's session captures and encodes; the host reads
    /// its access units.
    CaptureWorker,
}

/// The backend the session resolved: logged, and the one a Windows driver encoder opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderBackend {
    /// Linux: NVENC vs VAAPI is auto-detected inside `encode::open_video` (not modeled here).
    #[cfg_attr(windows, allow(dead_code, reason = "Windows always names a backend"))]
    PlatformAuto,
    #[cfg_attr(not(windows), allow(dead_code, reason = "Windows only"))]
    Nvenc,
    #[cfg_attr(not(windows), allow(dead_code, reason = "Windows only"))]
    Amf,
    #[cfg_attr(not(windows), allow(dead_code, reason = "Windows only"))]
    Qsv,
    /// Windows: any vendor's Media Foundation MFT.
    #[cfg_attr(not(windows), allow(dead_code, reason = "Windows only"))]
    MediaFoundation,
    Software,
}

impl EncoderBackend {
    /// `PlatformAuto` (Linux NVENC/VAAPI) is always GPU; only `Software` takes CPU staging.
    pub fn is_gpu(self) -> bool {
        !matches!(self, EncoderBackend::Software)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SessionPlan {
    pub capture: CaptureBackend,
    pub topology: SessionTopology,
    pub encoder: EncoderBackend,
    /// 8, or 10 = HEVC Main10 / 10-bit AV1. 10 does not imply HDR — `hdr` carries that.
    pub bit_depth: u8,
    /// Handshake HDR verdict, handed to the capturer (not derived from depth).
    /// Windows IDD-push enables advanced colour; Linux offers 10-bit PQ/BT.2020.
    /// Set only where the source can deliver it ([`colour`]).
    pub hdr: bool,
    /// 4:2:0, or 4:4:4 when client, host, and GPU all support it. `Yuv420` on every backend that declined.
    pub chroma: crate::encode::ChromaFormat,
    /// HEVC by default; H.264 for a GPU-less software host (`resolve_codec` over advertised ∩ host capability).
    pub codec: crate::encode::Codec,
    /// Datagram-aligned encoder chunking: `Some(shard_payload)` on PyroWave, applied
    /// to every encoder this plan opens so AUs stay shard-aligned across rebuilds.
    /// `None` for H.26x.
    pub wire_chunk: Option<usize>,
    /// PyroWave's bits per pixel for this session: every pin a rebuild or mode switch
    /// resolves uses it. The host's row `pyrowave_bpp` until the native handshake sets the
    /// client's.
    pub pyrowave_bpp: f64,
    /// Encoder composites cursor bitmaps. Decided by [`cursor_blend_for`], or by its blend term
    /// `encoder_blends_cursor` where a GameStream plan knows no compositor yet; a further
    /// screen forces it off. Linux when the encoder is the compositing stage; Windows always
    /// `false` (IDD composites the pointer). Encoders whose fast path cannot blend stay off
    /// those shapes — see [`Self::output_format`] and `Resolved::cursor_blend_capable`.
    pub cursor_blend: bool,
    /// Client draws the pointer locally, so `cursor_blend` is off and (on Windows)
    /// the capturer sets the driver's hardware cursor via [`OutputFormat::hw_cursor`](pf_frame::OutputFormat).
    pub cursor_forward: bool,
    /// Gamescope cursor from XFixes, not `SPA_META_Cursor`. Distinct from
    /// `cursor_forward`: stock gamescope neither embeds nor carries the channel,
    /// so the host composites. `false` when gamescope paints the cursor itself
    /// (`pf_vdisplay::gamescope_composites_cursor`) — otherwise a second pointer.
    pub gamescope_cursor: bool,
    /// The source composites 10-bit SDR itself (our gamescope from `+pfhdr26`, or Windows SDR
    /// wide colour), so a 10-bit SDR session takes real 10-bit pixels under BT.709 instead of
    /// widening an 8-bit capture. Set only via [`sdr10_native_for`]; `false` everywhere else.
    pub sdr10_native: bool,
    /// H.264/HEVC slices per frame the client takes: GameStream's `videoEncoderSlicesPerFrame`,
    /// a native client's [`client_slices`]. 1 for a client that never asked (TV-SoC decoders
    /// wedge on multi-slice frames). Applied to every encoder this plan opens so slicing cannot
    /// change shape across a rebuild.
    pub slices: u32,
    /// The client's decoder keeps one reference picture: a Moonlight client that cannot
    /// invalidate references. Every encoder this plan opens gets it.
    pub single_reference: bool,
    /// The session streams a host monitor, not a display of its own: the device's screen as the
    /// handshake resolved it. Set only through [`Self::mirroring`], which picks the capture.
    pub mirrored: bool,
    /// The colours the encoder's own RGB conversion writes at full range
    /// ([`crate::encode::Resolved::rgb_full_range`]). Read through [`Self::full_range`].
    pub rgb_full_range: crate::encode::RgbFullRange,
    /// The colours the client asked to get at studio range. Read through [`Self::full_range`].
    pub studio_asked: StudioAsk,
    /// The minimum QP of every encoder this plan opens. Off unless the host decides an Automatic
    /// rate, and in VR.
    pub min_qp: crate::encode::MinQp,
}

/// The colours whose full range the client's display shows as studio, so it asked for studio:
/// SDR by [`FEATURE_STUDIO_RANGE`], HDR by [`FEATURE_STUDIO_RANGE_HDR`].
///
/// [`FEATURE_STUDIO_RANGE`]: punktfunk_core::quic::v2::registry::FEATURE_STUDIO_RANGE
/// [`FEATURE_STUDIO_RANGE_HDR`]: punktfunk_core::quic::v2::registry::FEATURE_STUDIO_RANGE_HDR
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StudioAsk {
    pub sdr: bool,
    pub hdr: bool,
}

impl StudioAsk {
    /// The ask a negotiated feature set carries.
    pub fn of(features: &punktfunk_core::quic::v2::features::FeatureSet) -> Self {
        use punktfunk_core::quic::v2::registry::{FEATURE_STUDIO_RANGE, FEATURE_STUDIO_RANGE_HDR};
        StudioAsk {
            sdr: features.has(FEATURE_STUDIO_RANGE),
            hdr: features.has(FEATURE_STUDIO_RANGE_HDR),
        }
    }

    /// The part of the ask a display of this host's own can stream. The answer goes into the
    /// Welcome, so the first ask opens the driver to learn its protocol.
    pub fn on_own_display(self) -> Self {
        #[cfg(target_os = "windows")]
        if self != Self::default() {
            use crate::vdisplay::manager::{driver_protocol, hw_cursor_capable};
            hw_cursor_capable();
            return self.under_driver(driver_protocol());
        }
        self
    }

    /// Nothing under a driver that may ignore the flag and write full range beside a stream
    /// announced as studio. `None` is no driver, which streams nothing either way.
    #[cfg(target_os = "windows")]
    fn under_driver(self, protocol: Option<u32>) -> Self {
        match protocol {
            Some(v) if v < pf_driver_proto::STUDIO_RANGE_SINCE => Self::default(),
            _ => self,
        }
    }
}

/// The range a `codec` session at `hdr` and `bit_depth` encodes and advertises. Studio where the
/// client asked for it for that colour, or where the GPU's own conversion writes nothing else
/// for it: AMF from the desktop's 8-bit RGB, a VCN on firmware that converts BT.709 narrow
/// only. PyroWave stays full: its client converts with its own shaders. The Welcome, a
/// mid-stream format and every encoder's open all ask here.
pub(crate) fn full_range(
    encoder: EncoderBackend,
    rgb_full_range: crate::encode::RgbFullRange,
    studio_asked: StudioAsk,
    codec: crate::encode::Codec,
    hdr: bool,
    bit_depth: u8,
) -> bool {
    let asked = if hdr {
        studio_asked.hdr
    } else {
        studio_asked.sdr
    };
    // AMF's answer is measured on the 8-bit desktop. At 10 bits its open keeps to the range asked:
    // it takes P010, which our converter wrote, or FP16, at studio only where the GPU writes it.
    let chip_converts = encoder != EncoderBackend::Amf || bit_depth == 8;
    let chip_studio = chip_converts && !rgb_full_range.at(hdr);
    codec == crate::encode::Codec::PyroWave || !(asked || chip_studio)
}

/// [`full_range`] for a session not planned yet: the Welcome's, from the handshake's resolution.
pub(crate) fn full_range_for(
    encoder: &crate::encode::Resolved,
    studio_asked: StudioAsk,
    codec: crate::encode::Codec,
    hdr: bool,
    bit_depth: u8,
) -> bool {
    full_range(
        resolve_encoder(encoder),
        encoder.rgb_full_range(codec),
        studio_asked,
        codec,
        hdr,
        bit_depth,
    )
}

/// The samples a session streams, from its bit depth, HDR and chroma: what a capture it shares
/// must deliver, and what its own hands a joiner.
pub(crate) fn sample_format(
    encoder: &crate::encode::Resolved,
    studio_asked: StudioAsk,
    codec: crate::encode::Codec,
    (bit_depth, hdr, chroma): (u8, bool, crate::encode::ChromaFormat),
) -> crate::vdisplay::admission::SampleFormat {
    crate::vdisplay::admission::SampleFormat {
        bit_depth,
        chroma_444: chroma.is_444(),
        full_range: full_range_for(encoder, studio_asked, codec, hdr, bit_depth),
        hdr,
    }
}

/// Slices per frame toward a native client that takes multi-slice frames but names no count.
pub const DEFAULT_SLICES: u32 = 4;

/// Slices per frame a native client takes: 1 without
/// [`VIDEO_CAP_MULTI_SLICE`](punktfunk_core::quic::VIDEO_CAP_MULTI_SLICE), else its
/// `ClientHello` ask, else [`DEFAULT_SLICES`]. An ask past 32 (the `PUNKTFUNK_NVENC_SLICES`
/// range) is no ask.
pub fn client_slices(video_caps: u8, asked: u8) -> u32 {
    if video_caps & punktfunk_core::quic::VIDEO_CAP_MULTI_SLICE == 0 {
        return 1;
    }
    match u32::from(asked) {
        n @ 1..=32 => n,
        _ => DEFAULT_SLICES,
    }
}

impl SessionPlan {
    /// `encoder` is the session's resolution. `hdr` is the handshake verdict, not derived from
    /// depth: 10-bit SDR exists. PyroWave's bits per pixel start at the host's; a caller that
    /// knows the client's sets them. `slices` is the client's count, [`Self::slices`]. The plan
    /// is a display of the session's own until [`Self::mirroring`] says otherwise.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve(
        encoder: &crate::encode::Resolved,
        bit_depth: u8,
        hdr: bool,
        chroma: crate::encode::ChromaFormat,
        codec: crate::encode::Codec,
        cursor_blend: bool,
        cursor_forward: bool,
        slices: u32,
    ) -> Self {
        let capture = CaptureBackend::resolve(false);
        SessionPlan {
            capture,
            topology: resolve_topology(capture),
            encoder: resolve_encoder(encoder),
            rgb_full_range: encoder.rgb_full_range(codec),
            // A caller that knows the client's ask sets it.
            studio_asked: StudioAsk::default(),
            bit_depth,
            hdr,
            chroma,
            codec,
            wire_chunk: None,
            pyrowave_bpp: pf_host_config::config().pyrowave_bpp,
            cursor_blend,
            cursor_forward,
            // Callers that know the compositor overwrite these; default off for everyone else.
            gamescope_cursor: false,
            sdr10_native: false,
            slices,
            // A caller that knows the client's decoder sets it.
            single_reference: false,
            mirrored: false,
            min_qp: crate::encode::MinQp::Off,
        }
    }

    /// This plan for a session that streams a host monitor (`mirrored`) or a display of its own,
    /// with the capture that takes it.
    pub fn mirroring(mut self, mirrored: bool) -> Self {
        self.mirrored = mirrored;
        self.capture = CaptureBackend::resolve(mirrored);
        self.topology = resolve_topology(self.capture);
        self
    }

    /// The range this plan encodes and advertises at the live `hdr` and `bit_depth` ([`full_range`]).
    pub fn full_range(&self, hdr: bool, bit_depth: u8) -> bool {
        full_range(
            self.encoder,
            self.rgb_full_range,
            self.studio_asked,
            self.codec,
            hdr,
            bit_depth,
        )
    }

    /// The highest rate the session climbs to on a picture of `size` at `fps`, kbps. It sizes a
    /// remote encoder's AU heap, which an Automatic session outgrows no matter how low it opens:
    /// PyroWave's pin at the session's bits per pixel, else the most the stream's shape can use.
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "only a Windows encoder has an AU heap")
    )]
    pub(crate) fn peak_kbps(&self, size: (u32, u32), fps: u32, bit_depth: u8) -> u32 {
        let (width, height) = size;
        if self.codec == crate::encode::Codec::PyroWave {
            let mode = punktfunk_core::Mode {
                width,
                height,
                refresh_hz: fps,
                refresh_mhz: 0,
            };
            let chroma_444 = self.chroma.is_444();
            return punktfunk_core::pyrowave::kbps_for(
                &mode,
                chroma_444,
                bit_depth,
                self.pyrowave_bpp,
            );
        }
        let chroma = crate::encode::chroma_idc(self.chroma);
        punktfunk_core::abr::stream_ceiling_kbps(width, height, fps, self.codec, bit_depth, chroma)
    }

    /// `gpu` from the plan's backend (no second probe); `hdr` from the plan; the Linux NVENC and
    /// native-NV12 gates from `encoder`, the session's resolution, and from whether it `reframes`
    /// the picture ([`crate::capture::reframes`]).
    pub fn output_format(
        &self,
        encoder: &crate::encode::Resolved,
        reframes: bool,
    ) -> crate::capture::OutputFormat {
        let gpu = self.encoder.is_gpu();
        #[cfg(not(target_os = "linux"))]
        let _ = (encoder, reframes);
        // Linux NVENC 4:4:4: zero-copy hands the encoder a GPU surface, planar YUV444 at
        // 8 bits and packed RGB at 10. Without zero-copy the encoder takes CPU RGB and CSCs
        // itself, so force GPU capture off here only. (VAAPI 4:4:4 keeps dmabuf;
        // Windows NVENC takes BGRA.)
        #[cfg(target_os = "linux")]
        let gpu = {
            let force_cpu_for_nvenc_444 = self.chroma.is_444()
                && !encoder.zero_copy_is_vaapi()
                && !crate::zerocopy::enabled();
            if gpu && force_cpu_for_nvenc_444 {
                // Name the session codec, not the gate. `zero_copy_is_vaapi()` reads the
                // host-global encoder pref, so a PyroWave session on an NVENC/auto host
                // lands here too — and it never touches NVENC or YUV444P; it loses dmabuf
                // passthrough.
                if self.codec == crate::encode::Codec::PyroWave {
                    tracing::warn!(
                        "4:4:4 PyroWave session with PUNKTFUNK_ZEROCOPY off: every frame is a \
                         full-resolution CPU readback plus an upload instead of the raw-dmabuf \
                         passthrough, so expect a lower fps ceiling (unset PUNKTFUNK_ZEROCOPY \
                         to restore it)"
                    );
                } else {
                    tracing::warn!(
                        "4:4:4 NVENC session with PUNKTFUNK_ZEROCOPY off: every frame is CPU RGB \
                         the encoder converts itself, so expect a lower fps ceiling than 4:2:0 \
                         (unset PUNKTFUNK_ZEROCOPY for the GPU 4:4:4 convert)"
                    );
                }
            }
            gpu && !force_cpu_for_nvenc_444
        };
        // PyroWave keeps `gpu = true`: the facade routes to raw-dmabuf passthrough
        // (`ZeroCopyPolicy::pyrowave_session` advertises importable modifiers). The
        // EGL→CUDA importer is skipped — only NVENC consumes those payloads.
        crate::capture::OutputFormat {
            gpu,
            hdr: self.hdr,
            // 10-bit without HDR = 10-bit SDR: Windows composes it in SDR wide colour where
            // it can, and otherwise the driver's encoder widens BGRA.
            ten_bit_sdr: self.bit_depth == 10 && !self.hdr,
            sdr10_native: self.sdr10_native,
            hw_cursor: self.cursor_forward,
            // 4:4:4 needs a full-chroma source: Windows stays on RGB (not NV12/P010)
            // so NVENC can CSC to 4:4:4.
            chroma_444: self.chroma.is_444(),
            // Windows: IDD-push makes the NV12 out-ring shareable and signals a shared
            // fence for Vulkan import. Linux: facade flips to raw-dmabuf (see above).
            pyrowave: self.codec == crate::encode::Codec::PyroWave,
            // Native NV12 (gamescope), resolved from the plan's codec so capture never
            // reaches into encode. `cursor_blend` subsumes `gamescope_cursor`.
            #[cfg(target_os = "linux")]
            nv12_native: encoder.native_nv12_ok(
                self.codec,
                self.bit_depth,
                self.hdr,
                self.cursor_blend,
                self.sdr10_native,
                reframes,
            ),
            #[cfg(not(target_os = "linux"))]
            nv12_native: false,
            // Capture's pods and converts take the plan's range at its own colour.
            full_range: self.full_range(self.hdr, self.bit_depth),
        }
    }
}

pub(crate) fn resolve_topology(capture: CaptureBackend) -> SessionTopology {
    if capture == CaptureBackend::Wgc {
        SessionTopology::CaptureWorker
    } else {
        SessionTopology::SingleProcess
    }
}

/// THE rule for [`SessionPlan::cursor_blend`], shared by every resolve caller
/// so they cannot drift.
///
/// * **Linux**: the encoder is the compositing stage. Blend for a cursor-forward
///   session (capture-mouse flip needs the host composite on demand), for a
///   capture with no cursor metadata (gamescope: XFixes must be drawn), and for a
///   no-channel session whose compositor cannot embed the pointer
///   ([`compositor_embeds_pointer`]) when the backend can composite. A blend
///   costs the zero-CSC encode sources (RGB-direct, producer NV12): a
///   full-frame compute pass per frame, on the shader cores a game saturates.
/// * **Everywhere else**: never. Windows IDD composites the pointer itself
///   (`cursor_blend.rs` / DWM); no Windows encode backend reads `frame.cursor`.
///   Gated on Linux because the VAAPI/CUDA prediction and zero-copy switch
///   exist only there.
pub(crate) fn cursor_blend_for(
    cursor_forward: bool,
    compositor: pf_vdisplay::Compositor,
    codec: crate::encode::Codec,
    bit_depth: u8,
    hdr: bool,
    gamescope_route: Option<&pf_vdisplay::GamescopeRoute>,
    encoder: &crate::encode::Resolved,
) -> bool {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (
            cursor_forward,
            compositor,
            codec,
            bit_depth,
            hdr,
            gamescope_route,
            encoder,
        );
        false
    }
    #[cfg(target_os = "linux")]
    {
        if !compositor.pointer().carries_metadata() {
            // gamescope capture has no SPA_META_Cursor; skip the blend-capable term or a
            // gamescope that paints its own pointer loses native-NV12 for a blend that
            // never receives an overlay.
            return gamescope_needs_host_cursor(true, gamescope_route);
        }
        if cursor_forward {
            return true;
        }
        if compositor_embeds_pointer(compositor) {
            return false;
        }
        encoder_blends_cursor(codec, bit_depth, hdr, encoder)
    }
}

/// `encoder`, the session's resolution, composites `frame.cursor`: the blend term of
/// [`cursor_blend_for`], for a caller that knows no compositor yet. Never off Linux.
#[cfg(any(target_os = "linux", feature = "gamestream"))]
pub(crate) fn encoder_blends_cursor(
    codec: crate::encode::Codec,
    bit_depth: u8,
    hdr: bool,
    encoder: &crate::encode::Resolved,
) -> bool {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (codec, bit_depth, hdr, encoder);
        false
    }
    #[cfg(target_os = "linux")]
    {
        // Same CUDA-payload prediction as `handshake::cursor_forward`: NVIDIA plus
        // the zero-copy switch. It picks the backend.
        let cuda_planned = !encoder.zero_copy_is_vaapi() && crate::zerocopy::enabled();
        encoder.cursor_blend_capable(codec, cuda_planned, bit_depth == 10, hdr)
    }
}

/// Whether a no-channel session can leave the pointer to the compositor (portal
/// `Embedded`, KWin `POINTER_EMBEDDED`): its row says it paints the pointer in. Mutter
/// cannot: a virtual stream drops its software cursor whenever a physical head holds a
/// hardware one, and cursor-only motion schedules no re-record (mutter#4939). Gamescope
/// has its own arm.
#[cfg(target_os = "linux")]
pub(crate) fn compositor_embeds_pointer(compositor: pf_vdisplay::Compositor) -> bool {
    compositor.pointer().paints_in()
}

/// Gamescope keeps the cursor on a hardware plane and does not paint it into
/// the PipeWire node, so the host reads XFixes and blends. Patch level 2+
/// (`--pipewire-composite-cursor`) puts it in the node — then the host must
/// not blend, or the pointer is drawn twice. A session that composites also
/// forces compute colour-conversion, because the RGB-direct source has no
/// blend stage; cursor-in-node is the zero-copy end-to-end path.
#[cfg(not(target_os = "windows"))]
fn gamescope_needs_host_cursor(
    gamescope: bool,
    gamescope_route: Option<&pf_vdisplay::GamescopeRoute>,
) -> bool {
    gamescope && !pf_vdisplay::gamescope_composites_cursor(gamescope_route)
}

/// No gamescope on Windows: the pointer is the driver's.
#[cfg(target_os = "windows")]
fn gamescope_needs_host_cursor(
    _gamescope: bool,
    _gamescope_route: Option<&pf_vdisplay::GamescopeRoute>,
) -> bool {
    false
}

/// Kept beside [`cursor_blend_for`] because the two must agree: reader without
/// blend wastes an X11 connection; blend without reader streams no pointer.
pub(crate) fn gamescope_cursor_for(
    gamescope: bool,
    gamescope_route: Option<&pf_vdisplay::GamescopeRoute>,
) -> bool {
    gamescope_needs_host_cursor(gamescope, gamescope_route)
}

/// [`SessionPlan::sdr10_native`] for `plan` on `compositor`: a 10-bit SDR session whose
/// source composites 10-bit SDR itself ([`crate::capture::capturer_delivers_sdr10_for`]).
pub(crate) fn sdr10_native_for(
    plan: &SessionPlan,
    compositor: crate::vdisplay::Compositor,
    gamescope_route: Option<&pf_vdisplay::GamescopeRoute>,
) -> bool {
    plan.bit_depth == 10
        && !plan.hdr
        && crate::capture::capturer_delivers_sdr10_for(Some(compositor), gamescope_route)
}

/// Where the 10 bits of an SDR session come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sdr10 {
    /// The source composites 10-bit SDR itself.
    pub source: bool,
    /// The session can stream 10-bit SDR: off that source, or widened from an 8-bit one.
    pub chain_ok: bool,
}

/// [`Sdr10`] for a `codec` session of `encoder` on `compositor` and `gamescope_route`. An 8-bit
/// desktop's SDR-10 only widens: a colour pass per frame for no source detail, and the operator
/// opts in (`widen`). Our gamescope composites 10-bit SDR, and Windows 11 24H2 composes the
/// virtual display in SDR wide colour unless this host saw it refused, with no opt-in. A capture
/// that `reads_8_bits` of the display delivers none of that ([`captures_sdr_at_8_bits`]).
pub(crate) fn sdr10_for(
    compositor: Option<crate::vdisplay::Compositor>,
    gamescope_route: Option<&pf_vdisplay::GamescopeRoute>,
    reads_8_bits: bool,
    widen: bool,
    codec: crate::encode::Codec,
    encoder: &crate::encode::Resolved,
) -> Sdr10 {
    let source =
        crate::capture::capturer_delivers_sdr10_for(compositor, gamescope_route) && !reads_8_bits;
    let chain_ok =
        (widen || source) && codec_carries_sdr10(codec, source) && encoder.carries_sdr10(codec);
    Sdr10 { source, chain_ok }
}

/// Whether the session's capture reads an SDR display at 8 bits, however that display composes.
/// Windows captures the session's own display through the driver, and a monitor the session
/// mirrors or a display it `joins` through Windows Graphics Capture, which hands over BGRA.
fn captures_sdr_at_8_bits(windows: bool, joins: bool, source: &ColourSource) -> bool {
    windows && (joins || source.mirrored.is_some())
}

/// Codecs that carry 10-bit SDR. PyroWave on Linux widens 8-bit RGB to 10-bit codes in the
/// pass that does the colour matrix; on Windows it takes only a real 10-bit source (SDR wide
/// colour), since its planes from an 8-bit desktop are 8-bit.
fn codec_carries_sdr10(codec: crate::encode::Codec, real_source: bool) -> bool {
    matches!(
        codec,
        crate::encode::Codec::H265 | crate::encode::Codec::Av1
    ) || (codec == crate::encode::Codec::PyroWave && (cfg!(target_os = "linux") || real_source))
}

/// What the client, its session and the display it shares say about its colour. Each plane names
/// every fact, so a new one asks both planes for its value.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ColourFacts {
    /// The client asks for HDR (BT.2020 PQ).
    pub hdr_asked: bool,
    /// The client decodes 10 bits.
    pub ten_bit_client: bool,
    /// This host switches HDR off for the launched game ([`crate::library::hdr_off`]).
    pub game_hdr_off: bool,
    /// Whether the operator opts in to widening an 8-bit desktop to 10-bit SDR. `None` for a
    /// client that gets its SDR in 8 bits only.
    pub sdr10_widen: Option<bool>,
    /// How a display this session streams but does not light is lit: `Some(true)` in HDR. `None`
    /// for a display the session lights itself.
    pub lit: Option<bool>,
    /// The session joins another session's display.
    pub joins: bool,
    /// The format of the capture a joiner shares, the ceiling of its own.
    pub shared: Option<crate::vdisplay::admission::SampleFormat>,
    /// Whether the source shows HDR content now, where it says. `Some(false)` streams SDR off a
    /// display lit in HDR.
    pub content_hdr: Option<bool>,
    /// The client chose its codec from an HDR advert, so HDR also needs a host that can back one.
    pub advertised: bool,
    /// The GPU that encodes the session is picked. Until then every GPU it may land on must
    /// encode 10 bits.
    pub gpu_picked: bool,
    /// The client asks for 4:4:4.
    pub asks_444: bool,
    /// The width and height the stream opens at. `None` for an advert, which comes before the
    /// client names a mode.
    pub size: Option<(u32, u32)>,
}

/// What a session captures, as far as its colour depends on it.
#[derive(Clone, Debug)]
pub(crate) struct ColourSource {
    pub kind: SourceKind,
    pub compositor: Option<crate::vdisplay::Compositor>,
    /// The route of the gamescope the capture reads ([`pf_vdisplay::GamescopeRoute::captured`]).
    pub gamescope_route: Option<pf_vdisplay::GamescopeRoute>,
    /// The connector of the monitor the session mirrors.
    pub mirrored: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceKind {
    /// A compositor's display, whose capture says whether it can deliver HDR.
    Display,
    /// The VR driver, which draws SDR or PQ as the buffers it is lent say.
    Vr,
    /// The desktop portal's monitor. It counts as HDR until a client names its codec: only then is
    /// the live monitor asked, which can take 2 s.
    Portal,
}

/// The gate that turns an HDR ask into SDR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoHdr {
    /// The host, the game or the source.
    Launch,
    /// The codec, or a GPU that must encode it in 10 bits.
    Codec,
    /// The portal's monitor is in SDR.
    Monitor,
    /// An earlier HDR capture of the portal's monitor failed.
    MonitorLatched,
}

/// The gate that turns a 4:4:4 ask into 4:2:0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum No444 {
    /// The host's switch, or a shared capture in 4:2:0.
    Host,
    /// The codec carries 4:2:0 only.
    Codec,
    /// macOS captures 10-bit SDR in 4:2:0 only.
    MacSdr10,
    /// The capture hands the encoder no full chroma, or the encoder can't read it.
    Ingest,
    /// The encoder has no 4:4:4 at the session's depth.
    Gpu,
    /// PyroWave's rate controller can't count the blocks of a 4:4:4 picture this large.
    Size,
}

/// The colour a session streams, and the gates that decided it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Colour {
    /// The stream is BT.2020 PQ, in 10 bits.
    pub hdr: bool,
    /// The depth of the stream while it is SDR, at `chroma`.
    pub sdr_bit_depth: u8,
    /// The session could stream 10-bit SDR, and 4:4:4 holds it at 8 bits.
    pub sdr10_held: bool,
    pub chroma: crate::encode::ChromaFormat,
    /// Why a 4:4:4 ask streams 4:2:0.
    pub no_444: Option<No444>,
    /// The display is lit in HDR, which holds while its content is SDR.
    pub display_hdr: bool,
    /// Why an HDR ask lights no display in HDR.
    #[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
    pub no_hdr: Option<NoHdr>,
    pub sdr10: Sdr10,
    /// The host's switch and a shared capture leave room for 10 bits.
    pub host_ten_bit: bool,
    /// HDR is asked, and neither the game's switch nor a display lit in SDR refuses it.
    pub hdr_wanted: bool,
    /// The source delivers HDR.
    pub source_hdr: bool,
}

impl Colour {
    /// 8 or 10. 10 without `hdr` is 10-bit SDR.
    pub(crate) fn bit_depth(&self) -> u8 {
        if self.hdr {
            10
        } else {
            self.sdr_bit_depth
        }
    }
}

/// The live answers [`colour`] asks for, each only when a cheaper gate leaves it open.
pub(crate) trait ColourProbes {
    /// The host's 10-bit switch.
    fn ten_bit(&self) -> bool;
    /// `source`, a [`SourceKind::Display`], can deliver HDR.
    fn display_hdr(&self, source: &ColourSource) -> bool;
    fn sdr10(
        &self,
        source: &ColourSource,
        joins: bool,
        widen: bool,
        codec: crate::encode::Codec,
    ) -> Sdr10;
    /// The host can back an HDR advert.
    fn backs_advert(&self) -> bool;
    /// The picked GPU, or every GPU the session may land on, encodes `codec` in 10 bits.
    fn encodes_10bit(&self, codec: crate::encode::Codec, gpu_picked: bool) -> bool;
    /// The portal's monitor is in HDR now.
    fn monitor_hdr(&self) -> bool;
    /// An HDR capture of the portal's monitor failed since the host started.
    fn monitor_latched(&self) -> bool;
    /// The host's 4:4:4 switch.
    fn chroma_444(&self) -> bool;
    /// The capture hands an H.26x encoder full chroma, and that encoder reads it.
    fn ingests_444(&self) -> bool;
    /// The encoder writes `codec` in 4:4:4 at `bit_depth`.
    fn encodes_444(&self, codec: crate::encode::Codec, bit_depth: u8) -> bool;
    /// PyroWave's rate controller takes a 4:4:4 picture of `size`.
    fn pyrowave_fits_444(&self, size: (u32, u32)) -> bool;
}

/// This host with the session's encode resolution.
pub(crate) struct Live<'a>(pub(crate) &'a crate::encode::Resolved);

impl ColourProbes for Live<'_> {
    fn ten_bit(&self) -> bool {
        pf_host_config::config().ten_bit
    }

    /// Gamescope and direct capture count an earlier failed HDR capture in their answer.
    fn display_hdr(&self, source: &ColourSource) -> bool {
        let route = source.gamescope_route.as_ref();
        crate::capture::capturer_supports_hdr_for(source.compositor, route, self.0)
            && crate::vdisplay::mirror_has_hdr(source.mirrored.as_deref())
    }

    fn sdr10(
        &self,
        source: &ColourSource,
        joins: bool,
        widen: bool,
        codec: crate::encode::Codec,
    ) -> Sdr10 {
        let route = source.gamescope_route.as_ref();
        let reads_8_bits = captures_sdr_at_8_bits(cfg!(windows), joins, source);
        sdr10_for(source.compositor, route, reads_8_bits, widen, codec, self.0)
    }

    /// Windows adverts HDR for its display alone; the GPU then answers for the client's codec.
    fn backs_advert(&self) -> bool {
        cfg!(windows)
            || self.0.can_encode_10bit(crate::encode::Codec::H265)
            || self.0.can_encode_10bit(crate::encode::Codec::Av1)
    }

    fn encodes_10bit(&self, codec: crate::encode::Codec, gpu_picked: bool) -> bool {
        if gpu_picked {
            self.0.can_encode_10bit(codec)
        } else {
            crate::encode::offer_10bit(codec)
        }
    }

    #[cfg(target_os = "linux")]
    fn monitor_hdr(&self) -> bool {
        pf_capture::gnome_hdr_monitor_active()
    }

    #[cfg(not(target_os = "linux"))]
    fn monitor_hdr(&self) -> bool {
        false
    }

    #[cfg(target_os = "linux")]
    fn monitor_latched(&self) -> bool {
        pf_capture::hdr_capture_failed(pf_capture::HdrSource::PortalMonitor)
    }

    #[cfg(not(target_os = "linux"))]
    fn monitor_latched(&self) -> bool {
        false
    }

    fn chroma_444(&self) -> bool {
        pf_host_config::config().four_four_four
    }

    /// The ingest chain, not the capturer alone: Windows needs direct NVENC to read RGB, which
    /// AMF and QSV do not.
    fn ingests_444(&self) -> bool {
        crate::capture::capturer_supports_444(self.0.ingests_rgb_444())
    }

    /// May open a tiny encoder for HEVC. PyroWave answers the same on every GPU.
    fn encodes_444(&self, codec: crate::encode::Codec, bit_depth: u8) -> bool {
        self.0.can_encode_444_at_depth(codec, bit_depth)
    }

    fn pyrowave_fits_444(&self, (width, height): (u32, u32)) -> bool {
        crate::encode::pyrowave_mode_fits_rdo(width, height, true)
    }
}

/// The colour of a session: HDR or SDR, in 8 or 10 bits, 4:4:4 or 4:2:0, each gated by host,
/// client, codec, source and GPU. `codec` is `None` for an advert, which comes before the client
/// names one and asks no live monitor. `source` is read only where the answer can depend on it.
/// The colour label and the capturer read `hdr`, never the depth: 10 bits without HDR are SDR in
/// BT.709. Blocks on its probes; the GPU's may open a tiny encoder.
pub(crate) fn colour(
    facts: &ColourFacts,
    source: impl FnOnce() -> ColourSource,
    codec: Option<crate::encode::Codec>,
    encoder: &crate::encode::Resolved,
) -> Colour {
    colour_with(facts, source, codec, &Live(encoder))
}

/// [`colour`] on the host `probes` answers for.
pub(crate) fn colour_with(
    facts: &ColourFacts,
    source: impl FnOnce() -> ColourSource,
    codec: Option<crate::encode::Codec>,
    probes: &impl ColourProbes,
) -> Colour {
    let host_ten_bit = probes.ten_bit() && facts.shared.is_none_or(|f| f.bit_depth == 10);
    let hdr_wanted = hdr_asked(facts.hdr_asked && !facts.game_hdr_off, facts.lit);
    let ten_bit_open = host_ten_bit && facts.ten_bit_client;
    let hdr_open = hdr_wanted && ten_bit_open;
    // An advert names no codec, so it promises no SDR depth.
    let sdr10_widen = facts.sdr10_widen.filter(|_| codec.is_some());
    let source = (sdr10_widen.is_some() || hdr_open).then(source);
    let source_hdr = source
        .as_ref()
        .is_some_and(|s| s.kind != SourceKind::Display || probes.display_hdr(s));
    let sdr10 = match (&source, sdr10_widen, codec) {
        // The portal hands out SDR in 8 bits, and its capture takes no ask for more.
        (Some(s), Some(widen), Some(codec)) if s.kind != SourceKind::Portal => {
            probes.sdr10(s, facts.joins, widen, codec)
        }
        _ => Sdr10 {
            source: false,
            chain_ok: false,
        },
    };
    // The display can be lit in HDR; the stream is HDR while its content is.
    let lit_hdr = hdr_wanted && source_hdr && (!facts.advertised || probes.backs_advert());
    let streams_hdr = stream_hdr(lit_hdr, facts.content_hdr, facts.shared);
    let ten_bit_asked = ten_bit_open && codec.is_none_or(crate::encode::supports_10bit);
    let (ten_bit, display_hdr) = ten_bit_gates(
        ten_bit_asked,
        streams_hdr || sdr10.chain_ok,
        lit_hdr,
        || codec.is_none_or(|c| probes.encodes_10bit(c, facts.gpu_picked)),
    );
    let live_portal = codec.is_some() && source.is_some_and(|s| s.kind == SourceKind::Portal);
    let no_hdr = if !facts.hdr_asked {
        None
    } else if !(hdr_open && lit_hdr) {
        Some(NoHdr::Launch)
    } else if !display_hdr {
        Some(NoHdr::Codec)
    } else if live_portal && !probes.monitor_hdr() {
        Some(NoHdr::Monitor)
    } else if live_portal && probes.monitor_latched() {
        Some(NoHdr::MonitorLatched)
    } else {
        None
    };
    let hdr = ten_bit && streams_hdr && no_hdr.is_none();
    let sdr_10 = ten_bit && sdr10.chain_ok;
    let depth_at_420 = if hdr || sdr_10 { 10 } else { 8 };
    let no_444 = (facts.asks_444)
        .then(|| closed_444(facts, codec, depth_at_420, hdr, probes))
        .flatten();
    let chroma = if facts.asks_444 && no_444.is_none() {
        crate::encode::ChromaFormat::Yuv444
    } else {
        crate::encode::ChromaFormat::Yuv420
    };
    let linux = cfg!(target_os = "linux");
    let sdr10_held = sdr_10 && linux_444_holds_8_bits(linux, chroma, sdr10.source, codec);
    Colour {
        hdr,
        sdr_bit_depth: if sdr_10 && !sdr10_held { 10 } else { 8 },
        sdr10_held,
        chroma,
        no_444,
        // A request lit otherwise finds no display to join, and ends the kept one.
        display_hdr: facts.lit.unwrap_or(display_hdr && no_hdr.is_none()),
        no_hdr,
        sdr10,
        host_ten_bit,
        hdr_wanted,
        source_hdr,
    }
}

/// The first closed gate of a session that asks for 4:4:4, `bit_depth` deep at 4:2:0. The GPU is
/// asked only when every cheaper gate is open. PyroWave converts RGB itself, so it needs no
/// encoder that reads it. HDR does not cost chroma.
fn closed_444(
    facts: &ColourFacts,
    codec: Option<crate::encode::Codec>,
    bit_depth: u8,
    hdr: bool,
    probes: &impl ColourProbes,
) -> Option<No444> {
    use crate::encode::Codec::{PyroWave, H265};
    if !(probes.chroma_444() && facts.shared.is_none_or(|f| f.chroma_444)) {
        return Some(No444::Host);
    }
    let Some(codec) = codec.filter(|c| matches!(c, H265 | PyroWave)) else {
        return Some(No444::Codec);
    };
    let fits = |size| codec != PyroWave || probes.pyrowave_fits_444(size);
    if mac_sdr_10_stays_420(cfg!(target_os = "macos"), bit_depth, hdr) {
        Some(No444::MacSdr10)
    } else if codec != PyroWave && !probes.ingests_444() {
        Some(No444::Ingest)
    } else if !probes.encodes_444(codec, bit_depth) {
        Some(No444::Gpu)
    } else if !facts.size.is_none_or(fits) {
        Some(No444::Size)
    } else {
        None
    }
}

/// Whether a macOS session stays 4:2:0: macOS capture has no full-chroma buffer for 10-bit
/// SDR. HDR 4:4:4 arrives as the white lift's P410.
fn mac_sdr_10_stays_420(mac: bool, bit_depth: u8, session_hdr: bool) -> bool {
    mac && bit_depth == 10 && !session_hdr
}

/// Whether 4:4:4 holds 10-bit SDR at 8 bits on Linux: an H.26x session that would widen an 8-bit
/// desktop. That is this host's choice, not an encoder limit: NVENC would widen the packed RGB,
/// but the widen adds no source detail. A source that composites 10-bit SDR (`sdr10_source`)
/// keeps its bits. So does PyroWave, whose own CSC writes 10-bit 4:4:4.
fn linux_444_holds_8_bits(
    linux: bool,
    chroma: crate::encode::ChromaFormat,
    sdr10_source: bool,
    codec: Option<crate::encode::Codec>,
) -> bool {
    linux && chroma.is_444() && !sdr10_source && codec != Some(crate::encode::Codec::PyroWave)
}

/// HDR the session asks for: its client's ask, except on a display already `lit` in SDR that this
/// session does not light.
pub(crate) fn hdr_asked(asked: bool, lit: Option<bool>) -> bool {
    asked && lit != Some(false)
}

/// Whether the stream off a display that can be lit in HDR (`lit_hdr`) is HDR: not while its
/// content is SDR, nor for a joiner of a `shared` capture that hands out SDR.
fn stream_hdr(
    lit_hdr: bool,
    content_hdr: Option<bool>,
    shared: Option<crate::vdisplay::admission::SampleFormat>,
) -> bool {
    lit_hdr && content_hdr != Some(false) && shared.is_none_or(|f| f.hdr)
}

/// The GPU's 10-bit verdict for the stream (`depth_reachable`) and for the lit display
/// (`lit_hdr`), from one ask: two could answer differently while a probe is unanswered. The ask
/// runs only when a gate that needs it is open.
fn ten_bit_gates(
    ten_bit_asked: bool,
    depth_reachable: bool,
    lit_hdr: bool,
    gpu_can_10bit: impl FnOnce() -> bool,
) -> (bool, bool) {
    let can = ten_bit_asked && (depth_reachable || lit_hdr) && gpu_can_10bit();
    (depth_reachable && can, lit_hdr && can)
}

#[cfg(target_os = "windows")]
fn resolve_encoder(encoder: &crate::encode::Resolved) -> EncoderBackend {
    match encoder.backend() {
        crate::encode::WindowsBackend::Nvenc => EncoderBackend::Nvenc,
        crate::encode::WindowsBackend::Amf => EncoderBackend::Amf,
        crate::encode::WindowsBackend::Qsv => EncoderBackend::Qsv,
        crate::encode::WindowsBackend::MediaFoundation => EncoderBackend::MediaFoundation,
        crate::encode::WindowsBackend::Software => EncoderBackend::Software,
    }
}

/// A software pin is GPU-less openh264, which must take CPU-staged capture
/// (`Software.is_gpu() == false`). Everything else is `PlatformAuto` (NVENC/VAAPI inside
/// `encode::open_video`).
#[cfg(not(target_os = "windows"))]
fn resolve_encoder(encoder: &crate::encode::Resolved) -> EncoderBackend {
    if encoder.is_gpu() {
        EncoderBackend::PlatformAuto
    } else {
        EncoderBackend::Software
    }
}

/// The HDR flag and depth an encoder opens at, and an epoch says, for a session negotiated at
/// `plan_hdr`/`bit_depth` whose source composes HDR now or not. An HDR session on a source
/// gone SDR (Windows HDR switched off, a head re-lit SDR) encodes 8-bit SDR until it is lit
/// again; a driver's pool refuses every surface not in the format it opened for.
pub(crate) fn live_depth(plan_hdr: bool, source_hdr: bool, bit_depth: u8) -> (bool, u8) {
    let hdr = plan_hdr && source_hdr;
    (hdr, if plan_hdr && !hdr { 8 } else { bit_depth })
}

impl SessionPlan {
    /// The plan of a session `mode_conflict: join` admitted, until its capture opens. On Windows
    /// the owner's display is captured by a worker; a Linux joiner gets a second cast through
    /// the same portal path. With nothing left to join, the display open makes one of the
    /// joiner's own, and [`Self::captured_by`] settles the plan on it.
    pub(crate) fn sharing_live_display(mut self) -> Self {
        if cfg!(target_os = "windows") {
            self.capture = CaptureBackend::Wgc;
            self.topology = resolve_topology(self.capture);
        }
        self
    }

    /// This plan on the capture that opened: the driver's encoder is IDD-push, a worker's is
    /// WGC. A capture with no remote encoder leaves the plan as it is.
    pub(crate) fn captured_by(mut self, capturer: &dyn crate::capture::Capturer) -> Self {
        self.capture = match capturer.remote_encoder().map(|r| r.site()) {
            Some(pf_capture::EncoderSite::Driver) => CaptureBackend::IddPush,
            Some(pf_capture::EncoderSite::Worker) => CaptureBackend::Wgc,
            None => return self,
        };
        self.topology = resolve_topology(self.capture);
        self
    }
}

/// Open the encoder for a `captured` picture through `open(framing)`, which opens at
/// `framing.out`, and return it with the framing it encodes. `framing` fits or crops the picture
/// into a view: the client's own, a joiner's, or the client's size for a mirrored head. It crops
/// and scales on ingest; a backend whose caps cannot, or whose framed open fails, is reopened
/// unframed.
pub(crate) fn open_encoder_fitted(
    captured: (u32, u32),
    framing: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>,
    mut open: impl FnMut(
        punktfunk_core::video_fit::Reframe,
    ) -> anyhow::Result<Box<dyn crate::encode::Encoder>>,
) -> anyhow::Result<(
    Box<dyn crate::encode::Encoder>,
    punktfunk_core::video_fit::Reframe,
)> {
    use punktfunk_core::video_fit::Reframe;
    let full = Reframe::full(captured);
    let Some((fit, view)) = framing else {
        return Ok((open(full)?, full));
    };
    let framed = Reframe::plan(fit, captured, view);
    if framed.is_full() {
        return Ok((open(full)?, full));
    }
    let mut enc = match open(framed) {
        Ok(enc) => enc,
        Err(e) => {
            tracing::warn!(
                ?captured,
                wanted = ?framed.out,
                error = %format!("{e:#}"),
                "framed encoder did not open — encoding the captured size for the client to scale"
            );
            return Ok((open(full)?, full));
        }
    };
    let caps = enc.caps();
    let scaled = framed.out != (framed.crop[2], framed.crop[3]);
    let armed = if (scaled && !caps.downscales_input) || (framed.is_cropped() && !caps.crops_input)
    {
        Err(anyhow::anyhow!(
            "the backend neither crops nor scales on ingest"
        ))
    } else if caps.crops_input {
        enc.set_input_crop(framed.crop)
    } else {
        Ok(())
    };
    if let Err(e) = &armed {
        tracing::warn!(
            ?captured,
            crop = ?framed.crop,
            wanted = ?framed.out,
            ?view,
            error = %format!("{e:#}"),
            "picture not framed on ingest — encoding the captured size for the client to scale"
        );
    } else {
        tracing::info!(
            ?captured,
            crop = ?framed.crop,
            encoder = ?framed.out,
            ?view,
            fit = fit.name(),
            "the encoder frames the picture for this client on ingest"
        );
        return Ok((enc, framed));
    }
    drop(enc);
    Ok((open(full)?, full))
}

/// [`open_session_encoder_with`] on the host's own [`open_video`](crate::encode::open_video).
/// GameStream's stream loop opens here, with the client's own slice count in its plan. The native
/// loops call [`open_session_encoder_with`] themselves.
#[cfg(feature = "gamestream")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_session_encoder(
    encoder: &crate::encode::Resolved,
    plan: &crate::session_plan::SessionPlan,
    capturer: &dyn crate::capture::Capturer,
    frame: &crate::capture::CapturedFrame,
    framing: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>,
    hz: u32,
    bitrate_bps: impl Fn(&punktfunk_core::video_fit::Reframe) -> u64,
    bit_depth: u8,
    client_hdr: Option<pf_frame::HdrMeta>,
    wire_seq_base: u32,
) -> anyhow::Result<(
    Box<dyn crate::encode::Encoder>,
    punktfunk_core::video_fit::Reframe,
)> {
    open_session_encoder_with(
        encoder,
        plan,
        capturer,
        frame,
        framing,
        hz,
        bitrate_bps,
        bit_depth,
        client_hdr,
        wire_seq_base,
        crate::encode::open_video,
    )
}

/// Open the session's encoder for `frame` on `encoder`, the session's resolution, framed as the
/// intent's `framing` says (`session_plan::open_encoder_fitted`), with the plan's chunking, slice
/// ceiling and the capturer's ring depth applied, and return the framing it encodes.
/// `bitrate_bps` prices each framing it opens; depth and HDR are what the source composes now
/// (`session_plan::live_depth`). `open_video` opens an encoder in this process; a test passes its
/// own.
///
/// The encoder runs where `capturer` says
/// ([`SessionPlan::captured_by`](crate::session_plan::SessionPlan::captured_by)), whatever the
/// plan predicted before the display opened. A remote-encoder source gets the driver's or
/// worker's encoder instead, framed only for a view on the driver, its wire-index domain
/// continuing at `wire_seq_base` (the loop's `au_seq`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_session_encoder_with(
    encoder: &crate::encode::Resolved,
    plan: &crate::session_plan::SessionPlan,
    capturer: &dyn crate::capture::Capturer,
    frame: &crate::capture::CapturedFrame,
    framing: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>,
    hz: u32,
    bitrate_bps: impl Fn(&punktfunk_core::video_fit::Reframe) -> u64,
    bit_depth: u8,
    client_hdr: Option<pf_frame::HdrMeta>,
    wire_seq_base: u32,
    mut open_video: impl FnMut(
        &crate::encode::Resolved,
        crate::encode::OpenParams,
    ) -> anyhow::Result<Box<dyn crate::encode::Encoder>>,
) -> anyhow::Result<(
    Box<dyn crate::encode::Encoder>,
    punktfunk_core::video_fit::Reframe,
)> {
    let plan = &plan.captured_by(capturer);
    let captured = (frame.width, frame.height);
    if plan.capture.encodes_remotely() {
        // Only the display driver frames on the far side, and only a view: a mirrored head and a
        // capture worker's joiner encode at their own size.
        let driver = plan.capture == crate::session_plan::CaptureBackend::IddPush;
        return crate::session_plan::open_encoder_fitted(
            captured,
            framing.filter(|_| driver && !plan.mirrored),
            |framing| {
                crate::windows::idd::open_driver_encoder(
                    encoder,
                    plan,
                    capturer,
                    framing,
                    hz,
                    bitrate_bps(&framing),
                    bit_depth,
                    client_hdr,
                    wire_seq_base,
                )
            },
        );
    }
    let (hdr, bit_depth) =
        crate::session_plan::live_depth(plan.hdr, capturer.colour().hdr_meta.is_some(), bit_depth);
    let (mut enc, framed) =
        crate::session_plan::open_encoder_fitted(captured, framing, |framing| {
            let (width, height) = framing.out;
            open_video(
                encoder,
                crate::encode::OpenParams {
                    codec: plan.codec,
                    format: frame.format,
                    width,
                    height,
                    fps: hz,
                    bitrate_bps: bitrate_bps(&framing),
                    cuda: frame.is_cuda(),
                    bit_depth,
                    hdr,
                    chroma: plan.chroma,
                    cursor_blend: plan.cursor_blend,
                    slices: plan.slices,
                    single_reference: plan.single_reference,
                    full_range: plan.full_range(hdr, bit_depth),
                    min_qp: plan.min_qp,
                },
            )
        })?;
    if let Some(c) = plan.wire_chunk {
        enc.set_wire_chunking(c);
    }
    // The host submits one frame in flight; an NVENC never told so pipelines two.
    enc.set_input_ring_depth(1);
    Ok((enc, framed))
}

/// How a plane's video rides the wire, for [`encoder_bps_for_budget`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WireFraming {
    /// Native: sealed shards of `payload` bytes, priced at the budget's 64 B a shard and rounded
    /// down to the kbps ([`encoder_kbps_for_budget`]).
    Shards,
    /// Moonlight: a 32 B RTP and FEC header on each `payload` bytes, to the bit.
    #[cfg(feature = "gamestream")]
    Moonlight,
}

/// Encoder rate (bps) under a `budget_kbps` wire budget: `audio_kbps` comes off the top,
/// `framing` and `fec_percent` parity fit inside the rest. Floored at [`MIN_BITRATE_KBPS`].
pub(crate) fn encoder_bps_for_budget(
    budget_kbps: u32,
    audio_kbps: u32,
    fec_percent: u8,
    payload: usize,
    framing: WireFraming,
) -> u64 {
    match framing {
        WireFraming::Shards => {
            let payload = u16::try_from(payload).unwrap_or(u16::MAX);
            u64::from(encoder_kbps_for_budget(
                budget_kbps,
                audio_kbps,
                fec_percent,
                payload,
            )) * 1000
        }
        #[cfg(feature = "gamestream")]
        WireFraming::Moonlight => {
            let payload = payload.max(1) as u64;
            let video = u64::from(budget_kbps.saturating_sub(audio_kbps)) * 1000 * payload * 100
                / ((payload + 32) * (100 + u64::from(fec_percent)));
            video.max(u64::from(MIN_BITRATE_KBPS) * 1000)
        }
    }
}

/// Whether an encoder that takes a rate later than it is asked now runs at or under `want_bps`,
/// the rate new parity leaves room for. `None` until it has settled the last ask: parity waits
/// for that answer, and stays where it is on `false`, or the wire carries more than the budget.
/// PyroWave takes every rate; one it reports above the ask is its smallest frame, at any parity.
pub(crate) fn settled_within(
    enc: &dyn crate::encode::Encoder,
    codec: crate::encode::Codec,
    want_bps: u64,
) -> Option<bool> {
    enc.retarget_settled().then(|| {
        codec == crate::encode::Codec::PyroWave
            || enc.applied_bitrate_bps().unwrap_or(want_bps) <= want_bps
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::capture::Capturer;
    use crate::encode::{ChromaFormat, Codec};
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    use pf_vdisplay::Compositor;

    /// AV1 carries 10-bit SDR like HEVC; Linux PyroWave widens RGB→10-bit in its own CSC,
    /// so it is in there too. Windows PyroWave needs a real 10-bit source: its planes from an
    /// 8-bit desktop are 8-bit.
    #[test]
    fn sdr10_codecs_cover_hevc_av1_and_pyrowave_where_it_has_the_bits() {
        use crate::encode::Codec;
        for real in [false, true] {
            assert!(codec_carries_sdr10(Codec::Av1, real));
            assert!(codec_carries_sdr10(Codec::H265, real));
            assert!(!codec_carries_sdr10(Codec::H264, real));
        }
        assert_eq!(
            codec_carries_sdr10(Codec::PyroWave, false),
            cfg!(target_os = "linux")
        );
        assert!(codec_carries_sdr10(Codec::PyroWave, true));
    }

    /// A host that answers as given. The portal's monitor may be asked only where `monitor` says
    /// whether it is in HDR, and whether an earlier capture of it failed.
    #[derive(Clone, Copy)]
    pub(crate) struct FakeHost {
        pub ten_bit: bool,
        pub display_hdr: bool,
        pub sdr10: Sdr10,
        pub backs_advert: bool,
        /// The picked GPU encodes 10 bits, and every GPU does.
        pub encodes_10bit: (bool, bool),
        pub monitor: Option<(bool, bool)>,
        pub chroma_444: bool,
        pub ingests_444: bool,
        /// The encoder writes 4:4:4 in 8 bits, and in 10.
        pub encodes_444: (bool, bool),
        pub pyrowave_fits_444: bool,
    }

    impl ColourProbes for FakeHost {
        fn ten_bit(&self) -> bool {
            self.ten_bit
        }
        fn display_hdr(&self, _: &ColourSource) -> bool {
            self.display_hdr
        }
        fn sdr10(&self, _: &ColourSource, _: bool, _: bool, _: Codec) -> Sdr10 {
            self.sdr10
        }
        fn backs_advert(&self) -> bool {
            self.backs_advert
        }
        fn encodes_10bit(&self, _: Codec, gpu_picked: bool) -> bool {
            let (picked, every) = self.encodes_10bit;
            if gpu_picked {
                picked
            } else {
                every
            }
        }
        fn monitor_hdr(&self) -> bool {
            self.monitor.expect("the live monitor is not asked").0
        }
        fn monitor_latched(&self) -> bool {
            self.monitor.expect("the live monitor is not asked").1
        }
        fn chroma_444(&self) -> bool {
            self.chroma_444
        }
        fn ingests_444(&self) -> bool {
            self.ingests_444
        }
        fn encodes_444(&self, _: Codec, bit_depth: u8) -> bool {
            let (eight, ten) = self.encodes_444;
            if bit_depth == 10 {
                ten
            } else {
                eight
            }
        }
        fn pyrowave_fits_444(&self, _: (u32, u32)) -> bool {
            self.pyrowave_fits_444
        }
    }

    /// A host that can do everything, whose 10-bit SDR widens an 8-bit desktop.
    const HOST: FakeHost = FakeHost {
        ten_bit: true,
        display_hdr: true,
        sdr10: WIDENED,
        backs_advert: true,
        encodes_10bit: (true, true),
        monitor: None,
        chroma_444: true,
        ingests_444: true,
        encodes_444: (true, true),
        pyrowave_fits_444: true,
    };
    const WIDENED: Sdr10 = Sdr10 {
        source: false,
        chain_ok: true,
    };
    const COMPOSED: Sdr10 = Sdr10 {
        source: true,
        chain_ok: true,
    };

    /// A client that decodes everything and asks for 4:4:4, on a display of its own.
    const ASKS: ColourFacts = ColourFacts {
        hdr_asked: false,
        ten_bit_client: true,
        game_hdr_off: false,
        sdr10_widen: Some(true),
        lit: None,
        joins: false,
        shared: None,
        content_hdr: None,
        advertised: false,
        gpu_picked: true,
        asks_444: true,
        size: Some((1920, 1080)),
    };

    fn colour_on(facts: &ColourFacts, codec: Option<Codec>, host: &FakeHost) -> Colour {
        let source = || ColourSource {
            kind: SourceKind::Display,
            compositor: None,
            gamescope_route: None,
            mirrored: None,
        };
        colour_with(facts, source, codec, host)
    }

    /// On Windows only the session's own display is a 10-bit SDR source. Elsewhere the capture
    /// of a joined or mirrored display reads what the compositor hands over.
    #[test]
    fn windows_reads_a_mirrored_or_joined_sdr_display_at_8_bits() {
        for (joins, mirrored) in [(false, false), (false, true), (true, false), (true, true)] {
            let source = ColourSource {
                kind: SourceKind::Display,
                compositor: None,
                gamescope_route: None,
                mirrored: mirrored.then(|| "DP-1".to_owned()),
            };
            let at_8_bits = |windows| captures_sdr_at_8_bits(windows, joins, &source);
            assert_eq!(at_8_bits(true), joins || mirrored, "{joins} {mirrored}");
            assert!(!at_8_bits(false), "{joins} {mirrored}");
        }
    }

    /// Every codec that asks 4:4:4 of a host that can do everything: the closed gate, and the
    /// depth at the chroma it streams. The columns are 8-bit SDR, 10-bit SDR widened from an
    /// 8-bit desktop, 10-bit SDR the source composes, and HDR.
    #[test]
    fn a_444_ask_settles_the_chroma_and_then_the_depth() {
        let (mac, linux) = (cfg!(target_os = "macos"), cfg!(target_os = "linux"));
        let codec = Some(No444::Codec);
        // 10-bit SDR has no full-chroma buffer on a Mac, and it wins over the chroma there.
        let sdr10 = (mac.then_some(No444::MacSdr10), 10);
        let widened_hevc = if linux { (None, 8) } else { sdr10 };
        #[rustfmt::skip]
        let rows = [
            (Codec::H264, [(codec, 8), (codec, 8), (codec, 8), (codec, 8)]),
            (Codec::H265, [(None, 8), widened_hevc, sdr10, (None, 10)]),
            (Codec::Av1, [(codec, 8), (codec, 10), (codec, 10), (codec, 10)]),
            (Codec::PyroWave, [(None, 8), sdr10, sdr10, (None, 10)]),
        ];
        let columns = [
            (false, false, WIDENED),
            (true, false, WIDENED),
            (true, false, COMPOSED),
            (true, true, WIDENED),
        ];
        for (codec, answers) in rows {
            for ((ten_bit_client, hdr_asked, sdr10), want) in columns.into_iter().zip(answers) {
                let facts = ColourFacts {
                    ten_bit_client,
                    hdr_asked,
                    ..ASKS
                };
                let c = colour_on(&facts, Some(codec), &FakeHost { sdr10, ..HOST });
                let row = format!("{codec:?}, 10-bit {ten_bit_client}, HDR {hdr_asked}, {sdr10:?}");
                assert_eq!((c.no_444, c.bit_depth()), want, "{row}");
                assert_eq!(c.chroma.is_444(), want.0.is_none(), "{row}");
            }
        }
    }

    /// Each gate alone turns a 4:4:4 ask into 4:2:0, which leaves widened SDR its 10 bits. The
    /// columns are HEVC in 8-bit SDR, HEVC in HDR, HEVC in widened SDR, and PyroWave in HDR.
    #[test]
    fn each_gate_of_444_closes_alone() {
        use crate::vdisplay::admission::SampleFormat;
        use No444::{Gpu, Host, Ingest, Size};
        let shared = Some(SampleFormat {
            bit_depth: 10,
            chroma_444: false,
            full_range: true,
            hdr: true,
        });
        let joiner = ColourFacts { shared, ..ASKS };
        let unasked = ColourFacts {
            asks_444: false,
            ..ASKS
        };
        let off = FakeHost {
            chroma_444: false,
            ..HOST
        };
        let no_ingest = FakeHost {
            ingests_444: false,
            ..HOST
        };
        let no_gpu = |encodes_444| FakeHost {
            encodes_444,
            ..HOST
        };
        let too_large = FakeHost {
            pyrowave_fits_444: false,
            ..HOST
        };
        // Widened HEVC never reaches the gates below the Mac's own.
        let mac = cfg!(target_os = "macos");
        let widened = |gate| (Some(if mac { No444::MacSdr10 } else { gate }), 10);
        let open = match (mac, cfg!(target_os = "linux")) {
            (true, _) => (Some(No444::MacSdr10), 10),
            (_, linux) => (None, if linux { 8 } else { 10 }),
        };
        #[rustfmt::skip]
        let rows = [
            ("not asked", unasked, HOST, [(None, 8), (None, 10), (None, 10), (None, 10)]),
            ("switch off", ASKS, off, [(Some(Host), 8), (Some(Host), 10), (Some(Host), 10), (Some(Host), 10)]),
            ("4:2:0 capture", joiner, HOST, [(Some(Host), 8), (Some(Host), 10), (Some(Host), 10), (Some(Host), 10)]),
            ("no ingest", ASKS, no_ingest, [(Some(Ingest), 8), (Some(Ingest), 10), widened(Ingest), (None, 10)]),
            ("no 4:4:4", ASKS, no_gpu((false, false)), [(Some(Gpu), 8), (Some(Gpu), 10), widened(Gpu), (Some(Gpu), 10)]),
            ("8-bit 4:4:4", ASKS, no_gpu((true, false)), [(None, 8), (Some(Gpu), 10), widened(Gpu), (Some(Gpu), 10)]),
            ("too large", ASKS, too_large, [(None, 8), (None, 10), open, (Some(Size), 10)]),
        ];
        let columns = [
            (Codec::H265, false, false),
            (Codec::H265, true, true),
            (Codec::H265, true, false),
            (Codec::PyroWave, true, true),
        ];
        for (name, facts, host, answers) in rows {
            for ((codec, ten_bit_client, hdr_asked), want) in columns.into_iter().zip(answers) {
                let facts = ColourFacts {
                    ten_bit_client,
                    hdr_asked,
                    ..facts
                };
                let c = colour_on(&facts, Some(codec), &host);
                let row = format!("{name}: {codec:?}, 10-bit {ten_bit_client}, HDR {hdr_asked}");
                assert_eq!((c.no_444, c.bit_depth()), want, "{row}");
                let full = facts.asks_444 && want.0.is_none();
                assert_eq!(c.chroma.is_444(), full, "{row}");
            }
        }
    }

    /// 4:4:4 holds SDR at 8 bits on Linux for an H.26x session that widens an 8-bit desktop. A
    /// source that composites 10 bits and PyroWave keep them, as does 4:2:0.
    #[test]
    fn only_linux_widened_sdr_is_held_at_8_bits() {
        use crate::encode::ChromaFormat::{Yuv420, Yuv444};
        let hevc = Some(Codec::H265);
        // (Linux, chroma, the source composites 10-bit SDR, codec) → held
        assert!(linux_444_holds_8_bits(true, Yuv444, false, hevc));
        assert!(!linux_444_holds_8_bits(true, Yuv444, true, hevc));
        assert!(!linux_444_holds_8_bits(true, Yuv420, false, hevc));
        let pyrowave = Some(Codec::PyroWave);
        assert!(!linux_444_holds_8_bits(true, Yuv444, false, pyrowave));
        assert!(!linux_444_holds_8_bits(false, Yuv444, false, hevc));
    }

    /// On macOS only 10-bit SDR stays 4:2:0. HDR may take 4:4:4.
    #[test]
    fn only_mac_10_bit_sdr_stays_420() {
        // (macOS, bit depth, HDR) → stays 4:2:0
        assert!(!mac_sdr_10_stays_420(true, 10, true));
        assert!(mac_sdr_10_stays_420(true, 10, false));
        assert!(!mac_sdr_10_stays_420(true, 8, false));
        assert!(!mac_sdr_10_stays_420(false, 10, false));
    }

    /// A display lit in HDR streams SDR while its content is SDR, to its owner and to a joiner
    /// of its capture alike. A display that is not lit streams SDR whatever it shows.
    #[test]
    fn a_lit_display_streams_the_range_of_its_content() {
        use crate::vdisplay::admission::SampleFormat;
        let shared = |hdr| {
            Some(SampleFormat {
                bit_depth: 10,
                chroma_444: false,
                full_range: true,
                hdr,
            })
        };
        assert!(stream_hdr(true, None, None), "no content named: as lit");
        assert!(stream_hdr(true, Some(true), None));
        assert!(!stream_hdr(true, Some(false), None), "SDR content");
        assert!(stream_hdr(true, None, shared(true)), "a joiner of PQ");
        assert!(!stream_hdr(true, None, shared(false)), "a joiner of SDR");
        assert!(!stream_hdr(false, Some(true), shared(true)), "not lit");
    }

    /// The 10-bit verdict is asked once for both gates, and only when a gate that needs it is
    /// open.
    #[test]
    fn the_10_bit_verdict_is_asked_once() {
        let asks = std::cell::Cell::new(0u32);
        let gate = |asked, depth, lit, answer| {
            asks.set(0);
            let gates = ten_bit_gates(asked, depth, lit, || {
                asks.set(asks.get() + 1);
                answer
            });
            (gates, asks.get())
        };
        assert_eq!(gate(true, true, true, true), ((true, true), 1));
        assert_eq!(gate(true, true, true, false), ((false, false), 1));
        assert_eq!(gate(true, true, false, true), ((true, false), 1));
        assert_eq!(gate(true, false, true, true), ((false, true), 1));
        assert_eq!(gate(true, false, false, true), ((false, false), 0));
        assert_eq!(gate(false, true, true, true), ((false, false), 0));
    }

    /// Parity waits for an unsettled encoder, follows one at or under the rate asked, and never
    /// one that stayed above it. An encoder that reports no rate counts as running the asked one,
    /// and PyroWave above the ask is at its smallest frame.
    #[test]
    fn parity_follows_an_encoder_settled_within_the_rate() {
        struct Settled(bool, Option<u64>);
        impl crate::encode::Encoder for Settled {
            fn submit(&mut self, _: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
                Ok(())
            }
            fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
                Ok(None)
            }
            fn flush(&mut self) -> anyhow::Result<()> {
                Ok(())
            }
            fn retarget_settled(&self) -> bool {
                self.0
            }
            fn applied_bitrate_bps(&self) -> Option<u64> {
                self.1
            }
        }
        for (codec, settled, applied, want) in [
            (Codec::H265, false, Some(12_000_000), None),
            (Codec::H265, true, Some(12_000_000), Some(true)),
            (Codec::H265, true, Some(11_500_000), Some(true)),
            (Codec::H265, true, Some(13_000_000), Some(false)),
            (Codec::H265, true, None, Some(true)),
            (Codec::PyroWave, false, Some(31_457_000), None),
            (Codec::PyroWave, true, Some(31_457_000), Some(true)),
        ] {
            let got = settled_within(&Settled(settled, applied), codec, 12_000_000);
            assert_eq!(got, want, "{codec:?} {settled} {applied:?}");
        }
    }

    /// The multi-slice bit gates the ask; no ask or an impossible one takes the default.
    #[test]
    fn a_native_client_gets_the_slices_it_asks_for() {
        use punktfunk_core::quic::VIDEO_CAP_MULTI_SLICE as MULTI;
        assert_eq!(client_slices(0, 8), 1);
        assert_eq!(client_slices(MULTI, 0), DEFAULT_SLICES);
        assert_eq!(client_slices(MULTI, 8), 8);
        assert_eq!(client_slices(MULTI, 1), 1);
        assert_eq!(client_slices(MULTI, 33), DEFAULT_SLICES);
    }

    /// An encoder opens for what the source composes: an HDR session on an SDR source is 8-bit
    /// SDR, 10-bit SDR stays 10-bit, and an SDR session never turns HDR.
    #[test]
    fn an_encoder_opens_for_what_the_source_composes() {
        assert_eq!(live_depth(true, true, 10), (true, 10));
        assert_eq!(live_depth(true, false, 10), (false, 8));
        assert_eq!(live_depth(false, false, 10), (false, 10));
        assert_eq!(live_depth(false, true, 8), (false, 8));
    }

    /// A software H.265 plan on the Linux portal, at `chroma`, with `slices` and HDR as given.
    pub(crate) fn plan(
        chroma: crate::encode::ChromaFormat,
        hdr: bool,
        slices: u32,
    ) -> crate::session_plan::SessionPlan {
        crate::session_plan::SessionPlan {
            capture: crate::session_plan::CaptureBackend::Portal,
            topology: crate::session_plan::SessionTopology::SingleProcess,
            encoder: crate::session_plan::EncoderBackend::Software,
            bit_depth: if hdr { 10 } else { 8 },
            hdr,
            chroma,
            codec: crate::encode::Codec::H265,
            wire_chunk: None,
            pyrowave_bpp: 0.0,
            cursor_blend: true,
            cursor_forward: false,
            gamescope_cursor: false,
            sdr10_native: false,
            slices,
            single_reference: false,
            mirrored: false,
            rgb_full_range: crate::encode::RgbFullRange::BOTH,
            studio_asked: crate::session_plan::StudioAsk::default(),
            min_qp: crate::encode::MinQp::Off,
        }
    }

    /// The heap's rate is the session's highest: a PyroWave session's pin at its own bits per
    /// pixel, whatever rate it opens at, and any other codec's stream ceiling.
    #[test]
    fn the_peak_is_the_sessions_highest_rate() {
        use crate::encode::{ChromaFormat, Codec};
        let mut plan = plan(ChromaFormat::Yuv420, false, 1);
        let hevc = punktfunk_core::abr::stream_ceiling_kbps(3840, 2160, 120, Codec::H265, 8, 1);
        assert_eq!(plan.peak_kbps((3840, 2160), 120, 8), hevc);
        (plan.codec, plan.pyrowave_bpp) = (Codec::PyroWave, 1.6);
        assert_eq!(plan.peak_kbps((3840, 2160), 120, 8), 1_592_524);
        plan.pyrowave_bpp = 0.8;
        assert_eq!(plan.peak_kbps((3840, 2160), 120, 8), 796_262);
    }

    /// Encodes nothing.
    struct NullEnc;

    impl crate::encode::Encoder for NullEnc {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    /// Native opens a 4:4:4 HDR session at its own depth and a rate per encoded size;
    /// GameStream a 4:2:0 one at the client's slice count, the frame's depth and one rate.
    /// Over a source gone SDR the HDR session opens 8-bit SDR.
    #[test]
    fn both_loops_open_the_encoder_their_plan_names() {
        let frame = crate::capture::SyntheticCapturer::new(64, 32, 60)
            .next_frame(pf_capture::FirstFrame::Default)
            .expect("a synthetic frame");
        // A source lit HDR.
        let cap = pf_capture::FakeCapturer {
            colour: pf_capture::ColourFacts {
                hdr_meta: Some(pf_frame::hdr::generic_hdr10()),
                sdr_fp16: false,
            },
            ..Default::default()
        };
        let want = |plan: &crate::session_plan::SessionPlan, hz, bitrate_bps, bit_depth| {
            crate::encode::OpenParams {
                codec: plan.codec,
                format: frame.format,
                width: 64,
                height: 32,
                fps: hz,
                bitrate_bps,
                cuda: false,
                bit_depth,
                hdr: plan.hdr,
                chroma: plan.chroma,
                cursor_blend: true,
                slices: plan.slices,
                single_reference: plan.single_reference,
                full_range: plan.full_range(plan.hdr, bit_depth),
                min_qp: plan.min_qp,
            }
        };
        let encoder = crate::encode::resolve();
        let open = |plan: &crate::session_plan::SessionPlan,
                    hz,
                    bitrate_bps: fn(&punktfunk_core::video_fit::Reframe) -> u64,
                    bit_depth| {
            let mut asked = Vec::new();
            let (_, reframe) = open_session_encoder_with(
                &encoder,
                plan,
                &cap,
                &frame,
                None,
                hz,
                bitrate_bps,
                bit_depth,
                None,
                1,
                |_, v| {
                    asked.push(v);
                    Ok(Box::new(NullEnc))
                },
            )
            .expect("an encoder");
            assert!(reframe.is_full());
            asked
        };
        let mut native = plan(
            crate::encode::ChromaFormat::Yuv444,
            true,
            crate::session_plan::DEFAULT_SLICES,
        );
        native.min_qp = crate::encode::MinQp::At(20);
        let asked = open(&native, 120, |f| u64::from(f.out.0 * f.out.1), 10);
        assert_eq!(asked, [want(&native, 120, 64 * 32, 10)]);
        let gamestream = plan(crate::encode::ChromaFormat::Yuv420, false, 4);
        let asked = open(&gamestream, 60, |_| 16_287_878, 8);
        assert_eq!(asked, [want(&gamestream, 60, 16_287_878, 8)]);

        let sdr = crate::capture::SyntheticCapturer::new(64, 32, 60);
        let (_, _) = open_session_encoder_with(
            &encoder,
            &native,
            &sdr,
            &frame,
            None,
            120,
            |f| u64::from(f.out.0 * f.out.1),
            10,
            None,
            1,
            |_, v| {
                assert_eq!((v.hdr, v.bit_depth), (false, 8), "an SDR source");
                Ok(Box::new(NullEnc))
            },
        )
        .expect("an encoder");
    }

    /// An encoder that frames on ingest when `0` says so, and records the crop it was armed with.
    pub(crate) struct Frames(
        pub(crate) bool,
        pub(crate) std::sync::Arc<std::sync::Mutex<Option<[u32; 4]>>>,
    );

    impl crate::encode::Encoder for Frames {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> anyhow::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> anyhow::Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn caps(&self) -> crate::encode::EncoderCaps {
            crate::encode::EncoderCaps {
                crops_input: self.0,
                downscales_input: self.0,
                ..Default::default()
            }
        }
        fn set_input_crop(&mut self, rect: [u32; 4]) -> anyhow::Result<()> {
            *self.1.lock().unwrap() = Some(rect);
            Ok(())
        }
    }

    /// A view smaller than the capture opens the encoder at the view and arms the whole source
    /// as the crop; a backend without the caps, or one that fails to open framed, is reopened at
    /// the captured size.
    #[test]
    fn a_view_frames_on_ingest_or_falls_back_to_the_capture() {
        use punktfunk_core::video_fit::VideoFit;
        let view = Some((VideoFit::Fit, (1366, 768)));
        for capable in [true, false] {
            let (mut opens, crop) = (Vec::new(), std::sync::Arc::default());
            let (_, framed) = open_encoder_fitted((2048, 1152), view, |r| {
                assert_eq!(r.source, (2048, 1152), "the opener sees the whole framing");
                opens.push(r.out);
                Ok(Box::new(Frames(capable, std::sync::Arc::clone(&crop))))
            })
            .expect("an encoder");
            if capable {
                assert_eq!(opens, [(1366, 768)]);
                assert_eq!(framed.out, (1366, 768));
                assert_eq!(*crop.lock().unwrap(), Some([0, 0, 2048, 1152]));
            } else {
                assert_eq!(opens, [(1366, 768), (2048, 1152)]);
                assert!(framed.is_full() && framed.out == (2048, 1152));
            }
        }
        // A framed open that fails is tried once more unframed.
        let mut opens = Vec::new();
        let (_, framed) = open_encoder_fitted((2048, 1152), view, |r| {
            opens.push(r.out);
            if r.is_full() {
                Ok(Box::new(Frames(true, Default::default())))
            } else {
                Err(anyhow::anyhow!("no scale pass"))
            }
        })
        .expect("an encoder");
        assert_eq!(opens, [(1366, 768), (2048, 1152)]);
        assert!(framed.is_full());
        // No view and no mirror: the capture as it is, opened once.
        let mut opens = Vec::new();
        let (_, framed) = open_encoder_fitted((2048, 1152), None, |r| {
            opens.push(r.out);
            Ok(Box::new(Frames(true, Default::default())))
        })
        .expect("an encoder");
        assert_eq!((opens, framed.out), (vec![(2048, 1152)], (2048, 1152)));
    }

    /// The plan keeps the client's count: a GameStream ask above the native default survives.
    #[test]
    fn resolve_keeps_the_client_slice_count() {
        let encoder = crate::encode::resolve();
        for slices in [1, DEFAULT_SLICES, 8] {
            let plan = SessionPlan::resolve(
                &encoder,
                8,
                false,
                ChromaFormat::Yuv420,
                Codec::H264,
                false,
                false,
                slices,
            );
            assert_eq!(plan.slices, slices);
        }
    }

    /// A session set to a monitor captures it with WGC in a worker on Windows, whatever the
    /// host-wide screen is; its own screen is the driver's IDD push. Linux takes the portal.
    #[test]
    fn a_mirrored_session_plans_its_own_capture() {
        let plan = |mirrored| {
            SessionPlan::resolve(
                &crate::encode::resolve(),
                8,
                false,
                ChromaFormat::Yuv420,
                Codec::H264,
                false,
                false,
                1,
            )
            .mirroring(mirrored)
        };
        let (own, mirror) = (plan(false), plan(true));
        assert!(mirror.mirrored && !own.mirrored);
        if cfg!(target_os = "windows") {
            assert_eq!(
                (own.capture, mirror.capture),
                (CaptureBackend::IddPush, CaptureBackend::Wgc)
            );
            assert_eq!(mirror.topology, SessionTopology::CaptureWorker);
        } else {
            assert_eq!(
                (own.capture, mirror.capture),
                (CaptureBackend::Portal, CaptureBackend::Portal)
            );
        }
        assert_eq!(own.topology, SessionTopology::SingleProcess);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cursor_forward_forces_blend_on_linux() {
        let encoder = crate::encode::resolve();
        assert!(cursor_blend_for(
            true,
            Compositor::Kwin,
            Codec::H264,
            8,
            false,
            None,
            &encoder
        ));
        assert!(cursor_blend_for(
            true,
            Compositor::Mutter,
            Codec::H264,
            8,
            false,
            None,
            &encoder
        ));
    }

    /// The no-channel session on an embedding compositor keeps the zero-CSC encode
    /// sources: no blend, whatever the backend could composite.
    #[cfg(target_os = "linux")]
    #[test]
    fn embedding_compositor_skips_the_blend_without_a_channel() {
        let encoder = crate::encode::resolve();
        for c in [
            Compositor::Kwin,
            Compositor::Wlroots,
            Compositor::Hyprland,
            Compositor::Niri,
            Compositor::Umbriel,
            Compositor::Mango,
            Compositor::Aqueous,
        ] {
            assert!(compositor_embeds_pointer(c));
            assert!(!cursor_blend_for(
                false,
                c,
                Codec::Av1,
                8,
                false,
                None,
                &encoder
            ));
            assert!(!cursor_blend_for(
                false,
                c,
                Codec::H265,
                10,
                false,
                None,
                &encoder
            ));
        }
        assert!(!compositor_embeds_pointer(Compositor::Mutter));
        assert!(!compositor_embeds_pointer(Compositor::Gamescope));
    }

    /// Native passes its cursor channel and its own depth; GameStream no channel and depth 10
    /// only with HDR. Without a channel the rule is the compositor's arm, then the encoder's.
    #[cfg(any(target_os = "linux", feature = "gamestream"))]
    #[test]
    fn the_blend_rule_takes_both_loops_arguments() {
        use pf_vdisplay::Compositor;
        let linux = cfg!(target_os = "linux");
        let encoder = crate::encode::resolve();
        for c in [Compositor::Kwin, Compositor::Mutter, Compositor::Gamescope] {
            let gamescope = c == Compositor::Gamescope;
            for hdr in [false, true] {
                let gs_depth = if hdr { 10 } else { 8 };
                let gamestream =
                    cursor_blend_for(false, c, Codec::H265, gs_depth, hdr, None, &encoder);
                let encoder_arm = c == Compositor::Mutter
                    && encoder_blends_cursor(Codec::H265, gs_depth, hdr, &encoder);
                let want = linux
                    && if gamescope {
                        gamescope_cursor_for(true, None)
                    } else {
                        encoder_arm
                    };
                assert_eq!(gamestream, want, "{c:?} hdr={hdr}");
                let native = cursor_blend_for(true, c, Codec::H265, 10, hdr, None, &encoder);
                let want = linux && (!gamescope || gamescope_cursor_for(true, None));
                assert_eq!(native, want, "{c:?} hdr={hdr}");
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gamescope_cursor_reader_matches_blend_rule() {
        let cursor_blend = cursor_blend_for(
            false,
            Compositor::Gamescope,
            Codec::H265,
            10,
            true,
            None,
            &crate::encode::resolve(),
        );
        let gamescope_cursor = gamescope_cursor_for(true, None);

        assert_eq!(cursor_blend, gamescope_cursor);
        assert_eq!(cursor_blend, gamescope_needs_host_cursor(true, None));
        assert!(!gamescope_cursor_for(false, None));
    }

    /// Studio unasked only where the GPU's own conversion writes nothing else for that colour:
    /// AMF from 8-bit SDR, a two-pair VCN (`PlatformAuto`) from SDR at either depth.
    #[test]
    fn a_gpu_that_converts_sdr_narrow_only_goes_studio_for_sdr() {
        use crate::encode::Codec::{Av1, PyroWave, H264, H265};
        use crate::encode::RgbFullRange;
        use EncoderBackend::{Amf, Nvenc, PlatformAuto, Qsv};
        let none = StudioAsk::default();
        let (full, narrow_sdr) = (
            RgbFullRange::BOTH,
            RgbFullRange {
                sdr: false,
                hdr: true,
            },
        );
        for codec in [H264, H265, Av1] {
            assert!(
                !full_range(Amf, narrow_sdr, none, codec, false, 8),
                "{codec:?}"
            );
            assert!(
                full_range(Amf, full, none, codec, false, 8),
                "a GPU that writes full"
            );
        }
        assert!(
            full_range(Amf, narrow_sdr, none, PyroWave, false, 8),
            "PyroWave: our shaders"
        );
        assert!(
            full_range(Amf, narrow_sdr, none, H265, false, 10),
            "AMF 10-bit SDR: our converter"
        );
        for depth in [8, 10] {
            assert!(
                !full_range(PlatformAuto, narrow_sdr, none, H265, false, depth),
                "a two-pair VCN converts SDR narrow at {depth} bits"
            );
        }
        for backend in [Amf, PlatformAuto] {
            assert!(
                full_range(backend, narrow_sdr, none, H265, true, 10),
                "HDR stays full: {backend:?}"
            );
        }
        for other in [Nvenc, Qsv, PlatformAuto] {
            assert!(full_range(other, full, none, H264, false, 8), "{other:?}");
        }
    }

    /// Studio range is announced only over a driver that is sure to encode it.
    #[cfg(target_os = "windows")]
    #[test]
    fn an_older_driver_gets_no_studio_ask() {
        let asked = StudioAsk {
            sdr: true,
            hdr: true,
        };
        assert_eq!(asked.under_driver(Some(10)), StudioAsk::default());
        assert_eq!(asked.under_driver(Some(11)), asked);
        assert_eq!(asked.under_driver(None), asked);
    }

    /// Each colour goes studio on every backend only where the client asked for that colour;
    /// the other stays full. PyroWave stays full.
    #[test]
    fn a_studio_ask_takes_only_its_own_colour() {
        use crate::encode::Codec::{Av1, PyroWave, H264, H265};
        use crate::encode::RgbFullRange;
        use EncoderBackend::{Amf, MediaFoundation, Nvenc, PlatformAuto, Qsv, Software};
        let sdr = StudioAsk {
            sdr: true,
            hdr: false,
        };
        let hdr = StudioAsk {
            sdr: false,
            hdr: true,
        };
        let both = StudioAsk {
            sdr: true,
            hdr: true,
        };
        for backend in [Amf, MediaFoundation, Nvenc, PlatformAuto, Qsv, Software] {
            for codec in [H264, H265, Av1] {
                for depth in [8, 10] {
                    let what = format!("{backend:?} {codec:?} {depth}");
                    assert!(
                        !full_range(backend, RgbFullRange::BOTH, sdr, codec, false, depth),
                        "SDR: {what}"
                    );
                    assert!(
                        full_range(backend, RgbFullRange::BOTH, hdr, codec, false, depth),
                        "SDR unasked: {what}"
                    );
                }
                let what = format!("{backend:?} {codec:?}");
                assert!(
                    !full_range(backend, RgbFullRange::BOTH, hdr, codec, true, 10),
                    "HDR: {what}"
                );
                assert!(
                    full_range(backend, RgbFullRange::BOTH, sdr, codec, true, 10),
                    "HDR unasked: {what}"
                );
            }
            assert!(
                full_range(backend, RgbFullRange::BOTH, both, PyroWave, false, 8),
                "PyroWave: {backend:?}"
            );
        }
    }

    /// A session's samples are its depth, HDR and 4:4:4, and its range: studio where the client
    /// asked for it, full for PyroWave whatever it asked.
    #[test]
    fn a_sessions_samples_carry_its_depth_hdr_chroma_and_range() {
        let encoder = crate::encode::resolve();
        let studio = StudioAsk {
            sdr: true,
            hdr: true,
        };
        let at = |codec, format| sample_format(&encoder, studio, codec, format);
        let hdr = at(Codec::H265, (10, true, ChromaFormat::Yuv444));
        assert_eq!((hdr.bit_depth, hdr.hdr, hdr.chroma_444), (10, true, true));
        assert!(!hdr.full_range, "studio asked");
        let sdr = at(Codec::H265, (8, false, ChromaFormat::Yuv420));
        assert_eq!((sdr.bit_depth, sdr.hdr, sdr.chroma_444), (8, false, false));
        assert!(!sdr.full_range, "studio asked");
        let wave = at(Codec::PyroWave, (8, false, ChromaFormat::Yuv420));
        assert!(wave.full_range, "PyroWave stays full");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn cursor_rules_are_disabled_on_windows() {
        let encoder = crate::encode::resolve();
        for cursor_forward in [false, true] {
            for compositor in [Compositor::Windows, Compositor::Gamescope] {
                assert!(!cursor_blend_for(
                    cursor_forward,
                    compositor,
                    Codec::H265,
                    10,
                    true,
                    None,
                    &encoder
                ));
                assert!(!gamescope_cursor_for(
                    compositor == Compositor::Gamescope,
                    None
                ));
            }
        }
    }
}
