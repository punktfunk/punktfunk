//! Linux backend selection: the `PUNKTFUNK_ENCODER` resolver, the open ladder (direct-SDK
//! NVENC, Vulkan Video, native VAAPI, PyroWave, openh264) and every capability answer that
//! must agree with it, each read off one [`Resolved`].

use super::*;
use crate::env_knobs::Knobs;
use pf_frame::PixelFormat;

pub use crate::vk_util::anv_video_encode_flag;

/// What resolution found on Linux. Each cell is filled the first time an answer needs it.
#[derive(Debug, Default)]
pub(crate) struct Probes {
    /// The backend the capability answers read ([`Resolved::linux_resolved_backend`]).
    pub(crate) backend: OnceLock<LinuxBackend>,
    /// `auto` reads VAAPI ([`linux_auto_is_vaapi`]).
    pub(crate) auto_is_vaapi: OnceLock<bool>,
    /// The direct SDK's codec list, 4:4:4 and 10-bit caps, kept only once the driver listed
    /// its codecs.
    pub(crate) nvenc: Probed<NvencFacts>,
    /// The AMD/Intel plane's 8-bit codec set ([`Resolved::probe_vaapi_codec_support`]), kept
    /// only once it finds a codec and both libva and Vulkan have answered.
    pub(crate) vaapi: Probed<CodecSupport>,
    /// What that probe found while one of the two had not answered: the answer until it runs
    /// again.
    pub(crate) vaapi_partial: Mutex<Option<CodecSupport>>,
    /// Set when the `vaapi` probe missed, so the miss warns once.
    pub(crate) vaapi_missed: OnceLock<()>,
    /// libva's 10-bit encode entrypoints, HEVC then AV1, kept once a display answered.
    pub(crate) vaapi_ten_bit: [Probed<bool>; 2],
    /// libva's 8-bit HEVC entrypoint, kept once a display answered.
    pub(crate) vaapi_hevc: Probed<bool>,
    /// The VAAPI conversion draws a pointer: 8-bit, 10-bit SDR, HDR. Kept once a display
    /// answered.
    pub(crate) vaapi_blend: [Probed<bool>; 3],
    /// Vulkan Video encode caps by [`vulkan_slot`], kept once the probe could ask.
    pub(crate) vulkan: [Probed<VulkanFacts>; 3],
    /// `PUNKTFUNK_VULKAN_RGB_DIRECT` leaves the EFC in use.
    pub(crate) rgb_direct: OnceLock<bool>,
    /// Whether the node's Vulkan device has what PyroWave's open requires, kept once a device
    /// answered.
    pub(crate) pyrowave: Probed<bool>,
    /// Set when no device answered the `pyrowave` probe, so the miss warns once.
    #[cfg(feature = "pyrowave")]
    pub(crate) pyrowave_missed: OnceLock<()>,
}

/// The direct SDK's answers. Codecs fail open (all-`false` is unanswered); the rest fail closed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NvencFacts {
    pub(crate) codecs: CodecSupport,
    pub(crate) hevc_444: bool,
    pub(crate) ten_bit: CodecSupport,
    /// The driver takes a reference out of this codec's chain (`REF_PIC_INVALIDATION`).
    pub(crate) rfi: CodecSupport,
}

/// Vulkan Video encode for one codec: an encode queue, and the profile at each depth. A device
/// can offer HEVC Main10 and still decline 10-bit AV1.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct VulkanFacts {
    pub(crate) supported: bool,
    pub(crate) eight_bit: bool,
    pub(crate) ten_bit: bool,
    /// The pairs the device's EFC converts; `None` without an EFC.
    pub(crate) efc: Option<crate::vcn_firmware::EfcPairs>,
    pub(crate) vcn: Option<VcnFirmware>,
}

/// The [`Probes::vulkan`] cell of `codec`: HEVC, AV1, then H.264.
fn vulkan_slot(codec: Codec) -> Option<usize> {
    codec_slot(codec).or((codec == Codec::H264).then_some(2))
}

/// [`Resolved::wire_caps`] on Linux: the narrowed probe `/serverinfo` advertises too, so the
/// two cannot drift. PyroWave ORs onto the H.26x set where a GPU backend's Vulkan device has what
/// its open requires; `resolve_codec` ignores the bit unless the client prefers it.
pub(crate) fn wire_caps(r: &Resolved) -> u8 {
    let pyro = if r.inputs.features.pyrowave
        && r.backend() != LinuxBackend::Software
        && r.opens_pyrowave()
    {
        punktfunk_core::quic::CODEC_PYROWAVE
    } else {
        0
    };
    codec_support_wire_mask(r.advertised_codecs()).unwrap_or(0) | pyro
}

/// [`Resolved::advertised`] on Linux: every backend answers, narrowed.
pub(crate) fn advertised(r: &Resolved) -> Option<CodecSupport> {
    Some(r.advertised_codecs())
}

/// HEVC 4:4:4 on the resolved backend: the direct SDK's `YUV444_ENCODE` cap. The native VAAPI
/// session is 4:2:0 only. `None` while the probe has not been answered.
pub(crate) fn hevc_444(r: &Resolved) -> Option<bool> {
    if !r.hdr_cuda_ok() {
        return Some(false);
    }
    r.nvenc().map(|f| f.hevc_444)
}

/// 10-bit `codec` on the resolved backend, the Encoder row honoured. AMD/Intel tries Vulkan then
/// VAAPI, so 10-bit is there if either says yes; NVIDIA asks the driver's `10BIT_ENCODE` cap;
/// software has none and asks nobody.
/// `None` while a probe the answer needs has not been answered; a yes never waits for one.
pub(crate) fn ten_bit(r: &Resolved, codec: Codec) -> Option<bool> {
    if r.zero_copy_is_vaapi() {
        if r.vulkan_10bit_available(codec) {
            return Some(true);
        }
        return match r.vaapi_ten_bit(codec) {
            Some(false) => r.vulkan_answered(codec).then_some(false),
            vaapi => vaapi,
        };
    }
    if !r.hdr_cuda_ok() {
        return Some(false);
    }
    let t = r.nvenc()?.ten_bit;
    Some(match codec {
        Codec::H265 => t.h265,
        Codec::Av1 => t.av1,
        Codec::H264 | Codec::PyroWave => false,
    })
}

/// [`Resolved::is_gpu`] on Linux.
pub(crate) fn is_gpu(r: &Resolved) -> bool {
    r.backend() != LinuxBackend::Software
}

/// Linux 4:4:4 is capture-side (portal RGB → `yuv444p`); no encoder ingests RGB for it.
pub(crate) fn ingests_rgb_444(_: &Resolved) -> bool {
    false
}

/// [`Resolved::rgb_full_range`] on Linux. Vulkan Video's EFC converts BT.709 at narrow range
/// only on a two-pair VCN; an SDR session there is planned narrow so the chip still converts.
/// `PUNKTFUNK_VULKAN_RGB_DIRECT=0` takes the EFC out, and the range goes back to the ask.
pub(crate) fn rgb_full_range(r: &Resolved, codec: Codec) -> RgbFullRange {
    let two_pairs = r.vulkan_encodes(codec)
        && r.vulkan(codec).efc == Some(crate::vcn_firmware::EfcPairs::TwoPairs)
        && r.rgb_direct();
    RgbFullRange {
        sdr: !two_pairs,
        hdr: true,
    }
}

/// [`Resolved::vcn_firmware`] on Linux: HEVC's probe names the device both codecs encode on.
pub(crate) fn vcn_firmware(r: &Resolved) -> Option<VcnFirmware> {
    r.vulkan_encodes(Codec::H265)
        .then(|| r.vulkan(Codec::H265).vcn)
        .flatten()
}

/// [`Resolved::carries_sdr10`] on Linux.
pub(crate) fn sdr10(r: &Resolved, codec: Codec) -> bool {
    // PyroWave's own CSC widens packed RGB to 10-bit (`rgb2yuv10_709.comp` / the 4:4:4
    // twin) on its private Vulkan device — the resolved H.26x backend is irrelevant.
    if codec == Codec::PyroWave {
        return r.inputs.features.pyrowave;
    }
    // Direct NVENC (HEVC + AV1) widens 8→10 from packed RGB. On AMD/Intel, Vulkan Video carries
    // HEVC Main10 and AV1 10-bit SDR (`rgb2yuv10_709.comp`) where the device offers the 10-bit
    // profile, and VAAPI carries HEVC Main10 under BT.709 as the fallback. The encoder degrades a
    // planar surface to 8-bit if some path delivers one.
    match r.backend() {
        LinuxBackend::Nvenc => r.inputs.features.nvenc,
        LinuxBackend::AmdIntel => {
            codec == Codec::H265 || (codec == Codec::Av1 && r.vulkan_10bit_available(codec))
        }
        LinuxBackend::Vulkan => {
            matches!(codec, Codec::H265 | Codec::Av1) && r.vulkan_10bit_available(codec)
        }
        _ => false,
    }
}

/// [`Resolved::anchors_a_loss`] on Linux. NVENC asks the driver's `REF_PIC_INVALIDATION` cap.
/// Vulkan Video and VAAPI place their own references, so they anchor every codec they encode;
/// software anchors none.
pub(crate) fn anchors_a_loss(r: &Resolved, codec: Codec) -> bool {
    if !r.hdr_cuda_ok() {
        return r.zero_copy_is_vaapi();
    }
    r.nvenc().is_some_and(|f| match codec {
        Codec::H264 => f.rfi.h264,
        Codec::H265 => f.rfi.h265,
        Codec::Av1 => f.rfi.av1,
        Codec::PyroWave => false,
    })
}

