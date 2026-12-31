//! Vulkan Video H.264, HEVC and AV1 encoder (`VK_KHR_video_encode_h264` / `_h265` / `_av1`) with
//! app-owned DPB reference-frame invalidation. Loss recovery is a P-frame that re-references a
//! known-good older slot (no IDR): H.264 names it as a long-term picture, HEVC keeps it in an
//! explicit short-term RPS, AV1 has `ref_frame_idx` plus `primary_ref_frame = NONE` (breaks the
//! CDF chain).
//!
//! Capture is packed RGB (dmabuf/CPU) or a producer's NV12/P010. RGB is imported and converted by
//! the on-GPU compute CSC, or by the VCN's EFC (`RgbDirect`); planar is imported as the encode
//! source. The CSC writes 8-bit BT.709 (`rgb2yuv.comp`) or 10-bit, BT.2020 PQ (`rgb2yuv10.comp`)
//! or BT.709 (`rgb2yuv10_709.comp`). H.264 is 8-bit. `PUNKTFUNK_VULKAN_ENCODE` switches it; it
//! needs a device that advertises the encode op. AV1 encode structs that pinned `ash 0.38`
//! predates live in `vk_av1_encode.rs`.
//! Evidence: `design/vkenc-probe-harness`.
// UNSAFE-LINT EXEMPTION: raw ash/Vulkan Video against an app-owned DPB. Wrapping each call would
// add one `unsafe {}` plus a SAFETY comment that only restates the signature. Clearing this file
// means deleting markers that carry no caller contract. See workspace Cargo.toml
// (`unsafe_op_in_unsafe_fn`).
#![allow(unsafe_op_in_unsafe_fn)]
#![allow(clippy::too_many_arguments)]

use super::vk_csc::{bind_rgb, csc_layout, csc_push, CursorPlane, LinearSrc, WordsCache};
use super::vk_reframe::Reframe;
use super::vk_ring::{Action, Observation, Ring};
use super::vk_util::{
    color_range, find_mem_preferring, imported_acquire_barrier, imported_release_barrier,
    make_host_buffer, make_plain_image, make_view, note_import_failure, pixel_to_vk,
    readback_invalidate_size, ImportCache,
};
use crate::cpu_ingest::CpuIngest;
use crate::env_knobs::Knobs;
use crate::rfi::{
    plan_frame, FramePlan, FrameRef, MidWave, Pending, Recovery, RecoveryPolicy, Wave,
};
use crate::unspent::Unspent;
use crate::{Codec, EncodedFrame, Encoder, EncoderApi, EncoderCaps, MinQp};
use anyhow::{bail, ensure, Context, Result};
use ash::vk;
use pf_frame::{CapturedFrame, FramePayload, PixelFormat};
use pf_zerocopy::vkdev::{VkBufferAlloc, VkImageAlloc};
use std::collections::VecDeque;
use std::ffi::{c_void, CStr};
use std::os::fd::AsFd;

const NV12: vk::Format = vk::Format::G8_B8R8_2PLANE_420_UNORM;
/// 10-bit 4:2:0 picture/DPB. `3PACK16` stores each 10-bit sample in the HIGH bits of a 16-bit
/// word; `rgb2yuv10.comp` scratch is size-compatible `R16`/`RG16` copied into this.
const P010: vk::Format = vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16;

/// Luma and chroma depth for the profile chain. Session create-info, DPB, views, and encode
/// source must all name this same depth or session creation fails.
const fn component_depth(ten_bit: bool) -> vk::VideoComponentBitDepthFlagsKHR {
    if ten_bit {
        vk::VideoComponentBitDepthFlagsKHR::TYPE_10
    } else {
        vk::VideoComponentBitDepthFlagsKHR::TYPE_8
    }
}

const fn h265_profile_idc(ten_bit: bool) -> vk::native::StdVideoH265ProfileIdc {
    if ten_bit {
        vk::native::StdVideoH265ProfileIdc_STD_VIDEO_H265_PROFILE_IDC_MAIN_10
    } else {
        vk::native::StdVideoH265ProfileIdc_STD_VIDEO_H265_PROFILE_IDC_MAIN
    }
}

const fn yuv_format(hdr: bool) -> vk::Format {
    if hdr {
        P010
    } else {
        NV12
    }
}

/// Whether the producer-planar `format` matches the session depth: NV12 is the 8-bit source,
/// P010 the 10-bit one. A crossed pair names a picture the encoder cannot program.
const fn native_planar_format_matches(format: PixelFormat, ten_bit: bool) -> bool {
    matches!(
        (format, ten_bit),
        (PixelFormat::Nv12, false) | (PixelFormat::P010, true)
    )
}

// RGB→NV12 BT.709 CSC. Source `rgb2yuv.comp`; regenerate with
// `glslangValidator -V rgb2yuv.comp -o rgb2yuv.spv`.
const CSC_SPV: &[u8] = include_bytes!("rgb2yuv.spv");
/// 10-bit HDR twin (`rgb2yuv10.comp`): 2:10:10:10 PQ/BT.2020 RGB → 10-bit 4:2:0, BT.2020 NCL.
/// Separate module: storage-image FORMAT (`r8`/`rg8` vs `r16`/`rg16`) is layout, not specializable.
const CSC10_SPV: &[u8] = include_bytes!("rgb2yuv10.spv");
/// 10-bit SDR twin (`rgb2yuv10_709.comp`): same 10-bit store as [`CSC10_SPV`], BT.709 matrix. For a
/// Main10 / AV1-10 session that stays SDR — an 8-bit RGB capture widened to a 10-bit 709 stream.
const CSC10_709_SPV: &[u8] = include_bytes!("rgb2yuv10_709.spv");
/// The CSC shaders' `FULL_RANGE` specialization constant: studio range when clear.
const CSC_FULL_RANGE_SPEC_ID: u32 = 0;
/// DPB ring depth; the session's `DPB_SLOTS + 1` fits RADV's `maxDpbSlots` (Mesa 26.3: H.264 and
/// HEVC 17, AV1 9). Also the RFI recovery window. An H.264 stream uses the first
/// [`level::h264`] of them.
const DPB_SLOTS: u32 = 8;
/// The slots an [`OpenSpec::single_reference`] session uses: its one reference and the picture
/// being coded, which trade places.
const ONE_REFERENCE_SLOTS: u32 = 2;
/// The side of H.264's macroblock: the unit of its coded size, its slices and its wave's stripes.
const MB: u32 = 16;
/// In-flight captures with GPU work outstanding. 2 overlaps CSC+encode with the next capture;
/// backpressure at the 2nd unread frame. Distinct from `DPB_SLOTS` (reference pool).
const RING_DEFAULT: usize = 2;

/// Encode-thread fence wait ceiling (5 s). Finite because this thread runs the stall watchdog's
/// `reset()`; an unbounded wait deadlocks recovery. Matches the Windows NVENC retrieve-thread budget.
const ENCODE_FENCE_TIMEOUT_NS: u64 = 5_000_000_000;

/// One slice of the fence waiter's wait: how long a settle or `Drop` waits out a fence
/// that never signals.
const FENCE_WAITER_SLICE_NS: u64 = 50_000_000;

/// One frame's phases, as [`PhaseStats`] indexes them.
const PHASE_IMPORT: usize = 0;
const PHASE_SUBMIT: usize = 1;
const PHASE_WAIT: usize = 2;
const PHASE_READ: usize = 3;
const PHASE_NAMES: [&str; 4] = ["import", "submit", "wait", "read"];
/// 100 ms is six frames at 60 Hz, far past any healthy phase.
const PHASE_SPIKE: std::time::Duration = std::time::Duration::from_millis(100);
/// One warning per second at most: a run of short stalls would otherwise log every frame.
const PHASE_SPIKE_EVERY: std::time::Duration = std::time::Duration::from_secs(1);
/// The capture plane's provenance cadence, so one window reads across both lines.
const PHASE_REPORT_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// The slowest run of each frame phase per report window. The loop's cadence score moves one
/// step per frame and the capture queue supersedes a stalled consumer's frames, so a single
/// 300 ms stall in import, submit, fence wait or read leaves no other trace on the host.
#[derive(Default)]
struct PhaseStats {
    max_us: [u64; 4],
    frames: u64,
    /// Imports that missed [`ImportCache`]: the per-frame churn its depth implies.
    fresh_imports: u64,
    since: Option<std::time::Instant>,
    last_spike: Option<std::time::Instant>,
}

impl PhaseStats {
    /// Fold one phase's duration in. `true` = warn now: at or past [`PHASE_SPIKE`], with no
    /// warning in the last [`PHASE_SPIKE_EVERY`].
    fn note(&mut self, phase: usize, took: std::time::Duration, now: std::time::Instant) -> bool {
        self.since.get_or_insert(now);
        let us = took.as_micros().min(u128::from(u64::MAX)) as u64;
        self.max_us[phase] = self.max_us[phase].max(us);
        if took < PHASE_SPIKE || self.last_spike.is_some_and(|t| now < t + PHASE_SPIKE_EVERY) {
            return false;
        }
        self.last_spike = Some(now);
        true
    }

    /// The window's maxima once [`PHASE_REPORT_EVERY`] has passed, then a fresh window. The
    /// warning's clock carries over, so a stall astride the boundary still warns once.
    fn report(&mut self, now: std::time::Instant) -> Option<PhaseStats> {
        let since = *self.since.get_or_insert(now);
        if now < since + PHASE_REPORT_EVERY {
            return None;
        }
        let last_spike = self.last_spike;
        let done = std::mem::take(self);
        self.since = Some(now);
        self.last_spike = last_spike;
        Some(done)
    }
}
/// AV1 base quantizer (0..=255) in the frame header. Rate control overrides it per frame; no
/// mode here is constant-Q.
const AV1_BASE_Q_IDX: u8 = 128;

/// `VK_KHR_video_encode_intra_refresh` latched at open (see [`intra_refresh_caps`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IntraRefreshCaps {
    /// `maxIntraRefreshCycleDuration`, in frames.
    max_cycle: u32,
    /// The cycle `PUNKTFUNK_IR_PERIOD_FRAMES` pins, read once so a frame does not scan the
    /// environment ([`crate::rfi::pinned_cycle`]).
    pinned: Option<u32>,
}

/// The two per-frame structs of a wave frame, built unconditionally so a record path can
/// chain them only when the frame carries the refresh bit. Zero-valued without a wave.
fn intra_refresh_chain(
    wave: Option<Wave>,
) -> (
    super::vk_intra_refresh::VideoEncodeIntraRefreshInfoKHR,
    super::vk_intra_refresh::VideoReferenceIntraRefreshInfoKHR,
) {
    use super::vk_intra_refresh as vir;
    let (cycle, index) = wave.map_or((0, 0), |w| (w.cycle, w.index));
    (
        vir::VideoEncodeIntraRefreshInfoKHR {
            s_type: vir::stype(vir::ST_INFO),
            p_next: std::ptr::null(),
            intra_refresh_cycle_duration: cycle,
            intra_refresh_index: index,
        },
        vir::VideoReferenceIntraRefreshInfoKHR {
            s_type: vir::stype(vir::ST_REFERENCE_INFO),
            p_next: std::ptr::null(),
            dirty_intra_refresh_regions: cycle - index,
        },
    )
}

/// Whether this session may run a row-based intra refresh wave. Needs the extension, its
/// feature, `BLOCK_ROW_BASED`, regions independent of the slices, a cycle of at least 2
/// and one active reference. `PUNKTFUNK_INTRA_REFRESH=0` opts out. `Err` is the log reason.
fn intra_refresh_caps(
    advertised: bool,
    feature: bool,
    caps: &super::vk_intra_refresh::VideoEncodeIntraRefreshCapabilitiesKHR,
) -> std::result::Result<IntraRefreshCaps, &'static str> {
    use super::vk_intra_refresh as vir;
    if !crate::rfi::wave_enabled() {
        return Err("off(PUNKTFUNK_INTRA_REFRESH=0)");
    }
    if !advertised {
        return Err("unsupported(extension not advertised)");
    }
    if !feature {
        return Err("unsupported(videoEncodeIntraRefresh feature off)");
    }
    if caps.intra_refresh_modes & vir::MODE_BLOCK_ROW_BASED == 0 {
        return Err("unsupported(no BLOCK_ROW_BASED mode)");
    }
    if caps.partition_independent_intra_refresh_regions != vk::TRUE {
        return Err("unsupported(regions tied to slices)");
    }
    if caps.max_intra_refresh_cycle_duration < 2 {
        return Err("unsupported(maxIntraRefreshCycleDuration < 2)");
    }
    if caps.max_intra_refresh_active_reference_pictures < 1 {
        return Err("unsupported(no active reference during a wave)");
    }
    Ok(IntraRefreshCaps {
        max_cycle: caps.max_intra_refresh_cycle_duration,
        pinned: crate::rfi::pinned_cycle(),
    })
}

/// RGB-direct session config: chroma-siting bits chosen from what the driver advertises
/// (see [`probe_rgb_direct`]).
struct RgbDirect {
    x_offset: u32, // vk_valve_rgb::CHROMA_OFFSET_*
    y_offset: u32,
    /// Mode is not 64×16-aligned and `true_extent` is off, so the capture cannot be the encode
    /// source under the session's ALIGNED `codedExtent` (EFC would read past it). Each frame
    /// copies into a per-slot ALIGNED staging image in the capture's RGB format with edge
    /// rows/columns duplicated, then encodes from there.
    padded: bool,
    /// Unaligned-mode default (`PUNKTFUNK_VULKAN_RGB_TRUE_EXTENT=0` falls back to `padded`):
    /// import the visible-size buffer and pass TRUE-SIZE source `codedExtent`. RADV programs
    /// nonzero firmware padding from it (`session_init` reads `srcPictureResource.codedExtent`,
    /// Mesa 24.1 on; see [`OpenSpec::native_nv12`]).
    /// Session/SPS/DPB stay app-aligned.
    true_extent: bool,
}

/// The size `codec` codes a `w`×`h` picture at, which a decoder crops back. H.264 codes whole
/// macroblocks; HEVC and AV1 take 64×16, RADV's encode granularity for them.
fn coded_size(codec: Codec, w: u32, h: u32) -> (u32, u32) {
    let across = if codec == Codec::H264 { MB } else { 64 };
    (w.next_multiple_of(across), h.next_multiple_of(16))
}

/// The rows an intra refresh wave cuts a `height` picture into. RADV's stripe unit is the
/// macroblock row for H.264 and the 64-px row for HEVC and AV1.
fn wave_rows(codec: Codec, height: u32) -> u32 {
    height.div_ceil(if codec == Codec::H264 { MB } else { 64 })
}

/// Stack storage for a complete video profile: profile → codec profile → usage, then the VALVE
/// rgb-conversion struct when `rgb`. Profile identity is by value, so the session and every
/// post-open image (dmabuf imports, CPU staging) build theirs here. `wire()` links `p_next` into
/// this struct's own addresses, so the value must not move between `wire()` and the last use of
/// `.profile`.
struct ProfileStack {
    codec: Codec,
    rgb: Option<super::vk_valve_rgb::VideoEncodeProfileRgbConversionInfoVALVE>,
    usage: vk::VideoEncodeUsageInfoKHR<'static>,
    h264: vk::VideoEncodeH264ProfileInfoKHR<'static>,
    h265: vk::VideoEncodeH265ProfileInfoKHR<'static>,
    av1: super::vk_av1_encode::VideoEncodeAV1ProfileInfoKHR,
    profile: vk::VideoProfileInfoKHR<'static>,
}

impl ProfileStack {
    fn new(codec: Codec, ten_bit: bool, rgb: bool) -> Self {
        use super::vk_av1_encode as av1b;
        use super::vk_valve_rgb as vrgb;
        Self {
            codec,
            rgb: rgb.then_some(vrgb::VideoEncodeProfileRgbConversionInfoVALVE {
                s_type: vrgb::stype(vrgb::ST_PROFILE_INFO),
                p_next: std::ptr::null(),
                perform_encode_rgb_conversion: vk::TRUE,
            }),
            usage: vk::VideoEncodeUsageInfoKHR::default()
                .video_usage_hints(vk::VideoEncodeUsageFlagsKHR::STREAMING)
                .video_content_hints(vk::VideoEncodeContentFlagsKHR::RENDERED)
                .tuning_mode(vk::VideoEncodeTuningModeKHR::ULTRA_LOW_LATENCY),
            h264: vk::VideoEncodeH264ProfileInfoKHR::default().std_profile_idc(
                vk::native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH,
            ),
            h265: vk::VideoEncodeH265ProfileInfoKHR::default()
                .std_profile_idc(h265_profile_idc(ten_bit)),
            av1: av1b::VideoEncodeAV1ProfileInfoKHR {
                s_type: av1b::stype(av1b::ST_PROFILE_INFO),
                p_next: std::ptr::null(),
                // AV1 Main covers 8 and 10 bits; depth rides `VideoProfileInfoKHR` alone.
                std_profile: vk::native::StdVideoAV1Profile_STD_VIDEO_AV1_PROFILE_MAIN,
            },
            profile: vk::VideoProfileInfoKHR::default()
                .video_codec_operation(codec_op_for(codec))
                .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
                .luma_bit_depth(component_depth(ten_bit))
                .chroma_bit_depth(component_depth(ten_bit)),
        }
    }

    /// Link `p_next` into this value's final address; returns `&self.profile`.
    fn wire(&mut self) -> &vk::VideoProfileInfoKHR<'static> {
        self.usage.p_next = self
            .rgb
            .as_ref()
            .map_or(std::ptr::null(), |r| r as *const _ as *const c_void);
        let usage = &self.usage as *const _ as *const c_void;
        self.profile.p_next = match self.codec {
            Codec::H264 => {
                self.h264.p_next = usage;
                &self.h264 as *const _ as *const c_void
            }
            Codec::Av1 => {
                self.av1.p_next = usage;
                &self.av1 as *const _ as *const c_void
            }
            Codec::H265 | Codec::PyroWave => {
                self.h265.p_next = usage;
                &self.h265 as *const _ as *const c_void
            }
        };
        &self.profile
    }
}

/// The producer-native planar source line: sizes, and the firmware padding the driver adds.
fn log_native_nv12_source(native_fmt: PixelFormat, (rw, rh): (u32, u32), (w, h): (u32, u32)) {
    tracing::info!(
        native_nv12 = "active(direct-import)",
        format = ?native_fmt,
        source_width = rw,
        source_height = rh,
        fw_padding_width = w - rw,
        fw_padding_height = h - rh,
        "vulkan-encode: producer-native planar encode source (true-size headers: the \
         driver aligns the bitstream SPS itself and the firmware edge-extends the \
         padding — the source is never read past its extent)"
    );
}

