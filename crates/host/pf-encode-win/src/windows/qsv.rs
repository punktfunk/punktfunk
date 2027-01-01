//! Intel **QSV** hardware encoder (Windows, D3D11 input). Native-VPL analogue of
//! [`super::amf`] and [`super::nvenc`].
//!
//! Drives the statically linked MIT VPL dispatcher (`libvpl-sys`): `MFXLoad` → hardware
//! filter → `MFXCreateSession` resolves the driver-store GPU runtime. Missing Intel
//! driver fails session creation and open falls through — same degrade as NVENC/AMF.
//! Feature `qsv` (cmake + libclang).
//!
//! Input is a same-adapter D3D11 texture, NV12 or P010. Our frame allocator hands the
//! runtime the caller's texture where it lies once the caller declares a ring depth, else a
//! copy at the coded size; a runtime that refuses the allocator gets a copy into one of its
//! own surfaces (`MFXMemory_GetSurfaceForEncode`). No readback: CPU frames fail submit. HRD
//! off so `reconfigure_bitrate` is a no-IDR Reset. LTR-RFI is Query-gated per codec.
//! Evidence: `design/native-qsv-encoder.md`, `design/intel-windows-zero-copy-conversion.md`.

use super::policy::{intra_refresh_requested, ltr_test_force_at};
use super::{ChromaFormat, Codec, EncodedFrame, Encoder, EncoderCaps};
use crate::ltr::{LtrMirror, LtrStep, NUM_LTR_SLOTS};
use crate::retrieve::{AuQueue, RetrieveThread};
use crate::stall::{poll_budget_ms, Rebuild, Stall};
use anyhow::{anyhow, bail, Context, Result};
use libvpl_sys as vpl;
use pf_frame::{CapturedFrame, FramePayload, PixelFormat};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::Interface;
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11DeviceContext, ID3D11Multithread, ID3D11Resource, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;

fn sts_name(s: vpl::mfxStatus) -> &'static str {
    match s {
        vpl::MFX_ERR_NONE => "MFX_ERR_NONE",
        vpl::MFX_ERR_UNSUPPORTED => "MFX_ERR_UNSUPPORTED",
        vpl::MFX_ERR_MORE_DATA => "MFX_ERR_MORE_DATA",
        vpl::MFX_ERR_NOT_FOUND => "MFX_ERR_NOT_FOUND",
        vpl::MFX_ERR_DEVICE_LOST => "MFX_ERR_DEVICE_LOST",
        vpl::MFX_ERR_DEVICE_FAILED => "MFX_ERR_DEVICE_FAILED",
        vpl::MFX_ERR_GPU_HANG => "MFX_ERR_GPU_HANG",
        vpl::MFX_ERR_NOT_ENOUGH_BUFFER => "MFX_ERR_NOT_ENOUGH_BUFFER",
        vpl::MFX_ERR_MEMORY_ALLOC => "MFX_ERR_MEMORY_ALLOC",
        vpl::MFX_ERR_INCOMPATIBLE_VIDEO_PARAM => "MFX_ERR_INCOMPATIBLE_VIDEO_PARAM",
        vpl::MFX_ERR_INVALID_VIDEO_PARAM => "MFX_ERR_INVALID_VIDEO_PARAM",
        vpl::MFX_ERR_UNDEFINED_BEHAVIOR => "MFX_ERR_UNDEFINED_BEHAVIOR",
        vpl::MFX_ERR_NOT_INITIALIZED => "MFX_ERR_NOT_INITIALIZED",
        vpl::MFX_WRN_DEVICE_BUSY => "MFX_WRN_DEVICE_BUSY",
        vpl::MFX_WRN_IN_EXECUTION => "MFX_WRN_IN_EXECUTION",
        vpl::MFX_WRN_INCOMPATIBLE_VIDEO_PARAM => "MFX_WRN_INCOMPATIBLE_VIDEO_PARAM",
        vpl::MFX_WRN_PARTIAL_ACCELERATION => "MFX_WRN_PARTIAL_ACCELERATION",
        _ => "mfxStatus",
    }
}

fn vpl_ok(s: vpl::mfxStatus, what: &str) -> Result<()> {
    // VPL: positive is success-with-note (params corrected); only negatives fail.
    if s < vpl::MFX_ERR_NONE {
        bail!("{what} failed: {} ({s})", sts_name(s));
    }
    Ok(())
}

// Bindgen union accessors. Pin `__bindgen_anon_*` here so call sites read like C.

/// Encode-options view of `mfxInfoMFX` (the generated union is unreadable at call sites).
type EncOpts = vpl::mfxInfoMFX__bindgen_ty_1__bindgen_ty_1;

fn mfx_of(par: &mut vpl::mfxVideoParam) -> &mut vpl::mfxInfoMFX {
    // SAFETY: `mfxVideoParam`'s anonymous union is `{ mfx, vpp }`; an encoder parameter block
    // only ever uses the `mfx` view, and all-zero bytes are a valid `mfxInfoMFX`.
    unsafe { &mut par.__bindgen_anon_1.mfx }
}

fn enc_of(mfx: &mut vpl::mfxInfoMFX) -> &mut EncOpts {
    // SAFETY: `mfxInfoMFX`'s anonymous union overlays encode/decode/JPEG option structs; an
    // encoder only ever uses the encode view, and all-zero bytes are valid for it.
    unsafe { &mut mfx.__bindgen_anon_1.__bindgen_anon_1 }
}

fn set_target_kbps(e: &mut EncOpts, kbps: u16) {
    e.__bindgen_anon_2 =
        vpl::mfxInfoMFX__bindgen_ty_1__bindgen_ty_1__bindgen_ty_2 { TargetKbps: kbps };
}

fn set_max_kbps(e: &mut EncOpts, kbps: u16) {
    e.__bindgen_anon_3 =
        vpl::mfxInfoMFX__bindgen_ty_1__bindgen_ty_1__bindgen_ty_3 { MaxKbps: kbps };
}

fn frame_wh(info: &mut vpl::mfxFrameInfo) -> &mut vpl::mfxFrameInfo__bindgen_ty_1__bindgen_ty_1 {
    // SAFETY: `mfxFrameInfo`'s anonymous union overlays the frame Width/Height/Crop view with
    // the buffer-size view; a video frame description uses the former, valid at all-zero.
    unsafe { &mut info.__bindgen_anon_1.__bindgen_anon_1 }
}

/// Split `bps` into `mfxU16` kbps × `BRCParamMultiplier` so rates above 65 Mbps still fit.
fn split_rate(bps: u64) -> (u16, u16) {
    let kbps = (bps / 1000).max(1);
    let mult = (kbps / (u16::MAX as u64) + 1) as u16;
    ((kbps / mult as u64) as u16, mult)
}

/// The rate a runtime that reads back `target_kbps` took of `asked`. The host learns a ceiling
/// from any rate under its ask, so the few kbps [`split_rate`] rounds away are not reported.
fn taken_bps(target_kbps: u32, asked: u64) -> u64 {
    let (kbps, mult) = split_rate(asked);
    if target_kbps == 0 || target_kbps == u32::from(kbps) * u32::from(mult) {
        asked
    } else {
        u64::from(target_kbps) * 1000
    }
}

/// Rate-control fields the runtime reports, in real units: `BRCParamMultiplier` is applied.
struct RateReadback {
    buffer_kb: u32,
    initial_delay_kb: u32,
    target_kbps: u32,
    max_kbps: u32,
}

impl RateReadback {
    fn of(mfx: &mut vpl::mfxInfoMFX) -> Self {
        let mult = mfx.BRCParamMultiplier.max(1) as u32;
        let e = enc_of(mfx);
        // SAFETY: every member of these three unions is an `mfxU16`, so any of them reads as
        // a valid value; CBR uses InitialDelayInKB, TargetKbps and MaxKbps.
        let (delay, target, max) = unsafe {
            (
                e.__bindgen_anon_1.InitialDelayInKB,
                e.__bindgen_anon_2.TargetKbps,
                e.__bindgen_anon_3.MaxKbps,
            )
        };
        RateReadback {
            buffer_kb: e.BufferSizeInKB as u32 * mult,
            initial_delay_kb: delay as u32 * mult,
            target_kbps: target as u32 * mult,
            max_kbps: max as u32 * mult,
        }
    }

    /// Bytes for one pooled bitstream buffer: the runtime's worst-case AU, 256 KiB at least.
    fn pool_bytes(&self) -> usize {
        (self.buffer_kb as usize * 1000).max(256 * 1024)
    }

    /// One frame at the target rate, in the unit of the buffer fields (1 KB = 1000 bytes).
    fn frame_kb(&self, fps: u32) -> f64 {
        self.target_kbps as f64 / 8.0 / fps.max(1) as f64
    }
}

const fn align16(v: u32) -> u16 {
    (v.div_ceil(16) * 16) as u16
}

/// The runtime's FourCC for an input format; `None` for one QSV does not read. RGB is left
/// out: the runtime converts BGRA to studio range whatever is signalled, and the UHD 750
/// reads A2RGB10 with red and blue swapped. FP16 does not Init.
fn fourcc(format: PixelFormat) -> Option<u32> {
    Some(match format {
        PixelFormat::Nv12 => vpl::MFX_FOURCC_NV12,
        PixelFormat::P010 => vpl::MFX_FOURCC_P010,
        _ => return None,
    } as u32)
}

/// `mfxFrameData::TimeStamp` is 90 kHz.
fn ts_90k(pts_ns: u64) -> u64 {
    pts_ns.wrapping_mul(9) / 100_000
}

/// LTR loss recovery is on unless `PUNKTFUNK_NO_QSV_LTR` or the periodic wave asked otherwise;
/// a loss is then an IDR.
fn ltr_wanted() -> bool {
    crate::knobs::get().no_qsv_ltr == 0 && !intra_refresh_requested()
}

/// Frames between LTR marks while the client sends no confirmations. Default ~1/4 s so a loss
/// usually finds a recent slot.
fn ltr_mark_interval(fps: u32) -> i64 {
    super::policy::ltr_interval().unwrap_or_else(|| (fps as i64 / 4).max(1))
}

/// Intra-refresh wave period, clamped to the `mfxU16` field's useful 8..=240.
fn intra_refresh_period(fps: u32) -> u16 {
    super::policy::intra_refresh_period(fps).clamp(8, 240) as u16
}

struct Loader(vpl::mfxLoader);
impl Drop for Loader {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` came from a successful `MFXLoad` and is dropped exactly once.
            unsafe { vpl::MFXUnload(self.0) };
        }
    }
}

/// Owned `mfxSession`. `MFXClose` also tears down an encoder still open on it.
struct Session(vpl::mfxSession);
impl Drop for Session {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` came from a successful `MFXCreateSession` and is dropped exactly
            // once; MFXClose tears down any component still initialised on it.
            unsafe { vpl::MFXClose(self.0) };
        }
    }
}

/// Dispatcher hardware impl: `MFXCreateSession` index plus adapter LUID (zero if unknown).
struct VplImpl {
    index: u32,
    luid: [u8; 8],
    luid_valid: bool,
}

/// Loader filtered to Intel hardware. Dispatcher contract: one property per `mfxConfig`.
fn intel_loader() -> Result<(Loader, Vec<VplImpl>)> {
    // SAFETY: plain dispatcher C calls on handles owned by this function. Each config handle is
    // owned by the loader (released by MFXUnload); the `mfxVariant`s are by-value. The
    // enumeration loop releases every description handle it obtained via
    // `MFXDispReleaseImplDescription` before returning.
    unsafe {
        let loader = Loader(vpl::MFXLoad());
        if loader.0.is_null() {
            bail!("MFXLoad returned null (dispatcher out of memory?)");
        }
        for (name, value) in [
            (
                b"mfxImplDescription.Impl\0".as_slice(),
                vpl::MFX_IMPL_TYPE_HARDWARE as u32,
            ),
            (b"mfxImplDescription.VendorID\0".as_slice(), 0x8086u32),
        ] {
            let cfg = vpl::MFXCreateConfig(loader.0);
            if cfg.is_null() {
                bail!("MFXCreateConfig returned null");
            }
            let var = vpl::mfxVariant {
                Type: vpl::MFX_VARIANT_TYPE_U32,
                Data: vpl::mfxVariant_data { U32: value },
                ..Default::default()
            };
            vpl_ok(
                vpl::MFXSetConfigFilterProperty(cfg, name.as_ptr(), var),
                "MFXSetConfigFilterProperty",
            )?;
        }
        let mut impls = Vec::new();
        for i in 0u32.. {
            let mut hdl: vpl::mfxHDL = ptr::null_mut();
            let sts = vpl::MFXEnumImplementations(
                loader.0,
                i,
                vpl::MFX_IMPLCAPS_DEVICE_ID_EXTENDED,
                &mut hdl,
            );
            if sts != vpl::MFX_ERR_NONE || hdl.is_null() {
                break; // MFX_ERR_NOT_FOUND past the last impl
            }
            let dev = &*(hdl as *const vpl::mfxExtendedDeviceId);
            impls.push(VplImpl {
                index: i,
                luid: dev.DeviceLUID,
                luid_valid: dev.LUIDValid != 0,
            });
            let _ = vpl::MFXDispReleaseImplDescription(loader.0, hdl);
        }
        Ok((loader, impls))
    }
}

/// DXGI adapter LUID in the little-endian layout `mfxExtendedDeviceId::DeviceLUID` uses.
fn device_luid(device: &ID3D11Device) -> Option<[u8; 8]> {
    // SAFETY: standard COM navigation on a live device; every interface is an owned
    // windows-rs wrapper released on drop, and `GetDesc` fills a plain out-struct.
    unsafe {
        let dxgi: IDXGIDevice = device.cast().ok()?;
        let desc = dxgi.GetAdapter().ok()?.GetDesc().ok()?;
        let mut b = [0u8; 8];
        b[..4].copy_from_slice(&desc.AdapterLuid.LowPart.to_le_bytes());
        b[4..].copy_from_slice(&desc.AdapterLuid.HighPart.to_le_bytes());
        Some(b)
    }
}

/// Session on the capture adapter. `None` / no match picks the first Intel impl — only
/// correct when the box has exactly one.
fn create_session(target_luid: Option<[u8; 8]>) -> Result<(Loader, Session, (u16, u16))> {
    let (loader, impls) = intel_loader()?;
    if impls.is_empty() {
        bail!("no Intel hardware VPL implementation (no Intel GPU/driver on this box?)");
    }
    let chosen = target_luid
        .and_then(|want| impls.iter().find(|i| i.luid_valid && i.luid == want))
        .unwrap_or(&impls[0]);
    if let Some(want) = target_luid {
        if !(chosen.luid_valid && chosen.luid == want) {
            // Capture adapter is not Intel VPL. Terminal so the stream loop ends
            // instead of burning the reset budget on the same mismatch.
            return Err(anyhow::Error::new(super::TerminalEncoderError).context(
                "capture device's adapter is not an Intel VPL implementation (hybrid box? \
                     point PUNKTFUNK_RENDER_ADAPTER / the web-console GPU preference at the \
                     Intel adapter for a QSV session)",
            ));
        }
    }
    // SAFETY: `loader.0` is live; `MFXCreateSession` fills `session` only on success and the
    // guard closes it exactly once. `MFXQueryVersion` fills a plain out-struct on the live
    // session.
    unsafe {
        let mut session: vpl::mfxSession = ptr::null_mut();
        vpl_ok(
            vpl::MFXCreateSession(loader.0, chosen.index, &mut session),
            "MFXCreateSession",
        )?;
        let session = Session(session);
        let mut ver = vpl::mfxVersion::default();
        let _ = vpl::MFXQueryVersion(session.0, &mut ver);
        let api = (ver.__bindgen_anon_1.Major, ver.__bindgen_anon_1.Minor);
        Ok((loader, session, api))
    }
}

/// `NumRefFrame`: 2 short-term + the 2 LTR slots. A client that keeps one reference picture gets 1.
const NUM_REF_FRAMES: u16 = 4;

/// `mfxVideoParam` plus the ext-buffer storage `ExtParam` points into (must outlive the call).
struct ParamSet {
    par: vpl::mfxVideoParam,
    co: Box<vpl::mfxExtCodingOption>,
    co2: Option<Box<vpl::mfxExtCodingOption2>>,
    vsi: Option<Box<vpl::mfxExtVideoSignalInfo>>,
    hdr: Option<HdrBufs>,
    ptrs: Vec<*mut vpl::mfxExtBuffer>,
}