/// [`crate::open_video`]'s backend half: the resolver over `resolved`'s pref and `auto` answer,
/// so a CUDA frame still opens NVENC under `auto` and an unknown pref still fails here. Shared
/// dim/fps/chroma checks stay in the caller. Every backend writes and signals `p.full_range`;
/// PyroWave is only ever asked for full.
pub(crate) fn open(
    resolved: &Resolved,
    p: &OpenParams,
    knobs: &Knobs,
) -> Result<(Box<dyn Encoder>, &'static str)> {
    let OpenParams {
        codec,
        format,
        width,
        height,
        fps,
        bitrate_bps,
        cuda,
        bit_depth,
        hdr,
        chroma,
        full_range,
        ..
    } = *p;
    // Negotiated PyroWave bypasses `PUNKTFUNK_ENCODER` (that pref is a lab override).
    if codec == Codec::PyroWave {
        debug_assert!(full_range, "PyroWave converts at full range only");
        #[cfg(feature = "pyrowave")]
        {
            // Worker seam, not the encoder: GPU-priority needs `CAP_SYS_NICE`,
            // which only `punktfunk-encode-worker` may carry. See `pyrowave_remote`.
            // `hdr` is the session's BT.2020 PQ verdict — 10-bit without it is SDR.
            return pyrowave_remote::open_preferring_worker(
                &resolved.inputs.node,
                width,
                height,
                fps,
                bitrate_bps,
                chroma,
                bit_depth,
                hdr,
                knobs,
            )
            .map(|e| (e, "pyrowave"));
        }
        #[cfg(not(feature = "pyrowave"))]
        anyhow::bail!(
            "session negotiated PyroWave but this host was built without --features \
             punktfunk-host/pyrowave (the advertisement bit should not have been set)"
        );
    }
    // Default VAAPI. HEVC/AV1 open Vulkan Video first when the probe says yes, and every codec
    // does under a `vulkan` pin; a failed open falls back so the stream does not die, since the
    // advertisement counts VAAPI's codecs. Vulkan imports the dmabuf and does its own CSC.
    let open_amd_intel = |pinned: bool| -> Result<(Box<dyn Encoder>, &'static str)> {
        // Vulkan when the device probe says yes (same profile query the open makes). Gamescope
        // has no embedded cursor — CSC blend is the only pointer path. A `no` goes to VAAPI here,
        // not a failed open. Vulkan gets `bit_depth`; the rule only picks the arm.
        #[cfg(not(feature = "vulkan-encode"))]
        let _ = pinned;
        #[cfg(feature = "vulkan-encode")]
        if pinned || resolved.amd_intel_opens_vulkan(codec, bit_depth == 10, hdr) {
            match vulkan_video::VulkanVideoEncoder::open(
                &resolved.inputs.node,
                codec,
                format,
                width,
                height,
                fps,
                bitrate_bps,
                p.cursor_blend,
                bit_depth,
                hdr,
                full_range,
                p.slices,
                p.single_reference,
                knobs,
            ) {
                Ok(mut e) => {
                    e.set_min_qp(p.min_qp);
                    tracing::info!(
                        codec = ?codec,
                        min_qp = e.least_qp().unwrap_or(0),
                        "Linux Vulkan Video encode (real RFI via DPB reference slots) — \
                         set PUNKTFUNK_VULKAN_ENCODE=0 for VAAPI"
                    );
                    return Ok((Box::new(e) as Box<dyn Encoder>, "vulkan"));
                }
                Err(e) => tracing::warn!(
                    error = %format!("{e:#}"),
                    "Vulkan Video encode open failed — falling back to VAAPI"
                ),
            }
        }
        // The native session takes every capture shape, NV12 dmabufs included.
        // H.264 and HEVC; AV1 on AMD/Intel is Vulkan Video's. 10-bit SDR arrives as an 8-bit
        // surface at depth 10, or as gamescope's own P010 / packed 10-bit.
        vaapi_native::NativeVaapiEncoder::open(
            &resolved.inputs.node,
            codec,
            width,
            height,
            fps,
            bitrate_bps,
            bit_depth,
            chroma,
            hdr,
            full_range,
            p.cursor_blend && resolved.vaapi_blends(bit_depth == 10, hdr),
            p.slices,
            p.single_reference,
            knobs,
        )
        .map(|e| (Box::new(e) as Box<dyn Encoder>, "vaapi-native"))
    };
    let open_nvidia = || open_nvenc(p, knobs).map(|e| (e, "nvenc"));
    let pref = resolved.inputs.pref.as_str();
    // Same resolver the capability answers consult, so the alias table exists once.
    match resolve_linux_backend(pref, || resolved.auto_is_vaapi(), cuda) {
        Some(LinuxBackend::Nvenc) => open_nvidia(),
        Some(LinuxBackend::AmdIntel) => open_amd_intel(false),
        Some(LinuxBackend::Vulkan) => {
            #[cfg(feature = "vulkan-encode")]
            {
                // NVIDIA has no VAAPI encoder for the arm to fall back to.
                if codec == Codec::H264 && resolved.vulkan_depth(codec, false).is_none() {
                    anyhow::bail!(
                        "the vulkan encoder emits no H.264 on NVIDIA; the session negotiated \
                         H.264 (set the encoder to auto or nvenc)"
                    );
                }
                open_amd_intel(true)
            }
            #[cfg(not(feature = "vulkan-encode"))]
            {
                anyhow::bail!(
                    "PUNKTFUNK_ENCODER=vulkan requires a build with --features vulkan-encode"
                )
            }
        }
        // Explicit-only: `auto` never picks it (a dead NVIDIA driver still
        // exposes `/dev/nvidiactl` and would resolve to NVENC). H.264 + CPU RGB.
        Some(LinuxBackend::Software) => {
            if codec != Codec::H264 {
                anyhow::bail!(
                    "the software encoder emits H.264 only; the session negotiated {codec:?} \
                     (a client must advertise CODEC_H264 to reach a software host)"
                );
            }
            sw::OpenH264Encoder::open(
                format,
                width,
                height,
                fps,
                bitrate_bps,
                full_range,
                knobs,
            )
            .map(|e| (Box::new(e) as Box<dyn Encoder>, "software"))
        }
        None => anyhow::bail!(
            "unknown PUNKTFUNK_ENCODER={pref:?} — use auto (default), nvenc, vaapi, vulkan, pyrowave, or software"
        ),
    }
}

/// NVIDIA: the direct-SDK session (`--features nvenc`), which takes CUDA
/// frames zero-copy and uploads CPU frames itself. Without it there is no NVENC.
fn open_nvenc(p: &OpenParams, knobs: &Knobs) -> Result<Box<dyn Encoder>> {
    #[cfg(feature = "nvenc")]
    {
        tracing::info!(
            codec = p.codec.as_str(),
            cuda = p.cuda,
            "Linux direct-SDK NVENC"
        );
        let mut enc = nvenc_cuda::NvencCudaEncoder::open(
            p.codec,
            p.format,
            p.width,
            p.height,
            p.fps,
            p.bitrate_bps,
            p.cuda,
            p.bit_depth,
            p.hdr,
            p.chroma,
            p.cursor_blend,
            p.slices,
            p.full_range,
            knobs,
        )?;
        enc.set_single_reference(p.single_reference);
        enc.set_min_qp(p.min_qp);
        Ok(Box::new(enc) as Box<dyn Encoder>)
    }
    #[cfg(not(feature = "nvenc"))]
    {
        let _ = knobs;
        anyhow::bail!(
            "{} on NVIDIA needs the direct-SDK NVENC backend, which this build left out — \
             build with --features punktfunk-host/nvenc",
            p.codec.as_str()
        )
    }
}

/// Whether a native planar source can carry this depth and colour: 8-bit SDR is NV12, HDR is
/// P010, and so is 10-bit SDR from a producer that composites it (`sdr10_native`). Any other
/// 10-bit SDR captures 8-bit packed RGB for the BT.709 widening CSC — native NV12 cannot be a
/// P010 source there.
const fn native_planar_depth_matches(bit_depth: u8, hdr: bool, sdr10_native: bool) -> bool {
    bit_depth < 10 || hdr || sdr10_native
}

/// Whether NVENC's raw lane takes a producer's planar frame. It copies the two planes into its
/// own slot, where it blends a pointer into NV12 and scales it. P010 has neither pass.
const fn nvenc_copies_planar(p010: bool, cursor_blend: bool, reframes: bool) -> bool {
    !(p010 && (cursor_blend || reframes))
}

impl Resolved {
    /// The render node of the session GPU every encoder of this resolution opens on.
    pub fn node(&self) -> &std::path::Path {
        &self.inputs.node
    }

    /// The session GPU is Intel's, whose VA driver rounds a linear import pitch.
    pub fn on_intel(&self) -> bool {
        self.inputs.intel
    }

    /// The encoder opens off the session GPU: NVENC on CUDA device 0 while the session runs on
    /// another NVIDIA card. Its capture copies through the CPU.
    pub fn encodes_off_node(&self) -> bool {
        self.backend() == LinuxBackend::Nvenc && !super::cuda_runs_on(&self.inputs.node)
    }

    /// Whether this session can ingest a producer's own NV12 without a host pass. Both
    /// AMD/Intel lanes can: Vulkan Video imports it as its picture, the native libva session
    /// encodes it as imported. AV1 is Vulkan Video's alone there, and neither has a pass to
    /// blend a pointer into, so a `cursor_blend` session captures RGB. On NVENC so does a P010
    /// session (HDR, or gamescope's 10-bit SDR) that needs the blend or `reframes`: cuts or
    /// scales the picture ([`nvenc_copies_planar`]).
    pub fn native_nv12_ok(
        &self,
        codec: Codec,
        bit_depth: u8,
        hdr: bool,
        cursor_blend: bool,
        sdr10_native: bool,
        reframes: bool,
    ) -> bool {
        if !native_planar_depth_matches(bit_depth, hdr, sdr10_native) {
            return false;
        }
        if !self.zero_copy_is_vaapi() {
            let p010 = hdr || (bit_depth == 10 && sdr10_native);
            return nvenc_copies_planar(p010, cursor_blend, reframes)
                && codec != Codec::PyroWave
                && self.nvenc_raw_dmabuf_ok();
        }
        if cursor_blend {
            return false;
        }
        match codec {
            Codec::H264 | Codec::H265 => true,
            Codec::Av1 => {
                self.inputs.features.vulkan_encode
                    && self.inputs.vulkan_row
                    && self.vulkan_encode_available(codec)
            }
            Codec::PyroWave => false,
        }
    }

    /// May capture plan the NVENC raw-dmabuf lane? Its identity-scoped health applies the
    /// failure latch later, where the node id is known. Off without direct-SDK NVENC or on
    /// the AMD/Intel plane. pf-zerocopy keeps the box's answer, and holds off asking again
    /// while a worker has not answered, so this keeps no cell of its own.
    pub fn nvenc_raw_dmabuf_ok(&self) -> bool {
        self.hdr_cuda_ok()
            && pf_zerocopy::nvenc_raw_enabled()
            && pf_zerocopy::fused_convert_available()
    }

    /// May an HDR capture stay zero-copy on NVIDIA (packed 10-bit PQ/BT.2020 CUDA)? Only
    /// direct-SDK NVENC can: it registers `ARGB10`/`ABGR10` and CSCs in the encoder. Without it
    /// the capturer must not build the HDR importer.
    pub fn hdr_cuda_ok(&self) -> bool {
        self.inputs.features.nvenc && self.backend() == LinuxBackend::Nvenc
    }

    /// Whether the resolved backend composites [`CapturedFrame::cursor`]. Answered
    /// before capture opens: blend-capable backends take cursor-as-metadata; else
    /// the compositor must embed the pointer.
    ///
    /// `cuda_planned` is the caller's CUDA-payload prediction, which picks the backend;
    /// `ten_bit` the negotiated depth and `hdr` the colour verdict. NVENC blends any
    /// payload while its Vulkan slot device is up, the rule its `caps()` states; the slot
    /// device is predicted up. The AMD/Intel arm asks the rule the open takes, so the
    /// prediction names the encoder the session gets, and a session VAAPI serves asks its
    /// driver ([`Self::vaapi_blends`]).
    ///
    /// [`CapturedFrame::cursor`]: pf_frame::CapturedFrame::cursor
    pub fn cursor_blend_capable(
        &self,
        codec: Codec,
        cuda_planned: bool,
        ten_bit: bool,
        hdr: bool,
    ) -> bool {
        // Negotiated PyroWave is selected before the pref; its CSC composites the cursor.
        if codec == Codec::PyroWave {
            return true;
        }
        let backend =
            resolve_linux_backend(&self.inputs.pref, || self.auto_is_vaapi(), cuda_planned);
        // Compute-CSC arm (the one that blends). Probe last: it opens a Vulkan instance.
        let vulkan_csc = matches!(backend, Some(LinuxBackend::AmdIntel | LinuxBackend::Vulkan))
            && self.amd_intel_opens_vulkan(codec, ten_bit, hdr);
        // Any other AMD/Intel session is native VAAPI's, a failed `vulkan` pin included.
        let gpu_blends = vulkan_csc
            || (matches!(backend, Some(LinuxBackend::AmdIntel | LinuxBackend::Vulkan))
                && matches!(codec, Codec::H264 | Codec::H265)
                && self.vaapi_blends(ten_bit, hdr));
        cursor_blend_capable_for(backend, self.inputs.features.nvenc, gpu_blends)
    }