/// The RGB-direct verdict line: active in which form, or why not.
fn log_rgb_direct_source(
    rgb_probe: &Result<(u32, u32), &'static str>,
    want_rgb: bool,
    rgb_cfg: &Option<RgbDirect>,
    rgb_request: Option<bool>,
) {
    tracing::info!(
        rgb_direct = match (rgb_probe, want_rgb, rgb_cfg) {
            (
                _,
                _,
                Some(RgbDirect {
                    true_extent: true, ..
                }),
            ) =>
                "active(true-extent: unaligned mode, direct import with the true-size \
                 source codedExtent — RADV firmware padding covers the alignment rows; \
                 PUNKTFUNK_VULKAN_RGB_TRUE_EXTENT=0 restores the padded copy)",
            (_, _, Some(RgbDirect { padded: false, .. })) => "active",
            (_, _, Some(RgbDirect { padded: true, .. })) =>
                "active(padded-copy: mode is not 64x16-aligned — staging blit + edge \
                 duplication instead of the direct import)",
            (Ok(_), false, None) => match rgb_request {
                Some(false) => "available(off: PUNKTFUNK_VULKAN_RGB_DIRECT=0)",
                _ =>
                    "available(off: this session composites the pointer, which EFC \
                     cannot — a cursor channel or a compositor that embeds it restores \
                     RGB-direct; =1 does not)",
            },
            (Err(e), _, None) => e,
            (Ok(_), true, None) => unreachable!("rgb gate and cfg disagree"),
        },
        "vulkan-encode: EFC RGB-direct encode source"
    );
}

/// A capability query's answer: the structs every codec shares, and one per codec of which the
/// queried one is filled in. The chain between them ends with the query; only the values count.
struct DriverCaps {
    video: vk::VideoCapabilitiesKHR<'static>,
    encode: vk::VideoEncodeCapabilitiesKHR<'static>,
    h264: vk::VideoEncodeH264CapabilitiesKHR<'static>,
    h265: vk::VideoEncodeH265CapabilitiesKHR<'static>,
    av1: super::vk_av1_encode::VideoEncodeAV1CapabilitiesKHR,
}

/// Ask `pd` for `profile`'s capabilities, with `codec`'s own struct in the chain as Vulkan
/// requires. `extension` is an extension's capability struct to fill in as well, or null.
///
/// # Safety
/// `vq_inst` wraps the live instance `pd` was enumerated from, `profile` is a whole chain for
/// `codec`, and `extension` is null or a live struct that ends its chain.
unsafe fn driver_caps(
    vq_inst: &ash::khr::video_queue::Instance,
    pd: vk::PhysicalDevice,
    profile: &vk::VideoProfileInfoKHR,
    codec: Codec,
    extension: *mut c_void,
) -> Result<DriverCaps, vk::Result> {
    let mut c = DriverCaps {
        video: Default::default(),
        encode: Default::default(),
        h264: Default::default(),
        h265: Default::default(),
        av1: std::mem::zeroed(),
    };
    c.av1.s_type = super::vk_av1_encode::stype(super::vk_av1_encode::ST_CAPABILITIES);
    c.encode.p_next = match codec {
        Codec::H264 => {
            c.h264.p_next = extension;
            &mut c.h264 as *mut _ as *mut c_void
        }
        Codec::Av1 => {
            c.av1.p_next = extension;
            &mut c.av1 as *mut _ as *mut c_void
        }
        Codec::H265 | Codec::PyroWave => {
            c.h265.p_next = extension;
            &mut c.h265 as *mut _ as *mut c_void
        }
    };
    c.video.p_next = &mut c.encode as *mut _ as *mut c_void;
    (vq_inst.fp().get_physical_device_video_capabilities_khr)(pd, profile, &mut c.video)
        .result()?;
    Ok(c)
}

/// What a session needs of its profile's capabilities.
struct EncodeCaps {
    std_hdr: vk::ExtensionProperties,
    max_dpb_slots: u32,
    min_bs_align: u64,
    max_quality_levels: u32,
    rate_control_modes: vk::VideoEncodeRateControlModeFlagsKHR,
    /// `u64::MAX` when the driver reports no limit.
    hw_max_bitrate: u64,
    /// The codec's highest level as the driver gives it, which [`level`] reads.
    max_level: u32,
    /// The most slices a picture may have, and whether one may start inside a block row
    /// ([`slice_cut`]). Not for AV1.
    max_slices: u32,
    slices_unaligned: bool,
    /// The least and the most QP of the driver's H.264 or HEVC rate control. Not for AV1.
    qp_range: (i32, i32),
    /// The driver codes H.264's 8×8 transform.
    h264_transform_8x8: bool,
    /// HEVC CTB and largest transform, log2 ([`h265_block_log2`]).
    h265_blocks: (u8, u8),
    av1_superblock128: bool,
    /// `codedPictureAlignment`: the grid the driver pads an AV1 frame to.
    av1_coded_align: vk::Extent2D,
    intra_refresh: Option<IntraRefreshCaps>,
}

/// Query `profile`'s encode capabilities on `pd` and log the intra-refresh verdict. A `w`×`h`
/// coded size the driver cannot code is an error.
///
/// # Safety
/// `instance`, `vq_inst` and `pd` are live and paired, and `profile` is wired
/// ([`ProfileStack::wire`]).
unsafe fn query_encode_caps(
    instance: &ash::Instance,
    vq_inst: &ash::khr::video_queue::Instance,
    pd: vk::PhysicalDevice,
    profile: &vk::VideoProfileInfoKHR,
    codec: Codec,
    (w, h): (u32, u32),
    dev_ext_props: &[vk::ExtensionProperties],
) -> Result<EncodeCaps> {
    use super::vk_av1_encode as av1b;
    use super::vk_intra_refresh as vir;
    use vk::VideoEncodeH264CapabilityFlagsKHR as H264Cap;
    let ir_advertised = crate::vk_util::ext_advertised(dev_ext_props, vir::EXTENSION_NAME);

    let mut ir_caps: vir::VideoEncodeIntraRefreshCapabilitiesKHR = std::mem::zeroed();
    ir_caps.s_type = vir::stype(vir::ST_CAPABILITIES);
    // Only chained when advertised: the layers reject a struct from an absent extension.
    let extension = if ir_advertised {
        &mut ir_caps as *mut _ as *mut c_void
    } else {
        std::ptr::null_mut()
    };
    let caps = driver_caps(vq_inst, pd, profile, codec, extension)
        .context("get_physical_device_video_capabilities")?;
    ensure_within_caps(w, h, &caps.video)?;
    let ir_feature = ir_advertised && {
        let mut f = vir::PhysicalDeviceVideoEncodeIntraRefreshFeaturesKHR {
            s_type: vir::stype(vir::ST_PHYSICAL_DEVICE_FEATURES),
            p_next: std::ptr::null_mut(),
            video_encode_intra_refresh: vk::FALSE,
        };
        let mut f2 = vk::PhysicalDeviceFeatures2 {
            p_next: &mut f as *mut _ as *mut c_void,
            ..Default::default()
        };
        instance.get_physical_device_features2(pd, &mut f2);
        f.video_encode_intra_refresh == vk::TRUE
    };
    let intra_refresh = intra_refresh_caps(ir_advertised, ir_feature, &ir_caps);
    tracing::info!(
        intra_refresh = match &intra_refresh {
            Ok(c) => format!("available(row-based, max cycle {} frames)", c.max_cycle),
            Err(e) => (*e).to_string(),
        },
        "vulkan-encode: VK_KHR_video_encode_intra_refresh"
    );
    // DEFAULT and DISABLED need a no-layer shape this backend does not speak.
    ensure!(
        rate_controlled(caps.encode.rate_control_modes),
        "encode without a bitrate mode: the driver has neither CBR nor VBR"
    );
    let (max_level, (max_slices, slices_unaligned), qp_range) = match codec {
        Codec::H264 => (
            caps.h264.max_level_idc,
            (
                caps.h264.max_slice_count,
                (caps.h264.flags).contains(H264Cap::ROW_UNALIGNED_SLICE),
            ),
            (caps.h264.min_qp, caps.h264.max_qp),
        ),
        Codec::Av1 => (caps.av1.max_level, (0, false), (0, 0)),
        Codec::H265 | Codec::PyroWave => (
            caps.h265.max_level_idc,
            h265_slice_limits(caps.h265.max_slice_segment_count, caps.h265.flags),
            (caps.h265.min_qp, caps.h265.max_qp),
        ),
    };
    Ok(EncodeCaps {
        std_hdr: caps.video.std_header_version,
        max_dpb_slots: caps.video.max_dpb_slots,
        min_bs_align: caps.video.min_bitstream_buffer_size_alignment.max(1),
        max_quality_levels: caps.encode.max_quality_levels,
        rate_control_modes: caps.encode.rate_control_modes,
        hw_max_bitrate: match caps.encode.max_bitrate {
            0 => u64::MAX, // not filled in — treat as unbounded
            n => n,
        },
        max_level,
        max_slices,
        slices_unaligned,
        qp_range,
        h264_transform_8x8: (caps.h264.std_syntax_flags)
            .contains(vk::VideoEncodeH264StdFlagsKHR::TRANSFORM_8X8_MODE_FLAG_SET),
        h265_blocks: h265_block_log2(caps.h265.ctb_sizes, caps.h265.transform_block_sizes),
        av1_superblock128: caps.av1.superblock_sizes & av1b::SUPERBLOCK_SIZE_128 != 0,
        av1_coded_align: caps.av1.coded_picture_alignment,
        intra_refresh: intra_refresh.ok(),
    })
}

/// The logical device and the extension loaders every later call goes through.
struct EncodeDevice {
    device: ash::Device,
    encode_queue: vk::Queue,
    compute_queue: vk::Queue,
    ext_fd: ash::khr::external_memory_fd::Device,
    vq_dev: ash::khr::video_queue::Device,
    venc_dev: ash::khr::video_encode_queue::Device,
}

/// Create the device with the extensions and features this session's codec, RGB-direct source,
/// intra refresh and foreign queue family call for. The compute queue asks for the priorities of
/// [`compute_priorities`] and steps down on each refusal: a host without `CAP_SYS_NICE` gets the
/// default on AMD and Intel.
///
/// # Safety
/// `instance` and `pd` are live and paired; `encode_family` and `compute_family` are queue
/// families of `pd`, and `dev_ext_props` are its extensions.
unsafe fn create_encode_device(
    instance: &ash::Instance,
    pd: vk::PhysicalDevice,
    encode_family: u32,
    compute_family: u32,
    codec: Codec,
    rgb: bool,
    intra_refresh: bool,
    foreign_ok: bool,
    dev_ext_props: &[vk::ExtensionProperties],
) -> Result<EncodeDevice> {
    use super::vk_av1_encode as av1b;
    use super::vk_intra_refresh as vir;
    use super::vk_valve_rgb as vrgb;
    let mut dev_exts = required_device_exts(codec).map(CStr::as_ptr).to_vec();
    if rgb {
        dev_exts.push(vrgb::EXTENSION_NAME.as_ptr());
    }
    if intra_refresh {
        dev_exts.push(vir::EXTENSION_NAME.as_ptr());
    }
    if foreign_ok {
        dev_exts.push(ash::ext::queue_family_foreign::NAME.as_ptr());
    }
    let priority_ext = [vk::KHR_GLOBAL_PRIORITY_NAME, vk::EXT_GLOBAL_PRIORITY_NAME]
        .into_iter()
        .find(|name| crate::vk_util::ext_advertised(dev_ext_props, name));
    dev_exts.extend(priority_ext.map(CStr::as_ptr));
    let mut sync2 = vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true);
    let mut device_ci = vk::DeviceCreateInfo::default()
        .enabled_extension_names(&dev_exts)
        .push_next(&mut sync2);
    // Spec: `videoEncodeAV1` must be enabled for any ENCODE_AV1 use. Vendored struct
    // (ash 0.38 predates it), chained raw like the profile.
    let mut av1_features = av1b::PhysicalDeviceVideoEncodeAV1FeaturesKHR {
        s_type: av1b::stype(av1b::ST_PHYSICAL_DEVICE_FEATURES),
        p_next: std::ptr::null_mut(),
        video_encode_av1: vk::TRUE,
    };
    if codec == Codec::Av1 {
        av1_features.p_next = device_ci.p_next.cast_mut();
        device_ci.p_next = &av1_features as *const _ as *const c_void;
    }
    // Spec: must be enabled to chain the rgb profile.
    let mut rgb_features = vrgb::PhysicalDeviceVideoEncodeRgbConversionFeaturesVALVE {
        s_type: vrgb::stype(vrgb::ST_PHYSICAL_DEVICE_FEATURES),
        p_next: std::ptr::null_mut(),
        video_encode_rgb_conversion: vk::TRUE,
    };
    if rgb {
        rgb_features.p_next = device_ci.p_next.cast_mut();
        device_ci.p_next = &rgb_features as *const _ as *const c_void;
    }
    // Spec: the feature must be enabled before a session declares an intra refresh mode.
    let mut ir_features = vir::PhysicalDeviceVideoEncodeIntraRefreshFeaturesKHR {
        s_type: vir::stype(vir::ST_PHYSICAL_DEVICE_FEATURES),
        p_next: std::ptr::null_mut(),
        video_encode_intra_refresh: vk::TRUE,
    };
    if intra_refresh {
        ir_features.p_next = device_ci.p_next.cast_mut();
        device_ci.p_next = &ir_features as *const _ as *const c_void;
    }
    let prio = [1.0f32];
    let queue_ci = |family| {
        vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family)
            .queue_priorities(&prio)
    };
    let ladder = match priority_ext {
        Some(_) => compute_priorities(instance.get_physical_device_properties(pd).vendor_id),
        None => &[],
    };
    let mut classes = ladder.iter().copied();
    let device = loop {
        let class = classes.next();
        let mut global = vk::DeviceQueueGlobalPriorityCreateInfoKHR::default()
            .global_priority(class.unwrap_or(vk::QueueGlobalPriorityKHR::MEDIUM));
        let mut compute = queue_ci(compute_family);
        if class.is_some() {
            compute = compute.push_next(&mut global);
        }
        let mut qcis = vec![compute];
        if compute_family != encode_family {
            qcis.push(queue_ci(encode_family));
        }
        match instance.create_device(pd, &device_ci.queue_create_infos(&qcis), None) {
            Ok(device) => {
                tracing::info!(
                    compute_family,
                    priority = ?class,
                    "vulkan-encode: compute queue (no priority = the driver's default)"
                );
                break device;
            }
            Err(e) if class.is_some() && pf_zerocopy::vkdev::priority_refused(e) => {}
            Err(e) => return Err(e).context("create device"),
        }
    };
    let encode_queue = device.get_device_queue(encode_family, 0);
    let compute_queue = device.get_device_queue(compute_family, 0);
    let ext_fd = ash::khr::external_memory_fd::Device::new(instance, &device);
    let vq_dev = ash::khr::video_queue::Device::new(instance, &device);
    let venc_dev = ash::khr::video_encode_queue::Device::new(instance, &device);
    Ok(EncodeDevice {
        device,
        encode_queue,
        compute_queue,
        ext_fd,
        vq_dev,
        venc_dev,
    })
}

/// Allocate and bind the memory `session` asks for. Each allocation lands in `owned` before the
/// bind, so an early return leaves it to the caller's teardown.
///
/// # Safety
/// `device` and `vq_dev` are the live device `mem_props` describes, and `session` was created on
/// them and has no memory bound.
unsafe fn bind_session_memory(
    device: &ash::Device,
    vq_dev: &ash::khr::video_queue::Device,
    mem_props: &vk::PhysicalDeviceMemoryProperties,
    session: vk::VideoSessionKHR,
    owned: &mut Vec<vk::DeviceMemory>,
) -> Result<()> {
    let get_mem = vq_dev.fp().get_video_session_memory_requirements_khr;
    let mut n = 0u32;
    let _ = get_mem(device.handle(), session, &mut n, std::ptr::null_mut());
    let mut reqs = vec![vk::VideoSessionMemoryRequirementsKHR::default(); n as usize];
    let _ = get_mem(device.handle(), session, &mut n, reqs.as_mut_ptr());
    let mut binds = Vec::new();
    for rq in &reqs {
        let mr = rq.memory_requirements;
        let ti = find_mem_preferring(
            mem_props,
            mr.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )?;
        let m = device.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(mr.size)
                .memory_type_index(ti),
            None,
        )?;
        owned.push(m);
        binds.push(
            vk::BindVideoSessionMemoryInfoKHR::default()
                .memory_bind_index(rq.memory_bind_index)
                .memory(m)
                .memory_offset(0)
                .memory_size(mr.size),
        );
    }
    let r = (vq_dev.fp().bind_video_session_memory_khr)(
        device.handle(),
        session,
        binds.len() as u32,
        binds.as_ptr(),
    );
    if r != vk::Result::SUCCESS {
        bail!("bind_video_session_memory: {r:?}");
    }
    Ok(())
}

/// Build the RGB to YUV compute pipeline. Every shader writes `full_range` or studio through its
/// `FULL_RANGE` specialization constant. Each handle is mirrored into `guard` as it is created;
/// the shader module is destroyed once the pipeline holds it.
///
/// # Safety
/// `device` is the live device `guard` tears down.
unsafe fn build_csc_pipeline(
    device: &ash::Device,
    guard: &mut VkTeardown,
    ten_bit: bool,
    is_hdr: bool,
    full_range: bool,
) -> Result<(vk::DescriptorSetLayout, vk::PipelineLayout, vk::Pipeline)> {
    // 8-bit is 709; 10-bit splits by colour — BT.2020 PQ for HDR, BT.709 for SDR-10.
    let spv = ash::util::read_spv(&mut std::io::Cursor::new(match (ten_bit, is_hdr) {
        (true, true) => CSC10_SPV,
        (true, false) => CSC10_709_SPV,
        (false, _) => CSC_SPV,
    }))?;
    let shader =
        device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&spv), None)?;
    guard.shader = shader;
    let (csc_dsl, csc_layout) = csc_layout(device)?;
    guard.csc_dsl = csc_dsl;
    guard.csc_layout = csc_layout;
    // `FULL_RANGE` is constant 0, a VkBool32.
    let range = vk::Bool32::from(full_range).to_ne_bytes();
    let range_entry = [vk::SpecializationMapEntry::default()
        .constant_id(CSC_FULL_RANGE_SPEC_ID)
        .offset(0)
        .size(range.len())];
    let spec = vk::SpecializationInfo::default()
        .map_entries(&range_entry)
        .data(&range);
    let stage = vk::PipelineShaderStageCreateInfo::default()
        .stage(vk::ShaderStageFlags::COMPUTE)
        .module(shader)
        .name(c"main")
        .specialization_info(&spec);
    let csc_pipe = device
        .create_compute_pipelines(
            vk::PipelineCache::null(),
            &[vk::ComputePipelineCreateInfo::default()
                .layout(csc_layout)
                .stage(stage)],
            None,
        )
        .map_err(|(_, e)| e)?[0];
    guard.csc_pipe = csc_pipe;
    device.destroy_shader_module(shader, None);
    // Shader is gone — null the guard so a later failure doesn't unwind it again.
    guard.shader = vk::ShaderModule::null();
    Ok((csc_dsl, csc_layout, csc_pipe))
}