impl ParamSet {
    /// Rebuild `ExtParam` from the live boxes. Call after any buffer is added or dropped.
    fn seal(&mut self) {
        self.ptrs.clear();
        self.ptrs
            .push(&mut self.co.Header as *mut vpl::mfxExtBuffer);
        if let Some(b) = self.co2.as_mut() {
            self.ptrs.push(&mut b.Header as *mut vpl::mfxExtBuffer);
        }
        if let Some(b) = self.vsi.as_mut() {
            self.ptrs.push(&mut b.Header as *mut vpl::mfxExtBuffer);
        }
        if let Some(b) = self.hdr.as_mut() {
            b.push_to(&mut self.ptrs);
        }
        self.par.ExtParam = self.ptrs.as_mut_ptr();
        self.par.NumExtParam = self.ptrs.len() as u16;
    }
}

/// The static HDR metadata as the runtime's ext buffers. At Init every IDR repeats them; on a
/// frame's `mfxEncodeCtrl` that frame carries them instead.
struct HdrBufs {
    mastering: Box<vpl::mfxExtMasteringDisplayColourVolume>,
    /// Absent when the source states no light level.
    cll: Option<Box<vpl::mfxExtContentLightLevelInfo>>,
}

impl HdrBufs {
    /// The runtime copies the fields into the bitstream in the codec's own units: HEVC Annex D
    /// (G,B,R, 1/50000, both luminances 0.0001 cd/m², as [`pf_frame::HdrMeta`]) or AV1 6.7.4.
    fn new(codec: Codec, m: &pf_frame::HdrMeta) -> Self {
        let mut b = Box::new(vpl::mfxExtMasteringDisplayColourVolume::default());
        b.Header.BufferId = vpl::MFX_EXTBUFF_MASTERING_DISPLAY_COLOUR_VOLUME as u32;
        b.Header.BufferSz = std::mem::size_of::<vpl::mfxExtMasteringDisplayColourVolume>() as u32;
        b.InsertPayloadToggle = vpl::MFX_PAYLOAD_IDR as u16;
        if codec == Codec::Av1 {
            let a = pf_frame::hdr::av1_mdcv(m);
            for (i, [x, y]) in a.primaries.into_iter().enumerate() {
                b.DisplayPrimariesX[i] = x;
                b.DisplayPrimariesY[i] = y;
            }
            [b.WhitePointX, b.WhitePointY] = a.white_point;
            b.MaxDisplayMasteringLuminance = a.luminance_max;
            b.MinDisplayMasteringLuminance = a.luminance_min;
        } else {
            for (i, p) in m.display_primaries.iter().enumerate() {
                b.DisplayPrimariesX[i] = p[0];
                b.DisplayPrimariesY[i] = p[1];
            }
            b.WhitePointX = m.white_point[0];
            b.WhitePointY = m.white_point[1];
            b.MaxDisplayMasteringLuminance = m.max_display_mastering_luminance;
            b.MinDisplayMasteringLuminance = m.min_display_mastering_luminance;
        }
        let cll = (m.max_cll != 0 || m.max_fall != 0).then(|| {
            let mut b = Box::new(vpl::mfxExtContentLightLevelInfo::default());
            b.Header.BufferId = vpl::MFX_EXTBUFF_CONTENT_LIGHT_LEVEL_INFO as u32;
            b.Header.BufferSz = std::mem::size_of::<vpl::mfxExtContentLightLevelInfo>() as u32;
            b.InsertPayloadToggle = vpl::MFX_PAYLOAD_IDR as u16;
            b.MaxContentLightLevel = m.max_cll;
            b.MaxPicAverageLightLevel = m.max_fall;
            b
        });
        Self { mastering: b, cll }
    }

    fn push_to(&mut self, ptrs: &mut Vec<*mut vpl::mfxExtBuffer>) {
        ptrs.push(&mut self.mastering.Header);
        if let Some(b) = self.cll.as_mut() {
            ptrs.push(&mut b.Header);
        }
    }
}

struct EncodeConfig {
    codec: Codec,
    /// What each frame carries ([`fourcc`]).
    input: PixelFormat,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u64,
    ten_bit: bool,
    /// BT.2020 PQ signalling; a 10-bit stream without it is BT.709.
    hdr: bool,
    /// The range the input carries and the stream signals; `false` is studio.
    full_range: bool,
    /// CO2 intra-refresh wave instead of LTR (mutually exclusive).
    intra_refresh: bool,
    hdr_meta: Option<pf_frame::HdrMeta>,
    /// VDEnc, the fixed-function encoder. Gen9 has it for AVC only.
    low_power: bool,
    /// `NumSlice` on H.264 and HEVC; 0 and 1 leave it to the runtime.
    slices: u16,
    /// The client's decoder keeps one reference picture.
    single_reference: bool,
    /// The minimum QP on H.264 and HEVC; 0 leaves it to the runtime.
    min_qp: u8,
}

fn codec_id(codec: Codec) -> u32 {
    match codec {
        Codec::H264 => vpl::MFX_CODEC_AVC as u32,
        Codec::H265 => vpl::MFX_CODEC_HEVC as u32,
        Codec::Av1 => vpl::MFX_CODEC_AV1 as u32,
        Codec::PyroWave => unreachable!("PyroWave never opens the QSV backend"),
    }
}

/// Low-latency block: `AsyncDepth=1`, no B-frames, HRD off (no-IDR Reset), infinite GOP.
///
/// H.264 and HEVC run VBR at the session rate, each frame capped at one frame's share of it
/// ([`max_frame_bytes`]). The runtime floors its buffer at two frames and ignores a frame cap
/// under CBR, so CBR lets a P frame reach four frames' share and an IDR ten. AV1 keeps CBR.
fn build_params(cfg: &EncodeConfig) -> ParamSet {
    let references = if cfg.single_reference {
        1
    } else {
        NUM_REF_FRAMES
    };
    // All-zero is VPL's documented initial state for every parameter and ext-buffer struct, and
    // bindgen's `Default` is all-zero for each one used here (no padding, or a zero-fill impl).
    let mut par = vpl::mfxVideoParam {
        AsyncDepth: 1,
        IOPattern: vpl::MFX_IOPATTERN_IN_VIDEO_MEMORY as u16,
        ..Default::default()
    };
    let mfx = mfx_of(&mut par);
    mfx.CodecId = codec_id(cfg.codec);
    mfx.LowPower = if cfg.low_power {
        vpl::MFX_CODINGOPTION_ON
    } else {
        vpl::MFX_CODINGOPTION_OFF
    } as u16;
    mfx.CodecProfile = match (cfg.codec, cfg.ten_bit) {
        (Codec::H264, _) => vpl::MFX_PROFILE_AVC_HIGH as u16,
        (Codec::H265, false) => vpl::MFX_PROFILE_HEVC_MAIN as u16,
        (Codec::H265, true) => vpl::MFX_PROFILE_HEVC_MAIN10 as u16,
        (Codec::Av1, _) => vpl::MFX_PROFILE_AV1_MAIN as u16,
        (Codec::PyroWave, _) => unreachable!("PyroWave never opens the QSV backend"),
    };
    let (kbps, mult) = split_rate(cfg.bitrate_bps);
    mfx.BRCParamMultiplier = mult;
    {
        let e = enc_of(mfx);
        e.TargetUsage = vpl::MFX_TARGETUSAGE_BEST_SPEED as u16;
        e.GopPicSize = u16::MAX; // infinite GOP — IDR on demand only
        e.GopRefDist = 1; // no B-frames (latency + FIFO pairing)
        e.IdrInterval = 0;
        e.RateControlMethod = if capped(cfg.codec) {
            vpl::MFX_RATECONTROL_VBR
        } else {
            vpl::MFX_RATECONTROL_CBR
        } as u16;
        e.NumRefFrame = references;
        if cfg.slices > 1 && matches!(cfg.codec, Codec::H264 | Codec::H265) {
            e.NumSlice = cfg.slices;
        }
        set_target_kbps(e, kbps);
        set_max_kbps(e, kbps);
    }
    let info = &mut mfx.FrameInfo;
    info.FourCC = fourcc(cfg.input).expect("open admits only inputs with a FourCC");
    if cfg.ten_bit {
        info.BitDepthLuma = 10;
        info.BitDepthChroma = 10;
        info.Shift = 1; // P010 is MSB-aligned
    }
    info.ChromaFormat = vpl::MFX_CHROMAFORMAT_YUV420 as u16;
    info.PicStruct = vpl::MFX_PICSTRUCT_PROGRESSIVE as u16;
    info.FrameRateExtN = cfg.fps.max(1);
    info.FrameRateExtD = 1;
    {
        let wh = frame_wh(info);
        wh.Width = align16(cfg.width);
        wh.Height = align16(cfg.height);
        wh.CropW = cfg.width as u16;
        wh.CropH = cfg.height as u16;
    }

    // HRD off: spec prerequisite for a bitrate Reset that does not emit a keyframe.
    let mut co = Box::new(vpl::mfxExtCodingOption::default());
    co.Header.BufferId = vpl::MFX_EXTBUFF_CODING_OPTION as u32;
    co.Header.BufferSz = std::mem::size_of::<vpl::mfxExtCodingOption>() as u32;
    co.NalHrdConformance = vpl::MFX_CODINGOPTION_OFF as u16;
    co.VuiNalHrdParameters = vpl::MFX_CODINGOPTION_OFF as u16;
    co.MaxDecFrameBuffering = references;

    // The frame cap, the minimum QP, and intra refresh when asked. AV1 takes none of them: it has no
    // IntRefType and counts its quantizer on another scale.
    let co2 = capped(cfg.codec).then(|| {
        // SAFETY: all-zero is a valid `mfxExtCodingOption2`; header stamped below. Not
        // `Default`: this struct has padding, which the derived impl leaves unwritten.
        let mut b: Box<vpl::mfxExtCodingOption2> = Box::new(unsafe { std::mem::zeroed() });
        b.Header.BufferId = vpl::MFX_EXTBUFF_CODING_OPTION2 as u32;
        b.Header.BufferSz = std::mem::size_of::<vpl::mfxExtCodingOption2>() as u32;
        b.MaxFrameSize = max_frame_bytes(cfg.bitrate_bps, cfg.fps);
        (b.MinQPI, b.MinQPP) = (cfg.min_qp, cfg.min_qp);
        if cfg.intra_refresh {
            b.IntRefType = 1; // vertical wave
            b.IntRefCycleSize = intra_refresh_period(cfg.fps);
        }
        b
    });

    // Colour signalling is unconditional: BT.709 or BT.2020 PQ, at the range the host's NV12
    // and P010 carry. "Unspecified" lets decoders pick 601 at sub-HD.
    let hdr = cfg.hdr && cfg.codec != Codec::H264;
    let vsi = {
        let mut b = Box::new(vpl::mfxExtVideoSignalInfo::default());
        b.Header.BufferId = vpl::MFX_EXTBUFF_VIDEO_SIGNAL_INFO as u32;
        b.Header.BufferSz = std::mem::size_of::<vpl::mfxExtVideoSignalInfo>() as u32;
        b.VideoFormat = 5; // unspecified
        b.VideoFullRange = u16::from(cfg.full_range);
        b.ColourDescriptionPresent = 1;
        if hdr {
            b.ColourPrimaries = 9; // BT.2020
            b.TransferCharacteristics = 16; // SMPTE ST 2084 (PQ)
            b.MatrixCoefficients = 9; // BT.2020 non-constant
        } else {
            b.ColourPrimaries = 1; // BT.709
            b.TransferCharacteristics = 1; // BT.709
            b.MatrixCoefficients = 1; // BT.709
        }
        Some(b)
    };
    let hdr = cfg.hdr_meta.filter(|_| hdr);
    let hdr = hdr.map(|m| HdrBufs::new(cfg.codec, &m));

    let mut set = ParamSet {
        par,
        co,
        co2,
        vsi,
        hdr,
        ptrs: Vec::new(),
    };
    set.seal();
    set
}

/// The slice count to Init `cfg` with, as Query corrects the ask. 0, the runtime's choice, when
/// none was asked for or Query refuses the parameters.
fn query_slices(session: vpl::mfxSession, cfg: &EncodeConfig) -> u16 {
    if cfg.slices <= 1 {
        return 0;
    }
    let (mut q_in, mut q_out) = (build_params(cfg), build_params(cfg));
    // SAFETY: `session` is live; both param blocks and their ext chains outlive the call.
    let sts = unsafe { vpl::MFXVideoENCODE_Query(session, &mut q_in.par, &mut q_out.par) };
    taken_slices(sts, enc_of(mfx_of(&mut q_out.par)).NumSlice)
}

/// A refusal's output field may still hold the ask, so only a success is read.
fn taken_slices(sts: vpl::mfxStatus, out: u16) -> u16 {
    if sts < vpl::MFX_ERR_NONE {
        0
    } else {
        out
    }
}

/// Whether `codec` runs VBR under a per-frame cap. AV1 is unmeasured, so it keeps CBR.
fn capped(codec: Codec) -> bool {
    matches!(codec, Codec::H264 | Codec::H265)
}

/// The largest frame, in bytes: one frame's share of `bps`, scaled by `PUNKTFUNK_VBV_FRAMES`
/// as NVENC and AMF scale their buffers.
fn max_frame_bytes(bps: u64, fps: u32) -> u32 {
    (bps as f64 / 8.0 / fps.max(1) as f64 * crate::vbv_frames_env()).clamp(1.0, u32::MAX as f64)
        as u32
}

/// Idle `mfxExtRefListCtrl`: every `FrameOrder` is `MFX_FRAMEORDER_UNKNOWN`.
fn empty_reflist() -> vpl::mfxExtRefListCtrl {
    let mut r = vpl::mfxExtRefListCtrl::default();
    r.Header.BufferId = vpl::MFX_EXTBUFF_UNIVERSAL_REFLIST_CTRL as u32;
    r.Header.BufferSz = std::mem::size_of::<vpl::mfxExtRefListCtrl>() as u32;
    let unknown = vpl::MFX_FRAMEORDER_UNKNOWN as u32;
    for e in r.PreferredRefList.iter_mut() {
        e.FrameOrder = unknown;
    }
    for e in r.RejectedRefList.iter_mut() {
        e.FrameOrder = unknown;
    }
    for e in r.LongTermRefList.iter_mut() {
        e.FrameOrder = unknown;
    }
    r
}

/// Per-frame `mfxEncodeCtrl` plus ext buffers. EncodeFrameAsync copies the ctrl, not the
/// buffers — this box stays in the in-flight FIFO until the sync point completes.
struct FrameCtrl {
    ctrl: vpl::mfxEncodeCtrl,
    reflist: vpl::mfxExtRefListCtrl,
    hdr: Option<HdrBufs>,
    ptrs: Vec<*mut vpl::mfxExtBuffer>,
}

impl FrameCtrl {
    /// All-zero ctrl: no forced type, and no ext buffers until [`Self::seal`].
    fn new(hdr: Option<HdrBufs>) -> Box<Self> {
        Box::new(FrameCtrl {
            ctrl: vpl::mfxEncodeCtrl::default(),
            reflist: empty_reflist(),
            hdr,
            ptrs: Vec::new(),
        })
    }

    /// Attach the metadata, and the reference lists when `reflist`. Call once, last.
    fn seal(&mut self, reflist: bool) {
        if reflist {
            self.ptrs.push(&mut self.reflist.Header);
        }
        if let Some(b) = self.hdr.as_mut() {
            b.push_to(&mut self.ptrs);
        }
        if !self.ptrs.is_empty() {
            self.ctrl.ExtParam = self.ptrs.as_mut_ptr();
            self.ctrl.NumExtParam = self.ptrs.len() as u16;
        }
    }
}

/// The runtime's own frame numbers. On HEVC and AV1 it counts a session's frames from 0 and
/// ignores the surface's `FrameOrder`; on H.264 it takes the surface's. So the surface and
/// every reference list carry this count. The wire index names the same frames to the client
/// and starts anywhere after a reopen: a list that held it would match no picture.
#[derive(Debug, Default)]
struct SessionFrames {
    /// Frames this session's runtime took, which is the next frame's number.
    taken: u32,
    /// The number of the picture in each long-term slot the [`LtrMirror`] holds.
    slots: [u32; NUM_LTR_SLOTS],
}

/// In-flight frame. `_ctrl` keeps per-frame ext buffers alive until the sync point completes,
/// `_input` the surface and texture the runtime reads.
struct Pending {
    syncp: vpl::mfxSyncPoint,
    bs: Box<BsBuf>,
    pts_ns: u64,
    forced: bool,
    recovery_anchor: bool,
    _ctrl: Option<Box<FrameCtrl>>,
    _input: Option<Box<OwnSurface>>,
}

/// Our frame allocator. The runtime reads a texture through `GetHDL`, by the `MemId` we put on
/// the surface; nothing is allocated, locked or freed here, and a request for that is refused.
fn frame_allocator() -> vpl::mfxFrameAllocator {
    vpl::mfxFrameAllocator {
        Alloc: Some(alloc_refused),
        Lock: Some(lock_refused),
        Unlock: Some(lock_refused),
        GetHDL: Some(get_hdl),
        Free: Some(free_nothing),
        ..Default::default()
    }
}