    /// The native VAAPI session draws a pointer at this depth and colour. `false` while no
    /// display opened to ask; it is asked again after [`RETRY_AFTER`].
    fn vaapi_blends(&self, ten_bit: bool, hdr: bool) -> bool {
        self.probes.vaapi_blend[usize::from(ten_bit) + usize::from(ten_bit && hdr)]
            .ask(|| vaapi_native::blends_pointer(&self.inputs.node, ten_bit, hdr))
            .unwrap_or(false)
    }

    /// Ask what [`Self::cursor_blend_capable`] reads on AMD and Intel, for every shape a session
    /// can have. The first question runs GPU work, so a blocking thread calls this.
    pub fn warm_cursor_blend(&self) {
        if !self.zero_copy_is_vaapi() {
            return;
        }
        self.cursor_blend_capable(Codec::H264, false, false, false);
        for (ten_bit, hdr) in [(false, false), (true, false), (true, true)] {
            self.cursor_blend_capable(Codec::H265, false, ten_bit, hdr);
        }
    }

    /// Tiled dmabuf modifiers the session's encoder lane proved it can import for
    /// the capture `fourcc` — what the gamescope producer's tiled offer narrows to.
    /// Empty means LINEAR-only. Each lane returns its own proved list: Vulkan
    /// Video answers come from the packed-usage probes, VAAPI answers from
    /// `Display::import_dmabuf` + VPP, never one lane filtered by the other.
    /// `hdr` and `full_range` are the session's: they decide whether the EFC reads the capture.
    pub fn capture_modifiers(
        &self,
        codec: Codec,
        fourcc: u32,
        bit_depth: u8,
        hdr: bool,
        full_range: bool,
    ) -> Vec<u64> {
        #[cfg(feature = "pyrowave")]
        if codec == Codec::PyroWave {
            return pyrowave_capture_modifiers(&self.inputs.node, fourcc);
        }
        // A build without PyroWave has no module to ask; advertise LINEAR.
        #[cfg(not(feature = "pyrowave"))]
        if codec == Codec::PyroWave {
            return Vec::new();
        }
        // The rule the open takes, so the capture answers come from the encoder that opens.
        #[cfg(feature = "vulkan-encode")]
        if self.amd_intel_opens_vulkan(codec, bit_depth >= 10, hdr) {
            return vulkan_video::vulkan_capture_modifiers(
                &self.inputs.node,
                codec,
                fourcc,
                bit_depth >= 10,
                hdr,
                full_range,
                self.rgb_direct(),
            );
        }
        #[cfg(not(feature = "vulkan-encode"))]
        let _ = (bit_depth, hdr, full_range);
        let node = &self.inputs.node;
        let candidates = vaapi_native::capture_candidates(node, fourcc);
        vaapi_native::vaapi_capture_modifiers(node, fourcc, &candidates)
    }

    /// What a producer's own NV12 or P010 may arrive as for this session: the whole planar
    /// offer, LINEAR (0) included, and empty when the encoder reads none of them. Intel's
    /// encoders take a tiled one, each by its own proof; every other lane keeps LINEAR.
    pub fn planar_capture_modifiers(&self, codec: Codec, bit_depth: u8, hdr: bool) -> Vec<u64> {
        let ten_bit = bit_depth >= 10;
        #[cfg(feature = "vulkan-encode")]
        if self.amd_intel_opens_vulkan(codec, ten_bit, hdr) {
            return vulkan_video::vulkan_planar_capture_modifiers(
                &self.inputs.node,
                codec,
                ten_bit,
            );
        }
        #[cfg(not(feature = "vulkan-encode"))]
        let _ = hdr;
        if !self.zero_copy_is_vaapi() || !matches!(codec, Codec::H264 | Codec::H265) {
            return vec![0];
        }
        vaapi_native::planar_capture_modifiers(&self.inputs.node, codec, ten_bit)
    }

    /// True if the backend takes raw dmabufs (Vulkan Video or VAAPI) rather than NVENC's CUDA
    /// buffers — so capture picks dmabuf passthrough vs EGL→CUDA, and the capability answers
    /// read the probes of the backend that opens. A `vulkan` pin opens Vulkan Video on NVIDIA
    /// too; software takes CPU frames. Mirrors [`crate::open_video`].
    pub fn zero_copy_is_vaapi(&self) -> bool {
        matches!(
            self.backend(),
            LinuxBackend::AmdIntel | LinuxBackend::Vulkan
        )
    }

    /// The backend every capability answer reads, resolved once.
    fn backend(&self) -> LinuxBackend {
        *self
            .probes
            .backend
            .get_or_init(|| self.linux_resolved_backend())
    }

    /// The resolver with an unknown pref answering as `auto`, and `cuda = false`: these answer
    /// pre-session questions.
    fn linux_resolved_backend(&self) -> LinuxBackend {
        resolve_linux_backend(&self.inputs.pref, || self.auto_is_vaapi(), false).unwrap_or_else(
            || {
                if self.auto_is_vaapi() {
                    LinuxBackend::AmdIntel
                } else {
                    LinuxBackend::Nvenc
                }
            },
        )
    }

    /// `auto`'s answer. A build without `nvenc` carries no NVIDIA arm at all, so it always
    /// answers VAAPI — whose Vulkan Video leg the NVIDIA driver serves too.
    fn auto_is_vaapi(&self) -> bool {
        !self.inputs.features.nvenc
            || *self
                .probes
                .auto_is_vaapi
                .get_or_init(|| linux_auto_is_vaapi(self.inputs.nvidia))
    }

    /// Whether `PUNKTFUNK_VULKAN_RGB_DIRECT` leaves the EFC in use.
    fn rgb_direct(&self) -> bool {
        *self
            .probes
            .rgb_direct
            .get_or_init(|| Knobs::rgb_direct() != Some(false))
    }

    /// The direct SDK's answers, kept once the driver listed its codecs. `None` while the probe
    /// could not ask; it runs again after [`RETRY_AFTER`].
    fn nvenc(&self) -> Option<NvencFacts> {
        self.probes.nvenc.ask(|| {
            let facts = probe_nvenc();
            let c = facts.codecs;
            (c.h264 || c.h265 || c.av1).then_some(facts)
        })
    }

    /// Whether the open's AMD/Intel arm tries Vulkan Video. The open, the cursor prediction and
    /// the capture modifiers all read it. `_hdr` decides nothing here: the depth is the rule.
    fn amd_intel_opens_vulkan(&self, codec: Codec, ten_bit: bool, _hdr: bool) -> bool {
        self.inputs.features.vulkan_encode
            && self.vulkan_depth(codec, ten_bit).is_some_and(|ten| {
                self.inputs.vulkan_row
                    && !self.intel_hevc_on_vaapi(codec, ten)
                    && self.vulkan_encode_available_at(codec, ten)
            })
    }

    /// The depth the AMD/Intel arm asks Vulkan Video for, or `None` when it goes straight to
    /// VAAPI. HEVC and AV1 take Vulkan at the negotiated depth, HDR or SDR alike: 10-bit SDR is
    /// HEVC Main10 or AV1 10-bit under BT.709 through `rgb2yuv10_709.comp`. H.264 is 8-bit.
    fn vulkan_depth(&self, codec: Codec, ten_bit: bool) -> Option<bool> {
        match codec {
            Codec::H265 | Codec::Av1 => Some(ten_bit),
            // H.264 stays on VAAPI unless the operator picked Vulkan, and never opens on NVIDIA:
            // that driver writes the IDR without the long-term mark the P frames after it name,
            // so a reader that follows the standard has no reference for them.
            Codec::H264 if self.backend() != LinuxBackend::Vulkan || self.inputs.nvidia => None,
            Codec::H264 => (!ten_bit).then_some(false),
            Codec::PyroWave => None,
        }
    }

    /// Intel's HEVC stays on VAAPI wherever libva encodes it: iHD's low-power encoder takes half
    /// ANV's time and runs an intra refresh wave, which ANV has no extension for. A `vulkan` pin
    /// opens Vulkan, so the capture answers follow it there.
    fn intel_hevc_on_vaapi(&self, codec: Codec, ten_bit: bool) -> bool {
        self.inputs.intel
            && codec == Codec::H265
            && self.backend() != LinuxBackend::Vulkan
            && self.vaapi_hevc(ten_bit) == Some(true)
    }

    /// libva's HEVC entrypoint at this depth. `None` while no display opened to ask; it runs
    /// again after [`RETRY_AFTER`].
    fn vaapi_hevc(&self, ten_bit: bool) -> Option<bool> {
        if ten_bit {
            return self.vaapi_ten_bit(Codec::H265);
        }
        self.probes
            .vaapi_hevc
            .ask(|| vaapi_native::probe_entrypoint(&self.inputs.node, Codec::H265, false))
    }

    /// Vulkan Video is built, switched on and the AMD/Intel plane's encoder for `codec`.
    fn vulkan_encodes(&self, codec: Codec) -> bool {
        self.inputs.features.vulkan_encode
            && self.inputs.vulkan_row
            && self.vulkan_depth(codec, false).is_some()
            && matches!(
                self.backend(),
                LinuxBackend::AmdIntel | LinuxBackend::Vulkan
            )
    }

    /// Vulkan Video encode caps for `codec`. The probe opens its own Vulkan instance; callers
    /// check the feature and the row first. A probe that could not ask answers "none" for this
    /// call and runs again after [`RETRY_AFTER`].
    fn vulkan(&self, codec: Codec) -> VulkanFacts {
        let Some(i) = vulkan_slot(codec) else {
            return VulkanFacts::default();
        };
        self.probes.vulkan[i]
            .ask(|| probe_vulkan_encode_caps(&self.inputs.node, codec))
            .unwrap_or_default()
    }

    /// [`Self::vulkan`] has no pending probe for `codec`: it answered, or nothing asks it.
    fn vulkan_answered(&self, codec: Codec) -> bool {
        !self.vulkan_encodes(codec)
            || vulkan_slot(codec).is_none_or(|i| self.probes.vulkan[i].get().is_some())
    }

    /// Can this GPU open a Vulkan Video encode session for `codec`? Only
    /// [`Self::native_nv12_ok`] asks (no fallback there).
    fn vulkan_encode_available(&self, codec: Codec) -> bool {
        self.vulkan(codec).supported
    }

    /// Can Vulkan Video encode `codec` at this depth on the selected GPU?
    fn vulkan_encode_available_at(&self, codec: Codec, ten_bit: bool) -> bool {
        let caps = self.vulkan(codec);
        caps.supported
            && if ten_bit {
                caps.ten_bit
            } else {
                caps.eight_bit
            }
    }

    /// Can Vulkan Video encode `codec` at 10-bit on the selected GPU, and is it enabled? Both
    /// 10-bit gates route here.
    fn vulkan_10bit_available(&self, codec: Codec) -> bool {
        self.inputs.features.vulkan_encode
            && self.inputs.vulkan_row
            && self.vulkan_depth(codec, true).is_some()
            && self.vulkan_encode_available_at(codec, true)
    }