/// Device extensions every encode open enables, whatever the session's options.
fn required_device_exts(codec: Codec) -> [&'static CStr; 6] {
    [
        ash::khr::video_queue::NAME,
        ash::khr::video_encode_queue::NAME,
        match codec {
            Codec::H264 => ash::khr::video_encode_h264::NAME,
            // ash 0.38 lacks the AV1 name.
            Codec::Av1 => super::vk_av1_encode::EXTENSION_NAME,
            Codec::H265 | Codec::PyroWave => ash::khr::video_encode_h265::NAME,
        },
        ash::khr::external_memory_fd::NAME,
        ash::ext::external_memory_dma_buf::NAME,
        ash::ext::image_drm_format_modifier::NAME,
    ]
}

/// The device that owns `node`, the session GPU, when its driver
/// [`super::vk_util::encode_trusted`] accepts it, it has a `VIDEO_ENCODE` queue family for
/// `codec` (llvmpipe has none) and it advertises every [`required_device_exts`] entry. No
/// other device is tried: it would read the capture across GPUs. The open,
/// [`probe_encode_caps`] and [`vulkan_capture_modifiers`] all pick here, so capture never offers
/// the modifiers of a device the open then fails to create.
///
/// # Safety
/// `instance` must be a live `ash::Instance` and `devices` handles enumerated from it.
unsafe fn find_encode_device(
    instance: &ash::Instance,
    devices: &[vk::PhysicalDevice],
    node: &std::path::Path,
    codec: Codec,
) -> Option<(vk::PhysicalDevice, u32)> {
    let (rdev, pci) = (
        super::vk_util::node_rdev(node),
        super::vk_util::node_pci_address(node),
    );
    let &pd = devices
        .iter()
        .find(|&&pd| super::vk_util::device_owns_node(instance, pd, rdev, pci))?;
    if !super::vk_util::encode_trusted(&instance.get_physical_device_properties(pd)) {
        return None;
    }
    let qf_len = instance.get_physical_device_queue_family_properties2_len(pd);
    let mut video = vec![vk::QueueFamilyVideoPropertiesKHR::default(); qf_len];
    let mut qf = vec![vk::QueueFamilyProperties2::default(); qf_len];
    for i in 0..qf_len {
        qf[i].p_next = &mut video[i] as *mut _ as *mut c_void;
    }
    instance.get_physical_device_queue_family_properties2(pd, &mut qf);
    let family = (0..qf_len).find(|&i| {
        qf[i]
            .queue_family_properties
            .queue_flags
            .contains(vk::QueueFlags::VIDEO_ENCODE_KHR)
            && video[i]
                .video_codec_operations
                .contains(codec_op_for(codec))
    })?;
    let exts = instance
        .enumerate_device_extension_properties(pd)
        .unwrap_or_default();
    let missing: Vec<&CStr> = required_device_exts(codec)
        .into_iter()
        .filter(|name| !super::vk_util::ext_advertised(&exts, name))
        .collect();
    if missing.is_empty() {
        return Some((pd, family as u32));
    }
    tracing::info!(
        ?missing,
        "Vulkan Video encode device skipped: an extension the open enables is not advertised"
    );
    None
}

/// What this device's Vulkan Video encode stack can do for one codec. An encode queue for the
/// codec may exist while the silicon declines the 10-bit profile; the two answers are independent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct VulkanEncodeCaps {
    pub supported: bool,
    pub eight_bit: bool,
    /// HEVC Main10 / AV1 Main at 10 bits (the HDR session profile).
    pub ten_bit: bool,
    /// The pairs the device's EFC converts; `None` without an EFC.
    pub efc: Option<crate::vcn_firmware::EfcPairs>,
    /// The device's VCN firmware; `None` off amdgpu.
    pub vcn: Option<crate::vcn_firmware::VcnFirmware>,
}

/// Probe [`VulkanEncodeCaps`] for `codec`, uncached: the resolution keeps the answer. Depth
/// answers come from `vkGetPhysicalDeviceVideoCapabilitiesKHR` against a profile at that depth,
/// the same query session open makes. `None` when the probe could not ask: no loader, no
/// instance, or no listed device owns `node`, which is how a GPU looks while its driver starts.
/// A device with no encode queue is an answer.
pub(crate) fn probe_encode_caps(node: &std::path::Path, codec: Codec) -> Option<VulkanEncodeCaps> {
    if codec == Codec::PyroWave {
        return Some(VulkanEncodeCaps::default());
    }
    // SAFETY: creates one Vulkan instance, issues only physical-device queries, and destroys it
    // on every path before returning — no handle derived from it escapes.
    // `Entry::load` only dlopens the loader (missing libvulkan → `Err`).
    // `device_owns_node`, `find_encode_device` and `depth_supported` get that live instance and
    // devices it enumerated.
    unsafe {
        let entry = ash::Entry::load().ok()?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let instance = match entry.create_instance(
            &vk::InstanceCreateInfo::default().application_info(&app),
            None,
        ) {
            Ok(instance) => instance,
            // The loader found no driver. Said once, apart from the line for a device with no
            // encode queue.
            Err(vk::Result::ERROR_INCOMPATIBLE_DRIVER) => {
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| {
                    tracing::warn!(
                        "no Vulkan driver loads on this box — until one does, Vulkan Video \
                         encode is off and a gamescope session can't start"
                    );
                });
                return None;
            }
            Err(_) => return None,
        };
        let (rdev, pci) = (
            super::vk_util::node_rdev(node),
            super::vk_util::node_pci_address(node),
        );
        let owns = |&pd: &_| super::vk_util::device_owns_node(&instance, pd, rdev, pci);
        let found = match instance.enumerate_physical_devices() {
            Ok(devices) if devices.iter().any(owns) => {
                Some(find_encode_device(&instance, &devices, node, codec).map(|(pd, _)| pd))
            }
            _ => None,
        };
        let caps = match found {
            Some(Some(pd)) => {
                let vq_inst = ash::khr::video_queue::Instance::new(&entry, &instance);
                let eight_bit = depth_supported(&vq_inst, pd, codec, false);
                let ten_bit = depth_supported(&vq_inst, pd, codec, true);
                Some(VulkanEncodeCaps {
                    supported: eight_bit || ten_bit,
                    eight_bit,
                    ten_bit,
                    efc: build::probe_efc_pairs(&instance, &vq_inst, pd, codec, !eight_bit),
                    vcn: build::vcn_firmware_of(&instance, pd),
                })
            }
            Some(None) => Some(VulkanEncodeCaps::default()),
            None => None,
        };
        instance.destroy_instance(None);
        caps
    }
}

/// Whether `pd` accepts an encode profile for `codec` at this bit depth and drives it to a
/// bitrate. Profile chain is [`VulkanVideoEncoder::open_inner`]'s, minus the RGB-conversion
/// struct. H.264 is High profile, which ends at 8 bits.
///
/// # Safety
/// `vq_inst` must wrap the live instance `pd` was enumerated from.
unsafe fn depth_supported(
    vq_inst: &ash::khr::video_queue::Instance,
    pd: vk::PhysicalDevice,
    codec: Codec,
    ten_bit: bool,
) -> bool {
    if ten_bit && codec == Codec::H264 {
        return false;
    }
    let mut ps = ProfileStack::new(codec, ten_bit, false);
    driver_caps(vq_inst, pd, ps.wire(), codec, std::ptr::null_mut())
        .is_ok_and(|c| rate_controlled(c.encode.rate_control_modes))
}

/// The encode operation of `codec`. PyroWave is no Vulkan Video codec: the open and the probes turn
/// it away before they ask, and it shares HEVC's arm wherever this file matches on the codec.
fn codec_op_for(codec: Codec) -> vk::VideoCodecOperationFlagsKHR {
    match codec {
        Codec::H264 => vk::VideoCodecOperationFlagsKHR::ENCODE_H264,
        Codec::Av1 => vk::VideoCodecOperationFlagsKHR::from_raw(
            super::vk_av1_encode::VIDEO_CODEC_OPERATION_ENCODE_AV1,
        ),
        Codec::H265 | Codec::PyroWave => vk::VideoCodecOperationFlagsKHR::ENCODE_H265,
    }
}

/// One-plane `DrmFormatModifierPropertiesEXT` entries for `fmt`, driver order.
///
/// # Safety
/// `instance`/`pd` must be live and paired.
unsafe fn one_plane_modifiers(
    instance: &ash::Instance,
    pd: vk::PhysicalDevice,
    fmt: vk::Format,
) -> Vec<u64> {
    pf_zerocopy::vkdev::format_modifiers(instance, pd, fmt)
        .into_iter()
        // Capture hands one fd/offset/stride.
        .filter(|p| p.drm_format_modifier_plane_count == 1)
        .map(|p| p.drm_format_modifier)
        .collect()
}

/// [`pf_zerocopy::vkdev::modifier_importable`] under the single video `profile`, when given.
///
/// # Safety
/// `instance`/`pd` must be live and paired; `profile` must be a fully-wired profile.
unsafe fn modifier_importable(
    instance: &ash::Instance,
    pd: vk::PhysicalDevice,
    fmt: vk::Format,
    modifier: u64,
    usage: vk::ImageUsageFlags,
    profile: Option<&vk::VideoProfileInfoKHR>,
) -> bool {
    let list =
        profile.map(|p| vk::VideoProfileListInfoKHR::default().profiles(std::slice::from_ref(p)));
    pf_zerocopy::vkdev::modifier_importable(instance, pd, fmt, modifier, usage, list.as_ref())
}

/// DRM modifiers the encode device accepts for a `fourcc` capture dmabuf in every
/// import mode the runtime can create: SAMPLED (compute CSC), TRANSFER_SRC
/// (padded-copy fallback), and VIDEO_ENCODE_SRC under the session's profile (RGB
/// conversion for packed RGB, the plain one for NV12/P010) at `ten_bit`. Packed RGB
/// needs the last two only where the session may encode on the EFC: `rgb_direct`, the
/// operator's switch, leaves it in use, and it converts `hdr`'s colours at `full_range`.
/// Driver order, LINEAR excluded, deduplicated. Unknown fourcc, or
/// any loader/instance/device/query failure, is an empty list — the offer stays
/// LINEAR rather than failing capture.
pub(crate) fn vulkan_capture_modifiers(
    node: &std::path::Path,
    codec: Codec,
    fourcc: u32,
    ten_bit: bool,
    hdr: bool,
    full_range: bool,
    rgb_direct: bool,
) -> Vec<u64> {
    if codec == Codec::PyroWave {
        return Vec::new();
    }
    let Some(fmt) = pf_zerocopy::drm::vk_format(fourcc) else {
        return Vec::new();
    };
    // SAFETY: fresh instance, physical-device queries only, destroyed on every path;
    // nothing derived from it escapes.
    unsafe {
        let Ok(entry) = ash::Entry::load() else {
            return Vec::new();
        };
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let Ok(instance) = entry.create_instance(
            &vk::InstanceCreateInfo::default().application_info(&app),
            None,
        ) else {
            return Vec::new();
        };
        // Same pick as `open_inner`: capture allocates against the device that encodes.
        let pd = instance
            .enumerate_physical_devices()
            .ok()
            .and_then(|devices| find_encode_device(&instance, &devices, node, codec))
            .map(|(pd, _)| pd);
        let mods = pd
            .map(|pd| {
                // The probe must name the profile the import will use: planar fourccs
                // (NV12/P010) go in under the native profile, packed RGB under EFC conversion.
                let packed = !matches!(fmt, NV12 | P010);
                let mut ps = ProfileStack::new(codec, ten_bit, packed);
                let encode_profile = *ps.wire();
                // Packed RGB is an encode source only on the EFC, by the probe the open asks.
                // Any other session samples it for the compute CSC, and the two RGB-direct
                // legs would refuse tiled modifiers that path takes.
                let vq_inst = ash::khr::video_queue::Instance::new(&entry, &instance);
                let efc = packed
                    && rgb_direct
                    && probe_rgb_direct(
                        &instance, &vq_inst, pd, codec, ten_bit, hdr, full_range, fmt,
                    )
                    .is_ok();
                let all_legs = [
                    (vk::ImageUsageFlags::SAMPLED, None),
                    (vk::ImageUsageFlags::TRANSFER_SRC, None),
                    (
                        vk::ImageUsageFlags::VIDEO_ENCODE_SRC_KHR,
                        Some(&encode_profile),
                    ),
                ];
                let legs = if packed && !efc {
                    &all_legs[..1]
                } else {
                    &all_legs[..]
                };
                let mut accepted: Vec<u64> = Vec::new();
                for m in one_plane_modifiers(&instance, pd, fmt) {
                    // LINEAR is appended by the capture offer, never probed here.
                    if m == 0 || accepted.contains(&m) {
                        continue;
                    }
                    let importable = |&(usage, profile): &(_, _)| {
                        modifier_importable(&instance, pd, fmt, m, usage, profile)
                    };
                    if legs.iter().all(importable) {
                        accepted.push(m);
                    }
                }
                accepted
            })
            .unwrap_or_default();
        instance.destroy_instance(None);
        mods
    }
}

/// What a producer's own NV12 or P010 may arrive as on this lane. Mesa's Intel driver encodes
/// only from a Y- or 4-tiled picture, so there the offer is those of
/// [`super::vaapi_native::INTEL_PLANAR_TILED`] the encode device lists and imports as its
/// source, and never LINEAR. Its format query also passes X-tiled, which the image create then
/// refuses. Every other device keeps LINEAR where it imports as the source. An empty list
/// withholds the planar format, and the capture stays on packed RGB.
pub(crate) fn vulkan_planar_capture_modifiers(
    node: &std::path::Path,
    codec: Codec,
    ten_bit: bool,
) -> Vec<u64> {
    const INTEL: u32 = 0x8086;
    // SAFETY: fresh instance, physical-device queries only, destroyed on every path;
    // nothing derived from it escapes.
    unsafe {
        let Ok(entry) = ash::Entry::load() else {
            return vec![0];
        };
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let Ok(instance) = entry.create_instance(
            &vk::InstanceCreateInfo::default().application_info(&app),
            None,
        ) else {
            return vec![0];
        };
        // Same pick as `open_inner`.
        let pd = instance
            .enumerate_physical_devices()
            .ok()
            .and_then(|devices| find_encode_device(&instance, &devices, node, codec))
            .map(|(pd, _)| pd);
        let fmt = if ten_bit { P010 } else { NV12 };
        let mut ps = ProfileStack::new(codec, ten_bit, false);
        let profile = ps.wire();
        let src = vk::ImageUsageFlags::VIDEO_ENCODE_SRC_KHR;
        let imports = |pd, m| modifier_importable(&instance, pd, fmt, m, src, Some(profile));
        let mods = match pd {
            Some(pd) if instance.get_physical_device_properties(pd).vendor_id == INTEL => {
                // Capture hands one fd with an offset and a stride per format plane.
                let listed: Vec<u64> = pf_zerocopy::vkdev::format_modifiers(&instance, pd, fmt)
                    .into_iter()
                    .filter(|p| p.drm_format_modifier_plane_count == 2)
                    .map(|p| p.drm_format_modifier)
                    .collect();
                super::vaapi_native::INTEL_PLANAR_TILED
                    .into_iter()
                    .filter(|m| listed.contains(m))
                    .filter(|&m| imports(pd, m))
                    .collect()
            }
            Some(pd) if !imports(pd, 0) => Vec::new(),
            _ => vec![0],
        };
        instance.destroy_instance(None);
        mods
    }
}

/// How `begin_encode_cmd` must acquire this frame's encode-source image.
#[derive(Clone, Copy, PartialEq)]
enum SrcAcquire {
    /// CSC path: `nv12` was written by this frame's compute batch (GENERAL layout; the
    /// csc_sem orders the queues).
    CscGeneral,
    /// First use of a DMA-BUF imported directly as the video source: acquire from the foreign
    /// producer (UNDEFINED preserves modifier-backed bytes) with a FOREIGN→encode-family transfer.
    DmabufFresh,
    /// Cached direct-source import: re-acquired from the foreign family out of GENERAL, the
    /// layout the previous release left it in. The producer's rewrite is fenced by
    /// `Frame::src_hold`, not by this barrier.
    DmabufCached,
    /// RGB-direct CPU upload: the compute queue copied the staging buffer in (semaphore
    /// ordered); transition TRANSFER_DST → VIDEO_ENCODE_SRC.
    CpuUpload,
}

/// Persistently mapped base of a slot's `bs` memory (HOST_VISIBLE, mapped once; coherent per
/// `Frame::bs_coherent`). `vkFreeMemory` implicitly unmaps, so teardown needs no explicit unmap.
struct BsPtr(*const u8);
// SAFETY: a Vulkan host mapping is a property of the allocation, not of the thread that mapped
// it (the spec places no thread affinity on mapped pointers); every dereference goes through the
// encoder's `&mut self`, so no concurrent access exists.
unsafe impl Send for BsPtr {}
impl Default for BsPtr {
    fn default() -> Self {
        Self(std::ptr::null())
    }
}

/// What the DPB slots hold and which of their pictures may answer a loss. A slot is untrusted
/// while it is empty or holds a picture the client may lack: one from a lost frame on, one coded
/// on a damaged chain, or part of an unfinished wave. A picture never regains trust; the next
/// one coded into its slot may have it. Pure, so tests run the recovery rules without a device.
struct RefSlots {
    /// Wire index per slot, -1 while untrusted: the loss domain.
    wire: Vec<i64>,
    /// The picture's number since its IDR per slot, -1 while empty: HEVC's POC, AV1's order hint
    /// and what H.264's `frame_num` counts.
    poc: Vec<i32>,
    /// The wire after the newest coded one.
    next: i64,
    /// Wire of the newest wave's first frame.
    wave_start: i64,
    /// The chain is damaged from this wire on, and so is each picture coded on it, until
    /// [`Self::store`] or [`Self::confirm`] sees a whole one.
    distrusted: Option<i64>,
}