unsafe extern "C" fn alloc_refused(
    _: vpl::mfxHDL,
    request: *mut vpl::mfxFrameAllocRequest,
    _: *mut vpl::mfxFrameAllocResponse,
) -> vpl::mfxStatus {
    // SAFETY: the runtime passes a live request for the duration of the call, or null.
    let kind = unsafe { request.as_ref() }.map(|r| r.Type);
    tracing::warn!(
        ?kind,
        "QSV runtime asked our frame allocator for frames — refused"
    );
    vpl::MFX_ERR_UNSUPPORTED
}

unsafe extern "C" fn lock_refused(
    _: vpl::mfxHDL,
    _: vpl::mfxMemId,
    _: *mut vpl::mfxFrameData,
) -> vpl::mfxStatus {
    vpl::MFX_ERR_UNSUPPORTED
}

/// A `MemId` is one of [`Inner::mem_ids`]; D3D11 wants that `{texture, array index}` pair
/// written where `handle` points.
unsafe extern "C" fn get_hdl(
    _: vpl::mfxHDL,
    mid: vpl::mfxMemId,
    handle: *mut vpl::mfxHDL,
) -> vpl::mfxStatus {
    if mid.is_null() || handle.is_null() {
        return vpl::MFX_ERR_INVALID_HANDLE;
    }
    // SAFETY: every `MemId` we hand out points at a boxed pair that lives as long as the
    // session; under D3D11 the runtime's `handle` is an `mfxHDLPair` slot.
    unsafe { *handle.cast::<vpl::mfxHDLPair>() = *mid.cast::<vpl::mfxHDLPair>() };
    vpl::MFX_ERR_NONE
}

unsafe extern "C" fn free_nothing(
    _: vpl::mfxHDL,
    _: *mut vpl::mfxFrameAllocResponse,
) -> vpl::mfxStatus {
    vpl::MFX_ERR_NONE
}

/// A texture of ours or the caller's as one frame's input. Boxed: the runtime holds the
/// surface's address until the frame is synced, and `_tex` keeps what the `MemId` names alive.
struct OwnSurface {
    surf: vpl::mfxFrameSurface1,
    _tex: ID3D11Texture2D,
}

/// The surface one frame is encoded from.
enum FrameInput {
    /// One of the runtime's own, holding a copy; released when this drops.
    Runtime(EncodeSurface),
    /// Read through our allocator ([`frame_allocator`]).
    Own(Box<OwnSurface>),
}

impl FrameInput {
    fn surface(&mut self) -> *mut vpl::mfxFrameSurface1 {
        match self {
            Self::Runtime(s) => s.surf,
            Self::Own(o) => &mut o.surf,
        }
    }
}

// SAFETY: `Pending` carries raw VPL allocations — a sync point, the boxed bitstream the runtime
// writes into, and the frame-control ext buffers. None is thread-affine (they are process-global
// runtime memory, like the session itself, which is why `QsvEncoder` is `Send` at all), and the
// queue mutex gives exactly one thread access at a time: `submit` pushes an entry and never
// looks at it again, and only the sync thread pops one.
unsafe impl Send for Pending {}

/// Output bitstream. Boxed so `Data` stays stable while the runtime writes asynchronously.
struct BsBuf {
    buf: Vec<u8>,
    mfx: vpl::mfxBitstream,
}

// SAFETY: `mfx.Data` points into the box's own `buf`, plain heap memory with no thread affinity.
// The runtime writes it only while its `Pending` is in flight; otherwise only the queue lock's
// holder touches it.
unsafe impl Send for BsBuf {}

impl BsBuf {
    fn new(capacity: usize) -> Box<Self> {
        let mfx = vpl::mfxBitstream::default();
        let mut b = Box::new(BsBuf {
            buf: vec![0u8; capacity],
            mfx,
        });
        b.mfx.Data = b.buf.as_mut_ptr();
        b.mfx.MaxLength = capacity as u32;
        b
    }

    fn recycle(&mut self) {
        self.mfx.DataOffset = 0;
        self.mfx.DataLength = 0;
    }
}

/// Cap on in-flight frames. The session loop keeps two; this only bounds a stall.
const IN_FLIGHT_MAX: usize = 4;

/// Drain budget for `DEVICE_BUSY` / a full in-flight window. One frame's encode time, far
/// under the session watchdog's ~2 s floor.
const BUSY_BUDGET: std::time::Duration = std::time::Duration::from_millis(200);

/// [`BUSY_BUDGET`] before the session's first AU, while the runtime warms up. A UHD 750 stayed
/// busy up to 240 ms on a first H.265 frame; this is four times that, under the floor.
const WARMUP_BUDGET: std::time::Duration = std::time::Duration::from_millis(1000);

/// Recycled bitstream boxes, under the queue lock beside the in-flight FIFO.
#[derive(Default)]
struct BsPool {
    /// `mfxBitstream` address must stay stable while in flight, hence the boxes.
    #[allow(clippy::vec_box)]
    boxes: Vec<Box<BsBuf>>,
}

/// What the sync thread and the encode thread share. `GopRefDist=1` so AUs complete in submit
/// order. The session is not in here: only the sync thread calls `SyncOperation` on it, and the
/// lock is never held across that call.
type OutQueue = AuQueue<Pending, BsPool>;

/// The sync thread and its queue. The thread owns every `MFXVideoCORE_SyncOperation`, so the
/// encode thread never blocks on the fixed function — it takes finished AUs off the queue, and a
/// caller that parks on handles takes the queue's signal instead.
///
/// Dropping this stops and joins, which must happen before the session is closed under it:
/// [`Inner`] declares it first, and [`QsvEncoder::reset`] stops it by hand around the re-Init.
struct Retrieve {
    q: Arc<OutQueue>,
    thread: RetrieveThread,
}

impl Retrieve {
    fn start(session: vpl::mfxSession) -> Result<Self> {
        let q = Arc::new(OutQueue::new("QSV")?);
        let (s, t_q) = (session as usize, q.clone());
        let thread =
            RetrieveThread::spawn("punktfunk-qsv-out", move |stop| sync_loop(s, &t_q, &stop))?;
        Ok(Self { q, thread })
    }

    /// Queue `p` behind the frames in flight and wake the sync thread if it is parked.
    fn push(&self, p: Pending) {
        self.q.lock().pending.push_back(p);
        self.thread.wake();
    }
}

/// How long one `SyncOperation` may block before the loop looks at the stop flag.
const SYNC_WAIT_MS: u32 = 50;

/// Sync finished frames and hand their AUs to the encode thread. The session travels as `usize`;
/// the thread is joined before anything closes it.
fn sync_loop(session: usize, q: &OutQueue, stop: &AtomicBool) {
    pf_frame::thread_qos::boost_thread_priority(false);
    let session = session as vpl::mfxSession;
    while !stop.load(Ordering::Acquire) {
        // The front's sync point, copied out so the lock is not held across the wait. Only this
        // thread pops, so the entry it names is still the front when the lock comes back.
        let Some(syncp) = q.lock().pending.front().map(|p| p.syncp) else {
            // Nothing owed: park until `Retrieve::push` or a stop wakes us. A wake between the
            // check and the park leaves the token set, so the park returns at once.
            std::thread::park();
            continue;
        };
        // SAFETY: `session` is live until this thread is joined, and `syncp` belongs to an
        // operation submitted on it that has not been synced (entries leave `pending` once,
        // below, on this thread alone).
        let sts = unsafe { vpl::MFXVideoCORE_SyncOperation(session, syncp, SYNC_WAIT_MS) };
        if sts == vpl::MFX_WRN_IN_EXECUTION {
            continue;
        }
        let mut g = q.lock();
        if sts < vpl::MFX_ERR_NONE {
            q.fail(&mut g, || {
                format!(
                    "MFXVideoCORE_SyncOperation failed: {} ({sts})",
                    sts_name(sts)
                )
            });
            return;
        }
        let done = match g.pending.pop_front() {
            Some(d) => d,
            None => continue,
        };
        match au_from(done) {
            Ok((au, bs)) => {
                g.extra.boxes.push(bs);
                q.publish(&mut g, au);
            }
            Err(e) => {
                q.fail(&mut g, || format!("{e:#}"));
                return;
            }
        }
    }
}

/// A synced [`Pending`] as its access unit plus the bitstream box to recycle.
fn au_from(done: Pending) -> Result<(EncodedFrame, Box<BsBuf>)> {
    let bs = &done.bs.mfx;
    let off = bs.DataOffset as usize;
    let len = bs.DataLength as usize;
    if off + len > done.bs.buf.len() {
        bail!(
            "QSV bitstream out of bounds: offset {off} + length {len} > buffer {}",
            done.bs.buf.len()
        );
    }
    let data = crate::au_pool::copied(&done.bs.buf[off..off + len]);
    let key_flag =
        bs.FrameType & (vpl::MFX_FRAMETYPE_IDR as u16 | vpl::MFX_FRAMETYPE_I as u16) != 0;
    let au = EncodedFrame {
        data,
        pts_ns: done.pts_ns,
        keyframe: key_flag || done.forced,
        recovery_anchor: done.recovery_anchor,
        recovery_point: false,
        recovery_close: false,
        chunk_aligned: false,
    };
    let mut bs_box = done.bs;
    bs_box.recycle();
    Ok((au, bs_box))
}

struct Inner {
    /// Joined before `session` closes under it ([`Inner::drop`]).
    retrieve: Retrieve,
    /// Session must Close before the loader unloads the runtime (declaration drop order).
    session: Session,
    _loader: Loader,
    /// Installed on `session`, so declared after it. `None`: the runtime refused it and every
    /// frame is copied into one of its own surfaces ([`Inner::load_surface`]).
    alloc: Option<Box<vpl::mfxFrameAllocator>>,
    /// One `{texture, 0}` pair per texture ever handed over, so a texture keeps its `MemId`
    /// while the runtime may cache by it. Grows with distinct textures: pool slots and
    /// swap-chain buffers. Boxed: a `MemId` is the pair's address.
    #[allow(clippy::vec_box)]
    mem_ids: Vec<Box<vpl::mfxHDLPair>>,
    /// The `FrameInfo` Init took; every surface of ours carries it.
    info: vpl::mfxFrameInfo,
    /// Copy targets at the coded size, for a frame that is not read in place. Made on first use.
    ring: Vec<ID3D11Texture2D>,
    next: usize,
    device: ID3D11Device,
    dctx: ID3D11DeviceContext,
    bs_bytes: usize,
    /// Warn once if the runtime hands out array textures (subresource-0 copy would be wrong).
    array_warned: bool,
}

impl Drop for Inner {
    /// Join, then Close, then the fields. Every `pending` entry owns a bitstream the runtime
    /// may still be writing, and Close is what aborts those writes; field order alone would
    /// free the boxes under the runtime whenever a session ends with a frame in flight.
    fn drop(&mut self) {
        self.retrieve.thread.stop_and_join();
        // SAFETY: the session is live and its sync thread joined; Close on an encoder in any
        // state is legal and its result carries nothing here.
        unsafe {
            let _ = vpl::MFXVideoENCODE_Close(self.session.0);
        }
    }
}

impl Inner {
    fn take_bs(&mut self) -> Box<BsBuf> {
        // A bitrate retarget can raise worst-case AU size; drop pooled buffers that are now short.
        let mut g = self.retrieve.q.lock();
        while let Some(mut b) = g.extra.boxes.pop() {
            if b.mfx.MaxLength as usize >= self.bs_bytes {
                b.recycle();
                return b;
            }
        }
        BsBuf::new(self.bs_bytes)
    }
}

pub struct QsvEncoder {
    codec: Codec,
    /// What every frame must carry.
    input: PixelFormat,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u64,
    ten_bit: bool,
    hdr: bool,
    /// The range the input carries and the stream signals ([`Self::set_full_range`]).
    full_range: bool,
    /// What the caller promised through [`Encoder::set_input_ring_depth`]
    /// ([`QsvEncoder::in_place`]).
    input_ring_depth: Option<usize>,
    /// The runtime refused our allocator or a texture of ours: copy every frame into its own
    /// surfaces for this encoder's life.
    runtime_surfaces: bool,
    /// Lazy from the first frame's device; rebuilt on capturer-device change.
    inner: Option<Inner>,
    bound_device: isize,
    /// The next frame's wire index: the domain of the client's reports and of [`Self::ltr`].
    frame_idx: i64,
    /// The same frame in the runtime's numbers.
    frames: SessionFrames,
    force_kf: bool,
    hdr_meta: Option<pf_frame::HdrMeta>,
    /// What the live session took at Init and repeats on each IDR. Once [`Self::hdr_meta`]
    /// differs, each IDR carries the new metadata itself.
    hdr_at_init: Option<pf_frame::HdrMeta>,
    /// The rate the runtime took of [`Self::bitrate_bps`] ([`taken_bps`]).
    applied_bps: u64,
    /// Driver accepted intra-refresh — gates [`EncoderCaps::intra_refresh`].
    ir_active: bool,
    /// `mfxExtRefListCtrl` passed the per-codec Query gate — gates [`EncoderCaps::supports_rfi`].
    ltr_active: bool,
    /// The runtime's long-term slots by wire index. Distrust is a taint, never a cleared slot:
    /// no VPL call goes with it, so the runtime still holds the picture.
    ltr: LtrMirror,
    ltr_mark_interval: i64,
    /// The newest frame the client confirmed, while the host holds confirmed references.
    reference_floor: Option<crate::Acked>,
    /// What the client confirmed it decoded clean, whatever the link: the kept pair's marks.
    confirmed: Option<crate::Acked>,
    ltr_test_force_at: Option<i64>,
    /// Refuse this frame after the LTR decision, as a failed surface fetch would.
    #[cfg(test)]
    fail_submit_at: Option<i64>,
    /// `AsyncDepth` to Init with, for the gate that weighs 1 against 2.
    #[cfg(test)]
    async_depth: u16,
    /// Stall recovery since the last AU, cleared in `poll`.
    stall: Stall,
    /// Ask for VDEnc; cleared once Init refuses it and opens without.
    low_power: bool,
    /// Slices per frame the client asked for ([`Self::set_slices`]).
    slices: u16,
    /// The client's decoder keeps one reference picture ([`Self::set_single_reference`]).
    single_reference: bool,
    /// The minimum QP, 0 for the runtime's own minimum ([`Self::set_min_qp`]).
    min_qp: u8,
    /// `NumSlice` of the live session: a bitrate Reset must repeat it.
    num_slice: u16,
}

// SAFETY: raw VPL handles are not auto-`Send`, and none is thread-affine. Every call on this
// encoder runs on the one thread that owns it; only the sync thread shares the session (see
// `Retrieve`). The immediate context the runtime also uses is multithread-protected in
// `ensure_inner`.
unsafe impl Send for QsvEncoder {}