    /// libva's 10-bit entrypoint for `codec` (HEVC Main10; nothing else). `None` while no
    /// display opened to ask; it runs again after [`RETRY_AFTER`].
    fn vaapi_ten_bit(&self, codec: Codec) -> Option<bool> {
        let Some(i) = codec_slot(codec) else {
            return Some(false);
        };
        self.probes.vaapi_ten_bit[i]
            .ask(|| vaapi_native::probe_entrypoint(&self.inputs.node, codec, true))
    }

    /// What the AMD/Intel plane can encode: the native VAAPI session for H.264 and HEVC, and
    /// Vulkan Video for what it takes here — the two arms the open tries, so nothing is advertised
    /// that would die at open. `None` while the probe finds nothing. It runs again after
    /// [`RETRY_AFTER`] until libva and Vulkan have both answered, so a codec only the silent one
    /// encodes is offered once it answers.
    fn vaapi_codec_support(&self) -> Option<CodecSupport> {
        let cell = &self.probes.vaapi_partial;
        let partial = || cell.lock().unwrap_or_else(|e| e.into_inner());
        let kept = self.probes.vaapi.ask(|| {
            let (caps, answered) = self.probe_vaapi_codec_support();
            let found = codec_found(&self.probes.vaapi_missed, "VAAPI", || caps);
            *partial() = found.filter(|_| !answered);
            found.filter(|_| answered)
        });
        kept.or_else(|| *partial())
    }

    /// The probe behind [`Self::vaapi_codec_support`], and whether every probe under it answered.
    fn probe_vaapi_codec_support(&self) -> (CodecSupport, bool) {
        // The same query the open makes, at the depth it opens with. AV1 has no
        // native VAAPI path at all, so this is the only thing that can say yes.
        let vulkan = |c| self.vulkan_encodes(c) && self.vulkan_encode_available_at(c, false);
        let node = &self.inputs.node;
        // `None` is no VA display, which HEVC's probe would not get either.
        let va = vaapi_native::probe_entrypoint(node, Codec::H264, false);
        let va_hevc = va.is_some() && vaapi_native::probe_can_encode(node, Codec::H265, false);
        let caps = CodecSupport {
            h264: va == Some(true) || vulkan(Codec::H264),
            h265: va_hevc || vulkan(Codec::H265),
            av1: vulkan(Codec::Av1),
        };
        // H.264 and HEVC may have two encoders, so a yes from either settles them.
        let answered = va.is_some()
            && (caps.h264 || self.vulkan_answered(Codec::H264))
            && (caps.h265 || self.vulkan_answered(Codec::H265))
            && self.vulkan_answered(Codec::Av1);
        if caps.h264 || caps.h265 || caps.av1 {
            if answered {
                tracing::info!(
                    h264 = caps.h264,
                    h265 = caps.h265,
                    av1 = caps.av1,
                    "VAAPI encode capabilities probed"
                );
            } else {
                self.probes.vaapi_missed.get_or_init(|| {
                    tracing::warn!(
                        h264 = caps.h264,
                        h265 = caps.h265,
                        av1 = caps.av1,
                        retry_after_secs = RETRY_AFTER.as_secs(),
                        "libva or Vulkan did not answer — offering what the other encodes and \
                         probing again later"
                    );
                });
            }
        }
        (caps, answered)
    }

    /// Whether the probe of this GPU found nothing that encodes `codec`: no VA driver, or one
    /// built without H.264, HEVC and AV1. Only the AMD/Intel plane says so. NVENC's probe also
    /// finds nothing while NVIDIA's driver starts, and PyroWave and the CPU encoder need no
    /// driver.
    pub fn lacks_encoder(&self, codec: Codec) -> bool {
        codec != Codec::PyroWave
            && self.backend() != LinuxBackend::Software
            && self.zero_copy_is_vaapi()
            && self.vaapi_codec_support().is_none()
    }

    /// Whether the session GPU's Vulkan device has what PyroWave's open requires. `false` while
    /// no device answers; it is asked again after [`RETRY_AFTER`]. A box with no GPU has no node
    /// to ask, and keeps the superset as the H.26x probes do.
    fn opens_pyrowave(&self) -> bool {
        self.inputs.node.as_os_str().is_empty()
            || self
                .probes
                .pyrowave
                .ask(|| self.probe_pyrowave())
                .unwrap_or(false)
    }

    /// [`pyrowave::probe`] on this GPU, with its verdict logged. `None` when no device answered.
    #[cfg(feature = "pyrowave")]
    fn probe_pyrowave(&self) -> Option<bool> {
        match pyrowave::probe(&self.inputs.node) {
            Ok(missing) => {
                tracing::info!(
                    offered = missing.is_empty(),
                    ?missing,
                    "PyroWave device probed"
                );
                Some(missing.is_empty())
            }
            Err(e) => {
                self.probes.pyrowave_missed.get_or_init(|| {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        retry_after_secs = RETRY_AFTER.as_secs(),
                        "no Vulkan device answered for PyroWave: not offering it, asking again later"
                    )
                });
                None
            }
        }
    }

    /// No PyroWave in this build, so no device to ask.
    #[cfg(not(feature = "pyrowave"))]
    fn probe_pyrowave(&self) -> Option<bool> {
        None
    }

    /// The codec set a Linux host may advertise: the resolved backend's probe,
    /// narrowed to what that backend can open.
    fn advertised_codecs(&self) -> CodecSupport {
        let backend = self.backend();
        let probed = match backend {
            // openh264, and it never probes.
            LinuxBackend::Software => None,
            _ if self.zero_copy_is_vaapi() => self.vaapi_codec_support(),
            // Driver GUID list, like the VAAPI arm.
            LinuxBackend::Nvenc if self.inputs.features.nvenc => self.nvenc().map(|f| f.codecs),
            _ => None,
        };
        let mut caps = narrow_to_openable(backend, probed, self.inputs.features);
        // A pin's superset, offered while no probe has answered, holds H.264 too.
        if backend == LinuxBackend::Vulkan && self.vulkan_depth(Codec::H264, false).is_none() {
            caps.h264 = false;
        }
        caps
    }
}

/// The direct SDK's answers, logged once per process. Fail-open contract: see
/// `nvenc_cuda::probe_support`. Without `nvenc` nothing is probed.
fn probe_nvenc() -> NvencFacts {
    #[cfg(feature = "nvenc")]
    {
        static LOGGED: OnceLock<()> = OnceLock::new();
        let probed = nvenc_cuda::probe_support();
        let c = probed.codecs;
        if c.h264 || c.h265 || c.av1 {
            LOGGED.get_or_init(|| {
                tracing::info!(
                    h264 = c.h264,
                    h265 = c.h265,
                    av1 = c.av1,
                    hevc_444 = probed.hevc_444,
                    "NVENC encode capabilities probed"
                );
            });
        }
        NvencFacts {
            codecs: probed.codecs,
            hevc_444: probed.hevc_444,
            ten_bit: probed.ten_bit,
            rfi: probed.rfi,
        }
    }
    #[cfg(not(feature = "nvenc"))]
    {
        let none = CodecSupport {
            h264: false,
            h265: false,
            av1: false,
        };
        NvencFacts {
            codecs: none,
            hevc_444: false,
            ten_bit: none,
            rfi: none,
        }
    }
}

/// One Vulkan Video caps probe, one log line. `None` when the probe could not ask. Without
/// `vulkan-encode` nothing is probed.
fn probe_vulkan_encode_caps(node: &std::path::Path, codec: Codec) -> Option<VulkanFacts> {
    #[cfg(feature = "vulkan-encode")]
    {
        let caps = vulkan_video::probe_encode_caps(node, codec)?;
        if caps.supported {
            tracing::info!(
                ?codec,
                eight_bit = caps.eight_bit,
                ten_bit = caps.ten_bit,
                efc = ?caps.efc,
                vcn_firmware = %caps.vcn.map(|v| v.to_string()).unwrap_or_default(),
                "Vulkan Video encode probed — producer-native NV12 capture is eligible, and a \
                 10-bit session keeps this backend (real RFI + the compute CSC's cursor blend) \
                 where the device accepts the profile"
            );
        } else {
            tracing::info!(
                ?codec,
                "Vulkan Video encode unavailable (no encode queue or no bitrate mode for this codec)"
            );
        }
        Some(VulkanFacts {
            supported: caps.supported,
            eight_bit: caps.eight_bit,
            ten_bit: caps.ten_bit,
            efc: caps.efc,
            vcn: caps.vcn,
        })
    }
    #[cfg(not(feature = "vulkan-encode"))]
    {
        let _ = (node, codec);
        Some(VulkanFacts::default())
    }
}

/// Dispatch-mirroring core of [`Resolved::cursor_blend_capable`], device-free for tests.
/// `direct_nvenc` / `gpu_blends` are the blend-capable arms, already gated.
fn cursor_blend_capable_for(
    backend: Option<LinuxBackend>,
    direct_nvenc: bool,
    gpu_blends: bool,
) -> bool {
    match backend {
        // Direct-SDK only (VkSlotBlend). A CUDA buffer and an uploaded CPU frame land in
        // the same slot, and the blend runs on the slot.
        Some(LinuxBackend::Nvenc) => direct_nvenc,
        // Vulkan's compute CSC blends at either depth, VAAPI's conversion where its driver was
        // seen to. A cursor session takes no producer NV12 and runs RGB-direct only while no
        // pointer is visible, so one of the two passes always runs.
        Some(LinuxBackend::AmdIntel) | Some(LinuxBackend::Vulkan) => gpu_blends,
        // Capturer may composite inline; the encoder does not. Report encoder truth.
        Some(LinuxBackend::Software) | None => false,
    }
}

/// The `auto` decision on a build with `nvenc`: NVENC when the session GPU is NVIDIA's and NVENC
/// runs on it (`nvidia`), else VAAPI. Resolves **`auto` only**; [`Resolved::zero_copy_is_vaapi`]
/// layers the Encoder row on top.
fn linux_auto_is_vaapi(nvidia: bool) -> bool {
    !nvidia
}

/// Resolved Linux encode backend. One alias table for the open and every capability answer.
/// Labels come from the open sites — this picks which arm runs, not what actually opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinuxBackend {
    Nvenc,
    AmdIntel,
    Vulkan,
    Software,
}

/// Pure core. `None` = unknown pref: the open bails, capability answers map it to auto.
/// `auto_is_vaapi` is lazy — `/serverinfo` polls these answers; explicit prefs must not probe.
/// `pyrowave` names a codec, not a backend: negotiation reads it, and H.26x resolves as `auto`.
fn resolve_linux_backend(
    pref: &str,
    auto_is_vaapi: impl FnOnce() -> bool,
    cuda: bool,
) -> Option<LinuxBackend> {
    Some(match pref {
        "nvenc" | "nvidia" | "cuda" => LinuxBackend::Nvenc,
        "vaapi" | "amd" | "intel" | "vaapi-native" => LinuxBackend::AmdIntel,
        "vulkan" | "vulkan-video" => LinuxBackend::Vulkan,
        "software" | "sw" | "openh264" => LinuxBackend::Software,
        // A CUDA frame can only be consumed by NVENC; else [`linux_auto_is_vaapi`].
        "auto" | "" | "pyrowave" => {
            if cuda || !auto_is_vaapi() {
                LinuxBackend::Nvenc
            } else {
                LinuxBackend::AmdIntel
            }
        }
        _ => return None,
    })
}