impl RefSlots {
    fn new(slots: usize) -> Self {
        Self {
            wire: vec![-1; slots],
            poc: vec![-1; slots],
            next: 0,
            wave_start: 0,
            distrusted: None,
        }
    }

    /// File the picture submitted as frame `wire` in `slot`. A frame that leaves the chain (an
    /// IDR, an anchor, a confirmed reference) is whole, and so is the close of a wave begun
    /// since the distrust. Any other frame is worth what the chain before it is. In a session of
    /// [`ONE_REFERENCE_SLOTS`] the client drops the picture before this one, so its slot empties.
    fn store(&mut self, plan: &FramePlan, slot: usize, wire: i64, poc: i32) {
        if plan.refs == FrameRef::Idr || self.wire.len() == ONE_REFERENCE_SLOTS as usize {
            self.wire.fill(-1);
            self.poc.fill(-1);
        }
        if plan.wave.is_some_and(|w| w.index == 0) {
            self.wave_start = wire;
        }
        let swept = plan.wave.is_some_and(Wave::closes)
            && self.distrusted.is_some_and(|at| self.wave_start >= at);
        if plan.refs != FrameRef::Chain || swept {
            self.distrusted = None;
        }
        let whole = !plan.dirty && self.distrusted.is_none();
        self.wire[slot] = if whole { wire } else { -1 };
        self.poc[slot] = poc;
        self.next = wire + 1;
    }

    /// Withdraw trust from the slots in `mask`.
    fn taint(&mut self, mask: u32) {
        for (s, w) in self.wire.iter_mut().enumerate() {
            if mask & (1 << s) != 0 {
                *w = -1;
            }
        }
    }

    /// The next frame predicts from damage that nothing in flight repairs.
    fn distrust_chain(&mut self) {
        self.distrusted = Some(self.next);
    }

    /// Withdraw trust from every slot and from the chain that goes on from them. That takes the
    /// anchor of a loss still `armed`, so it stays armed only where a wave heals this client.
    fn distrust_all(&mut self, armed: &mut Option<i64>, wave_heals: bool) {
        self.taint(u32::MAX);
        self.distrust_chain();
        if !wave_heals {
            *armed = None;
        }
    }

    /// Answer the loss of the frames `lost`. `true`: frame-build repairs it from `armed`, or the
    /// wave in flight, `wave`, already sweeps it. `false`: no anchor, on a client no wave heals.
    /// The caller decides when that keyframe comes, so nothing stays armed: frame-build would
    /// code an IDR for it unasked. Until the keyframe the chain predicts from the loss.
    fn answer_loss(
        &mut self,
        armed: &mut Option<i64>,
        lost: std::ops::RangeInclusive<i64>,
        floor: Option<&crate::Acked>,
        kept: &crate::rfi::Kept,
        wave: Option<Wave>,
        wave_heals: bool,
    ) -> bool {
        let (first, last) = (*lost.start(), *lost.end());
        // "Resident and older than this loss" is not "the client decoded it" — after an earlier
        // loss recovered at wire r, wires in [a, r-1] stay candidates until the ring rolls them.
        let plan = crate::rfi::plan_slot_recovery(&trusted_refs(&self.wire), first, floor);
        self.taint(plan.tainted);
        if self.anchor(first, floor, kept).is_some() {
            *armed = Some(first);
            return true;
        }
        if wave_heals {
            // Frame-build starts a wave from this arm. One in flight that began after the loss
            // runs on.
            if !self.swept_by(wave, last) {
                *armed = Some(first);
            }
            return true;
        }
        self.distrust_chain();
        *armed = None;
        false
    }

    /// The client decoded a frame coded since the distrust clean, so the chain is whole again.
    fn confirm(&mut self, acked: Option<crate::Acked>) {
        if acked
            .zip(self.distrusted)
            .is_some_and(|(a, at)| a.last >= at)
        {
            self.distrusted = None;
        }
    }

    /// The anchor for a loss from `first`: with a `floor`, one the client confirmed.
    fn anchor(
        &self,
        first: i64,
        floor: Option<&crate::Acked>,
        kept: &crate::rfi::Kept,
    ) -> Option<(usize, i64)> {
        let refs = trusted_refs(&self.wire);
        crate::rfi::pick_recovery(&refs, first, floor)
            .or_else(|| kept.confirmed_pin(&refs).filter(|&(_, w)| w < first))
    }

    /// The newest picture the client confirmed: what a frame coded under `floor` references.
    fn confirmed(&self, floor: &crate::Acked, kept: &crate::rfi::Kept) -> Option<(usize, i64)> {
        let refs = trusted_refs(&self.wire);
        crate::rfi::pick_acked(&refs, floor).or_else(|| kept.confirmed_pin(&refs))
    }

    /// Whether the wave in flight repaints all that a loss up to `last` damaged: it began later.
    fn swept_by(&self, wave: Option<Wave>, last: i64) -> bool {
        wave.is_some_and(|w| !w.spoiled_by(Some(self.wave_start), self.next, last))
    }

    /// The POCs an HEVC slice header names, -1 for a slot it leaves out: the reference and every
    /// trusted picture. A strict decoder refuses a frame whose set names a picture it never got.
    fn listed_pocs(&self, ref_slot: usize) -> Vec<i32> {
        let listed = |s: usize| s == ref_slot || self.wire[s] >= 0;
        self.poc
            .iter()
            .enumerate()
            .map(|(s, &poc)| if listed(s) { poc } else { -1 })
            .collect()
    }
}

/// The trusted `(slot, wire)` pairs of [`RefSlots::wire`], for [`crate::rfi`]. Leaving -1 out is
/// exact because the loss start is non-negative.
fn trusted_refs(slot_wire: &[i64]) -> Vec<(usize, i64)> {
    slot_wire
        .iter()
        .enumerate()
        .filter_map(|(s, &w)| (w >= 0).then_some((s, w)))
        .collect()
}

/// The slot the `poc`th picture after an IDR overwrites: round robin from the IDR's slot 0, past
/// the reference and the two [`crate::rfi::Kept`] pictures a late loss anchors on.
fn setup_slot(poc: i32, ref_slot: usize, slot_wire: &[i64], kept: &crate::rfi::Kept) -> usize {
    let n = slot_wire.len();
    (0..n)
        .map(|k| (poc as usize + k) % n)
        .find(|&s| s != ref_slot && !(slot_wire[s] >= 0 && kept.holds(slot_wire[s])))
        .expect("a DPB larger than the reference and the two kept pictures")
}

/// S0 (past-reference) half of an HEVC short-term RPS that retains every picture in `slot_poc`
/// ([`RefSlots::listed_pocs`]), not just the active reference. HEVC 8.3.2: any DPB picture absent
/// from the current RPS is marked unused and reclaimed — an RPS naming only the active ref lets
/// the decoder evict the rest, so an RFI anchor then references a picture it already discarded.
/// `used_by_curr_pic` is set only for the real reference. `setup_idx` is excluded: its old
/// occupant dies with this frame, which also keeps retained count at `DPB_SLOTS - 1` + current
/// = the SPS `max_dec_pic_buffering` budget.
///
/// Returns `(num_negative_pics, delta_poc_s0_minus1, used_by_curr_pic_s0_flag)`.
fn build_h265_rps_s0(
    slot_poc: &[i32],
    setup_idx: usize,
    ref_poc: i32,
    cur_poc: i32,
) -> (u8, [u16; 16], u16) {
    // Newest first: S0 is descending POC (ascending delta from `cur_poc`).
    let mut pocs: Vec<i32> = slot_poc
        .iter()
        .enumerate()
        .filter(|&(s, &p)| s != setup_idx && p >= 0 && p < cur_poc)
        .map(|(_, &p)| p)
        .collect();
    pocs.sort_unstable_by(|a, b| b.cmp(a));
    pocs.truncate(16); // delta_poc_s0_minus1 capacity (STD_VIDEO_H265_MAX_DPB_SIZE)
    let mut deltas = [0u16; 16];
    let mut used = 0u16;
    let mut prev = cur_poc;
    for (i, &p) in pocs.iter().enumerate() {
        // Gap to the previous S0 entry (cumulative DeltaPocS0), not to the current picture.
        deltas[i] = (prev - p - 1) as u16;
        if p == ref_poc {
            used |= 1 << i;
        }
        prev = p;
    }
    (pocs.len() as u8, deltas, used)
}

/// One in-flight frame's private GPU resources. `submit()` records into a free slot and returns;
/// `poll()` reads the oldest once its fence signals. Cannot be shared while a submission is
/// outstanding. [`Frame::default`] is the all-null placeholder `open_inner` pre-pushes so
/// `make_frame` can build in place; destroying one is a no-op (`vkDestroy*` ignores null).
#[derive(Default)]
struct Frame {
    compute_cmd: vk::CommandBuffer,
    cmd: vk::CommandBuffer,
    csc_sem: vk::Semaphore, // compute → encode, this frame only
    fence: vk::Fence,
    query_pool: vk::QueryPool,
    // `PUNKTFUNK_PERF` timestamps: [0]=batch start, [1]=end. Null otherwise.
    ts_pool: vk::QueryPool,
    // Pool existence is not proof it was written: padded-RGB CPU-upload records its own
    // command buffer and writes none. Reading an unreset query with `WAIT` is undefined.
    ts_written: bool,
    bs: VkBufferAlloc,
    bs_ptr: BsPtr,
    /// False when `bs` sits in cached, non-coherent memory: `read_slot` invalidates first.
    bs_coherent: bool,
    // Padded RGB-direct only ([`RgbDirect::padded`]): ALIGNED encode-src in the capture's format.
    pad: VkImageAlloc,
    csc_set: vk::DescriptorSet, // Y/UV fixed; binding 0 (RGB) rewritten each use
    y: VkImageAlloc,
    uv: VkImageAlloc,
    /// CSC output and this frame's encode source. Format is [`yuv_format`] (NV12 or P010).
    nv12: VkImageAlloc,
    /// The CSC writes `nv12`'s planes through `y.view`/`uv.view`; `y`/`uv` own no image then.
    direct_planes: bool,
    // CPU staging, keyed on (format, width, height) — not format alone. CSC sizes the image
    // to the SOURCE frame; a format-only key copies past the allocation on a size change.
    cpu_img: Option<(VkImageAlloc, vk::Format, u32, u32)>,
    /// The upload buffer, its size and its mapping, kept until `vkFreeMemory` unmaps it.
    cpu_stage: Option<(VkBufferAlloc, u64, *mut u8)>,
    cursor: CursorPlane,
    pts_ns: u64,
    keyframe: bool,
    recovery_anchor: bool,
    recovery_point: bool,
    recovery_close: bool,
    /// Deferred-requeue hold cloned at submit, dropped when the fence signals. Extends
    /// "producer must not rewrite" across the async GPU read; the host's clone dies at the
    /// next capture, which with a ring of 2 is before this slot finishes.
    src_hold: Option<pf_frame::FrameHold>,
    /// The dmabuf this slot reads while it is in flight, by [`ImportCache`] key.
    src_key: Option<(u64, u64)>,
}

/// What a session opens for. [`VulkanVideoEncoder::open`] resolves it once and the session keeps
/// it, so a reopen restates only what changes.
#[derive(Clone)]
struct OpenSpec {
    /// The session GPU's render node; the session opens on the device that owns it.
    node: std::path::PathBuf,
    codec: Codec,
    /// Source size before alignment: AV1 render_size, HEVC's and H.264's cropping window.
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u64,
    /// RGB-direct (EFC) if [`probe_rgb_direct`] also passes.
    want_rgb: bool,
    /// Producer supplied native NV12/P010. Encodes the imported visible-size buffer directly:
    /// native sessions use TRUE-SIZE headers so RADV programs firmware padding and the source
    /// is never read past its extent. CSC/RGB paths keep app-aligned SPS ([`coded_size`]);
    /// an undersized direct source on those paths is an OOB-read class.
    native_nv12: bool,
    /// The negotiated producer-planar format — `Nv12`, or `P010` at ten bits. Meaningful only
    /// under `native_nv12`; the submit gate compares the frame's format and FourCC against it.
    native_fmt: PixelFormat,
    /// 10-bit session (HDR or 10-bit SDR). Every profile chain rebuilt after `open` must present
    /// the same depth.
    ten_bit: bool,
    /// HDR colour (BT.2020 PQ) vs BT.709 (SDR at either depth). Independent of `ten_bit`: a 10-bit
    /// SDR session has `ten_bit` set and `is_hdr` clear. A rebuilt session must keep the colour.
    is_hdr: bool,
    /// The range the CSC or EFC writes and the VUI or OBU states; `false` is studio.
    full_range: bool,
    /// The captured format as the RGB-direct picture format.
    src_rgb_fmt: vk::Format,
    /// Slices per picture the client asked for. AV1 has none.
    slices: u32,
    /// H.264 and HEVC state one reference picture and keep no older one to recover from. AV1
    /// states no count, and names an older picture only to answer a loss.
    single_reference: bool,
    /// The minimum QP asked for ([`VulkanVideoEncoder::least_qp`]).
    min_qp: MinQp,
    /// The env knobs the session opened with.
    knobs: Knobs,
}

/// `min_qp` inside the `(least, most)` QP the driver's rate control takes. `None` leaves the
/// driver its own minimum: none asked, or a driver that reports no range.
fn min_qp_in(min_qp: u8, (least, most): (i32, i32)) -> Option<i32> {
    (min_qp > 0 && least <= most).then(|| i32::from(min_qp).clamp(least, most))
}

pub struct VulkanVideoEncoder {
    _entry: ash::Entry,
    instance: ash::Instance,
    /// The physical device `device` was created on.
    pd: vk::PhysicalDevice,
    device: ash::Device,
    ext_fd: ash::khr::external_memory_fd::Device,
    vq_dev: ash::khr::video_queue::Device,
    venc_dev: ash::khr::video_encode_queue::Device,
    encode_queue: vk::Queue,
    compute_queue: vk::Queue,
    encode_family: u32,
    compute_family: u32,
    /// Dmabuf-acquire `src` family: `QUEUE_FAMILY_FOREIGN_EXT` when
    /// `VK_EXT_queue_family_foreign` is advertised and enabled, else core-1.1
    /// `QUEUE_FAMILY_EXTERNAL` (adds a same-driver precondition FOREIGN does not have).
    foreign_qfi: u32,
    mem_props: vk::PhysicalDeviceMemoryProperties,

    /// What this session was opened for. A reopen keeps it and changes only the source.
    spec: OpenSpec,

    session: vk::VideoSessionKHR,
    session_mem: Vec<vk::DeviceMemory>,
    params: vk::VideoSessionParametersKHR,
    // H.264 and HEVC = the parameter sets; AV1 = temporal-delimiter OBU + sequence-header OBU.
    header: Vec<u8>,
    // Empty for H.264 and HEVC; AV1 = a temporal-delimiter OBU (Vulkan emits only the frame OBU).
    frame_prefix: Vec<u8>,
    // HDR10 static metadata keyframes carry in-band (HEVC SEI, AV1 metadata OBUs).
    hdr_meta: Option<pf_frame::HdrMeta>,

    /// The DPB array image; its per-layer views are `dpb_views`, so `dpb.view` is null.
    dpb: VkImageAlloc,
    dpb_views: Vec<vk::ImageView>,
    slots: RefSlots,
    prev_slot: usize,
    /// The newest frame the client confirmed, while the host holds confirmed references.
    reference_floor: Option<crate::Acked>,
    /// A wave heals this client's decoder ([`Encoder::set_wave_heals`]).
    wave_heals: bool,
    /// What the client confirmed it decoded clean, whatever the link.
    confirmed: Option<crate::Acked>,
    /// The two pictures [`setup_slot`] never overwrites: a late loss's anchor.
    kept: crate::rfi::Kept,

    csc_pipe: vk::Pipeline,
    csc_layout: vk::PipelineLayout,
    csc_dsl: vk::DescriptorSetLayout,
    csc_pool: vk::DescriptorPool,
    sampler: vk::Sampler,
    import_cache: ImportCache,
    /// LINEAR sources this device reads as words, beside `import_cache`'s images.
    words: WordsCache,

    frames: Vec<Frame>,
    /// Which slot records next and which slots the GPU still owes.
    ring: Ring,
    /// Pipelined retrieve (`set_pipelined`): `poll` probes the oldest fence instead of
    /// waiting on it, and `fence_waiter` tells the loop when it signals.
    pipelined: bool,
    /// The loop's AU wake ([`Encoder::set_au_wake`]), carried across a reopen.
    au_wake: crate::AuWake,
    /// Waits each pipelined slot's fence and rings `au_wake`. Spawned by the first pipelined
    /// submit; `Drop` joins it before the device goes.
    fence_waiter: Option<crate::DoneWaiter<vk::Fence>>,
    /// A fence outlived its bounded wait: `Drop` leaves the teardown to a thread.
    wedged: bool,
    bs_size: u64,
    /// `nonCoherentAtomSize`: `read_slot` rounds a non-coherent invalidate up to it.
    bs_atom: u64,
    cmd_pool: vk::CommandPool,
    compute_pool: vk::CommandPool,

    bitrate: u64,
    fps: u32,
    /// Rate-control mode, resolved once at open from `rateControlModes`: VBR when advertised,
    /// else CBR. Always `average_bitrate == max_bitrate`. CBR stuffs filler on underspent frames
    /// and Vulkan has no filler-suppression control; VBR permits the underspend.
    rc_mode: vk::VideoEncodeRateControlModeFlagsKHR,
    /// HRD window `(virtualBufferSizeInMs, initialVirtualBufferSizeInMs)`. House ~1-frame
    /// window ([`crate::vbv_window_ms`]) under VBR; loose `(1000, 500)` under CBR — tightening
    /// CBR is a filler regression. Latched so the three `rc_info` sites (one declare, two
    /// install) cannot drift (`VUID-vkCmdBeginVideoCodingKHR-pBeginInfo-08254`).
    vbv_ms: (u32, u32),
    /// `VkVideoEncodeCapabilitiesKHR::maxBitrate`. Bounds `bitrate` at open and every retarget.
    /// 0 means "not filled in" — treated as unbounded.
    hw_max_bitrate: u64,
    /// Resolved quality level ([`Knobs::vulkan_quality`], clamped). First-frame
    /// `ENCODE_QUALITY_LEVEL` and session-parameters must match.
    quality_level: u32,
    /// `PUNKTFUNK_PERF` timestamp period (ns). 0.0 = disabled or unsupported.
    ts_period_ns: f64,
    perf_at: std::time::Instant,
    /// The window's slowest import, submit, wait and read, with the stall warning's clock.
    phases: PhaseStats,
    /// Lays out CPU payloads for the staging buffer; its scratch is reused across frames.
    cpu_ingest: CpuIngest,
    /// RGB-direct (EFC) config. `Some` ⇒ picture format is the captured RGB, VCN does CSC;
    /// `None` ⇒ compute CSC. Fixed per session (picture format is baked into the video session).
    rgb: Option<RgbDirect>,
    /// The host's crop and scale ahead of the CSC ([`Encoder::set_input_crop`]). CSC sessions only.
    reframe: Option<Reframe>,
    /// Row-based intra refresh is enabled on the session and its device. `None` = unavailable.
    intra_refresh: Option<IntraRefreshCaps>,
    /// Wave in flight, if any. Set at frame-build, read by the record paths for that same
    /// frame, advanced in `post_submit_bookkeeping`. An IDR or an anchor P abandons it.
    wave: Option<Wave>,