impl QsvEncoder {
    /// Open native QSV. Fails when there is no Intel VPL impl, the codec probe declines, or
    /// the input is not one QSV reads ([`fourcc`]). `hdr` signals BT.2020 PQ; a 10-bit stream
    /// without it is BT.709.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        codec: Codec,
        format: PixelFormat,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        bit_depth: u8,
        chroma: ChromaFormat,
        hdr: bool,
        // Selected render adapter (`None` = first Intel VPL implementation); the AV1 probe
        // queries it. The session itself binds to the capture device's adapter at bring-up.
        adapter_luid: Option<LUID>,
    ) -> Result<Self> {
        if codec == Codec::PyroWave {
            bail!("PyroWave never opens the QSV backend");
        }
        // AV1 is DG2/Arc + MTL+ — probe here so an older box fails at open, not at lazy Init.
        if codec == Codec::Av1 && !probe_can_encode(Codec::Av1, adapter_luid) {
            bail!("this GPU/driver declined AV1 encode (DG2/Arc or MTL+ required) — QSV probe");
        }
        if fourcc(format).is_none() {
            bail!(
                "native QSV reads NV12 or P010 frames; the capturer delivered {format:?} \
                 (no readback path by design — zero-copy invariant)"
            );
        }
        // Depth follows delivered pixels, not negotiated depth ([`crate::ten_bit_input`]).
        let ten_bit = crate::ten_bit_input(format, bit_depth);
        if ten_bit && codec == Codec::H264 {
            bail!("native QSV: 10-bit is HEVC/AV1-only (H.264 High10 is not negotiated)");
        }
        if chroma.is_444() {
            tracing::warn!("QSV 4:4:4 is not probed/wired yet — encoding 4:2:0");
        }
        Ok(QsvEncoder {
            codec,
            input: format,
            width,
            height,
            fps,
            bitrate_bps,
            ten_bit,
            hdr: hdr && ten_bit,
            full_range: true,
            input_ring_depth: None,
            runtime_surfaces: false,
            inner: None,
            bound_device: 0,
            frame_idx: 0,
            frames: SessionFrames::default(),
            force_kf: false,
            hdr_meta: None,
            hdr_at_init: None,
            applied_bps: bitrate_bps,
            ir_active: false,
            ltr_active: false,
            ltr: LtrMirror::default(),
            ltr_mark_interval: ltr_mark_interval(fps),
            reference_floor: None,
            confirmed: None,
            ltr_test_force_at: ltr_test_force_at(),
            #[cfg(test)]
            fail_submit_at: None,
            #[cfg(test)]
            async_depth: 1,
            stall: Stall::Clear,
            low_power: true,
            slices: 1,
            single_reference: false,
            min_qp: 0,
            num_slice: 0,
        })
    }

    /// Signal studio range instead of full, before the first frame: the host's converters write
    /// studio for a session advertised that way. A re-init keeps it.
    pub fn set_full_range(&mut self, full: bool) {
        self.full_range = full;
    }

    /// Ask for `slices` per H.264 or HEVC frame, before the first frame. The runtime sets the
    /// final count, and HEVC may come back with more than asked. A refused count opens with the
    /// runtime's choice.
    pub fn set_slices(&mut self, slices: u32) {
        self.slices = slices.clamp(1, 32) as u16;
    }

    /// The client's decoder keeps one reference picture, before the first frame: no long-term
    /// picture, and an IDR answers a loss. AV1 states no reference count, so it keeps its own.
    pub fn set_single_reference(&mut self, single: bool) {
        self.single_reference = single && self.codec != Codec::Av1;
    }

    /// The minimum QP of an H.264 or HEVC session; 0 leaves the runtime's own minimum. Call before
    /// the first frame.
    pub fn set_min_qp(&mut self, qp: u8) {
        self.min_qp = qp;
    }

    /// Whether to hand the runtime the caller's texture instead of a copy, and how many frames
    /// may then be in flight. AMF's rule ([`super::amf`]): only at a declared depth of 2 or
    /// more, since at 1 the copy is what decouples the encode from the caller's ring.
    fn in_place(&self) -> Option<usize> {
        self.input_ring_depth
            .filter(|&d| d >= 2)
            .map(|d| d.min(IN_FLIGHT_MAX))
    }

    fn encode_config(&self) -> EncodeConfig {
        EncodeConfig {
            codec: self.codec,
            input: self.input,
            width: self.width,
            height: self.height,
            fps: self.fps,
            bitrate_bps: self.bitrate_bps,
            ten_bit: self.ten_bit,
            hdr: self.hdr,
            full_range: self.full_range,
            intra_refresh: intra_refresh_requested(),
            hdr_meta: self.hdr_meta,
            low_power: self.low_power,
            slices: self.num_slice,
            single_reference: self.single_reference,
            min_qp: self.min_qp,
        }
    }

    /// The runtime holds a fresh encoder: no frame taken, no long-term picture, and the HDR
    /// metadata of this moment. `ltr` and `ir` are what it negotiated.
    fn begin_session(&mut self, ltr: bool, ir: bool) {
        self.ltr_active = ltr;
        self.ir_active = ir;
        self.ltr = LtrMirror::default();
        self.frames = SessionFrames::default();
        self.hdr_at_init = self.hdr_meta;
    }

    /// Drop the session and what it negotiated. The next submit opens another.
    fn close_session(&mut self) {
        self.inner = None;
        self.bound_device = 0;
        self.ir_active = false;
        self.ltr_active = false;
    }

    /// Query-gate LTR/IR, Init, then size the bitstream pool from `BufferSizeInKB`, which it
    /// logs with the rest of the rate control. Returns that size and the `FrameInfo` the
    /// encoder took, which surfaces of ours must carry. A runtime that refuses VDEnc for this
    /// codec (HEVC on Gen9) gets the whole sequence again without it.
    fn init_encode(&mut self, session: vpl::mfxSession) -> Result<(usize, vpl::mfxFrameInfo)> {
        let mut cfg = self.encode_config();
        // Settled before the LTR gate below, whose Query would refuse LTR over a bad count.
        cfg.slices = self.slices;
        cfg.slices = query_slices(session, &cfg);
        let mut set = build_params(&cfg);
        #[cfg(test)]
        {
            set.par.AsyncDepth = self.async_depth;
        }
        let ltr_active = ltr_wanted() && !self.single_reference && {
            let sts = query_reflist(session, &cfg);
            let ok = sts >= vpl::MFX_ERR_NONE;
            if !ok {
                tracing::info!(
                    codec = ?self.codec,
                    status = sts_name(sts),
                    "QSV declined mfxExtRefListCtrl — loss recovery falls back to IDR"
                );
            }
            ok
        };
        // Warnings (corrected params, partial acceleration) are logged but accepted.
        // SAFETY: `session` is live; `set` (params + ext chain) outlives the synchronous call.
        let mut sts = unsafe { vpl::MFXVideoENCODE_Init(session, &mut set.par) };
        if sts < vpl::MFX_ERR_NONE && cfg.slices > 1 {
            tracing::warn!(
                slices = cfg.slices,
                status = sts_name(sts),
                "QSV Init refused several slices per frame — retrying with the runtime's choice"
            );
            cfg.slices = 0;
            enc_of(mfx_of(&mut set.par)).NumSlice = 0;
            // SAFETY: as the call above; a refused Init leaves the session without an encoder.
            sts = unsafe { vpl::MFXVideoENCODE_Init(session, &mut set.par) };
        }
        if sts == vpl::MFX_ERR_UNSUPPORTED && self.low_power {
            self.low_power = false;
            let full = self.init_encode(session);
            match &full {
                Ok(_) => tracing::info!(
                    codec = ?self.codec,
                    "QSV low-power encoder unsupported for this codec — using the full encoder"
                ),
                // The refusal may be the allocator's; the caller's retry asks for VDEnc again.
                Err(_) => self.low_power = true,
            }
            return full;
        }
        vpl_ok(sts, "MFXVideoENCODE_Init")?;
        if sts > vpl::MFX_ERR_NONE {
            tracing::debug!(status = sts_name(sts), "QSV Init returned a warning");
        }
        self.num_slice = cfg.slices;
        // Asked-for, not installed — confirmed by GetVideoParam below.
        let ir_requested = cfg.intra_refresh && set.co2.is_some();
        // SAFETY: `session` is live; `got` and its (empty) ext chain outlive the call.
        let (rate, info, slices) = unsafe {
            let mut got = vpl::mfxVideoParam::default();
            vpl_ok(
                vpl::MFXVideoENCODE_GetVideoParam(session, &mut got),
                "MFXVideoENCODE_GetVideoParam",
            )?;
            let m = &mut got.__bindgen_anon_1.mfx;
            (RateReadback::of(m), m.FrameInfo, enc_of(m).NumSlice)
        };
        self.applied_bps = taken_bps(rate.target_kbps, self.bitrate_bps);
        let bs_bytes = rate.pool_bytes();
        // The runtime's own buffer bound next to one frame at the target rate.
        tracing::info!(
            codec = ?cfg.codec,
            buffer_kb = rate.buffer_kb,
            initial_delay_kb = rate.initial_delay_kb,
            target_kbps = rate.target_kbps,
            max_kbps = rate.max_kbps,
            frame_kb = %format_args!("{:.1}", rate.frame_kb(cfg.fps)),
            "QSV rate-control buffer read back"
        );
        tracing::info!(
            slices_asked = self.slices,
            slices_accepted = slices,
            "QSV slices per frame"
        );
        // Query/Init can warn INCOMPATIBLE_VIDEO_PARAM and still drop the wave
        // (`IntRefType=0`). `ir_active` feeds `EncoderCaps::intra_refresh`; a false
        // true stops the client asking for IDRs. Separate GetVideoParam so a dislike
        // of CO2 cannot take down the BufferSizeInKB read.
        let ir_active = if ir_requested {
            // SAFETY: `session` is live on this thread; `got` and `co2_out` (with `ptrs` holding the
            // only reference to it) all outlive the synchronous call, and the runtime writes back
            // only into the buffer whose header we stamped.
            let confirmed = unsafe {
                let mut got = vpl::mfxVideoParam::default();
                // Zero-filled, padding included, as at `build_params`.
                let mut co2_out: vpl::mfxExtCodingOption2 = std::mem::zeroed();
                co2_out.Header.BufferId = vpl::MFX_EXTBUFF_CODING_OPTION2 as u32;
                co2_out.Header.BufferSz = std::mem::size_of::<vpl::mfxExtCodingOption2>() as u32;
                let mut ptrs: [*mut vpl::mfxExtBuffer; 1] = [&mut co2_out.Header as *mut _];
                got.ExtParam = ptrs.as_mut_ptr();
                got.NumExtParam = 1;
                let sts = vpl::MFXVideoENCODE_GetVideoParam(session, &mut got);
                if sts < vpl::MFX_ERR_NONE {
                    tracing::debug!(
                        status = sts_name(sts),
                        "QSV: CodingOption2 did not read back — trusting the intra-refresh request"
                    );
                    true
                } else {
                    co2_out.IntRefType != 0
                }
            };
            if !confirmed {
                tracing::warn!(
                    codec = ?cfg.codec,
                    "QSV silently dropped intra-refresh (GetVideoParam reports IntRefType=0) — \
                     advertising it OFF so the client keeps asking for IDRs on loss"
                );
            }
            confirmed
        } else {
            false
        };
        self.begin_session(ltr_active, ir_active);
        Ok((bs_bytes, info))
    }

    /// Open the session now instead of at the first submit, so `caps()` reports the LTR and
    /// intra-refresh the encoder actually negotiated. The host latches those once per session
    /// and gates reference-frame invalidation on them — read early, every lost frame costs a
    /// full IDR for the whole session.
    pub fn prepare(&mut self, device: &ID3D11Device) -> Result<()> {
        self.ensure_inner(device)
    }

    fn ensure_inner(&mut self, device: &ID3D11Device) -> Result<()> {
        let dev_raw = device.as_raw() as isize;
        if self.inner.is_some() && self.bound_device == dev_raw {
            return Ok(());
        }
        self.inner = None;
        self.bound_device = dev_raw;
        let luid = device_luid(device);
        let (loader, session, api) = create_session(luid)?;
        // SAFETY: `session.0` is live; `device.as_raw()` is a borrowed live COM pointer for the
        // synchronous SetHandle (the runtime AddRefs what it keeps). The multithread-protect QI
        // is standard COM on the owned immediate context.
        let dctx = unsafe {
            let dctx = device
                .GetImmediateContext()
                .context("ID3D11Device immediate context")?;
            // Runtime threads touch the device: protection must be ON before SetHandle
            // or the runtime returns MFX_ERR_UNDEFINED_BEHAVIOR.
            if let Ok(mt) = dctx.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }
            vpl_ok(
                vpl::MFXVideoCORE_SetHandle(
                    session.0,
                    vpl::MFX_HANDLE_D3D11_DEVICE,
                    device.as_raw(),
                ),
                "MFXVideoCORE_SetHandle(D3D11)",
            )?;
            dctx
        };
        // Installed before Init, as the runtime requires; it lives in `Inner` after the session.
        let mut alloc = (!self.runtime_surfaces).then(|| Box::new(frame_allocator()));
        let installed = alloc.as_mut().is_some_and(|a| {
            // SAFETY: `session.0` is live and has no encoder yet; `a` is boxed and kept in
            // `Inner`, declared after the session, so it outlives every call the runtime makes.
            let sts = unsafe { vpl::MFXVideoCORE_SetFrameAllocator(session.0, &mut **a) };
            sts >= vpl::MFX_ERR_NONE
        });
        if !installed && alloc.take().is_some() {
            tracing::warn!("QSV refused our frame allocator — copying into the runtime's surfaces");
        }
        let (bs_bytes, info) = match self.init_encode(session.0) {
            // A runtime that cannot encode from our allocator gets a session without one.
            Err(e) if alloc.is_some() => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    "QSV Init refused with our frame allocator — retrying on the runtime's surfaces"
                );
                drop((session, loader));
                self.runtime_surfaces = true;
                self.bound_device = 0;
                return self.ensure_inner(device);
            }
            r => r?,
        };
        tracing::info!(
            codec = ?self.codec,
            input = ?self.input,
            width = self.width,
            height = self.height,
            fps = self.fps,
            ten_bit = self.ten_bit,
            hdr = self.hdr,
            ltr = self.ltr_active,
            intra_refresh = self.ir_active,
            own_surfaces = alloc.is_some(),
            api = %format_args!("{}.{}", api.0, api.1),
            device = %format_args!("{:#x}", dev_raw as usize),
            "native QSV encode active (VPL, D3D11)"
        );
        // The sync thread starts against the initialized session and is joined before anything
        // closes it ([`Inner::drop`], or by hand in `reset`).
        let retrieve = Retrieve::start(session.0)?;
        self.inner = Some(Inner {
            retrieve,
            session,
            _loader: loader,
            alloc,
            mem_ids: Vec::new(),
            info,
            ring: Vec::new(),
            next: 0,
            device: device.clone(),
            dctx,
            bs_bytes,
            array_warned: false,
        });
        Ok(())
    }
}

impl QsvEncoder {
    /// [`Encoder::submit`] without the failure rule: the LTR mirror and a queued force are
    /// committed before the runtime takes the frame, so a refusal leaves them one frame ahead
    /// of the hardware. Only the wrapper's forced IDR resets both.
    fn try_submit(&mut self, captured: &CapturedFrame) -> Result<()> {
        anyhow::ensure!(
            captured.width == self.width && captured.height == self.height,
            "captured frame {}x{} != encoder {}x{}",
            captured.width,
            captured.height,
            self.width,
            self.height
        );
        let frame = match &captured.payload {
            FramePayload::D3d11(f) => f,
            FramePayload::Cpu(_) => {
                bail!("native QSV is D3D11-only; got a CPU frame (video processor lost?)")
            }
            FramePayload::Pixelless => bail!("native QSV is D3D11-only; got a pixel-less frame"),
        };
        anyhow::ensure!(
            captured.format == self.input,
            "captured format {:?} != QSV input {:?} (capturer video-processor fallback \
             mid-session — native QSV has no readback path)",
            captured.format,
            self.input
        );
        self.ensure_inner(&frame.device)?;
        let cur_idx = self.frame_idx;
        let opening = self.frames.taken == 0;
        let forced = std::mem::take(&mut self.force_kf) || opening;
        self.frame_idx += 1;
        if self.ltr_active && !forced && self.ltr_test_force_at == Some(cur_idx) {
            let triggered = self.invalidate_ref_frames(cur_idx, cur_idx);
            tracing::info!(
                frame = cur_idx,
                triggered,
                "QSV LTR test hook fired invalidate_ref_frames"
            );
        }
        let ltr = self.ltr_step(forced, cur_idx);
        #[cfg(test)]
        if self.fail_submit_at == Some(cur_idx) {
            bail!("test hook: frame {cur_idx} refused after the LTR decision");
        }
        let order = self.frames.taken;
        let hdr = self.regraded().filter(|_| forced);
        let hdr = hdr.map(|m| HdrBufs::new(self.codec, &m));
        let mut ctrl = frame_ctrl(forced, ltr, &self.frames, hdr);
        let in_place = self.in_place();
        let inner = self.inner.as_mut().expect("ensure_inner succeeded");
        // Wait for the sync thread to free a slot before submitting: the runtime keeps writing a
        // bitstream, and reading an input, until its frame is synced. In place, the caller's
        // declared depth is the bound.
        let cap = in_place.unwrap_or(IN_FLIGHT_MAX);
        inner
            .retrieve
            .q
            .wait_until(inner.busy_budget(), "QSV output", |o| o.pending.len() < cap)?;
        let mut input =
            inner.frame_input(&frame.texture, in_place.is_some(), order, captured.pts_ns)?;
        let mut bs = inner.take_bs();
        let syncp = match inner.encode_async(input.surface(), ctrl.as_deref_mut(), &mut bs) {
            Ok(s) => s,
            Err(e) => {
                // A runtime that takes our allocator at Init and then refuses our surface.
                if opening && matches!(input, FrameInput::Own(_)) {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        "QSV refused a texture of ours — reopening on the runtime's surfaces"
                    );
                    self.runtime_surfaces = true;
                    self.close_session();
                }
                return Err(e);
            }
        };
        let own = match input {
            FrameInput::Own(o) => Some(o),
            // Releases here; the runtime holds its own reference for the in-flight encode.
            FrameInput::Runtime(_) => None,
        };
        inner.retrieve.push(Pending {
            syncp,
            bs,
            pts_ns: captured.pts_ns,
            forced,
            recovery_anchor: ltr.force.is_some(),
            _ctrl: ctrl,
            _input: own,
        });
        self.frames.taken += 1;
        Ok(())
    }

    /// This frame's LTR mark and force ([`LtrMirror::step`]), the mark also noted in the
    /// runtime's numbers. The runtime keeps a long-term picture until its slot is marked again
    /// or an IDR, so a force costs the other slot nothing.
    fn ltr_step(&mut self, forced: bool, cur_idx: i64) -> LtrStep {
        if !self.ltr_active {
            return LtrStep::default();
        }
        let (interval, floor) = (self.ltr_mark_interval, self.reference_floor);
        let confirmed = self.confirmed.as_ref();
        let step = self
            .ltr
            .step(forced, cur_idx, interval, confirmed, floor, true, false);
        if let Some(slot) = step.mark_slot {
            self.frames.slots[slot] = self.frames.taken;
        }
        step
    }

    /// The metadata an IDR must carry itself, because Init did not take it.
    fn regraded(&self) -> Option<pf_frame::HdrMeta> {
        self.hdr_meta
            .filter(|_| self.hdr && self.hdr_meta != self.hdr_at_init)
    }
}