/// Dmabuf modifiers PyroWave's Vulkan device on `node` imports for the capture fourcc.
/// VAAPI LINEAR-only starves tiled Mutter+NVIDIA allocations.
#[cfg(feature = "pyrowave")]
pub(crate) fn pyrowave_capture_modifiers(node: &std::path::Path, fourcc: u32) -> Vec<u64> {
    pyrowave::capture_modifiers(node, fourcc)
}

/// A probe narrowed by what `backend` can open in a build with `features`. An all-`false`
/// probe means the GPU was unusable at probe time, not that it encodes nothing, so it fails
/// open to the superset — narrowing can then only take codecs away. Pure, so the ceilings are
/// testable without a GPU.
fn narrow_to_openable(
    backend: LinuxBackend,
    probed: Option<CodecSupport>,
    features: Features,
) -> CodecSupport {
    // A pin is a ceiling on the probe, never a replacement: a static set would add AV1 on GPUs
    // whose probe withholds it.
    let ceiling = match backend {
        LinuxBackend::Software => CodecSupport {
            h264: true,
            h265: false,
            av1: false,
        },
        // The resolver knows the pref is vulkan; only the build's features know it can
        // open it. Else: advertise-then-die-at-open.
        LinuxBackend::Vulkan => {
            let built = features.vulkan_encode;
            CodecSupport {
                h264: built,
                h265: built,
                av1: built,
            }
        }
        // An nvenc pin likewise: its probe arm is compiled out with the feature.
        LinuxBackend::Nvenc => {
            let built = features.nvenc;
            CodecSupport {
                h264: built,
                h265: built,
                av1: built,
            }
        }
        _ => CodecSupport {
            h264: true,
            h265: true,
            av1: true,
        },
    };
    let caps = probed
        .filter(|c| c.h264 || c.h265 || c.av1)
        .unwrap_or(ceiling);
    CodecSupport {
        h264: caps.h264 && ceiling.h264,
        h265: caps.h265 && ceiling.h265,
        av1: caps.av1 && ceiling.av1,
    }
}