    /// What the firmware may carry unspent since the last RESET, on a VCN that carries any
    /// ([`crate::VcnFirmware::carries_unspent`]).
    rate_unspent: Option<Unspent>,
    /// Rate not yet installed. Next `record_submit` emits `ENCODE_RATE_CONTROL` (or folds it
    /// into the first frame's RESET+RC), then promotes it into `bitrate` — which must keep
    /// naming the session's current state (every begin-coding declares it).
    pending_bitrate: Option<u64>,

    // Coded extent: `spec`'s size aligned ([`coded_size`]).
    width: u32,
    height: u32,
    /// The first block of each slice ([`slice_cut`]): a macroblock or a CTB. Empty for AV1.
    slices: Vec<u32>,
    /// H.264 wave pictures are coded without the deblocking filter. RADV repaints no overlap rows
    /// for it, so the filter would smear the dirty rows over the edge of the clean ones.
    wave_unfiltered: bool,
    /// The session GPU's PCI vendor.
    vendor_id: u32,
    /// The QP bounds the driver takes ([`Self::least_qp`]).
    qp_range: (i32, i32),
    /// The AV1 frame size the bitstream states ([`av1_coded_frame`]). Unused for the others.
    av1_frame: vk::Extent2D,
    /// AV1 tile columns and rows ([`record::av1_tile_layout`]). Unused for the others.
    av1_tiles: (u8, u8),
    /// The lowest quantizer index the AV1 rate control may pick; 0 is lossless. At 10 bit
    /// NVIDIA's driver writes key frames below 8 that dav1d and libaom refuse.
    av1_min_q: u32,
    poc: i32,          // the next picture's number since its IDR ([`RefSlots::poc`])
    enc_count: u64,    // frames coded; names an import whose fd has no identity
    auto_wire: i64,    // fallback when submit() (not submit_indexed) is used
    first_frame: bool, // RESET + DPB layout + RC install + IDR
    /// Whether the session object currently has a non-default RC mode. Not `!first_frame`:
    /// `reset()` re-arms `first_frame` without touching the session, so CBR is still current.
    /// Keying the begin-coding declaration on `first_frame` would omit it after every reset
    /// (`VUID-vkCmdBeginVideoCodingKHR-pBeginInfo-08253`). Set on install; cleared only by a
    /// new session.
    rc_installed: bool,
    force_kf: bool, // request_keyframe / non-recoverable loss → next frame is IDR
    pending_loss: Option<i64>, // invalidate_ref_frames(first) → recover on next frame
    pending: VecDeque<EncodedFrame>,
    /// A cursor-blend session that may run on EFC while no cursor reaches it
    /// ([`Self::switch_for_cursor`]). False pins whatever `open` chose.
    cursor_switch: bool,
    /// This mode passed the EFC probe; without it a switch to EFC would build for nothing.
    rgb_capable: bool,
    /// First submit without a cursor since one was last visible.
    cursorless_since: Option<std::time::Instant>,
    /// The session of the pair that is not encoding, on the EFC when this one is on the CSC.
    other: OtherSession,
}

// SAFETY: the encoder moves to the encode thread once and is used only there. The fence waiter
// shares the device and slot fences but only waits; `Drop` joins it first. Every other Vulkan
// handle is owned and never shared. Matches `NvencCudaEncoder`'s `unsafe impl Send`.
unsafe impl Send for VulkanVideoEncoder {}

impl VulkanVideoEncoder {
    /// Open a session. `cursor_blend` means the encoder may receive cursor bitmaps to composite.
    /// EFC cannot blend, so those sessions default to CSC; everywhere else RGB-direct is the
    /// default wherever the probe passes. `PUNKTFUNK_VULKAN_RGB_DIRECT=0` turns it off; `=1` does
    /// not override a cursor-blend session (see [`Knobs::vulkan_rgb_direct`]).
    pub fn open(
        node: &std::path::Path,
        codec: Codec,
        format: PixelFormat,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        cursor_blend: bool,
        // Negotiated depth. A 10-bit SDR session may capture an 8-bit surface, so `format` is
        // not 10-bit and the depth must come from here.
        bit_depth: u8,
        // The session's colour: BT.2020 PQ, else BT.709. Not read off `format`: gamescope's
        // P010 and packed 10-bit are SDR too.
        hdr: bool,
        // The session's range. A producer's NV12 or P010 arrives at it from capture's pod.
        full_range: bool,
        slices: u32,
        single_reference: bool,
        knobs: &Knobs,
    ) -> Result<Self> {
        // A producer's own planar picture: NV12 at eight bits, P010 at ten.
        let native_nv12 = matches!(format, PixelFormat::Nv12 | PixelFormat::P010);
        // Dispatcher already consulted `probe_encode_caps`; the profile query inside open re-checks.
        let is_hdr = hdr;
        // Depth: HDR, or a 10-bit SDR session (BT.709) on an 8-bit or a 10-bit capture.
        let ten_bit = is_hdr || bit_depth >= 10;
        // Native planar is NV12 at eight bits or P010 at ten — a crossed pair (e.g. P010 bytes
        // on an 8-bit session) describes no source this encoder can program.
        ensure!(
            !native_nv12 || native_planar_format_matches(format, ten_bit),
            "vulkan-encode (native planar): {format:?} does not match session depth \
             (ten_bit={ten_bit})"
        );
        // RGB-direct needs the captured format as the session picture format. BGRA default is
        // only for CPU-only layouts, which never reach that arm.
        let src_rgb_fmt = pixel_to_vk(format).unwrap_or(vk::Format::B8G8R8A8_UNORM);
        // Cursor-blend outranks an explicit RGB-direct pin: EFC cannot composite, and
        // negotiation promised the client a composited pointer.
        if cursor_blend && knobs.vulkan_rgb_direct == Some(true) {
            tracing::info!(
                "PUNKTFUNK_VULKAN_RGB_DIRECT=1 ignored for this session — it composites the \
                 pointer, which the EFC front-end cannot; using the compute-CSC path"
            );
        }
        let want_rgb = !native_nv12 && !cursor_blend && knobs.vulkan_rgb_direct.unwrap_or(true);
        let mut enc = Self::open_opts_inner(OpenSpec {
            node: node.to_path_buf(),
            codec,
            width,
            height,
            fps,
            bitrate: bitrate_bps,
            want_rgb,
            native_nv12,
            native_fmt: format,
            ten_bit,
            is_hdr,
            full_range,
            src_rgb_fmt,
            slices,
            single_reference: single_reference && codec != Codec::Av1,
            min_qp: MinQp::Off,
            knobs: knobs.clone(),
        })?;
        enc.cursor_switch = cursor_blend
            && !native_nv12
            && knobs.vulkan_rgb_direct != Some(false)
            && enc.rgb_capable;
        Ok(enc)
    }

    /// The session's minimum QP. Call before the first frame. A session this one builds later
    /// takes the same.
    pub fn set_min_qp(&mut self, min_qp: MinQp) {
        self.spec.min_qp = min_qp;
    }

    /// The minimum QP of this session's rate control ([`min_qp_in`]). CBR takes none: it fills
    /// what a small frame leaves.
    pub fn least_qp(&self) -> Option<i32> {
        if self.rc_mode == vk::VideoEncodeRateControlModeFlagsKHR::CBR {
            return None;
        }
        let (spec, depth) = (&self.spec, if self.spec.ten_bit { 10 } else { 8 });
        let (api, vendor) = (EncoderApi::Vulkan, self.vendor_id);
        let qp = (spec.min_qp).limit(api, vendor, spec.codec, depth, spec.is_hdr);
        min_qp_in(qp, self.qp_range)
    }

    /// This session's spec for one on the EFC (`want_rgb`) or the CSC, at the rate it runs now.
    fn respec(&self, want_rgb: bool) -> OpenSpec {
        OpenSpec {
            want_rgb,
            bitrate: self.pending_bitrate.unwrap_or(self.bitrate),
            ..self.spec.clone()
        }
    }

    /// `open` with the RGB-direct request explicit (smoke tests: env mutation races parallel
    /// tests). `want_rgb` engages RGB-direct only if [`probe_rgb_direct`] also passes.
    #[cfg(test)]
    pub(crate) fn open_opts(
        codec: Codec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        want_rgb: bool,
    ) -> Result<Self> {
        Self::open_opts_depth(
            codec,
            width,
            height,
            fps,
            bitrate_bps,
            want_rgb,
            false,
            false,
        )
    }

    /// [`open_opts`](Self::open_opts) with depth and colour explicit. HDR takes the packed
    /// 2:10:10:10 source the capture negotiates (`xRGB_210LE` → `A2R10G10B10_UNORM_PACK32`); SDR
    /// (8- or 10-bit) takes the 8-bit BGRA source and, at ten bits, encodes Main10/AV1-10 as 709.
    #[cfg(test)]
    pub(crate) fn open_opts_depth(
        codec: Codec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        want_rgb: bool,
        ten_bit: bool,
        is_hdr: bool,
    ) -> Result<Self> {
        Self::open_opts_inner(OpenSpec {
            node: super::vk_util::box_node(),
            codec,
            width,
            height,
            fps,
            bitrate: bitrate_bps,
            want_rgb,
            native_nv12: false,
            native_fmt: PixelFormat::Nv12,
            ten_bit,
            is_hdr,
            full_range: true,
            src_rgb_fmt: if is_hdr {
                vk::Format::A2R10G10B10_UNORM_PACK32
            } else {
                vk::Format::B8G8R8A8_UNORM
            },
            slices: tests::smoke_slices(),
            single_reference: false,
            min_qp: MinQp::Off,
            knobs: Knobs::from_env(),
        })
    }

    /// Open `spec` on the device that owns its node.
    fn open_opts_inner(spec: OpenSpec) -> Result<Self> {
        let (codec, ten_bit) = (spec.codec, spec.ten_bit);
        if codec == Codec::PyroWave || (codec == Codec::H264 && ten_bit) {
            bail!("no Vulkan Video profile for {codec:?} (ten_bit={ten_bit})");
        }
        // SAFETY: `open_inner` only issues Vulkan calls whose preconditions it establishes itself
        // (valid instance/device, correctly-chained create-infos); all handles are freshly created
        // here and owned by the returned `Self`. No aliasing or outside invariants are involved.
        unsafe { Self::open_inner(spec) }
    }