/// The encode control for an IDR, an LTR mark or an LTR force; `None` for a plain P. A force
/// names the slot's picture as the frame's one reference and rejects the two frames before.
/// `ltr` holds slots, and `frames` this frame's number and each slot's; `hdr` rides an IDR.
fn frame_ctrl(
    forced: bool,
    ltr: LtrStep,
    frames: &SessionFrames,
    hdr: Option<HdrBufs>,
) -> Option<Box<FrameCtrl>> {
    if !forced && ltr.mark_slot.is_none() && ltr.force.is_none() {
        return None;
    }
    let cur = frames.taken;
    let mut c = FrameCtrl::new(hdr);
    if forced {
        c.ctrl.FrameType =
            (vpl::MFX_FRAMETYPE_IDR | vpl::MFX_FRAMETYPE_I | vpl::MFX_FRAMETYPE_REF) as u16;
    }
    if let Some(slot) = ltr.mark_slot {
        c.reflist.LongTermRefList[0].FrameOrder = cur;
        c.reflist.LongTermRefList[0].PicStruct = vpl::MFX_PICSTRUCT_PROGRESSIVE as u16;
        c.reflist.LongTermRefList[0].LongTermIdx = slot as u16;
        c.reflist.ApplyLongTermIdx = 1;
    }
    if let Some((slot, wire)) = ltr.force {
        // LongTermIdx stays 0 in PreferredRefList (AV1 rejects nonzero; AVC/HEVC key on
        // FrameOrder). The preferred picture leads L0, so an L0 of one holds it alone.
        c.reflist.PreferredRefList[0].FrameOrder = frames.slots[slot];
        c.reflist.PreferredRefList[0].PicStruct = vpl::MFX_PICSTRUCT_PROGRESSIVE as u16;
        c.reflist.NumRefIdxL0Active = 1;
        // Rejecting a long-term picture frees it for good, so a held one is never named.
        let short_term = (1..=2)
            .filter_map(|back| cur.checked_sub(back))
            .filter(|n| !frames.slots.contains(n));
        for (e, n) in c.reflist.RejectedRefList.iter_mut().zip(short_term) {
            e.FrameOrder = n;
            e.PicStruct = vpl::MFX_PICSTRUCT_PROGRESSIVE as u16;
        }
        if !ltr.acked {
            tracing::info!(
                slot,
                wire,
                order = frames.slots[slot],
                frame = cur,
                "QSV LTR-RFI: re-referencing known-good LTR (clean recovery, no IDR)"
            );
        }
    }
    c.seal(ltr.mark_slot.is_some() || ltr.force.is_some());
    Some(c)
}

/// A runtime surface for one encode. Dropping it releases our reference, on every path.
struct EncodeSurface {
    surf: *mut vpl::mfxFrameSurface1,
    release: unsafe extern "C" fn(*mut vpl::mfxFrameSurface1) -> vpl::mfxStatus,
}

impl Drop for EncodeSurface {
    fn drop(&mut self) {
        // SAFETY: `surf` came from `MFXMemory_GetSurfaceForEncode` with this `release`, and this
        // guard is its one owner, so the reference drops exactly once.
        unsafe {
            let _ = (self.release)(self.surf);
        }
    }
}

impl Inner {
    /// One frame's input. Through our allocator: `texture` itself when the caller declared a
    /// ring depth, else a copy at the coded size. A texture of exactly the display size is
    /// read in place too; the runtime reads no row past the crop. Without the allocator, a
    /// copy into one of the runtime's surfaces.
    fn frame_input(
        &mut self,
        texture: &ID3D11Texture2D,
        in_place: bool,
        order: u32,
        pts_ns: u64,
    ) -> Result<FrameInput> {
        if self.alloc.is_none() {
            return self
                .load_surface(texture, order, pts_ns)
                .map(FrameInput::Runtime);
        }
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `texture` is the caller's live texture; `desc` a valid local out-param.
        unsafe { texture.GetDesc(&mut desc) };
        let mut info = self.info;
        let wh = *frame_wh(&mut info);
        let fits = desc.ArraySize == 1
            && desc.Width >= u32::from(wh.CropW)
            && desc.Height >= u32::from(wh.CropH);
        let tex = if in_place && fits {
            texture.clone()
        } else {
            self.copy_to_ring(texture, &desc)?
        };
        let mut surf = vpl::mfxFrameSurface1 {
            Info: self.info,
            ..Default::default()
        };
        surf.Data.MemId = self.mem_id(&tex);
        surf.Data.MemType = (vpl::MFX_MEMTYPE_VIDEO_MEMORY_PROCESSOR_TARGET
            | vpl::MFX_MEMTYPE_EXTERNAL_FRAME
            | vpl::MFX_MEMTYPE_FROM_ENCODE) as u16;
        surf.Data.FrameOrder = order;
        surf.Data.TimeStamp = ts_90k(pts_ns);
        Ok(FrameInput::Own(Box::new(OwnSurface { surf, _tex: tex })))
    }

    /// `src` copied into the next ring texture at the coded size. The in-flight bound
    /// ([`IN_FLIGHT_MAX`]) is the ring's length, so the slot's last frame is synced.
    fn copy_to_ring(
        &mut self,
        src: &ID3D11Texture2D,
        desc: &D3D11_TEXTURE2D_DESC,
    ) -> Result<ID3D11Texture2D> {
        let mut info = self.info;
        let wh = *frame_wh(&mut info);
        if self.ring.is_empty() {
            let ring_desc = D3D11_TEXTURE2D_DESC {
                Width: u32::from(wh.Width),
                Height: u32::from(wh.Height),
                MipLevels: 1,
                ArraySize: 1,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                ..*desc
            };
            for _ in 0..IN_FLIGHT_MAX {
                let mut t = None;
                // SAFETY: a complete description, no initial data; `t` is a valid out-param.
                unsafe { self.device.CreateTexture2D(&ring_desc, None, Some(&mut t)) }
                    .context("QSV copy ring texture")?;
                self.ring.push(t.context("QSV copy ring texture")?);
            }
        }
        let dst = self.ring[self.next % self.ring.len()].clone();
        self.next += 1;
        let src_res: ID3D11Resource = src.cast().context("texture -> resource")?;
        let dst_res: ID3D11Resource = dst.cast().context("ring -> resource")?;
        // SAFETY: same device and format (the ring follows the first frame's format and the
        // encoder rejects a format change); the source fits inside the coded-size target. The
        // immediate context is multithread-protected.
        unsafe {
            self.dctx
                .CopySubresourceRegion(&dst_res, 0, 0, 0, 0, &src_res, 0, None)
        };
        Ok(dst)
    }

    /// The `MemId` for `tex`: the same one every time this texture comes back.
    fn mem_id(&mut self, tex: &ID3D11Texture2D) -> vpl::mfxMemId {
        let raw = tex.as_raw();
        let at = match self.mem_ids.iter().position(|p| p.first == raw) {
            Some(i) => i,
            None => {
                self.mem_ids.push(Box::new(vpl::mfxHDLPair {
                    first: raw,
                    second: ptr::null_mut(),
                }));
                self.mem_ids.len() - 1
            }
        };
        (&mut *self.mem_ids[at] as *mut vpl::mfxHDLPair).cast()
    }

    /// A runtime surface holding a copy of `texture`, stamped with the frame's order and time.
    fn load_surface(
        &mut self,
        texture: &ID3D11Texture2D,
        order: u32,
        pts_ns: u64,
    ) -> Result<EncodeSurface> {
        // SAFETY: encode thread, live session. The surface `MFXMemory_GetSurfaceForEncode`
        // returns is released exactly once, by the guard, on every path after it is built.
        // `GetNativeHandle` returns a borrowed (non-AddRef'd) D3D11 texture the runtime keeps
        // alive at least until that release, and the copy lands strictly before it; the
        // re-wrapped `ID3D11Texture2D::from_raw_borrowed` reference is never released by us.
        unsafe {
            let mut surf: *mut vpl::mfxFrameSurface1 = ptr::null_mut();
            vpl_ok(
                vpl::MFXMemory_GetSurfaceForEncode(self.session.0, &mut surf),
                "MFXMemory_GetSurfaceForEncode",
            )?;
            if surf.is_null() {
                bail!("MFXMemory_GetSurfaceForEncode returned null");
            }
            let iface = (*surf).__bindgen_anon_1.FrameInterface;
            let release = (!iface.is_null())
                .then(|| (*iface).Release)
                .flatten()
                .ok_or_else(|| anyhow!("QSV surface has no FrameInterface.Release"))?;
            let surf = EncodeSurface { surf, release };
            let get_native = (*iface)
                .GetNativeHandle
                .ok_or_else(|| anyhow!("QSV surface has no GetNativeHandle"))?;
            let mut res: vpl::mfxHDL = ptr::null_mut();
            let mut res_type: vpl::mfxResourceType = 0;
            vpl_ok(
                get_native(surf.surf, &mut res, &mut res_type),
                "FrameInterface.GetNativeHandle",
            )?;
            if res_type != vpl::MFX_RESOURCE_DX11_TEXTURE || res.is_null() {
                bail!("QSV surface native handle is not a D3D11 texture (type {res_type})");
            }
            let dst = ID3D11Texture2D::from_raw_borrowed(&res)
                .ok_or_else(|| anyhow!("QSV native handle is not ID3D11Texture2D"))?;
            if !self.array_warned {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                dst.GetDesc(&mut desc);
                if desc.ArraySize > 1 {
                    self.array_warned = true;
                    tracing::warn!(
                        array_size = desc.ArraySize,
                        "QSV runtime handed out an array texture — the subresource-0 copy \
                         may target the wrong slice"
                    );
                }
            }
            let src: ID3D11Resource = texture.cast().context("texture -> resource")?;
            let dst_res: ID3D11Resource = dst.cast().context("qsv texture -> resource")?;
            self.dctx
                .CopySubresourceRegion(&dst_res, 0, 0, 0, 0, &src, 0, None);
            (*surf.surf).Data.FrameOrder = order;
            (*surf.surf).Data.TimeStamp = ts_90k(pts_ns);
            Ok(surf)
        }
    }

    /// How long a submit waits out the runtime: [`WARMUP_BUDGET`] until this session's first AU
    /// is out, [`BUSY_BUDGET`] after.
    fn busy_budget(&self) -> std::time::Duration {
        if self.retrieve.q.delivered() {
            BUSY_BUDGET
        } else {
            WARMUP_BUDGET
        }
    }

    /// Hand `surf` to the runtime, re-offering it while the device stays busy within
    /// [`Self::busy_budget`]. Returns the sync point the retrieve thread waits on.
    fn encode_async(
        &self,
        surf: *mut vpl::mfxFrameSurface1,
        ctrl: Option<&mut FrameCtrl>,
        bs: &mut BsBuf,
    ) -> Result<vpl::mfxSyncPoint> {
        let ctrl_ptr = ctrl.map_or(ptr::null_mut(), |c| &mut c.ctrl as *mut vpl::mfxEncodeCtrl);
        let mut syncp: vpl::mfxSyncPoint = ptr::null_mut();
        let deadline = std::time::Instant::now() + self.busy_budget();
        let sts = loop {
            // SAFETY: encode thread, live session. `EncodeFrameAsync` copies `ctrl`; its ext
            // buffers and `bs` live on in the `Pending` entry until the sync point completes.
            // `surf` is a runtime surface referenced until its guard drops, or ours, which the
            // `Pending` entry keeps until the sync point completes.
            let sts = unsafe {
                vpl::MFXVideoENCODE_EncodeFrameAsync(
                    self.session.0,
                    ctrl_ptr,
                    surf,
                    &mut bs.mfx,
                    &mut syncp,
                )
            };
            if sts != vpl::MFX_WRN_DEVICE_BUSY {
                break sts;
            }
            // The sync thread is what frees the runtime; this only re-offers the frame.
            if std::time::Instant::now() >= deadline {
                break sts;
            }
            std::thread::sleep(std::time::Duration::from_micros(250));
        };
        match sts {
            s if s == vpl::MFX_WRN_DEVICE_BUSY => {
                bail!("QSV EncodeFrameAsync stayed DEVICE_BUSY past the drain budget");
            }
            // GopRefDist=1 owes one AU per submit; MORE_DATA would desync the FIFO.
            vpl::MFX_ERR_MORE_DATA => {
                bail!("QSV EncodeFrameAsync returned MORE_DATA with GopRefDist=1");
            }
            s if s < vpl::MFX_ERR_NONE => {
                bail!("QSV EncodeFrameAsync failed: {} ({s})", sts_name(s));
            }
            _ => {}
        }
        if syncp.is_null() {
            bail!("QSV EncodeFrameAsync returned no sync point");
        }
        Ok(syncp)
    }
}

impl Encoder for QsvEncoder {
    fn submit(&mut self, captured: &CapturedFrame) -> Result<()> {
        let submitted = self.try_submit(captured);
        // A frame the runtime never took: the next one is an IDR, which resets the LTR
        // mirror and any queued force to what the hardware holds.
        if submitted.is_err() {
            self.force_kf = true;
        }
        submitted
    }

    /// Pin `frame_idx` to the wire index: the [`LtrMirror`] compares it with the client's
    /// reports. The runtime gets its own count instead ([`SessionFrames`]).
    fn submit_indexed(&mut self, frame: &CapturedFrame, wire_index: u32) -> Result<()> {
        self.frame_idx = wire_index as i64;
        self.submit(frame)
    }

    fn request_keyframe(&mut self) {
        self.force_kf = true;
    }

    /// Before the session opens, Init takes the metadata. A change on a live session asks for
    /// an IDR, which carries it ([`Self::regraded`]); the frames in flight are kept.
    fn set_hdr_meta(&mut self, meta: Option<pf_frame::HdrMeta>) {
        let changed = self.hdr && meta.is_some() && meta != self.hdr_meta;
        self.hdr_meta = meta;
        self.force_kf |= changed && self.inner.is_some();
    }

    /// Force-reference the newest LTR marked before `[first, last]` ([`LtrMirror::invalidate`]).
    /// `false` → IDR fallback.
    fn invalidate_ref_frames(&mut self, first: i64, last: i64) -> bool {
        if !self.ltr_active || first < 0 || first > last {
            return false;
        }
        match self.ltr.invalidate(first, self.reference_floor.as_ref()) {
            Some((slot, ltr_frame)) => {
                tracing::info!(
                    first,
                    last,
                    slot,
                    ltr_frame,
                    "QSV LTR-RFI: forcing the next frame to re-reference a known-good LTR (no \
                     IDR)"
                );
                true
            }
            None => {
                tracing::info!(
                    first,
                    last,
                    "QSV LTR-RFI: no live LTR older than the loss — falling back to IDR recovery"
                );
                false
            }
        }
    }

    fn set_reference_floor(&mut self, acked: Option<crate::Acked>) {
        self.reference_floor = acked;
    }

    fn note_confirmed(&mut self, acked: Option<crate::Acked>) {
        self.confirmed = acked;
    }

    /// Withdraw anchor trust from every live LTR and drop a queued force
    /// ([`LtrMirror::distrust`]); the trait docs carry the why.
    fn distrust_references(&mut self) {
        let live = self.ltr.distrust();
        if live > 0 {
            tracing::debug!(
                live,
                "QSV LTR-RFI: client reported unrepaired damage — withdrawing anchor trust from \
                 every live LTR (cleared by the next re-mark or IDR flush)"
            );
        }
    }

    fn caps(&self) -> EncoderCaps {
        EncoderCaps {
            // Capturer composites; this backend never reads `frame.cursor`.
            blends_cursor: false,
            supports_rfi: self.ltr_active,
            chroma_444: false,
            intra_refresh: self.ir_active,
            // VPL names no unit's place in the refresh cycle, so none can be marked as its
            // start or close. A loss is then answered with an IDR.
            intra_refresh_recovery: false,
            intra_refresh_period: 0,
            downscales_input: false,
            crops_input: false,
        }
    }