/// Open the software H.264 encoder by name, bypassing the backend ladder.
///
/// [`crate::open_video`] opens the backend [`Resolved`] names from `PUNKTFUNK_ENCODER`, and
/// `auto` never picks software. The browser plane decides later and wants this encoder
/// specifically: it serves a GPU-less host, at full range. Like [`crate::open_video`], it reads
/// the env knobs once per open.
pub fn open_software_h264(
    format: PixelFormat,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u64,
) -> Result<Box<dyn Encoder>> {
    sw::OpenH264Encoder::open(
        format,
        width,
        height,
        fps,
        bitrate_bps,
        true,
        &Knobs::from_env(),
    )
    .map(|e| Box::new(e) as Box<dyn Encoder>)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A resolution of `pref` on no selected GPU, no NVIDIA, the Vulkan row on, this build.
    fn resolved(pref: &str) -> Resolved {
        Resolved::new(ResolveInputs {
            pref: pref.into(),
            gpu: String::new(),
            adapter: None,
            node: std::path::PathBuf::new(),
            vulkan_row: true,
            nvidia: false,
            intel: false,
            features: Features::BUILT,
        })
    }

    #[test]
    fn the_advertisement_never_offers_what_the_backend_cannot_open() {
        use LinuxBackend::*;
        let caps = |h264, h265, av1| CodecSupport { h264, h265, av1 };
        let built = Features::BUILT;
        let probed = caps(true, true, false);
        // A GPU probe passes through on the vendor backends.
        assert_eq!(
            (
                narrow_to_openable(AmdIntel, Some(probed), built).h264,
                narrow_to_openable(AmdIntel, Some(probed), built).av1
            ),
            (true, false)
        );
        // A vulkan pin keeps what the probe found, in a build that has the encoder.
        let opens = cfg!(feature = "vulkan-encode");
        let vulkan = narrow_to_openable(Vulkan, Some(probed), built);
        assert_eq!(
            (vulkan.h264, vulkan.h265, vulkan.av1),
            (opens, opens, false)
        );
        // An nvenc pin advertises only what this build can open.
        let nvenc = cfg!(feature = "nvenc");
        let nv = narrow_to_openable(Nvenc, None, built);
        assert_eq!((nv.h264, nv.h265, nv.av1), (nvenc, nvenc, nvenc));
        // openh264 is H.264 whatever a GPU probe says.
        let sw = narrow_to_openable(Software, Some(caps(true, true, true)), built);
        assert_eq!((sw.h264, sw.h265, sw.av1), (true, false, false));
        // An unusable probe fails open to the superset, still narrowed.
        let unprobed = narrow_to_openable(AmdIntel, None, built);
        assert!(unprobed.h264 && unprobed.h265 && unprobed.av1);
        let empty = narrow_to_openable(AmdIntel, Some(caps(false, false, false)), built);
        assert!(empty.h264 && empty.h265 && empty.av1);
    }

    #[test]
    fn cursor_blend_capability_mirrors_the_dispatch() {
        use LinuxBackend::*;
        assert!(
            cursor_blend_capable_for(Some(Nvenc), true, false),
            "a CUDA buffer or an uploaded CPU frame: both reach the slot blend"
        );
        assert!(
            !cursor_blend_capable_for(Some(Nvenc), false, false),
            "a build without the `nvenc` feature has no NVENC at all"
        );
        assert!(cursor_blend_capable_for(Some(AmdIntel), false, true));
        assert!(
            !cursor_blend_capable_for(Some(AmdIntel), false, false),
            "no Vulkan CSC arm (H.264 without a pin, PUNKTFUNK_VULKAN_ENCODE=0, unsupported \
             device), and a VA driver that does not blend"
        );
        assert!(cursor_blend_capable_for(Some(Vulkan), false, true));
        assert!(!cursor_blend_capable_for(Some(Software), true, true));
        assert!(!cursor_blend_capable_for(None, true, true));
    }

    /// HEVC and AV1 take Vulkan at either depth. H.264 takes it under a pin, never at 10 bits
    /// and never on NVIDIA.
    #[test]
    fn the_vulkan_arm_takes_each_codec_at_its_depth() {
        for (pref, h264) in [("vaapi", None), ("vulkan", Some(false))] {
            let r = Resolved::new(inputs(pref, FULL));
            for ten_bit in [false, true] {
                assert_eq!(r.vulkan_depth(Codec::H265, ten_bit), Some(ten_bit));
                assert_eq!(r.vulkan_depth(Codec::Av1, ten_bit), Some(ten_bit));
                assert_eq!(r.vulkan_depth(Codec::PyroWave, ten_bit), None);
            }
            assert_eq!(r.vulkan_depth(Codec::H264, false), h264, "{pref}");
            assert_eq!(r.vulkan_depth(Codec::H264, true), None, "{pref}");
        }
        let nvidia = Resolved::new(ResolveInputs {
            nvidia: true,
            ..inputs("vulkan", FULL)
        });
        assert_eq!(nvidia.vulkan_depth(Codec::H264, false), None);
        assert_eq!(nvidia.vulkan_depth(Codec::H265, false), Some(false));
        assert_eq!(nvidia.vulkan_depth(Codec::Av1, true), Some(true));
    }

    /// H.264 on a GPU whose Vulkan Video encodes it: the operator's `vulkan` row opens it there,
    /// and Vulkan's own pass draws the pointer. Any other row keeps VAAPI, and so does a GPU
    /// without Vulkan H.264: there the VA driver says whether the pointer is drawn.
    #[test]
    fn h264_opens_vulkan_only_where_the_operator_picked_it() {
        let h264 = Codec::H264;
        let at = |pref: &str, vulkan_encodes: bool, vaapi_blends: bool| {
            let r = Resolved::new(inputs(pref, FULL));
            r.probes.vulkan[2].fill(vulkan(vulkan_encodes, false));
            r.probes.vaapi_blend[0].fill(vaapi_blends);
            r
        };
        for (pref, vulkan_encodes) in [("vaapi", true), ("vulkan", false)] {
            for vaapi_blends in [false, true] {
                let r = at(pref, vulkan_encodes, vaapi_blends);
                assert!(!r.amd_intel_opens_vulkan(h264, false, false), "{pref}");
                let blends = r.cursor_blend_capable(h264, false, false, false);
                assert_eq!(blends, vaapi_blends, "{pref}");
            }
        }
        let pinned = at("vulkan", true, false);
        assert!(pinned.amd_intel_opens_vulkan(h264, false, false));
        assert!(pinned.cursor_blend_capable(h264, false, false, false));
        assert!(pinned.native_nv12_ok(h264, 8, false, false, false, false));
        assert!(!pinned.can_encode_10bit(h264) && !pinned.carries_sdr10(h264));
        // Nothing asks Vulkan about H.264 on another row, so no codec set waits for it.
        assert!(Resolved::new(inputs("vaapi", FULL)).vulkan_answered(h264));
    }

    /// Resolver alias table. The panicking closure is the laziness contract:
    /// an explicit pref must not run the auto probe (`/serverinfo` polls).
    #[test]
    fn linux_backend_resolver_table() {
        use LinuxBackend::*;
        let no_probe = || -> bool { panic!("explicit prefs must not run the auto probe") };
        for pref in ["nvenc", "nvidia", "cuda"] {
            assert_eq!(resolve_linux_backend(pref, no_probe, false), Some(Nvenc));
        }
        for pref in ["vaapi", "amd", "intel"] {
            assert_eq!(resolve_linux_backend(pref, no_probe, false), Some(AmdIntel));
        }
        for pref in ["vulkan", "vulkan-video"] {
            assert_eq!(resolve_linux_backend(pref, no_probe, false), Some(Vulkan));
        }
        // A PyroWave pin never forces wavelet AUs onto an H.26x session: H.26x runs as `auto`.
        assert_eq!(
            resolve_linux_backend("pyrowave", || true, false),
            Some(AmdIntel)
        );
        assert_eq!(
            resolve_linux_backend("pyrowave", || false, false),
            Some(Nvenc)
        );
        for pref in ["software", "sw", "openh264"] {
            assert_eq!(resolve_linux_backend(pref, no_probe, false), Some(Software));
        }
        assert_eq!(resolve_linux_backend("", || true, false), Some(AmdIntel));
        assert_eq!(resolve_linux_backend("auto", || false, false), Some(Nvenc));
        // CUDA is NVENC-only and short-circuits the probe (`||` order).
        assert_eq!(resolve_linux_backend("auto", no_probe, true), Some(Nvenc));
        // Unknown pref: dispatch bails; mirrors map this to auto.
        assert_eq!(resolve_linux_backend("banana", no_probe, false), None);
        // Explicit pref is never overridden by `cuda`.
        assert_eq!(
            resolve_linux_backend("vaapi", no_probe, true),
            Some(AmdIntel)
        );
    }

    /// Native-planar depth parity: 8-bit SDR (NV12), HDR (P010) and a producer's own 10-bit
    /// SDR (P010) may take the native source; any other 10-bit SDR must not — it captures
    /// 8-bit packed RGB for the widening CSC and native NV12 cannot be a P010 source.
    /// A P010 frame that needs a pointer or a scale is refused by the encoder, so it is not asked
    /// for. NV12 has both passes.
    #[test]
    fn nvenc_takes_p010_only_as_it_is() {
        for (cursor_blend, reframes) in [(false, false), (true, false), (false, true), (true, true)]
        {
            assert!(nvenc_copies_planar(false, cursor_blend, reframes), "nv12");
            assert_eq!(
                nvenc_copies_planar(true, cursor_blend, reframes),
                !cursor_blend && !reframes,
                "p010, blend {cursor_blend}, reframes {reframes}"
            );
        }
    }

    #[test]
    fn native_planar_depth_matches_excludes_widened_ten_bit_sdr() {
        assert!(native_planar_depth_matches(8, false, false));
        assert!(native_planar_depth_matches(10, true, false));
        assert!(!native_planar_depth_matches(10, false, false));
        assert!(native_planar_depth_matches(10, false, true));
    }

    fn params(codec: Codec) -> OpenParams {
        OpenParams {
            codec,
            format: PixelFormat::Bgrx,
            width: 64,
            height: 64,
            fps: 30,
            bitrate_bps: 1_000_000,
            cuda: false,
            bit_depth: 8,
            hdr: false,
            chroma: ChromaFormat::Yuv420,
            cursor_blend: false,
            slices: 4,
            single_reference: false,
            full_range: true,
            min_qp: Default::default(),
        }
    }

    /// The software open's ceiling is reported, so the host paces and shows the rate that runs.
    /// Above 60 fps that is still the session's rate, not the smaller one openh264 is given.
    #[test]
    fn the_software_ceiling_is_the_applied_bitrate() {
        let applied = |bitrate_bps, fps| {
            let p = OpenParams {
                bitrate_bps,
                fps,
                ..params(Codec::H264)
            };
            let (enc, _) = open(&resolved("software"), &p, &Knobs::from_env()).expect("open");
            enc.applied_bitrate_bps()
        };
        assert_eq!(applied(500_000_000, 60), Some(sw::BITRATE_CEIL));
        assert_eq!(applied(20_000_000, 60), Some(20_000_000));
        assert_eq!(applied(20_000_000, 120), Some(20_000_000));
    }

    /// Linux dispatch through the resolver, GPU-free via the software arm.
    #[test]
    fn open_video_backend_dispatches_software() {
        let sw = resolved("software");
        let knobs = Knobs::from_env();
        let (enc, label) =
            open(&sw, &params(Codec::H264), &knobs).expect("software arm must open GPU-free");
        assert_eq!(label, "software");
        drop(enc);
        let err = match open(&sw, &params(Codec::H265), &knobs) {
            // `expect_err` needs `Ok: Debug`; `Box<dyn Encoder>` isn't.
            Ok(_) => panic!("software emits H.264 only; an H.265 session must be refused"),
            Err(e) => e,
        };
        assert!(err.to_string().contains("H.264"), "{err:#}");
    }

    /// A `vulkan` pin the GPU can't open falls back to VAAPI rather than failing the session.
    /// Where Vulkan can't encode, the error must be VAAPI's (libva names its calls `va…`), not
    /// Vulkan's.
    #[cfg(feature = "vulkan-encode")]
    #[test]
    fn a_vulkan_pin_falls_back_to_vaapi() {
        for codec in [Codec::H264, Codec::H265] {
            match open(&resolved("vulkan"), &params(codec), &Knobs::from_env()) {
                Ok((_, label)) => assert!(matches!(label, "vulkan" | "vaapi-native"), "{label}"),
                Err(e) => {
                    let msg = format!("{e:#}");
                    let vaapi =
                        msg.contains("libva") || msg.contains("VAAPI") || msg.starts_with("va");
                    assert!(vaapi, "{codec:?}: {msg}");
                }
            }
        }
    }

    /// `auto` on an AMD/Intel box opens the native VAAPI session.
    #[test]
    #[ignore = "needs a real VAAPI device"]
    fn auto_opens_the_native_vaapi_session() {
        let p = OpenParams {
            format: PixelFormat::Bgra,
            width: 320,
            height: 240,
            fps: 60,
            bitrate_bps: 2_000_000,
            ..params(Codec::H264)
        };
        let auto = Resolved::new(ResolveInputs {
            pref: "auto".into(),
            ..ResolveInputs::on(pf_gpu::session::box_gpu().as_ref())
        });
        let (enc, backend) = open(&auto, &p, &Knobs::from_env()).expect("open");
        assert_eq!(backend, "vaapi-native");
        assert!(enc.caps().supports_rfi && auto.anchors_a_loss(p.codec));
    }

    /// The bytes of half a second with more rate than it needs, and the encoder that opened.
    /// `PUNKTFUNK_ENCODER` and `PUNKTFUNK_RENDER_NODE` pick it.
    fn easy_stream(
        codec: Codec,
        bit_depth: u8,
        hdr: bool,
        min_qp: crate::MinQp,
    ) -> (usize, &'static str) {
        use pf_frame::{CapturedFrame, FramePayload};
        let resolved = Resolved::new(ResolveInputs::current());
        let p = OpenParams {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_bps: 400_000_000,
            bit_depth,
            hdr,
            format: if hdr {
                PixelFormat::X2Rgb10
            } else {
                PixelFormat::Bgrx
            },
            min_qp,
            ..params(codec)
        };
        let (mut enc, backend) = open(&resolved, &p, &Knobs::from_env()).expect("open");
        let mut total = 0;
        for i in 0..30 {
            let mut picture = crate::smoke_pattern::scroll_pattern(1280, 720, i as usize);
            if hdr {
                for px in picture.chunks_exact_mut(4) {
                    let [b, g, r] = [px[0], px[1], px[2]].map(u32::from);
                    px.copy_from_slice(&(r << 22 | g << 12 | b << 2).to_le_bytes());
                }
            }
            let frame = CapturedFrame {
                provenance: Default::default(),
                width: p.width,
                height: p.height,
                pts_ns: u64::from(i) * 16_666_667,
                format: p.format,
                payload: FramePayload::Cpu(picture),
                cursor: None,
            };
            enc.submit_indexed(&frame, i).expect("submit");
            if i == 29 {
                enc.flush().expect("flush");
            }
            while let Some(au) = enc.poll().expect("poll") {
                total += au.data.len();
            }
        }
        (total, backend)
    }

    /// The minimum QP reaches the encoder that opened: a stream with more rate than it needs gets
    /// smaller at Auto, where Auto has a number, and smaller again at 24. VAAPI takes none.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC, or an AMD GPU"]
    fn a_minimum_qp_shrinks_an_easy_stream() {
        use crate::MinQp;
        for (codec, depth, hdr, nvenc, amd) in [
            (Codec::H264, 8, false, 7, 0),
            (Codec::H265, 8, false, 5, 0),
            (Codec::H265, 10, false, 14, 14),
            (Codec::H265, 10, true, 8, 8),
        ] {
            let (off, backend) = easy_stream(codec, depth, hdr, MinQp::Off);
            let least = if backend == "nvenc" { nvenc } else { amd };
            let [auto, at_least, at_24] = [MinQp::Auto, MinQp::At(least), MinQp::At(24)]
                .map(|min_qp| easy_stream(codec, depth, hdr, min_qp).0);
            let what = format!("{backend} {codec:?} {depth}-bit, HDR {hdr}");
            eprintln!("{what}: off {off}, auto {auto}, {least} {at_least}, 24 {at_24} bytes");
            assert_eq!(auto, at_least, "{what}");
            if backend == "vaapi-native" {
                assert_eq!(at_24, off, "{what}");
            } else {
                assert_eq!(auto < off, least > 0, "{what}");
                assert!(at_24 < auto, "{what}");
            }
        }
    }

    /// NVENC holds AV1 at AV1's own minimum in 10-bit alone, whatever number the other codecs
    /// were given. HDR has the lower one, so its stream is the larger.
    #[test]
    #[ignore = "needs an NVIDIA GPU that encodes AV1"]
    fn nvenc_av1_keeps_its_own_minimum() {
        use crate::MinQp;
        let [_, sdr, pq] = [(8, false), (10, false), (10, true)].map(|(depth, hdr)| {
            let [(off, backend), (auto, _), (at_24, _)] = [MinQp::Off, MinQp::Auto, MinQp::At(24)]
                .map(|min_qp| easy_stream(Codec::Av1, depth, hdr, min_qp));
            let what = format!("{depth}-bit, HDR {hdr}");
            eprintln!("{backend} AV1 {what}: off {off}, auto {auto}, 24 {at_24} bytes");
            assert_eq!((backend, auto), ("nvenc", at_24));
            assert_eq!(auto < off, depth == 10, "{what}");
            auto
        });
        assert!(pq > sdr * 5 / 4, "SDR {sdr}, HDR {pq} bytes");
    }

    /// A `vulkan` pin on an NVIDIA GPU offers HEVC and AV1, whose sessions open there and
    /// encode, and refuses an H.264 session by the pin's name.
    #[test]
    #[cfg(feature = "vulkan-encode")]
    #[ignore = "needs an NVIDIA GPU whose Vulkan Video encodes HEVC and AV1"]
    fn a_vulkan_pin_on_an_nvidia_gpu_encodes_all_it_offers() {
        use pf_frame::{CapturedFrame, FramePayload};
        use punktfunk_core::quic::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
        let pinned = Resolved::new(ResolveInputs {
            pref: "vulkan".into(),
            ..ResolveInputs::on(pf_gpu::session::box_gpu().as_ref())
        });
        let gpu = &pinned.inputs.gpu;
        assert!(pinned.inputs.nvidia, "wants an NVIDIA GPU, got {gpu}");
        let codecs = CODEC_H264 | CODEC_HEVC | CODEC_AV1;
        assert_eq!(pinned.wire_caps() & codecs, CODEC_HEVC | CODEC_AV1);
        let session = |codec| OpenParams {
            width: 640,
            height: 384,
            fps: 60,
            bitrate_bps: 5_000_000,
            ..params(codec)
        };
        for codec in [Codec::H265, Codec::Av1] {
            let p = session(codec);
            let (mut enc, backend) = open(&pinned, &p, &Knobs::from_env()).expect("open");
            assert_eq!(backend, "vulkan");
            let mut keyframes = Vec::new();
            for i in 0..8 {
                let picture = crate::smoke_pattern::scroll_pattern(640, 384, i as usize);
                let frame = CapturedFrame {
                    provenance: Default::default(),
                    width: p.width,
                    height: p.height,
                    pts_ns: u64::from(i) * 16_666_667,
                    format: p.format,
                    payload: FramePayload::Cpu(picture),
                    cursor: None,
                };
                enc.submit_indexed(&frame, i).expect("submit");
                if i == 7 {
                    enc.flush().expect("flush");
                }
                while let Some(au) = enc.poll().expect("poll") {
                    assert!(!au.data.is_empty());
                    keyframes.push(au.keyframe);
                }
            }
            assert_eq!(keyframes, [0, 1, 2, 3, 4, 5, 6, 7].map(|i| i == 0));
        }
        let refused = open(&pinned, &session(Codec::H264), &Knobs::from_env());
        let why = refused.err().expect("no H.264 on this GPU").to_string();
        assert!(
            why.starts_with("the vulkan encoder emits no H.264 on NVIDIA"),
            "{why}"
        );
    }

    // The resolution table: hand-filled cells, no GPU, no config.

    const ALL: CodecSupport = CodecSupport {
        h264: true,
        h265: true,
        av1: true,
    };

    /// Every encode feature on, so a row can turn one off.
    const FULL: Features = Features {
        nvenc: true,
        vulkan_encode: true,
        pyrowave: true,
        qsv: false,
    };

    fn inputs(pref: &str, features: Features) -> ResolveInputs {
        ResolveInputs {
            pref: pref.into(),
            gpu: "card0".into(),
            adapter: None,
            node: std::path::PathBuf::new(),
            vulkan_row: true,
            nvidia: false,
            intel: false,
            features,
        }
    }

    fn fill<T: std::fmt::Debug>(cell: &OnceLock<T>, v: T) {
        cell.set(v).expect("a row fills each cell once");
    }

    fn vulkan(eight_bit: bool, ten_bit: bool) -> VulkanFacts {
        VulkanFacts {
            supported: eight_bit || ten_bit,
            eight_bit,
            ten_bit,
            ..VulkanFacts::default()
        }
    }

    fn nvenc(hevc_444: bool, ten_bit: bool) -> NvencFacts {
        NvencFacts {
            codecs: ALL,
            hevc_444,
            ten_bit: CodecSupport {
                h264: false,
                h265: ten_bit,
                av1: ten_bit,
            },
            rfi: CodecSupport { av1: false, ..ALL },
        }
    }

    /// `/serverinfo` polls with the Encoder row as set: an explicit pref answers every question
    /// without the `auto` probe, even on a box with NVIDIA's nodes.
    #[test]
    fn an_explicit_pref_never_runs_the_auto_probe() {
        for pref in ["vaapi", "nvenc"] {
            let r = Resolved::new(ResolveInputs {
                nvidia: true,
                ..inputs(pref, FULL)
            });
            r.probes.vaapi.fill(ALL);
            r.probes.nvenc.fill(nvenc(false, false));
            let _ = (r.wire_caps(), r.is_gpu(), r.zero_copy_is_vaapi());
            assert!(r.probes.auto_is_vaapi.get().is_none(), "{pref}");
        }
        let vaapi_on_nvidia = Resolved::new(ResolveInputs {
            nvidia: true,
            ..inputs("vaapi", FULL)
        });
        assert!(vaapi_on_nvidia.zero_copy_is_vaapi() && !vaapi_on_nvidia.hdr_cuda_ok());
    }

    /// `auto` takes NVENC where NVIDIA drives it, and only in a build with the direct SDK; a
    /// build without it never asks.
    #[test]
    fn auto_takes_nvenc_only_with_the_direct_sdk() {
        let nvidia = Resolved::new(inputs("auto", FULL));
        fill(&nvidia.probes.auto_is_vaapi, false);
        assert!(!nvidia.zero_copy_is_vaapi() && nvidia.hdr_cuda_ok());
        let amd = Resolved::new(inputs("auto", FULL));
        fill(&amd.probes.auto_is_vaapi, true);
        assert!(amd.zero_copy_is_vaapi());
        let no_sdk = Resolved::new(inputs(
            "auto",
            Features {
                nvenc: false,
                ..FULL
            },
        ));
        assert!(no_sdk.zero_copy_is_vaapi() && !no_sdk.hdr_cuda_ok());
        assert!(no_sdk.probes.auto_is_vaapi.get().is_none());
    }

    /// An unknown pref answers as `auto` for the advertisement and still fails at open.
    #[test]
    fn an_unknown_pref_answers_auto_and_fails_the_open() {
        let r = Resolved::new(inputs("banana", FULL));
        fill(&r.probes.auto_is_vaapi, true);
        assert!(r.zero_copy_is_vaapi() && r.is_gpu());
        let err = match open(&r, &params(Codec::H264), &Knobs::from_env()) {
            Ok(_) => panic!("an unknown pref must not open"),
            Err(e) => e,
        };
        assert!(
            err.to_string().contains("unknown PUNKTFUNK_ENCODER"),
            "{err:#}"
        );
    }

    /// A pin advertises only what this build can open: no H.26x for a `vulkan` pin without
    /// Vulkan Video, nothing for an `nvenc` pin without the direct SDK.
    #[test]
    fn a_pin_advertises_only_what_the_build_opens() {
        let codecs = punktfunk_core::quic::CODEC_H264
            | punktfunk_core::quic::CODEC_HEVC
            | punktfunk_core::quic::CODEC_AV1;
        let vulkan_pin = Resolved::new(inputs(
            "vulkan",
            Features {
                vulkan_encode: false,
                ..FULL
            },
        ));
        fill(&vulkan_pin.probes.auto_is_vaapi, true);
        vulkan_pin.probes.vaapi.fill(ALL);
        assert_eq!(vulkan_pin.wire_caps() & codecs, 0);
        let nvenc_pin = Resolved::new(inputs(
            "nvenc",
            Features {
                nvenc: false,
                pyrowave: false,
                ..FULL
            },
        ));
        assert_eq!(nvenc_pin.wire_caps(), 0);
        let with_pyrowave = Resolved::new(inputs(
            "nvenc",
            Features {
                nvenc: false,
                ..FULL
            },
        ));
        assert_eq!(
            with_pyrowave.wire_caps(),
            punktfunk_core::quic::CODEC_PYROWAVE
        );
    }

    /// A `vulkan` pin on NVIDIA answers from Vulkan Video, which opens there, not from NVENC:
    /// no 4:4:4, the codecs and the depth its own probe found, dmabufs instead of CUDA. H.264
    /// is left out, whether its probe says yes or no probe has answered.
    #[test]
    fn a_vulkan_pin_on_nvidia_answers_from_vulkan() {
        use punktfunk_core::quic::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
        let r = Resolved::new(ResolveInputs {
            nvidia: true,
            ..inputs("vulkan", FULL)
        });
        r.probes.nvenc.fill(nvenc(true, true));
        r.probes.vulkan[0].fill(vulkan(true, false));
        r.probes.vulkan[1].fill(vulkan(false, false));
        r.probes.vulkan[2].fill(vulkan(true, false));
        r.probes.vaapi_ten_bit[0].fill(false);
        let codecs = CODEC_H264 | CODEC_HEVC | CODEC_AV1;
        assert_eq!(r.wire_caps() & codecs, CODEC_HEVC);
        assert!(!r.can_encode_444(Codec::H265));
        assert!(!r.can_encode_10bit(Codec::H265) && !r.can_encode_10bit(Codec::Av1));
        assert!(r.zero_copy_is_vaapi() && !r.hdr_cuda_ok() && !r.nvenc_raw_dmabuf_ok());
        let unanswered = Resolved::new(ResolveInputs {
            nvidia: true,
            ..inputs("vulkan", FULL)
        });
        unanswered.probes.vaapi.miss();
        assert_eq!(unanswered.wire_caps() & codecs, CODEC_HEVC | CODEC_AV1);
    }

    /// PyroWave is offered where the GPU's Vulkan device has what the open requires. A device
    /// that lacks some of it, or none that answers, leaves the H.26x set alone.
    #[test]
    fn pyrowave_is_offered_only_where_its_device_opens() {
        let caps = |answer: Option<bool>| {
            let r = Resolved::new(ResolveInputs {
                node: "/dev/dri/renderD128".into(),
                ..inputs("vaapi", FULL)
            });
            r.probes.vaapi.fill(ALL);
            match answer {
                Some(opens) => r.probes.pyrowave.fill(opens),
                None => r.probes.pyrowave.miss(),
            }
            r.wire_caps()
        };
        let h26x = punktfunk_core::quic::CODEC_H264
            | punktfunk_core::quic::CODEC_HEVC
            | punktfunk_core::quic::CODEC_AV1;
        let with_pyrowave = h26x | punktfunk_core::quic::CODEC_PYROWAVE;
        assert_eq!(caps(Some(true)), with_pyrowave);
        assert_eq!(caps(Some(false)), h26x);
        assert_eq!(caps(None), h26x);
    }

    /// A `software` pin is H.264 on the CPU, and never offers PyroWave. No answer comes from the
    /// box's GPU, whichever it is, so none waits on a probe of it.
    #[test]
    fn a_software_pin_is_h264_on_the_cpu() {
        for nvidia in [true, false] {
            let r = Resolved::new(ResolveInputs {
                nvidia,
                ..inputs("software", FULL)
            });
            r.probes.nvenc.fill(nvenc(true, true));
            r.probes.vulkan[0].fill(vulkan(true, true));
            r.probes.vulkan[1].fill(vulkan(true, true));
            assert_eq!(r.wire_caps(), punktfunk_core::quic::CODEC_H264);
            assert!(!r.is_gpu());
            assert!(!r.can_encode_444(Codec::H265) && !r.can_encode_10bit(Codec::H265));
            assert!(!r.can_encode_10bit(Codec::Av1));
            assert!(!r.zero_copy_is_vaapi() && !r.hdr_cuda_ok() && !r.nvenc_raw_dmabuf_ok());
            assert!(!r.native_nv12_ok(Codec::H264, 8, false, false, false, false));
            assert!(r.probes.auto_is_vaapi.get().is_none());
        }
    }

    /// Which sessions get an anchor for a loss, codec by codec: what the driver says for NVENC,
    /// every codec on the AMD/Intel plane, none on software or for PyroWave. A probe that could
    /// not ask says no, and so does a build without the direct SDK.
    #[test]
    fn a_loss_is_anchored_by_the_backend_that_opens() {
        let anchors = |r: &Resolved| {
            [Codec::H264, Codec::H265, Codec::Av1, Codec::PyroWave].map(|c| r.anchors_a_loss(c))
        };
        let nv = Resolved::new(inputs("nvenc", FULL));
        nv.probes.nvenc.fill(nvenc(false, false));
        assert_eq!(anchors(&nv), [true, true, false, false]);
        let unasked = Resolved::new(inputs("nvenc", FULL));
        unasked.probes.nvenc.miss();
        assert_eq!(anchors(&unasked), [false; 4]);
        let no_sdk = Features {
            nvenc: false,
            ..FULL
        };
        assert_eq!(anchors(&Resolved::new(inputs("nvenc", no_sdk))), [false; 4]);
        for pref in ["vaapi", "vulkan"] {
            let r = Resolved::new(inputs(pref, FULL));
            assert_eq!(anchors(&r), [true, true, true, false], "{pref}");
        }
        assert_eq!(
            anchors(&Resolved::new(inputs("software", FULL))),
            [false; 4]
        );
    }

    /// Two-pair VCN converts BT.709 at studio range only, so an SDR session there is planned
    /// studio, unless the operator took the EFC out.
    #[test]
    fn a_two_pair_vcn_plans_studio_sdr_while_the_efc_converts() {
        for (rgb_direct, sdr) in [(true, false), (false, true)] {
            let r = Resolved::new(inputs("vaapi", FULL));
            r.probes.vulkan[0].fill(VulkanFacts {
                efc: Some(crate::vcn_firmware::EfcPairs::TwoPairs),
                ..vulkan(true, true)
            });
            fill(&r.probes.rgb_direct, rgb_direct);
            let range = r.rgb_full_range(Codec::H265);
            assert_eq!((range.sdr, range.hdr), (sdr, true), "{rgb_direct}");
        }
    }

    /// Only a VA probe that found no codec says a GPU has no encoder, and never for PyroWave.
    #[test]
    fn only_a_va_probe_that_found_nothing_says_no_encoder() {
        let bare = Resolved::new(inputs("auto", FULL));
        bare.probes.vaapi.miss();
        assert!(bare.lacks_encoder(Codec::H265));
        assert!(!bare.lacks_encoder(Codec::PyroWave));
        let encodes = Resolved::new(inputs("auto", FULL));
        encodes.probes.vaapi.fill(ALL);
        assert!(!encodes.lacks_encoder(Codec::H265));
        // NVENC's probe got no answer: NVIDIA's driver may still be starting.
        let nv = Resolved::new(ResolveInputs {
            nvidia: true,
            ..inputs("auto", FULL)
        });
        nv.probes.nvenc.miss();
        assert!(!nv.lacks_encoder(Codec::H265));
        assert!(!Resolved::new(inputs("software", FULL)).lacks_encoder(Codec::H264));
    }

    /// The Encoder row keys the resolution: a 4:4:4 verdict probed under `nvenc` never answers
    /// for `vaapi` on the same GPU.
    #[test]
    fn an_encoder_row_flip_resolves_afresh() {
        let cache = Mutex::new(HashMap::new());
        let nv = resolve_in(&cache, inputs("nvenc", FULL));
        nv.probes.nvenc.fill(nvenc(true, true));
        assert!(nv.can_encode_444(Codec::H265));
        let va = resolve_in(&cache, inputs("vaapi", FULL));
        assert!(!Arc::ptr_eq(&nv, &va));
        assert!(!va.can_encode_444(Codec::H265));
        assert!(Arc::ptr_eq(&nv, &resolve_in(&cache, inputs("nvenc", FULL))));
    }

    /// The Vulkan row decides what AMD/Intel opens: with it HEVC 10-bit and AV1 native NV12
    /// come from Vulkan Video, without it libva answers alone.
    #[test]
    fn the_vulkan_row_decides_the_amd_answers() {
        let cache = Mutex::new(HashMap::new());
        let on = resolve_in(&cache, inputs("vaapi", FULL));
        let off = resolve_in(
            &cache,
            ResolveInputs {
                vulkan_row: false,
                ..inputs("vaapi", FULL)
            },
        );
        assert!(!Arc::ptr_eq(&on, &off));
        for r in [&on, &off] {
            r.probes.vulkan[0].fill(vulkan(true, true));
            r.probes.vulkan[1].fill(vulkan(true, false));
            r.probes.vaapi_ten_bit[0].fill(false);
        }
        assert!(on.can_encode_10bit(Codec::H265) && !off.can_encode_10bit(Codec::H265));
        assert!(on.native_nv12_ok(Codec::Av1, 8, false, false, false, false));
        assert!(!off.native_nv12_ok(Codec::Av1, 8, false, false, false, false));
        assert!(off.native_nv12_ok(Codec::H265, 8, false, false, false, false));
    }

    /// Intel's HEVC opens VAAPI at the depth libva encodes it; AV1, an Intel node without libva's
    /// HEVC, a `vulkan` pin and AMD keep Vulkan Video.
    #[test]
    fn intel_hevc_opens_vaapi_where_libva_encodes_it() {
        let cache = Mutex::new(HashMap::new());
        let at_pref = |pref: &str, intel: bool, va_8: bool, va_10: bool| {
            let r = resolve_in(
                &cache,
                ResolveInputs {
                    intel,
                    gpu: format!("{intel}{va_8}{va_10}"),
                    ..inputs(pref, FULL)
                },
            );
            r.probes.vulkan[0].fill(vulkan(true, true));
            r.probes.vulkan[1].fill(vulkan(true, true));
            r.probes.vaapi_hevc.fill(va_8);
            r.probes.vaapi_ten_bit[0].fill(va_10);
            r
        };
        let at = |intel, va_8, va_10| at_pref("vaapi", intel, va_8, va_10);
        let intel = at(true, true, true);
        assert!(!intel.amd_intel_opens_vulkan(Codec::H265, false, false));
        assert!(!intel.amd_intel_opens_vulkan(Codec::H265, true, true));
        assert!(intel.amd_intel_opens_vulkan(Codec::Av1, false, false));
        let intel_8bit_va = at(true, true, false);
        assert!(!intel_8bit_va.amd_intel_opens_vulkan(Codec::H265, false, false));
        assert!(intel_8bit_va.amd_intel_opens_vulkan(Codec::H265, true, false));
        let intel_no_va = at(true, false, false);
        assert!(intel_no_va.amd_intel_opens_vulkan(Codec::H265, false, false));
        let amd = at(false, true, true);
        assert!(amd.amd_intel_opens_vulkan(Codec::H265, false, false));
        let pinned = at_pref("vulkan", true, true, true);
        assert!(pinned.amd_intel_opens_vulkan(Codec::H265, false, false));
    }

    /// A session VAAPI serves draws a pointer where its driver was seen to, per depth and colour:
    /// H.264, and HEVC under a `vulkan` pin whose GPU has no Vulkan encode. AV1 has no VAAPI
    /// session, and NVENC's answer asks neither.
    #[test]
    fn a_vaapi_session_blends_where_its_driver_does() {
        let at = |pref: &str, vulkan_encodes: bool, blends: [bool; 3]| {
            let r = Resolved::new(inputs(pref, FULL));
            for cell in &r.probes.vulkan {
                cell.fill(vulkan(vulkan_encodes, vulkan_encodes));
            }
            for (cell, blends) in r.probes.vaapi_blend.iter().zip(blends) {
                cell.fill(blends);
            }
            move |codec, ten_bit, hdr| r.cursor_blend_capable(codec, false, ten_bit, hdr)
        };
        let yes = at("vaapi", false, [true, true, false]);
        assert!(yes(Codec::H264, false, false) && yes(Codec::H265, false, false));
        assert!(yes(Codec::H265, true, false) && !yes(Codec::H265, true, true));
        assert!(!yes(Codec::Av1, false, false));
        let box_drawn = at("vaapi", true, [false; 3]);
        assert!(!box_drawn(Codec::H264, false, false));
        assert!(
            box_drawn(Codec::H265, true, true),
            "Vulkan opens and blends"
        );
        let fell_back = at("vulkan", false, [true; 3]);
        assert!(fell_back(Codec::H265, false, false));
        let nvenc = Resolved::new(inputs("nvenc", FULL));
        nvenc.warm_cursor_blend();
        assert!(nvenc.cursor_blend_capable(Codec::H264, true, false, false));
        assert!(nvenc.probes.vaapi_blend.iter().all(|c| c.get().is_none()));
    }

    /// A codec set found while Vulkan or libva had not answered is not kept: AV1 joins it once
    /// Vulkan answers. The empty node opens no VA display on any box.
    #[test]
    fn a_silent_probe_does_not_pin_a_narrowed_codec_set() {
        let av1 = punktfunk_core::quic::CODEC_AV1;
        let hevc = punktfunk_core::quic::CODEC_HEVC;
        let r = Resolved::new(inputs("vaapi", FULL));
        r.probes.vulkan[0].fill(vulkan(true, true));
        r.probes.vulkan[1].miss();
        assert_eq!(r.wire_caps() & (av1 | hevc), hevc);
        assert!(r.probes.vaapi.get().is_none(), "a partial set is not kept");
        r.probes.vulkan[1].fill(vulkan(true, true));
        assert_eq!(r.wire_caps() & (av1 | hevc), hevc, "held inside the window");
        assert!(!r.lacks_encoder(Codec::H265));
        r.probes.vaapi.expire();
        assert_eq!(r.wire_caps() & (av1 | hevc), av1 | hevc);
    }

    /// A box whose Vulkan lists no device for the GPU has not answered: once the driver is up,
    /// AV1 is offered without a restart. No device owns the empty node, on any box.
    #[cfg(feature = "vulkan-encode")]
    #[test]
    fn a_gpu_missing_from_vulkan_is_asked_again() {
        let r = Resolved::new(inputs("vaapi", FULL));
        assert!(!r.can_encode_10bit(Codec::Av1));
        assert!(!r.vulkan_answered(Codec::Av1));
        r.probes.vulkan[1].fill(vulkan(true, true));
        assert!(r.can_encode_10bit(Codec::Av1));
        assert_ne!(r.wire_caps() & punktfunk_core::quic::CODEC_AV1, 0);
    }

    /// Which backend writes 10-bit from an 8-bit SDR surface.
    #[test]
    fn the_sdr10_carry_follows_the_backend() {
        let amd = Resolved::new(inputs("vaapi", FULL));
        amd.probes.vulkan[1].fill(vulkan(true, false));
        assert!(amd.carries_sdr10(Codec::H265));
        assert!(
            !amd.carries_sdr10(Codec::Av1),
            "AV1 needs Vulkan's 10-bit profile"
        );
        let amd_av1 = Resolved::new(inputs("vaapi", FULL));
        amd_av1.probes.vulkan[1].fill(vulkan(true, true));
        assert!(amd_av1.carries_sdr10(Codec::Av1));
        assert!(Resolved::new(inputs("nvenc", FULL)).carries_sdr10(Codec::H265));
        let no_sdk = Features {
            nvenc: false,
            ..FULL
        };
        assert!(!Resolved::new(inputs("nvenc", no_sdk)).carries_sdr10(Codec::H265));
        let vulkan_pin = Resolved::new(inputs("vulkan", FULL));
        vulkan_pin.probes.vulkan[0].fill(vulkan(true, true));
        assert!(vulkan_pin.carries_sdr10(Codec::H265) && !vulkan_pin.carries_sdr10(Codec::H264));
        assert!(!Resolved::new(inputs("software", FULL)).carries_sdr10(Codec::H265));
        assert!(Resolved::new(inputs("software", FULL)).carries_sdr10(Codec::PyroWave));
        let no_pyrowave = Features {
            pyrowave: false,
            ..FULL
        };
        assert!(!Resolved::new(inputs("software", no_pyrowave)).carries_sdr10(Codec::PyroWave));
    }

    /// A direct-SDK probe that found no codec keeps neither its facts nor the verdicts read off
    /// them, so a driver that was not up on the first ask is asked again later.
    #[test]
    fn an_unanswered_nvenc_probe_is_asked_again() {
        let r = Resolved::new(inputs("nvenc", FULL));
        if r.nvenc().is_some() {
            return; // A driver answered here: nothing unanswered to show.
        }
        assert!(r.probes.nvenc.get().is_none());
        assert!(!r.can_encode_444(Codec::H265) && !r.can_encode_10bit(Codec::H265));
        assert!(r.hevc_444.get().is_none() && r.ten_bit[0].get().is_none());
        r.probes.nvenc.fill(nvenc(true, true));
        assert!(r.can_encode_444(Codec::H265) && r.can_encode_10bit(Codec::H265));
    }

    /// 4:4:4 is NVENC's cap on HEVC, PyroWave's always, nobody's on H.264 or AMD/Intel.
    #[test]
    fn the_444_verdict_follows_the_backend() {
        let nv = Resolved::new(inputs("nvenc", FULL));
        nv.probes.nvenc.fill(nvenc(true, false));
        assert!(nv.can_encode_444(Codec::H265) && !nv.can_encode_444(Codec::H264));
        assert!(nv.can_encode_444(Codec::PyroWave));
        let no_cap = Resolved::new(inputs("nvenc", FULL));
        no_cap.probes.nvenc.fill(nvenc(false, false));
        assert!(!no_cap.can_encode_444(Codec::H265));
        let no_sdk = Features {
            nvenc: false,
            ..FULL
        };
        assert!(!Resolved::new(inputs("nvenc", no_sdk)).can_encode_444(Codec::H265));
        assert!(!Resolved::new(inputs("vaapi", FULL)).can_encode_444(Codec::H265));
    }
}