    unsafe fn open_inner(spec: OpenSpec) -> Result<Self> {
        // `is_hdr` is the colour axis (BT.2020 PQ vs BT.709), not `hdr`: this fn binds `hdr` to
        // the parameter-set header bytes below.
        let OpenSpec {
            codec,
            width: rw,
            height: rh,
            want_rgb,
            native_nv12,
            native_fmt,
            ten_bit,
            is_hdr,
            full_range,
            src_rgb_fmt,
            single_reference,
            ..
        } = spec;
        // H.264 and HEVC crop the coded size in the SPS; AV1 signals the crop via render_size.
        let (w, h) = coded_size(codec, rw, rh);
        let fps = spec.fps.max(1);
        let bitrate = spec.bitrate.max(1_000_000);
        use super::vk_av1_encode as av1b;
        use super::vk_intra_refresh as vir;
        use super::vk_valve_rgb as vrgb;
        let av1 = codec == Codec::Av1;
        let entry = ash::Entry::load().context("load vulkan loader")?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let instance = entry
            .create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app),
                None,
            )
            .context("create instance")?;
        // Mirror every created object into `guard` so an early `?`/`bail!` unwinds exactly what
        // was built ([`VkTeardown`]). Locals alias the handles; `Ok(Self)` disarms the guard.
        let mut guard = VkTeardown::new(instance.clone());

        let vq_inst = ash::khr::video_queue::Instance::new(&entry, &instance);

        // Same scan as the negotiation-time probe ([`find_encode_device`]); a mirrored copy
        // goes stale the first time dispatch grows a case.
        let (pd, encode_family) = find_encode_device(
            &instance,
            &instance.enumerate_physical_devices()?,
            &spec.node,
            codec,
        )
        .with_context(|| {
            format!(
                "no VK_KHR_video_encode queue for the requested codec on {}",
                spec.node.display()
            )
        })?;
        let mem_props = instance.get_physical_device_memory_properties(pd);

        // The conversion's family and its timestamp support (`valid_bits==0` ⇒ no timestamps).
        let (compute_family, compute_ts_bits) = {
            let qf = instance.get_physical_device_queue_family_properties(pd);
            let flags: Vec<_> = qf.iter().map(|q| q.queue_flags).collect();
            let fam = compute_family(&flags).context("no compute queue")?;
            (fam as u32, qf[fam].timestamp_valid_bits)
        };
        // `PUNKTFUNK_PERF`. `ts_period_ns==0.0` keeps timestamp sites off the hot path.
        let ts_period_ns = if pf_host_config::config().perf && compute_ts_bits > 0 {
            instance
                .get_physical_device_properties(pd)
                .limits
                .timestamp_period as f64
        } else {
            0.0
        };

        // Encode source before profile: EFC RGB conversion changes profile identity;
        // producer-native NV12 uses the ordinary 4:2:0 profile.
        let aligned = rw == w && rh == h;
        let rgb_probe = if native_nv12 {
            Err("not-probed(native NV12 source selected)")
        } else {
            probe_rgb_direct(
                &instance,
                &vq_inst,
                pd,
                codec,
                ten_bit,
                is_hdr,
                full_range,
                src_rgb_fmt,
            )
        };
        let rgb_cfg: Option<RgbDirect> = match (&rgb_probe, want_rgb) {
            (Ok((x, y)), true) => {
                let true_extent = !aligned && spec.knobs.vulkan_rgb_true_extent;
                Some(RgbDirect {
                    x_offset: *x,
                    y_offset: *y,
                    padded: !aligned && !true_extent,
                    true_extent,
                })
            }
            _ => None,
        };
        if native_nv12 {
            log_native_nv12_source(native_fmt, (rw, rh), (w, h));
        } else {
            log_rgb_direct_source(&rgb_probe, want_rgb, &rgb_cfg, spec.knobs.vulkan_rgb_direct);
        }

        // Encode profile, from the same constructor every later image profile uses. A device
        // that cannot encode 10-bit fails the caps query below with
        // VIDEO_PROFILE_FORMAT_NOT_SUPPORTED, and a failed Vulkan open falls back to VAAPI.
        let mut ps = ProfileStack::new(codec, ten_bit, rgb_cfg.is_some());
        let profile = *ps.wire();

        // Device extensions, queried once: the intra-refresh caps chain below and the
        // `VK_EXT_queue_family_foreign` decision both read it.
        let dev_ext_props = instance
            .enumerate_device_extension_properties(pd)
            .unwrap_or_default();
        let EncodeCaps {
            std_hdr,
            max_dpb_slots,
            min_bs_align,
            max_quality_levels,
            rate_control_modes,
            hw_max_bitrate,
            max_level,
            max_slices,
            slices_unaligned,
            qp_range,
            h264_transform_8x8,
            h265_blocks,
            av1_superblock128,
            av1_coded_align,
            intra_refresh,
        } = query_encode_caps(
            &instance,
            &vq_inst,
            pd,
            &profile,
            codec,
            (w, h),
            &dev_ext_props,
        )?;
        // Spec: valid levels are 0..maxQualityLevels, ordered fastest→best (`maxQualityLevels >= 1`).
        // RADV sends a VCN preset op only under an explicit level control, so the session
        // installs this level on its first frame.
        let quality_level = spec
            .knobs
            .vulkan_quality
            .unwrap_or(0)
            .min(max_quality_levels.saturating_sub(1));
        tracing::info!(
            quality_level,
            max_quality_levels,
            "vulkan-encode: quality level (0 = fastest preset; PUNKTFUNK_VULKAN_QUALITY overrides)"
        );
        let (rc_mode, vbv_ms, bitrate) = rc_plan(
            rate_control_modes,
            spec.knobs.vulkan_rc.as_deref(),
            fps,
            bitrate,
            hw_max_bitrate,
        );
        let rate_unspent = build::vcn_firmware_of(&instance, pd)
            .filter(|vcn| vcn.carries_unspent())
            .map(|_| Unspent::new(rc_mode == vk::VideoEncodeRateControlModeFlagsKHR::CBR));
        if rate_unspent.is_some() {
            tracing::info!(
                "vulkan-encode: VCN before generation 4 — the stream restarts on a count"
            );
        }
        // Enable `VK_EXT_queue_family_foreign` when advertised so dmabuf-acquire FOREIGN src
        // is spec-legal.
        let foreign_ok =
            crate::vk_util::ext_advertised(&dev_ext_props, ash::ext::queue_family_foreign::NAME);
        let foreign_qfi = if foreign_ok {
            vk::QUEUE_FAMILY_FOREIGN_EXT
        } else {
            tracing::warn!(
                "VK_EXT_queue_family_foreign not advertised — dmabuf acquires use the core \
                 QUEUE_FAMILY_EXTERNAL substitute (this arm has no fleet hardware; report it)"
            );
            vk::QUEUE_FAMILY_EXTERNAL
        };
        let EncodeDevice {
            device,
            encode_queue,
            compute_queue,
            ext_fd,
            vq_dev,
            venc_dev,
        } = create_encode_device(
            &instance,
            pd,
            encode_family,
            compute_family,
            codec,
            rgb_cfg.is_some(),
            intra_refresh.is_some(),
            foreign_ok,
            &dev_ext_props,
        )?;
        guard.device = Some(device.clone());
        guard.vq_dev = Some(vq_dev.clone());

        // AV1 pins max level from caps via a chained create-info.
        let av1_sci = av1b::VideoEncodeAV1SessionCreateInfoKHR {
            s_type: av1b::stype(av1b::ST_SESSION_CREATE_INFO),
            p_next: std::ptr::null(),
            use_max_level: vk::TRUE,
            max_level,
        };
        // RGB-direct: picture format is captured RGB; chained create-info selects EFC conversion.
        // DPB stays YUV (reconstruction is). Built unconditionally; chained only when active.
        let mut rgb_sci = vrgb::VideoEncodeSessionRgbConversionCreateInfoVALVE {
            s_type: vrgb::stype(vrgb::ST_SESSION_CREATE_INFO),
            p_next: std::ptr::null(),
            rgb_model: rgb_model_for(is_hdr),
            rgb_range: rgb_range_for(full_range),
            x_chroma_offset: rgb_cfg.as_ref().map_or(0, |c| c.x_offset),
            y_chroma_offset: rgb_cfg.as_ref().map_or(0, |c| c.y_offset),
        };
        let mut session_ci = vk::VideoSessionCreateInfoKHR::default()
            .queue_family_index(encode_family)
            .video_profile(&profile)
            .picture_format(if rgb_cfg.is_some() {
                src_rgb_fmt
            } else {
                yuv_format(ten_bit)
            })
            .max_coded_extent(vk::Extent2D {
                width: w,
                height: h,
            })
            .reference_picture_format(yuv_format(ten_bit))
            .max_dpb_slots(max_dpb_slots.min(DPB_SLOTS + 1))
            .max_active_reference_pictures(1)
            .std_header_version(&std_hdr);
        if av1 {
            session_ci.p_next = &av1_sci as *const _ as *const c_void;
        }
        if rgb_cfg.is_some() {
            // Chain ahead of whatever is already there (AV1 create-info keeps its place).
            rgb_sci.p_next = session_ci.p_next;
            session_ci.p_next = &rgb_sci as *const _ as *const c_void;
        }
        // The mode is fixed per session; a frame opts in per encode. Declaring it costs
        // nothing on RADV, which programs an empty stripe for frames without the bit.
        let mut ir_sci = vir::VideoEncodeSessionIntraRefreshCreateInfoKHR {
            s_type: vir::stype(vir::ST_SESSION_CREATE_INFO),
            p_next: std::ptr::null(),
            intra_refresh_mode: vir::MODE_BLOCK_ROW_BASED,
        };
        if intra_refresh.is_some() {
            ir_sci.p_next = session_ci.p_next;
            session_ci.p_next = &ir_sci as *const _ as *const c_void;
        }
        let mut session = vk::VideoSessionKHR::null();
        let r = (vq_dev.fp().create_video_session_khr)(
            device.handle(),
            &session_ci,
            std::ptr::null(),
            &mut session,
        );
        if r != vk::Result::SUCCESS {
            bail!("create_video_session: {r:?}");
        }
        guard.session = session;
        bind_session_memory(
            &device,
            &vq_dev,
            &mem_props,
            session,
            &mut guard.session_mem,
        )?;

        // Native NV12 (and AV1+RGB true-extent) author TRUE-SIZE headers: RADV programs firmware
        // padding from matching `codedExtent`. AV1 forbids sequence header (`flags-10324`) or
        // reference slots (`flags-10325`) disagreeing with source unless FRAME_SIZE_OVERRIDE /
        // MOTION_VECTOR_SCALING (RADV has neither). HEVC RGB stays aligned (conformance window),
        // and H.264 states whole macroblocks for every source.
        let radv = build::is_radv(&instance, pd);
        let (hdr_w, hdr_h) = if codec == Codec::H264 {
            (w, h)
        } else if native_nv12 && !av1 {
            h265_source_size(rw, rh, radv)
        } else if native_nv12 || (av1 && rgb_cfg.as_ref().is_some_and(|c| c.true_extent)) {
            (rw, rh)
        } else {
            (w, h)
        };
        let slices = if av1 {
            Vec::new()
        } else {
            let block = match codec {
                Codec::H264 => MB,
                Codec::H265 | Codec::Av1 | Codec::PyroWave => 1 << h265_blocks.0,
            };
            let cut = slice_cut(
                spec.slices,
                max_slices,
                slices_unaligned,
                hdr_w.div_ceil(block),
                hdr_h.div_ceil(block),
            );
            tracing::info!(
                asked = spec.slices,
                recorded = cut.len(),
                driver_max = max_slices,
                unaligned = slices_unaligned,
                block,
                "vulkan-encode: slices per picture"
            );
            cut
        };
        // The driver still codes AV1 on its own grid and pads the source to it, so the header
        // the client parses states that size and render_size carries `rw`×`rh`.
        let av1_frame = av1_coded_frame(hdr_w, hdr_h, av1_coded_align);
        let stream = level::Stream {
            width: w,
            height: h,
            fps,
        };
        let mut ref_slots = if single_reference {
            ONE_REFERENCE_SLOTS
        } else {
            DPB_SLOTS
        };
        let (params, header, frame_prefix) = if codec == Codec::H264 {
            let (level_idc, slots) = level::h264(stream, max_level);
            // One picture more than the slots: the placeholder a decoder files for a lost one.
            let mut references = slots + 1;
            if single_reference {
                references = 1;
            } else {
                ref_slots = slots;
            }
            let (p, hdr) = build_parameters_h264(
                &device,
                &vq_dev,
                &venc_dev,
                session,
                (w, h),
                (rw, rh),
                level_idc,
                references,
                h264_transform_8x8,
                quality_level,
                full_range,
            )?;
            (p, hdr, Vec::new())
        } else if av1 {
            build_parameters_av1(
                &device,
                &vq_dev,
                session,
                hdr_w,
                hdr_h,
                av1_frame,
                level::av1(stream, bitrate, max_level),
                av1_superblock128,
                quality_level,
                ten_bit,
                is_hdr,
                full_range,
                av1_chroma_position(
                    rgb_cfg.as_ref().map(|c| (c.x_offset, c.y_offset)),
                    native_nv12,
                ),
            )?
        } else {
            let (p, hdr) = build_parameters_h265(
                &device,
                &vq_dev,
                &venc_dev,
                session,
                hdr_w,
                hdr_h,
                rw,
                rh,
                level::h265(stream, DPB_SLOTS, max_level),
                ref_slots,
                h265_blocks,
                quality_level,
                ten_bit,
                is_hdr,
                full_range,
            )?;
            (p, hdr, Vec::new())
        };
        guard.params = params;

        let mut profile_list =
            vk::VideoProfileListInfoKHR::default().profiles(std::slice::from_ref(&profile));
        let dpb = make_video_image(
            &device,
            &mem_props,
            yuv_format(ten_bit),
            w,
            h,
            DPB_SLOTS,
            vk::ImageUsageFlags::VIDEO_ENCODE_DPB_KHR,
            &mut profile_list,
            &[],
        )?;
        guard.dpb = dpb;
        for slot in 0..DPB_SLOTS {
            guard
                .dpb_views
                .push(make_view(&device, dpb.image, yuv_format(ten_bit), slot)?);
        }

        // Per-frame images/buffers are built in `make_frame`; only the queue-family list is shared.
        let fams = if compute_family == encode_family {
            vec![]
        } else {
            vec![compute_family, encode_family]
        };

        let sampler = device.create_sampler(
            &vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::NEAREST)
                .min_filter(vk::Filter::NEAREST)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
            None,
        )?;
        guard.sampler = sampler;
        let (csc_dsl, csc_layout, csc_pipe) =
            build_csc_pipeline(&device, &mut guard, ten_bit, is_hdr, full_range)?;
        let nframes = spec.knobs.vulkan_inflight.unwrap_or(RING_DEFAULT);
        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                // Binding 0 (RGB) + binding 3 (cursor) per set.
                .descriptor_count(2 * nframes as u32),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_IMAGE)
                .descriptor_count(2 * nframes as u32),
            // Binding 4 (a LINEAR source's words) + binding 5 (the decode tables) per set.
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(2 * nframes as u32),
        ];
        let csc_pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(nframes as u32)
                .pool_sizes(&pool_sizes),
            None,
        )?;
        guard.csc_pool = csc_pool;
        let vendor_id = instance.get_physical_device_properties(pd).vendor_id;
        guard.words = WordsCache::new(&device, &mem_props, vendor_id)?;
        let nvidia = vendor_id == pf_gpu::VENDOR_NVIDIA;

        let bs_size = align_up(3 * w as u64 * h as u64 + (1 << 16), min_bs_align);
        let limits = instance.get_physical_device_properties(pd).limits;
        let bs_atom = limits.non_coherent_atom_size.max(1);
        let cmd_pool = device.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(encode_family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )?;
        guard.cmd_pool = cmd_pool;
        let compute_pool = device.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(compute_family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )?;
        guard.compute_pool = compute_pool;

        // The CSC targets the picture's planes where the driver allows a storage view on them;
        // otherwise it writes scratch planes copied into the picture (two extra 4K copies).
        let csc = rgb_cfg.is_none() && !native_nv12;
        let direct_planes = csc
            && spec.knobs.vulkan_direct_planes
            && probe_yuv_storage_planes(&vq_inst, pd, &profile, yuv_format(ten_bit));
        if csc {
            tracing::info!(
                direct_planes,
                "vulkan-encode: compute CSC writes the picture planes"
            );
        }
        for _ in 0..nframes {
            // Pre-push a null Frame and build in place so a mid-`make_frame` failure leaves
            // the partial handles in the guard rather than losing them with the Err.
            guard.frames.push(Frame::default());
            make_frame(
                &device,
                &mem_props,
                w,
                h,
                &fams,
                &profile,
                &mut profile_list,
                csc_dsl,
                csc_pool,
                cmd_pool,
                compute_pool,
                bs_size,
                sampler,
                ts_period_ns > 0.0
                    && ((rgb_cfg.is_none() && !native_nv12)
                        || rgb_cfg.as_ref().is_some_and(|c| c.padded)),
                csc,
                rgb_cfg
                    .as_ref()
                    .is_some_and(|c| c.padded)
                    .then_some(src_rgb_fmt),
                ten_bit,
                direct_planes,
                guard.frames.last_mut().expect("frame just pushed"),
            )?;
        }

        // Move collections out and disarm the guard; from here `Self::Drop` is the teardown path.
        let session_mem = std::mem::take(&mut guard.session_mem);
        let dpb_views = std::mem::take(&mut guard.dpb_views);
        let frames = std::mem::take(&mut guard.frames);
        let words = std::mem::take(&mut guard.words);
        std::mem::forget(guard);

        Ok(Self {
            _entry: entry,
            instance,
            pd,
            device,
            ext_fd,
            vq_dev,
            venc_dev,
            encode_queue,
            compute_queue,
            encode_family,
            foreign_qfi,
            compute_family,
            mem_props,
            spec,
            session,
            session_mem,
            params,
            header,
            frame_prefix,
            hdr_meta: None,
            dpb,
            dpb_views,
            slots: RefSlots::new(ref_slots as usize),
            reference_floor: None,
            wave_heals: true,
            confirmed: None,
            kept: crate::rfi::Kept::default(),
            prev_slot: 0,
            csc_pipe,
            csc_layout,
            csc_dsl,
            csc_pool,
            sampler,
            import_cache: ImportCache::default(),
            words,
            ring: Ring::new(frames.len()),
            frames,
            bs_size,
            bs_atom,
            cmd_pool,
            compute_pool,
            bitrate,
            fps,
            rc_mode,
            vbv_ms,
            hw_max_bitrate,
            quality_level,
            ts_period_ns,
            perf_at: std::time::Instant::now(),
            phases: PhaseStats::default(),
            cpu_ingest: CpuIngest::default(),
            rgb: rgb_cfg,
            reframe: None,
            intra_refresh,
            wave: None,
            rate_unspent,
            pending_bitrate: None,
            width: w,
            height: h,
            slices,
            wave_unfiltered: radv && codec == Codec::H264,
            vendor_id,
            qp_range,
            av1_frame,
            av1_tiles: record::av1_tile_layout(av1_frame, av1_superblock128),
            av1_min_q: if nvidia && ten_bit { 8 } else { 1 },
            poc: 0,
            enc_count: 0,
            auto_wire: 0,
            first_frame: true,
            // Brand-new session mode is DEFAULT until the first frame's control command, so
            // frame 0 must not declare RC at begin-coding.
            rc_installed: false,
            force_kf: false,
            pending_loss: None,
            pending: VecDeque::new(),
            cursor_switch: false,
            rgb_capable: rgb_probe.is_ok(),
            cursorless_since: None,
            other: OtherSession::Unbuilt {
                after: std::time::Instant::now(),
            },
            pipelined: false,
            au_wake: Default::default(),
            fence_waiter: None,
            wedged: false,
        })
    }
}

impl VulkanVideoEncoder {
    /// Import a DMA-BUF with usage/profile matching this session's source mode. Native NV12 and
    /// unpadded RGB-direct are profiled `VIDEO_ENCODE_SRC`. Padded RGB-direct is transfer-source
    /// only.
    unsafe fn import_dmabuf(
        &self,
        d: &pf_frame::DmabufFrame,
        cw: u32,
        ch: u32,
    ) -> Result<VkImageAlloc> {
        if self.spec.native_nv12 {
            let mut ps = ProfileStack::new(self.spec.codec, self.spec.ten_bit, false);
            let profile = *ps.wire();
            let arr = [profile];
            let mut plist = vk::VideoProfileListInfoKHR::default().profiles(&arr);
            return super::vk_util::import_rgb_dmabuf_as(
                &self.instance,
                self.pd,
                &self.device,
                &self.ext_fd,
                &self.mem_props,
                d,
                cw,
                ch,
                vk::ImageUsageFlags::VIDEO_ENCODE_SRC_KHR,
                Some(&mut plist),
            );
        }
        if self.rgb.as_ref().is_some_and(|r| r.padded) {
            // Padded-copy: import is only a transfer source for the blit — no video profile.
            super::vk_util::import_rgb_dmabuf_as(
                &self.instance,
                self.pd,
                &self.device,
                &self.ext_fd,
                &self.mem_props,
                d,
                cw,
                ch,
                vk::ImageUsageFlags::TRANSFER_SRC,
                None,
            )
        } else if self.rgb.is_some() {
            let mut ps = ProfileStack::new(self.spec.codec, self.spec.ten_bit, true);
            let profile = *ps.wire();
            let arr = [profile];
            let mut plist = vk::VideoProfileListInfoKHR::default().profiles(&arr);
            super::vk_util::import_rgb_dmabuf_as(
                &self.instance,
                self.pd,
                &self.device,
                &self.ext_fd,
                &self.mem_props,
                d,
                cw,
                ch,
                vk::ImageUsageFlags::VIDEO_ENCODE_SRC_KHR,
                Some(&mut plist),
            )
        } else {
            super::vk_util::import_rgb_dmabuf(
                &self.instance,
                self.pd,
                &self.device,
                &self.ext_fd,
                &self.mem_props,
                d,
                cw,
                ch,
            )
        }
    }

    /// `d`'s [`ImportCache`] key: `(st_dev, st_ino)`, or a sentinel on the frame count when
    /// `fstat` fails. `enqueue` stores the same key in the slot, so the cache sees it in flight.
    fn import_key(&self, d: &pf_frame::DmabufFrame) -> (u64, u64) {
        pf_zerocopy::fd_identity(d.fd.as_fd()).unwrap_or((u64::MAX, self.enc_count))
    }

    /// Import a dmabuf through [`ImportCache`]. An import error that repeats rebuilds this
    /// capture on its next offer ([`note_import_failure`]). The lookup is the `import` phase; a
    /// miss counts as a fresh import.
    unsafe fn import_cached(
        &mut self,
        d: &pf_frame::DmabufFrame,
        cw: u32,
        ch: u32,
    ) -> Result<(vk::Image, vk::ImageView, bool)> {
        let key = self.import_key(d);
        let t0 = std::time::Instant::now();
        // Out while `import_dmabuf` borrows `self`. A panic leaks the entries, never frees one.
        let mut cache = std::mem::take(&mut self.import_cache);
        let got = cache.get_or_import(
            &self.device,
            key,
            (cw, ch),
            || {
                let planar = self.spec.native_nv12;
                let r = self.import_dmabuf(d, cw, ch);
                match &r {
                    Ok(_) if !planar => d.health.note_raw_import_ok(),
                    Ok(_) => {}
                    Err(e) => note_import_failure(d, planar, e),
                }
                r
            },
            |k| {
                self.ring
                    .in_flight()
                    .iter()
                    .any(|&s| self.frames[s].src_key == Some(k))
            },
            self.ring.in_flight().len(),
        );
        self.import_cache = cache;
        self.note_phase(PHASE_IMPORT, t0.elapsed());
        if matches!(got, Ok((_, _, true))) {
            self.phases.fresh_imports += 1;
        }
        got
    }