    /// Wait up to [`poll_budget_ms`] for the sync thread's oldest AU. Expiry is `Ok(None)`.
    /// Any AU ends the no-output streak.
    fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        let Some(inner) = self.inner.as_ref() else {
            return Ok(None);
        };
        let au = inner
            .retrieve
            .q
            .take_ready(poll_budget_ms(self.fps), self.codec)?;
        if au.is_some() {
            self.stall = Stall::Clear;
        }
        Ok(au)
    }

    /// The sync thread's signal, once a session exists. Before the lazy open there is nothing to
    /// wait on, which a caller reads as "no completion signal" and polls instead.
    fn ready_event(&self) -> Option<isize> {
        self.inner.as_ref().map(|i| i.retrieve.q.raw())
    }

    /// Take the caller's promise about its own texture ring. At 2 or more the runtime reads
    /// the caller's texture where it lies ([`QsvEncoder::in_place`]), and the value bounds
    /// in-flight frames, since past it the caller may overwrite a picture still being read.
    fn set_input_ring_depth(&mut self, depth: usize) {
        if self.input_ring_depth == Some(depth) {
            return;
        }
        self.input_ring_depth = Some(depth);
        tracing::debug!(
            depth,
            in_place = self.in_place().is_some(),
            "QSV input ring depth declared"
        );
    }

    /// Stall recovery: Close + Init on the same session, or the session dropped when
    /// [`Stall::reset`] says reopen. Frames may be in flight, and the sync thread may have left
    /// on its first error. Every owed frame is forfeited. The next submit opens the stream with
    /// an IDR, before which the runtime writes its parameter sets.
    fn reset(&mut self) -> bool {
        self.force_kf = true;
        let (stall, rebuild) = self.stall.reset();
        self.stall = stall;
        let Some(inner) = self.inner.as_mut() else {
            return true;
        };
        if rebuild == Rebuild::Reopen {
            tracing::warn!(
                "QSV stall persisted across in-place re-Init — full session teardown, reopening \
                 lazily (next submit)"
            );
            self.close_session();
            return true;
        }
        // Stop and join first, within one `SYNC_WAIT_MS`: Close under a `SyncOperation` would
        // abort the operation that thread waits on.
        inner.retrieve.thread.stop_and_join();
        let session = inner.session.0;
        // The old queue still owns every bitstream and control the runtime may write or read;
        // it is dropped below, after this Close has ended those frames.
        // SAFETY: the session is live on this thread with its sync thread joined. Close on a
        // wedged encoder is legal, and a Close that fails makes the Init below fail.
        unsafe {
            let _ = vpl::MFXVideoENCODE_Close(session);
        }
        let restarted = self
            .init_encode(session)
            .and_then(|(bs_bytes, info)| Ok((bs_bytes, info, Retrieve::start(session)?)));
        match restarted {
            Ok((bs_bytes, info, retrieve)) => {
                if let Some(inner) = self.inner.as_mut() {
                    inner.bs_bytes = bs_bytes;
                    inner.info = info;
                    // A fresh queue: no owed frame, no error, its own completion event.
                    inner.retrieve = retrieve;
                }
                tracing::info!("QSV encoder rebuilt in place (Close + re-Init on the session)");
            }
            Err(e) => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    "QSV in-place re-Init failed — full session teardown, reopening lazily"
                );
                self.close_session();
            }
        }
        true
    }

    /// No-IDR ABR: `MFXVideoENCODE_Reset` + `StartNewSequence=OFF` (legal because HRD is off).
    /// Drain in-flight first — Reset requires completed syncs. `false` keeps the old rate.
    fn reconfigure_bitrate(&mut self, bps: u64) -> bool {
        // Drain in its own scope so the `inner` borrow ends before the param rebuild.
        let session = {
            let Some(inner) = self.inner.as_mut() else {
                self.bitrate_bps = bps;
                self.applied_bps = bps;
                return true;
            };
            // Reset needs every sync completed; the sync thread is what completes them, so this
            // waits for the queue to empty rather than draining it here. A failure of that
            // thread stays in the queue for `poll`, whose caller resets.
            let q = &inner.retrieve.q;
            let settled = q.wait_until(inner.busy_budget(), "QSV retarget drain", |o| {
                o.pending.is_empty() || o.err.is_some()
            });
            if settled.is_err() || !q.lock().pending.is_empty() {
                tracing::warn!("QSV bitrate retarget did not settle — keeping the old rate");
                return false;
            }
            inner.session.0
        };
        let old = self.bitrate_bps;
        self.bitrate_bps = bps;
        // The metadata Init took: a change of it goes on the IDRs, not through Reset.
        let cfg = EncodeConfig {
            hdr_meta: self.hdr_at_init,
            ..self.encode_config()
        };
        let mut set = build_params(&cfg);
        // Header stamped below; outlives the synchronous Reset call.
        let mut reset_opt = Box::new(vpl::mfxExtEncoderResetOption::default());
        reset_opt.Header.BufferId = vpl::MFX_EXTBUFF_ENCODER_RESET_OPTION as u32;
        reset_opt.Header.BufferSz = std::mem::size_of::<vpl::mfxExtEncoderResetOption>() as u32;
        reset_opt.StartNewSequence = vpl::MFX_CODINGOPTION_OFF as u16;
        set.ptrs
            .push(&mut reset_opt.Header as *mut vpl::mfxExtBuffer);
        set.par.ExtParam = set.ptrs.as_mut_ptr();
        set.par.NumExtParam = set.ptrs.len() as u16;
        // SAFETY: session live on this thread, no operation in flight (drained above); the
        // param block + ext chain outlive the synchronous call.
        let sts = unsafe { vpl::MFXVideoENCODE_Reset(session, &mut set.par) };
        if sts < vpl::MFX_ERR_NONE {
            tracing::warn!(
                mbps = bps / 1_000_000,
                status = sts_name(sts),
                "QSV declined the no-IDR bitrate retarget — keeping the old rate"
            );
            self.bitrate_bps = old;
            return false;
        }
        // Reset re-derives BufferSizeInKB; a step-up can outgrow pooled buffers.
        // take_bs drops any that are now too small.

        // SAFETY: `session` is live on this thread and drained above; `got` and its (empty) ext
        // chain outlive the synchronous call.
        let refreshed = unsafe {
            let mut got = vpl::mfxVideoParam::default();
            let sts = vpl::MFXVideoENCODE_GetVideoParam(session, &mut got);
            (sts >= vpl::MFX_ERR_NONE).then(|| RateReadback::of(&mut got.__bindgen_anon_1.mfx))
        };
        self.applied_bps = refreshed
            .as_ref()
            .map_or(bps, |r| taken_bps(r.target_kbps, bps));
        if let Some(rate) = &refreshed {
            tracing::debug!(
                buffer_kb = rate.buffer_kb,
                initial_delay_kb = rate.initial_delay_kb,
                target_kbps = rate.target_kbps,
                max_kbps = rate.max_kbps,
                frame_kb = %format_args!("{:.1}", rate.frame_kb(cfg.fps)),
                "QSV rate-control buffer after retarget"
            );
        }
        match (refreshed.map(|r| r.pool_bytes()), self.inner.as_mut()) {
            (Some(bytes), Some(inner)) if bytes > inner.bs_bytes => {
                tracing::debug!(
                    old_bytes = inner.bs_bytes,
                    new_bytes = bytes,
                    mbps = bps / 1_000_000,
                    "QSV retarget raised the worst-case AU size — resizing the bitstream pool"
                );
                inner.bs_bytes = bytes;
            }
            (None, _) => tracing::warn!(
                "QSV retarget: GetVideoParam failed, keeping the previous AU buffer size"
            ),
            _ => {}
        }
        true
    }

    fn applied_bitrate_bps(&self) -> Option<u64> {
        Some(self.applied_bps)
    }

    fn flush(&mut self) -> Result<()> {
        let Some(inner) = self.inner.as_mut() else {
            return Ok(());
        };
        // Null-surface EncodeFrameAsync is EOS; owed AUs then surface through `poll`.
        // SAFETY: session live on this thread; a null surface is the documented EOS marker;
        // each drained AU gets its own pooled bitstream + sync point, queued like a submit.
        unsafe {
            loop {
                let mut bs = inner.take_bs();
                let mut syncp: vpl::mfxSyncPoint = ptr::null_mut();
                let sts = vpl::MFXVideoENCODE_EncodeFrameAsync(
                    inner.session.0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut bs.mfx,
                    &mut syncp,
                );
                if sts < vpl::MFX_ERR_NONE || syncp.is_null() {
                    break; // MFX_ERR_MORE_DATA = drained
                }
                inner.retrieve.push(Pending {
                    syncp,
                    bs,
                    pts_ns: 0,
                    forced: false,
                    recovery_anchor: false,
                    _ctrl: None,
                    _input: None,
                });
            }
        }
        Ok(())
    }
}

/// VPL's `Query` for `cfg` with `mfxExtRefListCtrl`, the buffer a loss is answered with. AVC and
/// HEVC are spec'd; AV1 is runtime-only and spec-silent. Query mutates nothing on a live encoder.
fn query_reflist(session: vpl::mfxSession, cfg: &EncodeConfig) -> vpl::mfxStatus {
    let mut q_in = build_params(cfg);
    let mut q_out = build_params(cfg);
    let mut rl_in = Box::new(empty_reflist());
    let mut rl_out = Box::new(empty_reflist());
    q_in.ptrs.push(&mut rl_in.Header as *mut vpl::mfxExtBuffer);
    q_in.par.ExtParam = q_in.ptrs.as_mut_ptr();
    q_in.par.NumExtParam = q_in.ptrs.len() as u16;
    q_out
        .ptrs
        .push(&mut rl_out.Header as *mut vpl::mfxExtBuffer);
    q_out.par.ExtParam = q_out.ptrs.as_mut_ptr();
    q_out.par.NumExtParam = q_out.ptrs.len() as u16;
    // SAFETY: the caller's `session` is live; both param blocks and their ext chains outlive the
    // synchronous call (owned locals above).
    unsafe { vpl::MFXVideoENCODE_Query(session, &mut q_in.par, &mut q_out.par) }
}

/// Can the selected Intel GPU encode `codec`? Query on a tiny block; no device handle.
pub fn probe_can_encode(codec: Codec, adapter_luid: Option<LUID>) -> bool {
    probe_query(codec, false, adapter_luid, query_encode) == Some(true)
}

/// Whether the runtime takes the reference lists a session answers a loss with. `None` when no
/// VPL session could be created to ask.
pub fn probe_can_anchor(codec: Codec, adapter_luid: Option<LUID>) -> Option<bool> {
    if !ltr_wanted() {
        return Some(false);
    }
    probe_query(codec, false, adapter_luid, query_reflist)
}

/// 10-bit encode (HEVC Main10 / AV1, P010). H.264 is always false — High10 is never negotiated.
/// `None` when no VPL session could be created to ask.
pub fn probe_can_encode_10bit(codec: Codec, adapter_luid: Option<LUID>) -> Option<bool> {
    if !super::supports_10bit(codec) {
        return Some(false);
    }
    probe_query(codec, true, adapter_luid, query_encode)
}

/// VPL's `Query` for `cfg` alone.
fn query_encode(session: vpl::mfxSession, cfg: &EncodeConfig) -> vpl::mfxStatus {
    let mut q_in = build_params(cfg);
    let mut q_out = build_params(cfg);
    // SAFETY: the caller's `session` is live; both param blocks and their ext chains outlive the
    // synchronous call.
    unsafe { vpl::MFXVideoENCODE_Query(session, &mut q_in.par, &mut q_out.par) }
}

/// What `query` says of `codec` on a tiny picture. `None` when no session could be created.
fn probe_query(
    codec: Codec,
    ten_bit: bool,
    adapter_luid: Option<LUID>,
    query: fn(vpl::mfxSession, &EncodeConfig) -> vpl::mfxStatus,
) -> Option<bool> {
    if codec == Codec::PyroWave {
        return Some(false);
    }
    let selected = adapter_luid.map(|l| {
        let mut b = [0u8; 8];
        b[..4].copy_from_slice(&l.LowPart.to_le_bytes());
        b[4..].copy_from_slice(&l.HighPart.to_le_bytes());
        b
    });
    // Prefer the selected adapter; on a hybrid non-Intel pick, fall back to first Intel
    // impl. The probe answers "can Intel silicon do it"; open then enforces same-adapter.
    let opened = match selected {
        Some(want) => create_session(Some(want)).or_else(|_| create_session(None)),
        None => create_session(None),
    };
    let (_loader, session, _api) = opened.ok()?;
    // With VDEnc or without, as `init_encode` opens it.
    let taken = [true, false].into_iter().any(|low_power| {
        let cfg = EncodeConfig {
            codec,
            input: if ten_bit {
                PixelFormat::P010
            } else {
                PixelFormat::Nv12
            },
            width: 640,
            height: 480,
            fps: 30,
            bitrate_bps: 4_000_000,
            ten_bit,
            hdr: ten_bit,
            full_range: true,
            intra_refresh: false,
            hdr_meta: None,
            low_power,
            slices: 0,
            single_reference: false,
            min_qp: 0,
        };
        query(session.0, &cfg) >= vpl::MFX_ERR_NONE
    });
    Some(taken)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Enumeration must not crash; no Intel hardware → empty list or a clean error.
    #[test]
    fn intel_enumeration_smoke() {
        match intel_loader() {
            Ok((_l, impls)) => {
                tracing::debug!(count = impls.len(), "Intel VPL implementations");
            }
            Err(e) => {
                tracing::debug!(error = %format!("{e:#}"), "no Intel VPL loader (expected on non-Intel boxes)");
            }
        }
    }

    /// Probe answers are booleans (no panic) with or without Intel hardware.
    #[test]
    fn probe_smoke() {
        for codec in [Codec::H264, Codec::H265, Codec::Av1] {
            let can = probe_can_encode(codec, None);
            let can10 = probe_can_encode_10bit(codec, None);
            tracing::debug!(?codec, can, ?can10, "QSV probe");
            if can10 == Some(true) {
                assert!(can, "10-bit implies base codec support");
            }
        }
    }

    /// The stream signals the range the encoder was given, on every codec.
    #[test]
    fn the_signal_info_carries_the_range() {
        for codec in [Codec::H264, Codec::H265, Codec::Av1] {
            for full_range in [true, false] {
                let set = build_params(&EncodeConfig {
                    codec,
                    input: PixelFormat::Nv12,
                    width: 1920,
                    height: 1080,
                    fps: 60,
                    bitrate_bps: 20_000_000,
                    ten_bit: false,
                    hdr: false,
                    full_range,
                    intra_refresh: false,
                    hdr_meta: None,
                    low_power: true,
                    slices: 0,
                    single_reference: false,
                    min_qp: 0,
                });
                let vsi = set.vsi.expect("signal info");
                assert_eq!(vsi.VideoFullRange, u16::from(full_range), "{codec:?}");
            }
        }
    }

    /// A client that keeps one reference picture is promised one; others get room for the
    /// long-term slots.
    #[test]
    fn the_reference_count_follows_the_client() {
        for (single_reference, want) in [(true, 1), (false, NUM_REF_FRAMES)] {
            let mut set = build_params(&EncodeConfig {
                codec: Codec::H264,
                input: PixelFormat::Nv12,
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_bps: 20_000_000,
                ten_bit: false,
                hdr: false,
                full_range: true,
                intra_refresh: false,
                hdr_meta: None,
                low_power: true,
                slices: 0,
                single_reference,
                min_qp: 0,
            });
            assert_eq!(enc_of(mfx_of(&mut set.par)).NumRefFrame, want);
            assert_eq!(set.co.MaxDecFrameBuffering, want);
        }
    }

    /// H.264 and HEVC run VBR with each frame capped at its share of the rate and the minimum
    /// QP set; AV1 runs CBR.
    #[test]
    fn h264_and_hevc_cap_each_frame_at_its_share() {
        for codec in [Codec::H264, Codec::H265, Codec::Av1] {
            let mut set = build_params(&EncodeConfig {
                codec,
                input: PixelFormat::Nv12,
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_bps: 30_000_000,
                ten_bit: false,
                hdr: false,
                full_range: false,
                intra_refresh: false,
                hdr_meta: None,
                low_power: true,
                slices: 0,
                single_reference: false,
                min_qp: 18,
            });
            let rc = enc_of(mfx_of(&mut set.par)).RateControlMethod as u32;
            let cap = set.co2.as_ref().map(|b| (b.MaxFrameSize, b.IntRefType));
            let min_qp = set.co2.as_ref().map(|b| (b.MinQPI, b.MinQPP));
            if codec == Codec::Av1 {
                assert_eq!((rc, cap), (vpl::MFX_RATECONTROL_CBR as u32, None));
                assert_eq!(min_qp, None);
            } else {
                assert_eq!(rc, vpl::MFX_RATECONTROL_VBR as u32, "{codec:?}");
                assert_eq!(cap, Some((62_500, 0)), "{codec:?}");
                assert_eq!(min_qp, Some((18, 18)), "{codec:?}");
            }
        }
    }

    /// Several slices set `NumSlice` on H.264 and HEVC; none and one leave the runtime's choice,
    /// and AV1 has no slices.
    #[test]
    fn several_slices_set_the_slice_count() {
        for (codec, asked, want) in [
            (Codec::H264, 0, 0),
            (Codec::H264, 1, 0),
            (Codec::H264, 8, 8),
            (Codec::H265, 1, 0),
            (Codec::H265, 8, 8),
            (Codec::Av1, 8, 0),
        ] {
            let mut set = build_params(&EncodeConfig {
                codec,
                input: PixelFormat::Nv12,
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_bps: 30_000_000,
                ten_bit: false,
                hdr: false,
                full_range: false,
                intra_refresh: false,
                hdr_meta: None,
                low_power: true,
                slices: asked,
                single_reference: false,
                min_qp: 0,
            });
            let got = enc_of(mfx_of(&mut set.par)).NumSlice;
            assert_eq!(got, want, "{codec:?} asked {asked}");
        }
    }

    /// A corrected count is taken; a refusal opens with the runtime's choice.
    #[test]
    fn a_refused_query_takes_no_slice_count() {
        assert_eq!(taken_slices(vpl::MFX_ERR_NONE, 8), 8);
        assert_eq!(taken_slices(vpl::MFX_WRN_INCOMPATIBLE_VIDEO_PARAM, 4), 4);
        assert_eq!(taken_slices(vpl::MFX_ERR_UNSUPPORTED, 8), 0);
    }

    /// A rate the runtime clamped is reported. What [`split_rate`] rounds off is not: the host
    /// would learn it as a ceiling.
    #[test]
    fn the_applied_rate_is_the_clamp_and_not_the_rounding() {
        assert_eq!(split_rate(100_001_000), (50_000, 2));
        assert_eq!(taken_bps(100_000, 100_001_000), 100_001_000);
        assert_eq!(taken_bps(20_000, 20_000_000), 20_000_000);
        assert_eq!(taken_bps(60_000, 100_001_000), 60_000_000);
        assert_eq!(taken_bps(0, 20_000_000), 20_000_000, "no readback");
    }

    /// LTR on, no session: the LTR decision is pure over the mirror.
    fn ltr_encoder() -> QsvEncoder {
        let mut enc = QsvEncoder::open(
            Codec::H265,
            PixelFormat::Nv12,
            640,
            480,
            30,
            2_000_000,
            8,
            ChromaFormat::Yuv420,
            false,
            None,
        )
        .expect("open");
        enc.begin_session(true, false);
        enc.ltr_mark_interval = 8;
        enc.ltr_test_force_at = None;
        enc
    }

    /// The control of one frame as `try_submit` decides it, taken by the runtime.
    fn decide(enc: &mut QsvEncoder, wire: i64) -> Option<Box<FrameCtrl>> {
        let forced = enc.frames.taken == 0;
        let step = enc.ltr_step(forced, wire);
        let ctrl = frame_ctrl(forced, step, &enc.frames, None);
        enc.frames.taken += 1;
        ctrl
    }

    fn rejected(c: &FrameCtrl) -> Vec<u32> {
        let unknown = vpl::MFX_FRAMEORDER_UNKNOWN as u32;
        let orders = c.reflist.RejectedRefList.iter().map(|e| e.FrameOrder);
        orders.take_while(|&o| o != unknown).collect()
    }

    /// A session opened at wire 1000 names its own frames, from 0, in every list, while the
    /// client's reports stay in wire indexes. A re-Init starts the count again.
    #[test]
    fn the_lists_name_session_frames_at_any_wire_base() {
        let mut enc = ltr_encoder();
        for base in [1000, 1020] {
            enc.begin_session(true, false);
            let idr = decide(&mut enc, base).expect("the opening IDR");
            assert_eq!(idr.reflist.LongTermRefList[0].FrameOrder, 0, "base {base}");
            for wire in base + 1..=base + 3 {
                assert!(decide(&mut enc, wire).is_none(), "wire {wire}: a plain P");
            }
            assert!(enc.invalidate_ref_frames(base + 2, base + 2));
            let c = decide(&mut enc, base + 4).expect("the recovery frame");
            assert_eq!(c.reflist.PreferredRefList[0].FrameOrder, 0, "base {base}");
            assert_eq!(rejected(&c), [3, 2], "base {base}");
        }
    }

    /// Confirmations three frames late, on every codec: each frame leans on a picture at most
    /// two round trips old, because the slot awaiting its confirmation is neither marked over
    /// nor rejected.
    #[test]
    fn confirmed_references_advance_at_a_three_frame_lag() {
        for codec in [Codec::H264, Codec::H265, Codec::Av1] {
            let mut enc = ltr_encoder();
            enc.codec = codec;
            for i in 0..60u32 {
                enc.reference_floor = i.checked_sub(3).map(|last| crate::Acked {
                    last: 1000 + i64::from(last),
                    mask: 0xffff,
                });
                let ctrl = decide(&mut enc, 1000 + i64::from(i));
                if i < 3 {
                    continue;
                }
                let c = ctrl.expect("a confirmed slot to lean on");
                let anchor = c.reflist.PreferredRefList[0].FrameOrder;
                assert!(anchor <= i - 3, "{codec:?} frame {i}: {anchor} unconfirmed");
                assert!(i - anchor <= 6, "{codec:?} frame {i}: {anchor} is stale");
                assert_eq!(c.reflist.NumRefIdxL0Active, 1);
                let held = enc.frames.slots;
                assert!(
                    rejected(&c).iter().all(|n| !held.contains(n)),
                    "{codec:?} frame {i} rejects one of {held:?}"
                );
            }
        }
    }

    /// A force caps L0 at its picture and rejects the two frames before, but never a picture a
    /// long-term slot holds. A plain P carries no control.
    #[test]
    fn a_forced_ltr_never_rejects_a_held_picture() {
        let ltr = LtrStep {
            force: Some((0, 1004)),
            ..LtrStep::default()
        };
        for (slots, rejects) in [([4, 8], vec![19, 18]), ([4, 19], vec![18])] {
            let frames = SessionFrames { taken: 20, slots };
            let c = frame_ctrl(false, ltr, &frames, None).expect("ctrl");
            assert_eq!(rejected(&c), rejects);
            assert_eq!(c.reflist.PreferredRefList[0].FrameOrder, 4);
            assert_eq!(c.reflist.NumRefIdxL0Active, 1);
            assert_eq!(c.ctrl.NumExtParam, 1);
            assert!(frame_ctrl(false, LtrStep::default(), &frames, None).is_none());
        }
    }

    /// Init takes the metadata it opens with. Metadata that changed since rides the IDRs.
    #[test]
    fn changed_hdr_metadata_rides_the_idr() {
        let mut enc = ltr_encoder();
        enc.hdr = true;
        enc.set_hdr_meta(Some(test_hdr_meta()));
        enc.begin_session(true, false);
        assert_eq!(enc.regraded(), None, "Init took it");
        let changed = pf_frame::HdrMeta {
            max_cll: 0,
            max_fall: 0,
            ..test_hdr_meta()
        };
        enc.set_hdr_meta(Some(changed));
        assert_eq!(enc.regraded(), Some(changed));
        let hdr = |m| Some(HdrBufs::new(Codec::H265, &m));
        let idr = |h| frame_ctrl(true, LtrStep::default(), &enc.frames, h).expect("an IDR");
        assert_eq!(idr(None).ctrl.NumExtParam, 0);
        assert_eq!(idr(hdr(changed)).ctrl.NumExtParam, 1, "no light level");
        let c = idr(hdr(test_hdr_meta()));
        assert_eq!(c.ctrl.NumExtParam, 2);
        // SAFETY: `c` owns the pointer array and the boxes it names.
        let ids = unsafe {
            [
                (**c.ctrl.ExtParam).BufferId,
                (**c.ctrl.ExtParam.add(1)).BufferId,
            ]
        };
        assert_eq!(
            ids,
            [
                vpl::MFX_EXTBUFF_MASTERING_DISPLAY_COLOUR_VOLUME as u32,
                vpl::MFX_EXTBUFF_CONTENT_LIGHT_LEVEL_INFO as u32
            ]
        );
    }

    fn init_tracing() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter("pf_encode=debug")
            .with_test_writer()
            .try_init();
    }

    struct AuMeta {
        pts_ns: u64,
        keyframe: bool,
        recovery_anchor: bool,
        annexb_start: bool,
        data: Vec<u8>,
    }

    fn test_hdr_meta() -> pf_frame::HdrMeta {
        pf_frame::HdrMeta {
            display_primaries: [[13250, 34500], [7500, 3000], [34000, 16000]], // G,B,R
            white_point: [15635, 16450],
            max_display_mastering_luminance: 10_000_000, // 1000 nits @ 0.0001 cd/m²
            min_display_mastering_luminance: 500,        // 0.05 nits
            max_cll: 1000,
            max_fall: 400,
        }
    }

    /// Live encode on Intel silicon. `None` = skip. `on_frame` runs before each submit.
    fn drive_live(
        codec: Codec,
        ten_bit: bool,
        frames: u32,
        mut on_frame: impl FnMut(&mut QsvEncoder, u32),
    ) -> Option<Vec<AuMeta>> {
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
            D3D11_SDK_VERSION, D3D11_USAGE_DEFAULT,
        };
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_SAMPLE_DESC,
        };
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4};

        init_tracing();
        let Ok((_l, impls)) = intel_loader() else {
            eprintln!("skipping: no VPL loader");
            return None;
        };
        let Some(imp) = impls.iter().find(|i| i.luid_valid) else {
            eprintln!("skipping: no Intel VPL implementation on this box");
            return None;
        };
        if !probe_can_encode(codec, None) {
            eprintln!("skipping: this GPU declines {codec:?} encode");
            return None;
        }
        if ten_bit && probe_can_encode_10bit(codec, None) != Some(true) {
            eprintln!("skipping: this GPU declines 10-bit {codec:?}");
            return None;
        }
        // SAFETY: self-contained harness owning every COM handle it creates; `EnumAdapterByLuid`
        // gets the LUID the runtime itself reported; `D3D11CreateDevice` fills `device` only
        // on success; the NV12/P010 texture is created and used on that one device/thread.
        let (device, tex) = unsafe {
            let luid = windows::Win32::Foundation::LUID {
                LowPart: u32::from_le_bytes(imp.luid[..4].try_into().unwrap()),
                HighPart: i32::from_le_bytes(imp.luid[4..].try_into().unwrap()),
            };
            let factory: IDXGIFactory4 = CreateDXGIFactory1().expect("dxgi factory");
            let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(luid).expect("intel adapter");
            let mut device = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                windows::Win32::Foundation::HMODULE::default(),
                Default::default(),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .expect("d3d11 device on intel adapter");
            let device: ID3D11Device = device.expect("device");
            let desc = D3D11_TEXTURE2D_DESC {
                Width: 640,
                Height: 480,
                MipLevels: 1,
                ArraySize: 1,
                Format: if ten_bit {
                    DXGI_FORMAT_P010
                } else {
                    DXGI_FORMAT_NV12
                },
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut t: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut t))
                .expect("input texture");
            (device.clone(), t.expect("texture"))
        };
        let format = if ten_bit {
            PixelFormat::P010
        } else {
            PixelFormat::Nv12
        };
        let mut enc = QsvEncoder::open(
            codec,
            format,
            640,
            480,
            30,
            2_000_000,
            if ten_bit { 10 } else { 8 },
            ChromaFormat::Yuv420,
            ten_bit,
            None,
        )
        .expect("open");
        // What the driver's encode thread does, so the harness reads the caps the host would:
        // the session is opened here rather than at the first submit.
        if ten_bit {
            enc.set_hdr_meta(Some(test_hdr_meta()));
        }
        enc.prepare(&device).expect("prepare");
        let mut aus = Vec::new();
        let mut push = |au: EncodedFrame| {
            aus.push(AuMeta {
                pts_ns: au.pts_ns,
                keyframe: au.keyframe,
                recovery_anchor: au.recovery_anchor,
                annexb_start: au.data.starts_with(&[0, 0, 0, 1]) || au.data.starts_with(&[0, 0, 1]),
                data: au.data,
            });
        };
        for i in 0..frames {
            on_frame(&mut enc, i);
            let frame = CapturedFrame {
                provenance: Default::default(),
                width: 640,
                height: 480,
                pts_ns: i as u64 * 33_333_333,
                format,
                payload: FramePayload::D3d11(pf_frame::dxgi::D3d11Frame {
                    texture: tex.clone(),
                    device: device.clone(),
                    pyro: None,
                }),
                cursor: None,
            };
            match enc.submit_indexed(&frame, i) {
                Ok(()) => assert_ne!(enc.fail_submit_at, Some(i as i64), "frame {i} not refused"),
                Err(e) => assert_eq!(enc.fail_submit_at, Some(i as i64), "submit {i}: {e:#}"),
            }
            if let Some(au) = enc.poll().expect("poll") {
                push(au);
            }
        }
        enc.flush().expect("flush");
        while let Some(au) = enc.poll().expect("drain") {
            push(au);
        }
        Some(aus)
    }

    fn assert_stream_shape(aus: &[AuMeta], frames: u32, annexb: bool) {
        assert!(
            aus.len() >= frames as usize - 5,
            "expected ~{frames} AUs, got {}",
            aus.len()
        );
        assert!(aus[0].keyframe, "first AU must be a keyframe");
        assert!(!aus[0].data.is_empty());
        if annexb {
            assert!(aus[0].annexb_start, "first AU is not Annex-B");
        }
    }

    /// The soak's encoder with every wire index moved up by `base`, as a session opened
    /// mid-stream sees them.
    struct WireBase {
        enc: QsvEncoder,
        base: u32,
    }

    impl WireBase {
        fn acked(&self, acked: Option<crate::Acked>) -> Option<crate::Acked> {
            acked.map(|a| crate::Acked {
                last: a.last + i64::from(self.base),
                ..a
            })
        }
    }

    impl Encoder for WireBase {
        fn submit(&mut self, frame: &CapturedFrame) -> Result<()> {
            self.enc.submit(frame)
        }
        fn submit_indexed(&mut self, frame: &CapturedFrame, wire_index: u32) -> Result<()> {
            self.enc.submit_indexed(frame, wire_index + self.base)
        }
        fn request_keyframe(&mut self) {
            self.enc.request_keyframe();
        }
        fn invalidate_ref_frames(&mut self, first: i64, last: i64) -> bool {
            let base = i64::from(self.base);
            self.enc.invalidate_ref_frames(first + base, last + base)
        }
        fn set_reference_floor(&mut self, acked: Option<crate::Acked>) {
            let acked = self.acked(acked);
            self.enc.set_reference_floor(acked);
        }
        fn note_confirmed(&mut self, acked: Option<crate::Acked>) {
            let acked = self.acked(acked);
            self.enc.note_confirmed(acked);
        }
        fn poll(&mut self) -> Result<Option<EncodedFrame>> {
            self.enc.poll()
        }
        fn flush(&mut self) -> Result<()> {
            self.enc.flush()
        }
    }

    /// A D3D11 device on the adapter the Intel runtime names.
    fn intel_device() -> ID3D11Device {
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
        use windows::Win32::Graphics::Direct3D11::{D3D11CreateDevice, D3D11_SDK_VERSION};
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4};
        let (_loader, impls) = intel_loader().expect("an Intel VPL loader");
        let imp = impls
            .iter()
            .find(|i| i.luid_valid)
            .expect("an Intel VPL implementation");
        // SAFETY: test-only COM on one thread. `EnumAdapterByLuid` gets the LUID the runtime
        // reported; `D3D11CreateDevice` fills `device` only on success.
        unsafe {
            let luid = windows::Win32::Foundation::LUID {
                LowPart: u32::from_le_bytes(imp.luid[..4].try_into().unwrap()),
                HighPart: i32::from_le_bytes(imp.luid[4..].try_into().unwrap()),
            };
            let factory: IDXGIFactory4 = CreateDXGIFactory1().expect("dxgi factory");
            let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(luid).expect("intel adapter");
            let mut device = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                windows::Win32::Foundation::HMODULE::default(),
                Default::default(),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .expect("d3d11 device on intel adapter");
            device.expect("device")
        }
    }

    /// A client whose decoder keeps one reference gets a stream that states one and never names
    /// an older picture; the usual stream is written beside it. `PF_WAVE_SMOKE` sizes both.
    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_reference_count_live() {
        use crate::{
            smoke_d3d11::nv12_scroll_frame,
            smoke_pattern::{reference_count_stream, Soak},
        };
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
        };
        init_tracing();
        let device = intel_device();
        let bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        let Soak { w, h, .. } = Soak::from_env();
        for codec in [Codec::H264, Codec::H265] {
            for single in [false, true] {
                let mut enc = QsvEncoder::open(
                    codec,
                    PixelFormat::Nv12,
                    w,
                    h,
                    60,
                    20_000_000,
                    8,
                    ChromaFormat::Yuv420,
                    false,
                    None,
                )
                .expect("QSV open");
                enc.set_single_reference(single);
                enc.prepare(&device).expect("prepare");
                reference_count_stream(&mut enc, "qsv", codec, single, |i| {
                    nv12_scroll_frame(&device, w, h, i, bind)
                });
            }
        }
    }

    /// LTR anchors on hardware: the wave smokes' moving pattern with losses answered through
    /// `invalidate_ref_frames`, shaped and dumped by [`crate::smoke_pattern::Soak`]. Once from
    /// wire 0 and once from wire 1000, as `qsv-…` and `qsv-base1000-…`: a runtime that counts
    /// its own frames decodes damaged in the second dump if a list holds a wire index.
    #[test]
    #[ignore = "requires an Intel GPU with QSV — run manually on the Intel VM (9200)"]
    fn qsv_ltr_anchor_soak() {
        use crate::{smoke_d3d11::nv12_scroll_frame, smoke_pattern::Soak};
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
        };
        init_tracing();
        let soak = Soak::from_env();
        let device = intel_device();
        let bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        let (w, h) = (soak.w, soak.h);
        for (name, base) in [("qsv", 0), ("qsv-base1000", 1000)] {
            let mut enc = QsvEncoder::open(
                soak.codec,
                PixelFormat::Nv12,
                w,
                h,
                soak.fps,
                soak.mbps * 1_000_000,
                8,
                ChromaFormat::Yuv420,
                false,
                None,
            )
            .expect("QSV open");
            enc.prepare(&device).expect("prepare");
            assert!(
                enc.caps().supports_rfi,
                "the driver declined LTR: nothing to soak"
            );
            soak.run(name, &mut WireBase { enc, base }, |i| {
                nv12_scroll_frame(&device, w, h, i, bind)
            });
        }
    }

    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_encode_live_smoke() {
        let Some(aus) = drive_live(Codec::H264, false, 30, |_, _| {}) else {
            return;
        };
        assert_stream_shape(&aus, 30, true);
    }

    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_live_hevc() {
        let Some(aus) = drive_live(Codec::H265, false, 30, |_, _| {}) else {
            return;
        };
        assert_stream_shape(&aus, 30, true);
    }

    /// One session carries the whole HDR stream: the first IDR states the metadata Init took,
    /// and a change at frame 15 costs an IDR that states the new one, never a frame.
    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_live_hevc10_hdr() {
        let mut changed = test_hdr_meta();
        changed.display_primaries[0] = [13000, 34000];
        let Some(aus) = drive_live(Codec::H265, true, 30, |enc, i| {
            assert_eq!(enc.frames.taken, i, "a second session restarts the count");
            if i == 15 {
                enc.set_hdr_meta(Some(changed));
            }
        }) else {
            return;
        };
        assert_stream_shape(&aus, 30, true);
        assert_eq!(aus.len(), 30, "one AU per frame");
        for (i, meta) in [(0, test_hdr_meta()), (15, changed)] {
            // SEI payload 137, 24 bytes, the green primary first.
            let [x, y] = meta.display_primaries[0].map(u16::to_be_bytes);
            let sei = [137, 24, x[0], x[1], y[0], y[1]];
            assert!(aus[i].keyframe, "AU {i}");
            assert!(aus[i].data.windows(6).any(|w| w == sei), "AU {i}: no SEI");
        }
    }

    /// AV1 output is an OBU stream, not Annex-B.
    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_live_av1_10bit() {
        let Some(aus) = drive_live(Codec::Av1, true, 30, |_, _| {}) else {
            return;
        };
        assert_stream_shape(&aus, 30, false);
    }

    /// The driver answers SET_ENCODE — where the host latches these caps for the session —
    /// before any frame is submitted, so what `caps()` says then must be what the encoder
    /// negotiated. LTR and intra-refresh are decided in `ensure_inner`; read before it runs,
    /// caps say `supports_rfi: false`, and the host then never sends a reference-frame
    /// invalidation, costing a full IDR per lost frame.
    ///
    /// Compares the two reads rather than demanding LTR, so a GPU that genuinely declines still
    /// passes; the printed values say which happened.
    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_caps_do_not_change_at_the_first_submit_live() {
        let (mut at_open, mut later) = (None, None);
        let Some(_) = drive_live(Codec::H264, false, 4, |enc, i| {
            // `drive_live` prepares at open, as the driver does; i == 0 runs before any submit.
            if i == 0 {
                at_open = Some((enc.caps().supports_rfi, enc.caps().intra_refresh));
            }
            if i == 3 {
                later = Some((enc.caps().supports_rfi, enc.caps().intra_refresh));
            }
        }) else {
            return;
        };
        eprintln!("QSV caps at open: {at_open:?} | after submits: {later:?}");
        assert_eq!(
            at_open, later,
            "the host reads these once, before the first frame"
        );
    }

    /// Mid-stream invalidate must emit a `recovery_anchor` P-frame, not an IDR.
    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_live_ltr_rfi() {
        let mut rfi_answered = false;
        let Some(aus) = drive_live(Codec::H264, false, 60, |enc, i| {
            if i == 30 && enc.caps().supports_rfi {
                rfi_answered = enc.invalidate_ref_frames(28, 29);
            }
        }) else {
            return;
        };
        assert_stream_shape(&aus, 60, true);
        if !rfi_answered {
            eprintln!("note: driver declined LTR (supports_rfi=false or no usable slot) — IDR fallback path");
            return;
        }
        let anchor = aus.iter().position(|a| a.recovery_anchor);
        assert!(
            anchor.is_some(),
            "RFI was answered but no recovery_anchor AU was emitted"
        );
        let a = &aus[anchor.unwrap()];
        assert!(
            !a.keyframe,
            "the recovery anchor must be a clean P-frame, not an IDR"
        );
        assert!(
            !aus[1..].iter().any(|x| x.keyframe),
            "an IDR appeared despite successful LTR-RFI recovery"
        );
    }

    /// A loss covering every live LTR mark must decline (IDR fallback); no recovery_anchor AU.
    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_live_ltr_rfi_taint_sweep_declines() {
        let mut rfi_answered = None;
        let Some(aus) = drive_live(Codec::H264, false, 60, |enc, i| {
            if i == 30 && enc.caps().supports_rfi {
                // Frame 0 is the IDR — every later mark is at-or-after the loss.
                rfi_answered = Some(enc.invalidate_ref_frames(0, 2));
            }
        }) else {
            return;
        };
        assert_stream_shape(&aus, 60, true);
        let Some(answered) = rfi_answered else {
            eprintln!("note: driver declined LTR (supports_rfi=false) — sweep not exercised");
            return;
        };
        assert!(
            !answered,
            "a loss covering every live LTR mark must fall back to IDR recovery"
        );
        assert!(
            !aus.iter().any(|a| a.recovery_anchor),
            "no recovery_anchor AU may ship when the sweep left no clean LTR"
        );
    }

    /// A submit refused after the LTR decision — surface fetch, native handle — must not leave
    /// the mirror claiming a mark the hardware never made, nor eat a queued force: the next
    /// frame is an IDR, which resets both. Refuses one mark frame and one recovery frame; the
    /// mirror checks skip when the driver declines LTR.
    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_live_refused_submit_forces_idr() {
        let mut ltr = false;
        let mut refused = (0u32, 0u32);
        let Some(aus) = drive_live(Codec::H264, false, 60, |enc, i| {
            if i == 0 {
                ltr = enc.caps().supports_rfi;
                let mark = enc.ltr_mark_interval as u32;
                assert!(
                    mark >= 4,
                    "mark interval {mark} leaves no room for a loss window"
                );
                refused = (mark, 2 * mark);
            }
            if i == refused.0 {
                enc.fail_submit_at = Some(i as i64);
            }
            if i == refused.1 {
                if ltr {
                    // The IDR after the refused mark is the pre-loss anchor.
                    assert!(
                        enc.invalidate_ref_frames(i as i64 - 2, i as i64 - 1),
                        "no pre-loss LTR to force"
                    );
                }
                enc.fail_submit_at = Some(i as i64);
            }
            if i == 59 && ltr {
                assert!(
                    !enc.ltr.slots.contains(&Some(refused.0 as i64)),
                    "mirror claims a mark the hardware never made: {:?}",
                    enc.ltr.slots
                );
            }
        }) else {
            return;
        };
        assert_stream_shape(&aus, 58, true);
        let au = |i: u32| {
            aus.iter()
                .find(|a| a.pts_ns == i as u64 * 33_333_333)
                .unwrap_or_else(|| panic!("no AU for frame {i}"))
        };
        for r in [refused.0, refused.1] {
            assert!(
                aus.iter().all(|a| a.pts_ns != r as u64 * 33_333_333),
                "refused frame {r} produced an AU"
            );
            assert!(
                au(r + 1).keyframe,
                "frame {} after refused frame {r} must be an IDR",
                r + 1
            );
        }
        eprintln!("live QSV refused-submit: {} AUs, ltr={ltr}", aus.len());
    }

    /// `reset` with a frame in flight and the sync thread gone, as its first error leaves it:
    /// what is owed is forfeited, and the next AU is an IDR with its parameter sets, announced
    /// by a completion event. The count and the long-term pictures start over.
    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_live_reset_after_the_sync_thread_left() {
        let (mut took, mut lost) = (std::time::Duration::ZERO, 0);
        let Some(aus) = drive_live(Codec::H265, false, 40, |enc, i| {
            if i == 20 {
                let inner = enc.inner.as_mut().expect("a session");
                inner.retrieve.thread.stop_and_join();
            }
            if i == 21 {
                let owed = |e: &QsvEncoder| {
                    let q = e.inner.as_ref().expect("a session").retrieve.q.lock();
                    (q.pending.len(), q.ready.len())
                };
                let (pending, ready) = owed(enc);
                assert!(pending > 0, "frame 20 is in flight");
                lost = pending + ready;
                let t = std::time::Instant::now();
                assert!(enc.reset());
                took = t.elapsed();
                assert_eq!(owed(enc), (0, 0));
                assert_eq!(enc.frames.taken, 0);
                assert_eq!(enc.ltr.slots, [None; NUM_LTR_SLOTS]);
                assert!(enc.ready_event().is_some());
            }
        }) else {
            return;
        };
        eprintln!("live QSV reset took {took:?}, {lost} frame(s) forfeited");
        assert_eq!(aus.len(), 40 - lost, "only what was owed is lost");
        let first = aus.iter().find(|a| a.pts_ns >= 21 * 33_333_333);
        let first = first.expect("an AU after the reset");
        assert_eq!(first.pts_ns, 21 * 33_333_333);
        assert!(first.keyframe && first.annexb_start);
        let vps = [0, 0, 1, 0x40, 0x01];
        assert!(first.data.windows(5).any(|w| w == vps), "no VPS");
        assert!(took < std::time::Duration::from_secs(1), "{took:?}");
    }

    /// Mid-stream `reconfigure_bitrate` must accept and must not emit a keyframe.
    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_live_bitrate_retarget() {
        let mut accepted = false;
        let Some(aus) = drive_live(Codec::H264, false, 60, |enc, i| {
            if i == 30 {
                accepted = enc.reconfigure_bitrate(6_000_000);
            }
        }) else {
            return;
        };
        assert_stream_shape(&aus, 60, true);
        assert!(accepted, "the no-IDR bitrate retarget was declined");
        assert!(
            !aus[1..].iter().any(|x| x.keyframe),
            "the bitrate retarget emitted a keyframe (StartNewSequence leak)"
        );
    }

    /// 1920×1080 P010 bars: height is not 16-aligned, so ingest copies into a
    /// 1920×1088 pool surface whose chroma plane sits at a different row offset
    /// than the source. Dumps `%TEMP%\pf_qsv_1080_bars.h265` for off-box decode.
    #[test]
    #[ignore = "needs an Intel GPU with QSV"]
    fn qsv_live_p010_1080_colorbars_dump() {
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
            D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11_USAGE_DEFAULT,
        };
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_P010, DXGI_SAMPLE_DESC};
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4};

        // 10-bit limited YCbCr for the 8 sRGB bars at 80-nit PQ/BT.2020. MSB-aligned (`<<6`).
        const BARS: [(u16, u16, u16); 8] = [
            (490, 512, 512),
            (478, 423, 518),
            (464, 525, 473),
            (450, 432, 476),
            (350, 584, 585),
            (325, 448, 598),
            (226, 650, 535),
            (64, 512, 512),
        ];
        const W: u32 = 1920;
        const H: u32 = 1080;

        init_tracing();
        let Ok((_l, impls)) = intel_loader() else {
            eprintln!("skipping: no VPL loader");
            return;
        };
        let Some(imp) = impls.iter().find(|i| i.luid_valid) else {
            eprintln!("skipping: no Intel VPL implementation on this box");
            return;
        };
        if probe_can_encode_10bit(Codec::H265, None) != Some(true) {
            eprintln!("skipping: this GPU declines 10-bit HEVC");
            return;
        }

        // P010: plane 0 = H×W luma; plane 1 = H/2 rows of interleaved Cb,Cr. Vertical bars.
        let bar_w = (W / 8) as usize;
        let mut init = vec![0u16; (W as usize) * (H as usize + H as usize / 2)];
        for y in 0..H as usize {
            for x in 0..W as usize {
                init[y * W as usize + x] = BARS[(x / bar_w).min(7)].0 << 6;
            }
        }
        let chroma_base = (W as usize) * (H as usize);
        for cy in 0..(H as usize / 2) {
            for cx in 0..(W as usize / 2) {
                let (_, cb, cr) = BARS[((cx * 2) / bar_w).min(7)];
                init[chroma_base + cy * W as usize + cx * 2] = cb << 6;
                init[chroma_base + cy * W as usize + cx * 2 + 1] = cr << 6;
            }
        }

        // SAFETY: self-contained harness on one thread/device (same contract as `drive_live`);
        // the initial-data pointer outlives the synchronous CreateTexture2D that reads it.
        let (device, tex) = unsafe {
            let luid = windows::Win32::Foundation::LUID {
                LowPart: u32::from_le_bytes(imp.luid[..4].try_into().unwrap()),
                HighPart: i32::from_le_bytes(imp.luid[4..].try_into().unwrap()),
            };
            let factory: IDXGIFactory4 = CreateDXGIFactory1().expect("dxgi factory");
            let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(luid).expect("intel adapter");
            let mut device = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                windows::Win32::Foundation::HMODULE::default(),
                Default::default(),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .expect("d3d11 device on intel adapter");
            let device: ID3D11Device = device.expect("device");
            let desc = D3D11_TEXTURE2D_DESC {
                Width: W,
                Height: H,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_P010,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: init.as_ptr() as *const std::ffi::c_void,
                SysMemPitch: W * 2,
                SysMemSlicePitch: 0,
            };
            let mut t: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&desc, Some(&data), Some(&mut t))
                .expect("bar texture");
            (device.clone(), t.expect("texture"))
        };

        let mut enc = QsvEncoder::open(
            Codec::H265,
            PixelFormat::P010,
            W,
            H,
            30,
            10_000_000,
            10,
            ChromaFormat::Yuv420,
            true,
            None,
        )
        .expect("open");
        enc.set_hdr_meta(Some(test_hdr_meta()));
        let mut stream = Vec::new();
        let mut aus = 0usize;
        let mut keyframes = 0usize;
        for i in 0..12u32 {
            let frame = CapturedFrame {
                provenance: Default::default(),
                width: W,
                height: H,
                pts_ns: i as u64 * 33_333_333,
                format: PixelFormat::P010,
                payload: FramePayload::D3d11(pf_frame::dxgi::D3d11Frame {
                    texture: tex.clone(),
                    device: device.clone(),
                    pyro: None,
                }),
                cursor: None,
            };
            enc.submit_indexed(&frame, i).expect("submit");
            if let Some(au) = enc.poll().expect("poll") {
                aus += 1;
                keyframes += au.keyframe as usize;
                stream.extend_from_slice(&au.data);
            }
        }
        enc.flush().expect("flush");
        while let Some(au) = enc.poll().expect("drain") {
            aus += 1;
            keyframes += au.keyframe as usize;
            stream.extend_from_slice(&au.data);
        }
        assert!(aus >= 10, "expected ≥10 AUs, got {aus}");
        assert!(keyframes >= 1, "expected an IDR in the dump");
        let path = std::env::temp_dir().join("pf_qsv_1080_bars.h265");
        std::fs::write(&path, &stream).expect("write dump");
        println!(
            "wrote {} AUs ({} bytes, {keyframes} keyframes) to {}",
            aus,
            stream.len(),
            path.display()
        );
    }
}

#[cfg(test)]
#[path = "qsv_gates.rs"]
mod gates;