    /// Per-slot CPU-capture RGB image + staging, recreated on format/size change.
    unsafe fn ensure_cpu_rgb(
        &mut self,
        slot: usize,
        fmt: vk::Format,
        bytes: &[u8],
        src_w: u32,
        src_h: u32,
    ) -> Result<vk::ImageView> {
        let dev = self.device.clone();
        let (w, h) = (self.width, self.height);
        // CSC: size to the real frame so clamp-to-edge duplicates true content (an aligned size
        // lands the clamp on unwritten rows). RGB-direct: aligned dims, CPU-side padding below.
        let (iw, ih) = if self.rgb.is_some() {
            (w, h)
        } else {
            (src_w, src_h)
        };
        // Widen before the multiply: `(iw * ih * 4) as u64` wraps in u32 once `iw * ih > 2^30`.
        let need = iw as u64 * ih as u64 * 4;
        if self.frames[slot].cpu_img.map(|(_, f, iw, ih)| (f, iw, ih)) != Some((fmt, iw, ih)) {
            if let Some((old, ..)) = self.frames[slot].cpu_img.take() {
                old.destroy(&dev);
            }
            let alloc = if self.rgb.is_some() {
                // RGB-direct: uploaded RGB is the encode source — profiled, encode usage, shared
                // with the encode queue (compute only copies in; semaphore orders; CONCURRENT
                // avoids a QFOT).
                let mut ps = ProfileStack::new(self.spec.codec, self.spec.ten_bit, true);
                let profile = *ps.wire();
                let arr = [profile];
                let mut plist = vk::VideoProfileListInfoKHR::default().profiles(&arr);
                let fams: &[u32] = if self.encode_family == self.compute_family {
                    &[]
                } else {
                    &[self.encode_family, self.compute_family]
                };
                let fams = fams.to_vec();
                let mut alloc = make_video_image(
                    &dev,
                    &self.mem_props,
                    fmt,
                    w,
                    h,
                    1,
                    vk::ImageUsageFlags::VIDEO_ENCODE_SRC_KHR | vk::ImageUsageFlags::TRANSFER_DST,
                    &mut plist,
                    &fams,
                )?;
                // `make_video_image` unwinds internally; a view failure here must free the pair.
                alloc.view = match make_view(&dev, alloc.image, fmt, 0) {
                    Ok(v) => v,
                    Err(e) => {
                        alloc.destroy(&dev);
                        return Err(e);
                    }
                };
                alloc
            } else {
                make_plain_image(
                    &dev,
                    &self.mem_props,
                    fmt,
                    iw,
                    ih,
                    vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
                )?
            };
            self.frames[slot].cpu_img = Some((alloc, fmt, iw, ih));
        }
        if self.frames[slot]
            .cpu_stage
            .map(|(_, s, _)| s < need)
            .unwrap_or(true)
        {
            if let Some((old, ..)) = self.frames[slot].cpu_stage.take() {
                old.destroy(&dev);
            }
            let buf = make_host_buffer(
                &dev,
                &self.mem_props,
                need,
                vk::BufferUsageFlags::TRANSFER_SRC,
            )?;
            // HOST_COHERENT, so a write through the mapping needs no flush.
            let mapped = dev.map_memory(buf.memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty());
            let base = mapped.inspect_err(|_| buf.destroy(&dev))?.cast::<u8>();
            self.frames[slot].cpu_stage = Some((buf, need, base));
        }
        let (_, _, base) = self.frames[slot].cpu_stage.unwrap();
        // RGB-direct uploads the image the encoder reads, so an undersized source must be
        // padded (edge duplicate). CSC keeps the raw copy (shader clamps). Guards below must
        // not be hoisted — they are only sound because `self.rgb.is_some()`.
        let pad = if self.rgb.is_some() && (src_w != w || src_h != h) {
            let (sw, sh) = (src_w as usize, src_h as usize);
            // Zero axis makes `sh - 1` underflow. Refuse by name so the padding write is infallible.
            if src_w == 0 || src_h == 0 {
                bail!("vulkan-encode (rgb-direct): CPU frame has a zero axis ({src_w}x{src_h})");
            }
            // Extent first: the payload-length check multiplies `sw * sh * 4` in usize on
            // caller-supplied dimensions. Bounding against encode extent keeps that multiply
            // from overflowing. A source larger than encode extent would panic on the row copy.
            if src_w > w || src_h > h {
                bail!(
                    "vulkan-encode (rgb-direct): CPU frame {}x{} exceeds the encode extent {}x{} \
                     — the RGB-direct source must fit inside the aligned encode size",
                    src_w,
                    src_h,
                    w,
                    h
                );
            }
            if bytes.len() < sw * sh * 4 {
                bail!(
                    "vulkan-encode (rgb-direct): CPU frame {}x{} needs {} bytes, got {}",
                    src_w,
                    src_h,
                    sw * sh * 4,
                    bytes.len()
                );
            }
            // The rows below index by `(w, h)` while staging is sized from `need`: refuse a
            // mismatch by name, not as a panic in the row copy.
            let dst_len = (w as usize)
                .checked_mul(h as usize)
                .and_then(|n| n.checked_mul(4))
                .filter(|&n| n as u64 == need)
                .context("vulkan-encode (rgb-direct): staging buffer is not the encode extent")?;
            Some((sw, sh, dst_len))
        } else {
            None
        };
        let len = pad.map_or(bytes.len().min(need as usize), |(_, _, dst_len)| dst_len);
        // `base` maps at least `need >= len` bytes. The ring handed out this slot after its
        // last copy out of them retired, so nothing else reads or writes them now.
        let dst = std::slice::from_raw_parts_mut(base, len);
        match pad {
            Some((sw, sh, _)) => {
                let (dw, dh) = (w as usize, h as usize);
                for y in 0..dh {
                    let sy = y.min(sh - 1);
                    let srow = &bytes[sy * sw * 4..][..sw * 4];
                    let drow = &mut dst[y * dw * 4..][..dw * 4];
                    drow[..sw * 4].copy_from_slice(srow);
                    let mut last = [0u8; 4];
                    last.copy_from_slice(&srow[(sw - 1) * 4..]);
                    for x in sw..dw {
                        drow[x * 4..(x + 1) * 4].copy_from_slice(&last);
                    }
                }
            }
            None => dst.copy_from_slice(&bytes[..len]),
        }
        Ok(self.frames[slot].cpu_img.unwrap().0.view)
    }

    /// How this session recovers. It places each stripe and owns the dirty state, so a loss
    /// mid-wave restarts the sweep and an anchor or a confirmed reference abandons it. It reads
    /// only what the open latched, so it runs every frame without touching the environment.
    fn recovery_policy(&self) -> RecoveryPolicy {
        RecoveryPolicy {
            cycle: self.intra_refresh.filter(|_| self.wave_heals).map(|ir| {
                let rows = wave_rows(self.spec.codec, self.height);
                crate::rfi::wave_cycle(rows, self.fps, ir.max_cycle, ir.pinned)
            }),
            mid_wave: MidWave::Restart,
            abandons: true,
        }
    }

    /// Read a completed slot's bitstream into a buffer from [`crate::au_pool`]. H.264 and HEVC
    /// keyframes carry the parameter sets; AV1 opens every temporal unit with a TD OBU and
    /// prepends the sequence-header OBU on keyframes. Caller must have confirmed the slot's
    /// fence is signaled.
    unsafe fn read_slot(&mut self, slot: usize) -> Result<EncodedFrame> {
        let dev = self.device.clone();
        let f = &self.frames[slot];
        // Status rides as a trailing signed element (`VkQueryResultStatusKHR`: >0 COMPLETE,
        // 0 NOT_READY, <0 error). Without it a FAILED encode is shipped as bitstream.
        let mut fb = [[0i32; 3]; 1];
        dev.get_query_pool_results(
            f.query_pool,
            0,
            &mut fb,
            vk::QueryResultFlags::WAIT | vk::QueryResultFlags::WITH_STATUS_KHR,
        )?;
        let status = fb[0][2];
        if status <= 0 {
            anyhow::bail!(
                "vulkan-encode: encode feedback for slot {slot} reports status {status} \
                 (not COMPLETE) — dropping the frame rather than shipping its bitstream"
            );
        }
        let fb = [[fb[0][0] as u32, fb[0][1] as u32]];
        // Driver-reported (offset, bytes-written): validate against the allocation before the
        // `from_raw_parts` below, in u64 so the add cannot wrap.
        let (off64, len64) = (fb[0][0] as u64, fb[0][1] as u64);
        if off64.saturating_add(len64) > self.bs_size {
            anyhow::bail!(
                "vulkan-encode: driver reported bitstream feedback offset={off64} \
                 bytes_written={len64}, outside the {} byte bitstream buffer — the encode likely \
                 overflowed its destination range",
                self.bs_size
            );
        }
        let (off, len) = (off64 as usize, len64 as usize);
        // Device duration only; remaining host fence wait still includes queueing/sync.
        if self.ts_period_ns > 0.0
            && f.ts_pool != vk::QueryPool::null()
            && f.ts_written
            && self.perf_at.elapsed() >= std::time::Duration::from_secs(2)
        {
            let mut ts = [0u64; 2];
            if dev
                .get_query_pool_results(
                    f.ts_pool,
                    0,
                    &mut ts,
                    vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
                )
                .is_ok()
            {
                self.perf_at = std::time::Instant::now();
                let pre_encode_us =
                    (ts[1].saturating_sub(ts[0]) as f64 * self.ts_period_ns) / 1000.0;
                if self.rgb.as_ref().is_some_and(|r| r.padded) {
                    tracing::info!(
                        rgb_copy_us = format!("{pre_encode_us:.0}"),
                        au_bytes = len,
                        "vulkan-encode split (sampled): padded RGB copy device time before EFC; \
                         remaining fence wait still includes queue synchronization + RGB→YUV EFC \
                         + video encode"
                    );
                } else {
                    tracing::info!(
                        csc_us = format!("{pre_encode_us:.0}"),
                        au_bytes = len,
                        "vulkan-encode split (sampled): RGB→NV12 compute batch device time; \
                         remaining fence wait still includes queue synchronization + video encode"
                    );
                }
            }
        }
        let f = &self.frames[slot];
        let p = f.bs_ptr.0;
        debug_assert!(!p.is_null(), "bs persistent mapping missing");
        // Only the bytes read below: the AU, not the whole buffer.
        if !f.bs_coherent {
            let size = readback_invalidate_size(off64 + len64, self.bs_atom, self.bs_size);
            dev.invalidate_mapped_memory_ranges(&[vk::MappedMemoryRange::default()
                .memory(f.bs.memory)
                .offset(0)
                .size(size)])?;
        }
        let prefix: &[u8] = if f.keyframe {
            &self.header
        } else {
            &self.frame_prefix
        };
        let mut data = crate::au_pool::take();
        data.clear();
        data.reserve(prefix.len() + len);
        data.extend_from_slice(prefix);
        // Parameter sets / sequence header first, then the HDR volume, then the picture.
        if let Some(m) = self.hdr_meta.filter(|_| f.keyframe && self.spec.is_hdr) {
            match self.spec.codec {
                Codec::Av1 => data.extend_from_slice(&pf_frame::hdr::av1_hdr_metadata_obus(&m)),
                Codec::H264 | Codec::H265 | Codec::PyroWave => {
                    data.extend_from_slice(&pf_frame::hdr::hevc_hdr_sei_nal(&m))
                }
            }
        }
        data.extend_from_slice(std::slice::from_raw_parts(p.add(off), len));
        Ok(EncodedFrame {
            data,
            pts_ns: f.pts_ns,
            keyframe: f.keyframe,
            recovery_anchor: f.recovery_anchor,
            recovery_point: f.recovery_point,
            recovery_close: f.recovery_close,
            chunk_aligned: false,
        })
    }

    /// Unsignal `sem` with an empty wait-only batch: a compute batch whose encode submit
    /// failed leaves it signalled, and the slot's next encode would signal it again
    /// (VUID-vkQueueSubmit-pSignalSemaphores-00067). A failure here is a lost device,
    /// which `reset` reports.
    unsafe fn consume_signal(&self, sem: vk::Semaphore) {
        let sems = [sem];
        let stages = [vk::PipelineStageFlags::ALL_COMMANDS];
        let _ = self.device.queue_submit(
            self.encode_queue,
            &[vk::SubmitInfo::default()
                .wait_semaphores(&sems)
                .wait_dst_stage_mask(&stages)],
            vk::Fence::null(),
        );
    }

    /// Steps the ring on an encode submit that failed after `slot`'s compute batch was queued.
    unsafe fn encode_submit_failed(&mut self, slot: usize) {
        for act in self.ring.step(Observation::EncodeSubmitFailed(slot)) {
            let Action::ConsumeSignal(s) = act else {
                unreachable!("vulkan-encode ring: {act:?} after a failed encode submit");
            };
            self.consume_signal(self.frames[s].csc_sem);
        }
    }

    /// Fold `took` into the window; a stall warns with its phase and length.
    fn note_phase(&mut self, phase: usize, took: std::time::Duration) {
        if self.phases.note(phase, took, std::time::Instant::now()) {
            tracing::warn!(
                phase = PHASE_NAMES[phase],
                took_ms = took.as_millis() as u64,
                "vulkan-encode: a frame phase stalled"
            );
        }
    }

    /// The window's slowest phases, on the capture plane's cadence. `submit` covers the record
    /// with its import, so an import stall shows in both.
    fn report_phases(&mut self) {
        let Some(w) = self.phases.report(std::time::Instant::now()) else {
            return;
        };
        tracing::info!(
            import_max_us = w.max_us[PHASE_IMPORT],
            submit_max_us = w.max_us[PHASE_SUBMIT],
            wait_max_us = w.max_us[PHASE_WAIT],
            read_max_us = w.max_us[PHASE_READ],
            frames = w.frames,
            fresh_imports = w.fresh_imports,
            "vulkan-encode phase maxima"
        );
    }

    /// Waits `slot`'s fence for at most [`ENCODE_FENCE_TIMEOUT_NS`]: the `wait` phase. Never
    /// unbounded: this thread is the one that can `reset()` a wedged GPU.
    unsafe fn wait_slot(&mut self, slot: usize) -> Result<(), vk::Result> {
        let t0 = std::time::Instant::now();
        let answer =
            self.device
                .wait_for_fences(&[self.frames[slot].fence], true, ENCODE_FENCE_TIMEOUT_NS);
        self.note_phase(PHASE_WAIT, t0.elapsed());
        answer
    }

    /// Steps the ring on `slot`'s fence answer. A signalled slot is read into `pending` (the
    /// `read` phase, then the window report); any other answer keeps the slot owed and
    /// returns `fail`'s error.
    unsafe fn on_fence(
        &mut self,
        slot: usize,
        answer: Result<(), vk::Result>,
        fail: impl FnOnce(vk::Result) -> anyhow::Error,
    ) -> Result<()> {
        let obs = match answer {
            Ok(()) => Observation::Signalled(slot),
            Err(vk::Result::TIMEOUT) => Observation::TimedOut(slot),
            Err(_) => Observation::Lost(slot),
        };
        for act in self.ring.step(obs) {
            match act {
                Action::Read(s) => {
                    // The fence also covers the source read: the producer may rewrite it now.
                    self.frames[s].src_hold = None;
                    let t0 = std::time::Instant::now();
                    let done = self.read_slot(s)?;
                    self.note_phase(PHASE_READ, t0.elapsed());
                    self.phases.frames += 1;
                    if let Some(unspent) = &mut self.rate_unspent {
                        let budget = self.bitrate / u64::from(self.fps.max(1));
                        unspent.note(budget, done.data.len() as u64 * 8);
                    }
                    self.pending.push_back(done);
                    self.report_phases();
                }
                Action::KeepInFlight => {}
                Action::Fail(_) => return answer.map_err(fail),
                other => unreachable!("vulkan-encode ring: {other:?} for a fence answer"),
            }
        }
        Ok(())
    }

    /// Records `frame` into the ring's next slot and submits it without waiting: the `submit`
    /// phase, import included. A full ring first reads its oldest slot into `pending`.
    /// Pipelined, the slot's fence goes to the fence waiter.
    unsafe fn enqueue(&mut self, frame: &CapturedFrame, wire: i64) -> Result<()> {
        self.switch_for_cursor(frame)?;
        // Restart before the firmware's unspent budget overflows: the RESET the next frame
        // records initializes its rate control. The frames in flight are read into `pending`
        // first, because the host pairs each access unit with a frame by order.
        if self.rate_unspent.is_some_and(|u| u.due()) {
            while let Some(&slot) = self.ring.in_flight().front() {
                let answer = self.wait_slot(slot);
                self.on_fence(slot, answer, |e| fence_error(slot, e, "restart"))?;
            }
            tracing::info!(
                bits = self.rate_unspent.map(|u| u.bits()),
                "vulkan-encode: rate control carries unspent budget near its limit — restart"
            );
            self.restart_stream();
        }
        let slot = 'acquire: loop {
            for act in self.ring.step(Observation::Acquire) {
                match act {
                    Action::Wait(slot) => {
                        let answer = self.wait_slot(slot);
                        self.on_fence(slot, answer, |e| fence_error(slot, e, "submit"))?;
                    }
                    Action::Use(slot) => break 'acquire slot,
                    other => unreachable!("vulkan-encode ring: {other:?} for a new frame"),
                }
            }
        };
        // Encode reads the dmabuf until this slot's fence signals. Taken even if the record
        // fails: an over-hold is harmless, a release while the GPU reads is the race.
        (self.frames[slot].src_hold, self.frames[slot].src_key) = match &frame.payload {
            FramePayload::Dmabuf(d) => (d.hold.clone(), Some(self.import_key(d))),
            _ => (None, None),
        };
        // A frame's plan is spent only once it is submitted: `Return` hands the armed loss and
        // the wave back, so the retry plans the same frame.
        let unspent = (self.pending_loss, self.wave);
        let t0 = std::time::Instant::now();
        let recorded = self.record_submit(slot, frame, wire);
        self.note_phase(PHASE_SUBMIT, t0.elapsed());
        let obs = if recorded.is_ok() {
            Observation::Submitted(slot)
        } else {
            Observation::RecordFailed(slot)
        };
        for act in self.ring.step(obs) {
            match act {
                Action::Return(_) => (self.pending_loss, self.wave) = unspent,
                Action::ForgetCursor(s) => self.frames[s].cursor.forget(),
                other => unreachable!("vulkan-encode ring: {other:?} after a record"),
            }
        }
        if recorded.is_ok() && self.pipelined {
            self.arm_fence(slot);
        }
        recorded
    }

    /// Ring the loop's AU wake once `slot`'s fence signals, from the fence waiter. Without
    /// the thread, a probe alone leaves the AU waiting for the loop's next tick.
    fn arm_fence(&mut self, slot: usize) {
        if self.fence_waiter.is_none() {
            let device = self.device.clone();
            // SAFETY: the waiter only waits; `submit` settles a fence before resetting it and
            // `Drop` joins the waiter before the device or any fence is destroyed.
            let wait = move |fence: vk::Fence| unsafe {
                device.wait_for_fences(&[fence], true, FENCE_WAITER_SLICE_NS)
                    != Err(vk::Result::TIMEOUT)
            };
            self.fence_waiter =
                crate::DoneWaiter::spawn("pf-vk-enc-done", wait, self.au_wake.clone());
        }
        if let Some(waiter) = &self.fence_waiter {
            waiter.arm(self.frames[slot].fence);
        }
    }
}

/// Whether a ring of `depth` slots takes a frame without waiting on the GPU.
fn has_room(ring: &Ring, depth: usize) -> bool {
    ring.in_flight().len() < depth
}

/// A fence error as `enqueue` and `poll` report it: a timeout names the bound.
fn fence_error(slot: usize, e: vk::Result, verb: &str) -> anyhow::Error {
    if e != vk::Result::TIMEOUT {
        return e.into();
    }
    anyhow::anyhow!(
        "vulkan-encode: fence for slot {slot} did not signal within {} ms — GPU or driver \
         wedged; failing the {verb} so the session can reset",
        ENCODE_FENCE_TIMEOUT_NS / 1_000_000
    )
}

impl VulkanVideoEncoder {
    /// The next frame opens the stream again: RESET, RC install and an IDR on empty
    /// references. Nothing may be in flight. A pending retarget survives, folded into that
    /// frame's RC install.
    fn restart_stream(&mut self) {
        self.first_frame = true;
        self.force_kf = false;
        self.pending_loss = None;
        self.wave = None;
        self.poc = 0;
        self.slots = RefSlots::new(self.slots.wire.len());
        if let Some(unspent) = &mut self.rate_unspent {
            unspent.restart();
        }
    }

    /// Waits every fence the ring still owes, for at most [`ENCODE_FENCE_TIMEOUT_NS`]. A timeout
    /// marks the encoder wedged, and the next call answers at once.
    fn settle(&mut self) -> Result<(), vk::Result> {
        if self.wedged {
            return Err(vk::Result::TIMEOUT);
        }
        for act in self.ring.step(Observation::Reset) {
            let Action::WaitAll(slots) = act else {
                unreachable!("vulkan-encode ring: {act:?} for a reset");
            };
            let fences: Vec<vk::Fence> = slots.iter().map(|&s| self.frames[s].fence).collect();
            // SAFETY: every in-flight fence was submitted with its batch; we hold `&mut self`.
            let answer = unsafe {
                self.device
                    .wait_for_fences(&fences, true, ENCODE_FENCE_TIMEOUT_NS)
            };
            self.wedged = answer == Err(vk::Result::TIMEOUT);
            answer?;
        }
        Ok(())
    }

    /// Open this session again on a fresh device, once the old one is lost or wedged: a kernel
    /// ring reset takes the device and leaves the card usable. The frames in flight are
    /// forfeited and the next one is an IDR. A session that blends the pointer opens on the CSC,
    /// as it did at first, and [`Self::switch_for_cursor`] builds the EFC beside it. A crop is set
    /// again. `false`: the session has no encoder left.
    fn replace_device(&mut self) -> bool {
        let t0 = std::time::Instant::now();
        // The idle session closes first, or the card holds three at once.
        self.other = OtherSession::Unbuilt { after: t0 };
        let want_rgb = self.rgb.is_some() && !self.cursor_switch;
        let crop = self.reframe.as_ref().map(|r| r.crop);
        let opened = Self::open_opts_inner(self.respec(want_rgb)).and_then(|mut next| {
            if let Some(rect) = crop {
                next.set_input_crop(rect)?;
            }
            Ok(next)
        });
        let mut next = match opened {
            Ok(next) => next,
            Err(e) => {
                tracing::error!(
                    error = %format!("{e:#}"),
                    "vulkan-encode: no fresh device after the old one was lost"
                );
                return false;
            }
        };
        next.auto_wire = self.auto_wire;
        next.hdr_meta = self.hdr_meta.take();
        next.wave_heals = self.wave_heals;
        next.pipelined = self.pipelined;
        next.au_wake = self.au_wake.clone();
        next.cursor_switch = self.cursor_switch;
        *self = next;
        tracing::info!(
            cost_ms = t0.elapsed().as_millis() as u64,
            "vulkan-encode: session reopened on a fresh device"
        );
        true
    }
}

impl Encoder for VulkanVideoEncoder {
    fn submit(&mut self, frame: &CapturedFrame) -> Result<()> {
        let wire = self.auto_wire;
        self.auto_wire += 1;
        // SAFETY: `enqueue` records into a free owned slot; `&mut self` is exclusive. Poll waits.
        unsafe { self.enqueue(frame, wire) }
    }

    fn submit_indexed(&mut self, frame: &CapturedFrame, wire_index: u32) -> Result<()> {
        self.auto_wire = wire_index as i64 + 1;
        // SAFETY: exclusive `&mut self`; all Vulkan work confined to owned objects.
        unsafe { self.enqueue(frame, wire_index as i64) }
    }

    fn caps(&self) -> EncoderCaps {
        EncoderCaps {
            supports_rfi: !self.spec.single_reference,
            // Only CSC composites (`CursorPlane::prep`); a switching session reaches it on the first
            // cursor. Native NV12 has no blend.
            blends_cursor: (self.rgb.is_none() || self.cursor_switch) && !self.spec.native_nv12,
            // `set_input_crop` moves an EFC session onto the CSC; a producer's NV12 has no RGB stage.
            downscales_input: !self.spec.native_nv12,
            crops_input: !self.spec.native_nv12,
            ..Default::default()
        }
    }

    fn request_keyframe(&mut self) {
        self.force_kf = true;
    }

    fn set_hdr_meta(&mut self, meta: Option<pf_frame::HdrMeta>) {
        self.hdr_meta = meta;
    }

    fn invalidate_ref_frames(&mut self, first_frame: i64, last_frame: i64) -> bool {
        if first_frame < 0 || first_frame > last_frame {
            return false;
        }
        let wave_heals = self.recovery_policy().cycle.is_some();
        let answered = self.slots.answer_loss(
            &mut self.pending_loss,
            first_frame..=last_frame,
            self.reference_floor.as_ref(),
            &self.kept,
            self.wave,
            wave_heals,
        );
        if !answered {
            tracing::debug!(
                first_frame,
                last_frame,
                "vulkan-encode RFI declined: no resident reference older than the loss — \
                 caller falls back to its (coalesced) keyframe path"
            );
        }
        answered
    }

    fn set_reference_floor(&mut self, acked: Option<crate::Acked>) {
        self.reference_floor = acked;
    }

    fn set_wave_heals(&mut self, heals: bool) {
        self.wave_heals = heals;
    }

    fn note_confirmed(&mut self, acked: Option<crate::Acked>) {
        self.confirmed = acked;
        self.slots.confirm(acked);
    }

    /// Prediction is unaffected, and no IDR comes unasked: the caller owns that.
    fn distrust_references(&mut self) {
        let wave_heals = self.recovery_policy().cycle.is_some();
        self.slots.distrust_all(&mut self.pending_loss, wave_heals);
        tracing::debug!(
            from = self.slots.next,
            "vulkan-encode: client reported unrepaired damage — withdrawing RFI anchor trust from \
             every resident reference and the chain after them"
        );
    }

    /// `false` while each slot holds an AU the GPU owes or `poll` has not taken: a submit would
    /// block the encode thread on the oldest fence. The loop polls and asks again.
    fn can_submit(&self) -> bool {
        has_room(&self.ring, self.frames.len())
    }

    fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        // Unpipelined, this waits on the oldest fence. `pipelined` probes: the fence waiter's
        // ring brings the loop back for an unready oldest, so encode latency stops bounding its
        // cadence. `None` = nothing submitted, or (pipelined) the oldest AU is still on the GPU.
        if !self.pending.is_empty() {
            return Ok(self.pending.pop_front());
        }
        let Some(&slot) = self.ring.in_flight().front() else {
            return Ok(None);
        };
        let answer = if self.pipelined {
            // SAFETY: probing a fence owned by this encoder's slot under `&mut self`.
            match unsafe { self.device.get_fence_status(self.frames[slot].fence) } {
                Ok(true) => Ok(()),
                Ok(false) => return Ok(None),
                Err(e) => Err(e),
            }
        } else {
            // SAFETY: waiting a fence owned by this encoder's slot under `&mut self`.
            unsafe { self.wait_slot(slot) }
        };
        // SAFETY: `answer` is this slot's fence; a signalled one means its CSC and encode are
        // complete, so its bitstream is readable.
        unsafe { self.on_fence(slot, answer, |e| fence_error(slot, e, "poll"))? };
        Ok(self.pending.pop_front())
    }

    fn reset(&mut self) -> bool {
        // Bounded first: `reset()` runs because something looks wedged, and an untimed idle
        // would park recovery. Fences cover encode; each encode waited `csc_sem`. Residual is a
        // compute batch whose encode submit failed (never fenced).
        let idle = self.settle().and_then(|()| {
            // SAFETY: waiting this encoder's own device idle under `&mut self`.
            unsafe { self.device.device_wait_idle() }
        });
        if let Err(e) = idle {
            tracing::error!(
                error = ?e,
                "vulkan-encode: the device is lost or wedged — opening a fresh one"
            );
            return self.replace_device();
        }
        // Only safe point outside teardown to drop the import cache (device idle).
        // SAFETY: device idle (waits above); each entry is owned by the cache, destroyed once.
        unsafe { self.import_cache.clear(&self.device) };
        // SAFETY: as above: the device is idle and the cache owns each import.
        unsafe { self.words.clear(&self.device) };
        self.ring.step(Observation::Idle);
        self.pending.clear();
        for f in &mut self.frames {
            f.src_hold = None;
        }
        self.restart_stream();
        true
    }

    /// `poll` switches between a bounded wait and a fence probe. Wind-back is immediate:
    /// the next blocking poll simply drains whatever the ring still holds.
    fn set_pipelined(&mut self, on: bool) -> bool {
        self.pipelined = on;
        self.pipelined
    }

    /// The fence waiter rings it once a pipelined slot's fence signals.
    fn set_au_wake(&mut self, wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>) {
        self.au_wake.set(wake);
    }

    fn reconfigure_bitrate(&mut self, bps: u64) -> bool {
        // Staged rate: next `record_submit` emits ENCODE_RATE_CONTROL — no session churn, no IDR.
        // Same floor as `open` and the same driver ceiling. Clamp is visible via `applied_bitrate_bps`.
        let clamped = bps.max(1_000_000).min(self.hw_max_bitrate);
        if clamped < bps {
            tracing::debug!(
                requested = bps,
                cap = self.hw_max_bitrate,
                "vulkan-encode: retarget clamped to the driver's maxBitrate"
            );
        }
        self.pending_bitrate = Some(clamped);
        true
    }

    fn applied_bitrate_bps(&self) -> Option<u64> {
        // After the `hw_max_bitrate` clamp. A pending retarget is reported as applied: the next
        // recorded frame installs it, and callers read this right after `reconfigure_bitrate`.
        Some(self.pending_bitrate.unwrap_or(self.bitrate))
    }

    fn set_input_crop(&mut self, rect: [u32; 4]) -> Result<()> {
        ensure!(
            !self.spec.native_nv12,
            "vulkan-encode: a producer's NV12 source cannot be reframed"
        );
        let [_, _, w, h] = rect;
        ensure!(
            w >= self.spec.width && h >= self.spec.height,
            "vulkan-encode: a {w}x{h} crop would upscale into the {}x{} session",
            self.spec.width,
            self.spec.height
        );
        if self.rgb.is_some() {
            // EFC bakes an RGB picture format into the session and the reframe feeds the CSC,
            // so reopen as a CSC session. Called before the first submit: nothing is lost.
            *self = Self::open_opts_inner(self.respec(false))?;
        }
        if let Some(mut old) = self.reframe.take() {
            // SAFETY: live device; waiting out every submission means none still reads it.
            unsafe {
                self.device.device_wait_idle()?;
                old.destroy(&self.device);
            }
        }
        // SAFETY: fresh handles on this encoder's live device, released in `Drop` or above.
        self.reframe = Some(unsafe {
            Reframe::new(
                &self.device,
                &self.mem_props,
                rect,
                (self.spec.width, self.spec.height),
                self.spec.is_hdr,
                self.frames.len(),
            )?
        });
        tracing::info!(
            crop = ?rect,
            out = ?(self.spec.width, self.spec.height),
            "vulkan-encode: cropping and scaling ahead of the CSC"
        );
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        for act in self.ring.step(Observation::Flush) {
            let Action::Wait(slot) = act else {
                unreachable!("vulkan-encode ring: {act:?} for a flush");
            };
            // SAFETY: waits this slot's own fence, then reads back its own bitstream objects.
            unsafe {
                let answer = self.wait_slot(slot);
                self.on_fence(slot, answer, |e| {
                    anyhow::Error::new(e).context("vulkan-encode: flush fence wait")
                })?;
            }
        }
        Ok(())
    }
}

/// Every destructible Vulkan object, destroyed in dependency order. Both teardown paths run
/// through it: `open_inner` mirrors objects as created so an early `?` unwinds exactly what was
/// built; [`VulkanVideoEncoder`]'s `Drop` rebuilds one from its fields. Null handles (a failed
/// build prefix) are no-ops, so the full sequence is safe against any prefix.
struct VkTeardown {
    instance: Option<ash::Instance>,
    // Set together (wrapper constructors after `create_device` are infallible).
    device: Option<ash::Device>,
    vq_dev: Option<ash::khr::video_queue::Device>,
    import_cache: ImportCache,
    words: WordsCache,
    reframe: Option<Reframe>,
    frames: Vec<Frame>,
    compute_pool: vk::CommandPool,
    cmd_pool: vk::CommandPool,
    // Alive only until the post-pipeline destroy in `open_inner`; null from encoder `Drop`.
    shader: vk::ShaderModule,
    csc_pipe: vk::Pipeline,
    csc_layout: vk::PipelineLayout,
    csc_pool: vk::DescriptorPool,
    csc_dsl: vk::DescriptorSetLayout,
    sampler: vk::Sampler,
    dpb_views: Vec<vk::ImageView>,
    dpb: VkImageAlloc,
    params: vk::VideoSessionParametersKHR,
    session: vk::VideoSessionKHR,
    session_mem: Vec<vk::DeviceMemory>,
}

// SAFETY: a teardown owns every handle, mapping and source hold in it, and only `Drop` uses
// them, once, on the thread that holds it by then. The holds are `Send`.
unsafe impl Send for VkTeardown {}

impl VkTeardown {
    /// Guard owning only the instance. Field-by-field: struct-update is not allowed on a `Drop` type.
    fn new(instance: ash::Instance) -> Self {
        Self {
            instance: Some(instance),
            device: None,
            vq_dev: None,
            import_cache: ImportCache::default(),
            words: WordsCache::default(),
            reframe: None,
            frames: Vec::new(),
            compute_pool: vk::CommandPool::null(),
            cmd_pool: vk::CommandPool::null(),
            shader: vk::ShaderModule::null(),
            csc_pipe: vk::Pipeline::null(),
            csc_layout: vk::PipelineLayout::null(),
            csc_pool: vk::DescriptorPool::null(),
            csc_dsl: vk::DescriptorSetLayout::null(),
            sampler: vk::Sampler::null(),
            dpb_views: Vec::new(),
            dpb: VkImageAlloc::default(),
            params: vk::VideoSessionParametersKHR::null(),
            session: vk::VideoSessionKHR::null(),
            session_mem: Vec::new(),
        }
    }
}

impl Drop for VkTeardown {
    fn drop(&mut self) {
        // SAFETY: `device_wait_idle` first, then destroy idle handles owned solely by `self`,
        // each once (the takes prevent a double free), in dependency order. Null handles are
        // no-ops.
        unsafe {
            if let Some(device) = self.device.take() {
                let _ = device.device_wait_idle();
                self.import_cache.clear(&device);
                self.words.destroy(&device);
                if let Some(mut stage) = self.reframe.take() {
                    stage.destroy(&device);
                }
                for f in std::mem::take(&mut self.frames) {
                    device.destroy_semaphore(f.csc_sem, None);
                    device.destroy_fence(f.fence, None);
                    device.destroy_query_pool(f.query_pool, None);
                    device.destroy_query_pool(f.ts_pool, None);
                    f.pad.destroy(&device);
                    // Persistently mapped; `vkFreeMemory` implicitly unmaps.
                    f.bs.destroy(&device);
                    for img in [f.y, f.uv, f.nv12] {
                        img.destroy(&device);
                    }
                    if let Some((img, ..)) = f.cpu_img {
                        img.destroy(&device);
                    }
                    if let Some((stage, ..)) = f.cpu_stage {
                        stage.destroy(&device);
                    }
                    f.cursor.destroy(&device);
                }
                device.destroy_command_pool(self.compute_pool, None);
                device.destroy_command_pool(self.cmd_pool, None);
                device.destroy_shader_module(self.shader, None);
                device.destroy_pipeline(self.csc_pipe, None);
                device.destroy_pipeline_layout(self.csc_layout, None);
                device.destroy_descriptor_pool(self.csc_pool, None);
                device.destroy_descriptor_set_layout(self.csc_dsl, None);
                device.destroy_sampler(self.sampler, None);
                for &v in &self.dpb_views {
                    device.destroy_image_view(v, None);
                }
                self.dpb.destroy(&device);
                if let Some(vq_dev) = self.vq_dev.take() {
                    (vq_dev.fp().destroy_video_session_parameters_khr)(
                        device.handle(),
                        self.params,
                        std::ptr::null(),
                    );
                    (vq_dev.fp().destroy_video_session_khr)(
                        device.handle(),
                        self.session,
                        std::ptr::null(),
                    );
                }
                for &m in &self.session_mem {
                    device.free_memory(m, None);
                }
                device.destroy_device(None);
            }
            if let Some(instance) = self.instance.take() {
                instance.destroy_instance(None);
            }
        }
    }
}

impl Drop for VulkanVideoEncoder {
    fn drop(&mut self) {
        // Joined first: its wait must not outlive the fences or the device.
        drop(self.fence_waiter.take());
        let wedged = self.settle() == Err(vk::Result::TIMEOUT);
        let teardown = VkTeardown {
            instance: Some(self.instance.clone()),
            device: Some(self.device.clone()),
            vq_dev: Some(self.vq_dev.clone()),
            import_cache: std::mem::take(&mut self.import_cache),
            words: std::mem::take(&mut self.words),
            reframe: self.reframe.take(),
            frames: std::mem::take(&mut self.frames),
            compute_pool: self.compute_pool,
            cmd_pool: self.cmd_pool,
            shader: vk::ShaderModule::null(),
            csc_pipe: self.csc_pipe,
            csc_layout: self.csc_layout,
            csc_pool: self.csc_pool,
            csc_dsl: self.csc_dsl,
            sampler: self.sampler,
            dpb_views: std::mem::take(&mut self.dpb_views),
            dpb: self.dpb,
            params: self.params,
            session: self.session,
            session_mem: std::mem::take(&mut self.session_mem),
        };
        if !wedged {
            return;
        }
        // The teardown idles the device first, which on a wedged one lasts as long as the driver
        // does. The entry goes along and drops last: it keeps the loader's library mapped.
        let owed = (teardown, self._entry.clone());
        tracing::warn!("vulkan-encode: the device is wedged — a thread tears it down");
        let reaper = std::thread::Builder::new()
            .name("pf-vk-enc-reap".into())
            .spawn(move || drop(owed));
        if let Err(e) = reaper {
            tracing::error!(error = %e, "vulkan-encode: teardown thread did not start");
        }
    }
}

// The per-frame record. `#[path]` child sees this file's private items.
#[path = "vk_record.rs"]
mod record;

// Construction + parameter-set builders. `#[path]` child sees this file's private items.
#[path = "vk_build.rs"]
mod build;
#[path = "vk_level.rs"]
mod level;
#[path = "vk_switch.rs"]
mod switch;
use self::build::{
    align_up, av1_chroma_position, av1_coded_frame, build_parameters_av1, build_parameters_h264,
    build_parameters_h265, compute_family, compute_priorities, ensure_within_caps, h265_block_log2,
    h265_slice_limits, h265_source_size, make_frame, make_video_image, probe_rgb_direct,
    probe_yuv_storage_planes, rate_controlled, rc_plan, rgb_model_for, rgb_range_for, slice_cut,
};
use self::switch::OtherSession;

#[cfg(test)]
#[path = "vulkan_video_tests.rs"]
mod tests;
