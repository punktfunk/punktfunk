//! **Media Foundation** hardware encoder (Windows, D3D11 NV12 input). The vendor-agnostic
//! rung between the native SDKs ([`super::nvenc`]/[`super::amf`]/[`super::qsv`]) and
//! software: every x64 vendor ships an H.264/HEVC MFT, so a missing `amfrt64.dll` does
//! not end the session — and on Adreno it is the only hardware encode path there is.
//!
//! Drives an **async hardware MFT** (`MFTEnum2`, filtered to the capture adapter's LUID)
//! through its event generator: `EventSink` re-arms `BeginGetEvent` on MF's worker threads,
//! counts input credit and runs `ProcessOutput` into a shared queue, while `ProcessInput`
//! stays on the driver's encode thread. No thread of ours: a wedged MFT costs a bounded wait
//! (`BUSY_BUDGET`), not a join.
//!
//! Input is a same-device NV12 texture ring — `CopySubresourceRegion` then
//! `MFCreateDXGISurfaceBuffer`. 8-bit 4:2:0 only: no P010, no 4:4:4, and no AV1 (every
//! field report on the Qualcomm AV1 MFT is a defect). `mfplat.dll` is an OS component,
//! so this backend carries **no cargo feature** — it is in every Windows build.
//! Evidence: `design/media-foundation-encoder.md`.

use super::{ChromaFormat, Codec, EncodedFrame, Encoder, EncoderCaps};
use crate::parameter_sets::parameter_set_prefix;
use crate::retrieve::{AuQueue, Ready};
use crate::stall::{poll_budget_ms, Rebuild, Stall};
use anyhow::{anyhow, bail, Context, Result};
use pf_frame::{CapturedFrame, FramePayload, PixelFormat};
use std::mem::ManuallyDrop;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use windows::core::{implement, w, Interface, GUID};
use windows::Win32::Foundation::{E_NOTIMPL, LUID, S_OK};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Resource, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_High, eAVScenarioInfo_DisplayRemoting,
    CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMaxBitRate,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncH264CABACEnable, CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncSliceControlMode, CODECAPI_AVEncSliceControlSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVEncVideoGradualIntraRefresh,
    CODECAPI_AVEncVideoLTRBufferControl, CODECAPI_AVEncVideoMinQP, CODECAPI_AVEncVideoUseLTRFrame,
    CODECAPI_AVLowLatencyMode, CODECAPI_AVScenarioInfo, ICodecAPI, IMF2DBuffer, IMFActivate,
    IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult, IMFAttributes, IMFDXGIDeviceManager,
    IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFShutdown, IMFTransform, MEExtendedType,
    METransformHaveOutput, METransformNeedInput, MFCreateAttributes, MFCreateDXGIDeviceManager,
    MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateSample, MFLockSharedWorkQueue,
    MFMediaType_Video, MFNominalRange_0_255, MFNominalRange_16_235, MFSampleExtension_CleanPoint,
    MFStartup, MFTEnum2, MFT_FRIENDLY_NAME_Attribute, MFVideoFormat_H264, MFVideoFormat_HEVC,
    MFVideoFormat_NV12, MFVideoInterlace_Progressive, MFVideoPrimaries_BT709, MFVideoTransFunc_709,
    MFVideoTransferMatrix_BT709, MFSTARTUP_LITE, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_ADAPTER_LUID,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MF_E_NOTACCEPTING, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_MPEG2_PROFILE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX,
    MF_SA_D3D11_AWARE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VARIANT;

/// Input texture ring depth. The MFT holds a ref on the sample (and so the slot) until it
/// has consumed it; `submit` back-pressures at [`IN_FLIGHT_MAX`], well under this, so a
/// slot is never rewritten while the encoder still reads it.
const RING: usize = 6;

/// Frames the MFT may hold before `submit` blocks. `AVLowLatencyMode` promises one-in
/// one-out, so steady state is 1; this only bounds a stall.
const IN_FLIGHT_MAX: usize = 4;

/// Drain budget for a starved event pump. One frame's encode time over, far under the
/// session watchdog's ~2 s floor.
const BUSY_BUDGET: Duration = Duration::from_millis(200);

/// Queued into the MFT's own event queue between two streams: whatever that queue still held of
/// the old stream has been handled once the event sink sees it.
const OLD_STREAM_OVER: GUID = GUID::from_u128(0x9d3f5c1e_7a52_4b0e_8f64_2c1b7e0a93d5);

/// `AVEncSliceControlMode`: `AVEncSliceControlSize` counts rows of 16 pixels per slice.
const SLICE_SIZE_IN_ROWS: u32 = 2;

/// 100-ns ticks per second — MF's sample-time unit.
const HNS_PER_SEC: i64 = 10_000_000;

/// Output subtype. AV1 is refused: every field report on the Qualcomm AV1 MFT is a defect
/// (dropped frames, blockiness at low CBR), and no x64 vendor needs MF for AV1.
fn subtype(codec: Codec) -> Result<GUID> {
    match codec {
        Codec::H264 => Ok(MFVideoFormat_H264),
        Codec::H265 => Ok(MFVideoFormat_HEVC),
        Codec::Av1 => bail!(
            "Media Foundation AV1 is not enabled — the only hardware AV1 MFT in the field \
             (Qualcomm) is reported broken; use a native SDK backend for AV1"
        ),
        Codec::PyroWave => bail!("PyroWave never opens the Media Foundation backend"),
    }
}

/// Process-wide `MFStartup`. Never shut down: MF is refcounted per process and another
/// session's encoder may still hold it, so the teardown would be the bug, not the leak.
pub(crate) fn mf_startup() -> Result<()> {
    static ONCE: std::sync::OnceLock<std::result::Result<(), String>> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        // SAFETY: plain FFI with the version constant the headers define; `MFSTARTUP_LITE`
        // skips the socket/network stack this process never uses.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE).map_err(|e| format!("MFStartup: {e}")) }
    })
    .clone()
    .map_err(|e| anyhow!(e))
}

/// The multithreaded work queue the event sink runs on, in the MMCSS class of the driver's encode
/// thread, so a finished AU does not wait behind a game. `None` when MMCSS refuses this process.
/// Never unlocked: the process has one queue per class, and every session shares it.
fn sink_queue() -> Option<u32> {
    static QUEUE: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *QUEUE.get_or_init(|| {
        let (mut task, mut queue) = (0u32, 0u32);
        // SAFETY: a static class name and two live locals as out-params. The caller holds a
        // generator from an activated MFT, so `MFStartup` has run.
        let locked = unsafe { MFLockSharedWorkQueue(w!("Distribution"), 0, &mut task, &mut queue) };
        if let Err(e) = &locked {
            tracing::warn!(error = %e, "no media-class work queue for encoder output");
        }
        locked.is_ok().then_some(queue)
    })
}

/// Join the MTA on this thread. A hardware MFT must be created in a multi-threaded
/// apartment; `RPC_E_CHANGED_MODE` means the thread already picked one and is not ours to
/// change. Never paired with `CoUninitialize` — the encode thread outlives the encoder.
pub(crate) fn com_init_mta() {
    thread_local! {
        static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    DONE.with(|d| {
        if !d.replace(true) {
            // SAFETY: plain FFI. The returned HRESULT is deliberately dropped: a thread
            // already in an apartment keeps it, and the MFT open below reports the real
            // consequence if that apartment is the wrong one.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        }
    });
}

/// Hardware video-encoder MFTs on `adapter_luid` for `codec`, best first. Empty is the
/// honest answer for "this adapter has no MFT" — only a broken enumeration is an `Err`.
fn enumerate(codec: Codec, adapter_luid: Option<LUID>) -> Result<Vec<IMFActivate>> {
    let out_subtype = subtype(codec)?;
    mf_startup()?;
    com_init_mta();
    // SAFETY: every handle below is owned by this function. `MFTEnum2` writes a
    // CoTaskMemAlloc'd array of AddRef'd activates; each element is read out (taking that
    // reference) exactly once and the array is freed before return, on both paths.
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1).context("MFCreateAttributes")?;
        let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes returned no attributes"))?;
        if let Some(luid) = adapter_luid {
            let mut bytes = [0u8; 8];
            bytes[..4].copy_from_slice(&luid.LowPart.to_le_bytes());
            bytes[4..].copy_from_slice(&luid.HighPart.to_le_bytes());
            attrs
                .SetBlob(&MFT_ENUM_ADAPTER_LUID, &bytes)
                .context("MFT_ENUM_ADAPTER_LUID")?;
        }
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: out_subtype,
        };
        let mut array: *mut Option<IMFActivate> = ptr::null_mut();
        let mut count = 0u32;
        MFTEnum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &attrs,
            &mut array,
            &mut count,
        )
        .context("MFTEnum2")?;
        let mut found = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            if let Some(a) = ptr::read(array.add(i)) {
                found.push(a);
            }
        }
        CoTaskMemFree(Some(array as *const std::ffi::c_void));
        Ok(found)
    }
}

/// `MFT_FRIENDLY_NAME_Attribute`, for the one line that says which vendor's MFT opened.
fn friendly_name(activate: &IMFActivate) -> String {
    // SAFETY: standard MF attribute read on a live activate; the buffer is sized from the
    // length the same object just reported and only the written prefix is decoded.
    unsafe {
        let Ok(len) = activate.GetStringLength(&MFT_FRIENDLY_NAME_Attribute) else {
            return "unknown MFT".into();
        };
        let mut buf = vec![0u16; len as usize + 1];
        match activate.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None) {
            Ok(()) => String::from_utf16_lossy(&buf[..len as usize]),
            Err(_) => "unknown MFT".into(),
        }
    }
}

/// Everything one bring-up needs from the encoder's negotiated parameters.
#[derive(Clone, Copy)]
struct EncodeConfig {
    codec: Codec,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u64,
    /// The range the capture video processor writes, and the stream signals.
    full_range: bool,
    /// Slices per frame the client takes ([`MfEncoder::set_slices`]).
    slices: u32,
    /// The minimum QP; 0 leaves it to the MFT.
    min_qp: u8,
    /// The rate-control buffer in frame intervals ([`crate::vbv_frames_env`]).
    vbv_frames: f64,
}

impl EncodeConfig {
    /// `MF_MT_AVG_BITRATE` and the codec-API rate properties are `u32` bits/s.
    fn bitrate_u32(&self) -> u32 {
        self.bitrate_bps.min(u64::from(u32::MAX)) as u32
    }

    /// `AVEncCommonBufferSize`, in bits as FFmpeg passes it. Intel's MFTs read bytes, so theirs
    /// is eight frames; NVIDIA's ignore it. Bytes are no option: Intel's HEVC MFT fails the next
    /// input when a frame does not fit (`mf_live_buffer_size_unit`).
    fn vbv_bits(&self) -> u32 {
        (self.bitrate_bps as f64 / f64::from(self.fps.max(1)) * self.vbv_frames)
            .clamp(1.0, f64::from(u32::MAX)) as u32
    }

    /// `AVEncSliceControlSize` for at most `slices` slices, in rows of 16 pixels. An HEVC
    /// encoder that counts larger blocks cuts fewer slices, never more.
    fn rows_per_slice(&self) -> u32 {
        let rows = self.height.div_ceil(16);
        rows.div_ceil(self.slices.max(1)).max(1)
    }
}

/// `ICodecAPI::SetValue`, advisory. An MFT that declines a property still encodes — every
/// vendor's optional set differs — so a failure is logged, never fatal. `value` must carry the
/// VARIANT type the property documents, and an integer literal is `i32` (`VT_I4`) where nearly
/// every codec property wants `VT_UI4` — write `1u32`. NVIDIA's MFT refuses a mistyped
/// B-picture count outright and ignores a mistyped force-keyframe silently.
fn set_advisory<T>(api: &ICodecAPI, key: &GUID, name: &str, value: T) -> bool
where
    T: Into<VARIANT> + Copy + std::fmt::Debug,
{
    let v = value.into();
    // SAFETY: `api` is live, `key` is a static GUID, and `v` is a by-value scalar VARIANT
    // that outlives the synchronous call (no allocation to release).
    let r = unsafe { api.SetValue(key, &v) };
    if let Err(e) = &r {
        tracing::debug!(property = name, value = ?value, error = %e, "MF encoder declined a codec-API property");
    }
    r.is_ok()
}

/// `ICodecAPI::IsSupported`, strictly. `S_FALSE` names a property the MFT knows and will not
/// honour, and windows-rs folds that into `Ok`; Microsoft's contract is to test for `S_OK`.
fn is_supported(api: &ICodecAPI, key: &GUID) -> bool {
    // SAFETY: `api` is live and `key` is a static GUID. The raw vtable call is the only way
    // to see `S_FALSE` — the wrapper's `Result` has already discarded it.
    let hr = unsafe { (Interface::vtable(api).IsSupported)(Interface::as_raw(api), key) };
    hr == S_OK
}

/// The rate and its buffer in one place: the open path, a stream change and
/// `reconfigure_bitrate` must not drift. `false` = the MFT refused the mean rate, so the caller
/// rebuilds instead.
fn apply_bitrate(api: &ICodecAPI, cfg: &EncodeConfig) -> bool {
    let bps = cfg.bitrate_u32();
    let mean = set_advisory(api, &CODECAPI_AVEncCommonMeanBitRate, "MeanBitRate", bps);
    set_advisory(api, &CODECAPI_AVEncCommonMaxBitRate, "MaxBitRate", bps);
    set_advisory(
        api,
        &CODECAPI_AVEncCommonBufferSize,
        "BufferSize",
        cfg.vbv_bits(),
    );
    mean
}

/// The static property block, set before the media types: MS documents rate-control mode, low
/// latency and slice control as pre-type.
fn apply_static_properties(api: &ICodecAPI, cfg: &EncodeConfig, force_idr_ok: bool) {
    set_advisory(
        api,
        &CODECAPI_AVEncCommonRateControlMode,
        "RateControlMode",
        eAVEncCommonRateControlMode_CBR.0 as u32,
    );
    // VARIANT_BOOL on encoders — only the H.264 *decoder* takes VT_UI4 for low latency.
    // An MFT that checks the type declines a mistyped one and stays deeply pipelined.
    set_advisory(api, &CODECAPI_AVLowLatencyMode, "LowLatencyMode", true);
    // B-frames break FIFO pairing and add a frame of latency. Chromium forces 0 on
    // Qualcomm, where the MFT default was 1 and buggy.
    set_advisory(
        api,
        &CODECAPI_AVEncMPVDefaultBPictureCount,
        "BPictureCount",
        0u32,
    );
    set_advisory(
        api,
        &CODECAPI_AVScenarioInfo,
        "ScenarioInfo",
        eAVScenarioInfo_DisplayRemoting.0 as u32,
    );
    if cfg.codec == Codec::H264 {
        set_advisory(api, &CODECAPI_AVEncH264CABACEnable, "CABAC", true);
    }
    if cfg.min_qp > 0 {
        let qp = u32::from(cfg.min_qp);
        set_advisory(api, &CODECAPI_AVEncVideoMinQP, "MinQP", qp);
    }
    // Set for one slice too: some TV decoders hang on several, and an MFT left alone picks its
    // own count.
    if is_supported(api, &CODECAPI_AVEncSliceControlMode)
        && set_advisory(
            api,
            &CODECAPI_AVEncSliceControlMode,
            "SliceControlMode",
            SLICE_SIZE_IN_ROWS,
        )
    {
        set_advisory(
            api,
            &CODECAPI_AVEncSliceControlSize,
            "SliceControlSize",
            cfg.rows_per_slice(),
        );
    }
    // Infinite GOP is the tree's contract: IDR on demand only. An MFT that cannot force an
    // IDR gets a periodic one instead, or a lost frame freezes the client forever.
    if force_idr_ok {
        if !set_advisory(api, &CODECAPI_AVEncMPVGOPSize, "GOPSize", u32::MAX) {
            set_advisory(
                api,
                &CODECAPI_AVEncMPVGOPSize,
                "GOPSize",
                cfg.fps.saturating_mul(60).max(60),
            );
        }
    } else {
        set_advisory(
            api,
            &CODECAPI_AVEncMPVGOPSize,
            "GOPSize",
            cfg.fps.saturating_mul(2).max(30),
        );
    }
}

/// `MF_MT_FRAME_SIZE` / `MF_MT_FRAME_RATE` / `MF_MT_PIXEL_ASPECT_RATIO` pack two `u32`s
/// into one `u64`, high word first. `MFSetAttributeSize` is a C++ inline, not an export.
const fn pack2(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

/// The capture video processor's NV12 is BT.709 at `cfg.full_range`. Tagged on both types so
/// the MFT writes it into the SPS colour description.
///
/// AMD's MFT gets the tags too, though Chromium leaves them out for it. A client reads a stream
/// without them as studio range, so a full-range stream would show crushed blacks and clipped
/// whites. NVIDIA's HEVC MFT ignores the range tag: `mf_live_colour_description` fails there.
fn tag_bt709(t: &IMFMediaType, cfg: &EncodeConfig) -> Result<()> {
    let range = if cfg.full_range {
        MFNominalRange_0_255
    } else {
        MFNominalRange_16_235
    };
    // SAFETY: plain attribute writes with static GUID keys on a live media type.
    unsafe {
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, range.0 as u32)?;
    }
    Ok(())
}

/// Write this session's output (bitstream) type onto `t`: an empty type at the open, the type the
/// MFT offers at a stream change. The output type is set before the input type, since the MFT
/// derives what input it will accept from it.
fn describe_output(t: &IMFMediaType, cfg: &EncodeConfig) -> Result<()> {
    // SAFETY: plain attribute writes with static GUID keys on a live media type.
    unsafe {
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &subtype(cfg.codec)?)?;
        t.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate_u32())?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack2(cfg.width, cfg.height))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack2(cfg.fps.max(1), 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack2(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        if cfg.codec == Codec::H264 {
            t.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        }
    }
    tag_bt709(t, cfg)
}

/// Input (NV12) media type. 8-bit 4:2:0 is the whole input surface of this backend.
fn input_type(cfg: &EncodeConfig) -> Result<IMFMediaType> {
    // SAFETY: as `describe_output`, on an owned empty media type.
    unsafe {
        let t = MFCreateMediaType().context("MFCreateMediaType (input)")?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack2(cfg.width, cfg.height))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack2(cfg.fps.max(1), 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack2(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        tag_bt709(&t, cfg)?;
        Ok(t)
    }
}

/// One submitted frame, awaiting its AU. The MFT emits in submit order (B-frames are off),
/// so this pairs by position — MF puts no wire index on the output sample.
struct PendingMeta {
    pts_ns: u64,
    /// The frame went in with `AVEncVideoForceKeyFrame` set, on an MFT that lists it.
    forced: bool,
}

/// Whether the key frames this encoder forces arrive. An MFT can accept
/// `AVEncVideoForceKeyFrame` and ignore it; on an endless GOP the client then never recovers.
#[derive(Default)]
struct ForcedKeys {
    /// Forced, with no key frame out since.
    owed: bool,
    /// Forced frames that came back without one since the last key frame.
    missed: u32,
}

impl ForcedKeys {
    /// Take a finished unit, whose frame was `forced` or not. `true`: the forced key frame did
    /// not come and the stream must restart. A key frame on a unit ahead of the forced frame
    /// counts, since the property can reach a frame the MFT still queues.
    fn missed_by(&mut self, forced: bool, keyframe: bool) -> bool {
        if keyframe {
            *self = Self::default();
            return false;
        }
        let missed = forced && self.owed;
        self.missed += u32::from(missed);
        missed
    }

    /// The restart opened on a forced frame too, and that one was no key frame either.
    fn restart_did_not_help(&self) -> bool {
        self.missed > 1
    }
}

/// The MF side of the queue the event callback and the encode thread share.
///
/// An async MFT announces input credit and finished output through its event generator, and
/// `IMFMediaEventGenerator` refuses to mix `GetEvent` with `BeginGetEvent` — so once the callback
/// is armed it is the only reader, and everything it touches lives behind the queue lock.
#[derive(Default)]
struct MfState {
    /// `METransformNeedInput` events not yet spent on a `ProcessInput`.
    need_input: u32,
    /// VPS/SPS/PPS from the first IDR that carried them, or else from the MFT's output type,
    /// prepended to any IDR without them. Empty until either had some.
    param_sets: Vec<u8>,
    headers_warned: bool,
    keys: ForcedKeys,
}

/// What the callback keeps alive on its own. It outlives [`Inner`] on purpose: an `Invoke` can
/// still be running on an MF worker thread while the encode thread tears the session down, and
/// it must find live objects rather than freed ones. A shut-down MFT simply fails its calls,
/// which is what stops the re-arm.
struct Shared {
    mft: IMFTransform,
    events: IMFMediaEventGenerator,
    /// `None` when the MFT exposes no `ICodecAPI` — then bitrate and GOP are whatever the
    /// output media type carried, and `reconfigure_bitrate` declines.
    codec_api: Option<ICodecAPI>,
    /// As the MFT was opened; `bitrate_bps` below is the live rate.
    cfg: EncodeConfig,
    bitrate_bps: AtomicU64,
    /// Set once the sink has seen [`OLD_STREAM_OVER`].
    old_stream_over: Ready,
    q: AuQueue<PendingMeta, MfState>,
}

// SAFETY: the MFT and its event generator are the free-threaded objects the async MFT model
// requires — that model is precisely "ProcessInput on the caller's thread, ProcessOutput from the
// event callback", and `ICodecAPI` is an interface of that same object. Everything mutable is
// behind `q`, an atomic or an OS event.
unsafe impl Send for Shared {}
// SAFETY: as above — every field is immutable, behind the mutex, or synchronized by itself.
unsafe impl Sync for Shared {}

/// The event sink an async MFT calls back on. Re-arms itself until the generator says the MFT is
/// gone, which is what ends the chain at teardown.
#[implement(IMFAsyncCallback)]
struct EventSink(Arc<Shared>);

impl IMFAsyncCallback_Impl for EventSink_Impl {
    /// Run `Invoke` on [`sink_queue`]. The queue is multithreaded, and events still arrive one at
    /// a time: `Invoke` asks for the next one as its last step.
    fn GetParameters(&self, flags: *mut u32, queue: *mut u32) -> windows::core::Result<()> {
        // The documented answer for a callback with no queue preference.
        let id = sink_queue().ok_or(E_NOTIMPL)?;
        // SAFETY: MF passes two valid out-params for the length of this call.
        unsafe {
            flags.write(0);
            queue.write(id);
        }
        Ok(())
    }

    fn Invoke(&self, result: windows::core::Ref<IMFAsyncResult>) -> windows::core::Result<()> {
        let shared = &self.0;
        let Some(result) = result.as_ref() else {
            return Ok(());
        };
        // SAFETY: `result` is the generator's own completion for the `BeginGetEvent` below, and
        // `EndGetEvent` is the only legal way to take its event.
        let event = match unsafe { shared.events.EndGetEvent(result) } {
            Ok(e) => e,
            // The MFT shut down under us: stop, and do not re-arm.
            Err(_) => return Ok(()),
        };
        // SAFETY: plain accessor on the owned event.
        let kind = unsafe { event.GetType() }.unwrap_or(0) as i32;
        if kind == METransformNeedInput.0 {
            shared.q.lock().extra.need_input += 1;
        } else if kind == METransformHaveOutput.0 {
            match process_output(shared) {
                Ok(Some(au)) => shared.q.publish(&mut shared.q.lock(), au),
                Ok(None) => {}
                Err(e) => shared.q.fail(&mut shared.q.lock(), || format!("{e:#}")),
            }
        } else if kind == MEExtendedType.0 {
            // SAFETY: plain accessor on the owned event.
            if unsafe { event.GetExtendedType() }.is_ok_and(|id| id == OLD_STREAM_OVER) {
                shared.old_stream_over.set();
            }
        }
        // SAFETY: re-arming with the same callback is the documented loop; a shut-down generator
        // refuses, which is how the chain ends.
        unsafe {
            let _ = shared
                .events
                .BeginGetEvent(&IMFAsyncCallback::from(EventSink(shared.clone())), None);
        }
        Ok(())
    }
}

/// Arm the event sink on a configured MFT. From here the callback is the only reader of the
/// generator, so every `NeedInput` and `HaveOutput` lands in [`Shared::q`].
fn arm(
    mft: IMFTransform,
    events: IMFMediaEventGenerator,
    codec_api: Option<ICodecAPI>,
    cfg: EncodeConfig,
) -> Result<(Arc<Shared>, IMFAsyncCallback)> {
    let shared = Arc::new(Shared {
        mft,
        events,
        codec_api,
        cfg,
        bitrate_bps: AtomicU64::new(cfg.bitrate_bps),
        old_stream_over: Ready::new().context("CreateEvent (stream restart)")?,
        q: AuQueue::new("Media Foundation")?,
    });
    let sink = IMFAsyncCallback::from(EventSink(shared.clone()));
    // SAFETY: `shared.events` is the live MFT's generator and `sink` is a callback that outlives
    // the request: the caller keeps one reference and the generator the other.
    unsafe { shared.events.BeginGetEvent(&sink, None) }
        .context("IMFMediaEventGenerator::BeginGetEvent")?;
    Ok((shared, sink))
}

struct Inner {
    /// Everything the callback touches. Dropping `Inner` shuts the MFT down, after which a late
    /// `Invoke` finds live-but-shut-down objects here rather than freed memory.
    shared: Arc<Shared>,
    /// Our own reference to the armed sink. The generator holds one too; this keeps the object
    /// alive across the gap between two `BeginGetEvent`s.
    _sink: IMFAsyncCallback,
    mft: IMFTransform,
    /// The activation object that created `mft`: it owns the shutdown, so it outlives it.
    activate: IMFActivate,
    /// Held for the MFT's D3D binding; the transform AddRefs it, this keeps our own claim.
    _manager: Option<IMFDXGIDeviceManager>,
    _device: ID3D11Device,
    dctx: ID3D11DeviceContext,
    ring: Vec<ID3D11Texture2D>,
    next: usize,
    frames_submitted: u64,
}

impl Inner {
    /// Restart the stream in place. The MFT drops the frames it holds, what is owed or finished
    /// is forfeited, and the next frame opens a new stream. An error leaves the MFT unusable:
    /// drop it.
    fn restart(&mut self) -> Result<()> {
        let s = &self.shared;
        s.old_stream_over.clear();
        // SAFETY: the MFT and its generator are live on this thread. Flush, then the end of
        // streaming, is the documented order; the event takes a static GUID and no value.
        unsafe {
            self.mft
                .ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)
                .context("MFT_MESSAGE_COMMAND_FLUSH")?;
            self.mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0)
                .context("MFT_MESSAGE_NOTIFY_END_STREAMING")?;
            s.events
                .QueueEvent(MEExtendedType.0 as u32, &OLD_STREAM_OVER, S_OK, ptr::null())
                .context("IMFMediaEventGenerator::QueueEvent")?;
        }
        // The sink takes events in order and one at a time, so past this one no callback is
        // still inside the old stream, and what it left behind is cleared here. The MFT asks for
        // no input between a flush and the next start, so the count is zero until then.
        anyhow::ensure!(
            s.old_stream_over.wait(BUSY_BUDGET.as_millis() as u32),
            "the old stream's events did not end within {} ms",
            BUSY_BUDGET.as_millis()
        );
        s.q.lock().extra.need_input = 0;
        s.q.reset();
        self.frames_submitted = 0;
        // SAFETY: as above, two synchronous no-argument messages.
        unsafe {
            self.mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .context("MFT_MESSAGE_NOTIFY_BEGIN_STREAMING")?;
            self.mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .context("MFT_MESSAGE_NOTIFY_START_OF_STREAM")
        }
    }
}

impl Drop for Inner {
    /// An async MFT must be shut down before its last release, and an activation object
    /// shuts down what it created. Releasing without either leaks the vendor MFT's worker
    /// threads and GPU allocations for the life of the driver process.
    fn drop(&mut self) {
        // SAFETY: teardown runs on the encode thread that drove the MFT. Each call is
        // synchronous and takes no arguments, and this is the documented last use of both.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(shutdown) = self.mft.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
            let _ = self.activate.ShutdownObject();
        }
    }
}

/// Drain one `METransformHaveOutput`: `ProcessOutput`, copy the bitstream out, pair it with
/// the oldest submitted frame. `None` when the MFT changed its output type instead: that frame's
/// unit follows under an event of its own.
fn process_output(shared: &Shared) -> Result<Option<EncodedFrame>> {
    let mut out = [MFT_OUTPUT_DATA_BUFFER {
        dwStreamID: 0,
        pSample: ManuallyDrop::new(None),
        dwStatus: 0,
        pEvents: ManuallyDrop::new(None),
    }];
    let mut status = 0u32;
    // SAFETY: the MFT is live on this thread and owes exactly one output per HaveOutput event;
    // both out-params are live locals.
    let call = unsafe { shared.mft.ProcessOutput(0, &mut out, &mut status) };
    // The sample and the event collection are the MFT's allocations: take both out of their
    // `ManuallyDrop` whatever the call answered, so each is released once.
    let [out] = out;
    let sample: Option<IMFSample> = ManuallyDrop::into_inner(out.pSample);
    drop(ManuallyDrop::into_inner(out.pEvents));
    if matches!(&call, Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE) {
        accept_stream_change(shared)?;
        return Ok(None);
    }
    // The MFT has handed this frame over, so its entry is spent whatever the payload turns
    // out to be — a failed ProcessOutput included. Popping only on the success path would pair
    // every later AU with the wrong frame's timestamp for the rest of the session.
    let meta = shared.q.lock().pending.pop_front();
    call.context("IMFTransform::ProcessOutput")?;
    let sample = sample.ok_or_else(|| anyhow!("MFT signalled HaveOutput with no sample"))?;
    // SAFETY: `sample` is owned here. The `Lock`ed pointer is read only for the length the
    // same call reported, and the buffer is unlocked before it drops.
    let (data, keyframe) = unsafe {
        let buffer = sample
            .ConvertToContiguousBuffer()
            .context("IMFSample::ConvertToContiguousBuffer")?;
        let mut p: *mut u8 = ptr::null_mut();
        let mut len = 0u32;
        buffer
            .Lock(&mut p, None, Some(&mut len))
            .context("IMFMediaBuffer::Lock")?;
        let data = if p.is_null() {
            Vec::new()
        } else {
            crate::au_pool::copied(std::slice::from_raw_parts(p, len as usize))
        };
        let _ = buffer.Unlock();
        let keyframe = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
        (data, keyframe)
    };
    if data.is_empty() {
        bail!("Media Foundation returned an empty access unit");
    }
    let forced = meta.as_ref().is_some_and(|m| m.forced);
    if shared.q.lock().extra.keys.missed_by(forced, keyframe) {
        bail!("the MFT ignored a forced key frame");
    }
    let data = if keyframe {
        repeat_parameter_sets(shared, data)
    } else {
        data
    };
    Ok(Some(EncodedFrame {
        data,
        pts_ns: meta.map_or(0, |m| m.pts_ns),
        keyframe,
        recovery_anchor: false,
        recovery_point: false,
        recovery_close: false,
        chunk_aligned: false,
    }))
}

/// Set the output type the MFT now offers, with this session's attributes and live rate on it.
/// The MFT gives nothing more until it is set.
fn accept_stream_change(shared: &Shared) -> Result<()> {
    let cfg = EncodeConfig {
        bitrate_bps: shared.bitrate_bps.load(Ordering::Relaxed),
        ..shared.cfg
    };
    // SAFETY: the MFT is live on this thread and hands back an owned type; both calls are
    // synchronous and the MFT AddRefs the type it keeps.
    unsafe {
        let offered = shared
            .mft
            .GetOutputAvailableType(0, 0)
            .context("IMFTransform::GetOutputAvailableType")?;
        describe_output(&offered, &cfg)?;
        shared
            .mft
            .SetOutputType(0, &offered, 0)
            .context("IMFTransform::SetOutputType (stream change)")?;
    }
    if let Some(api) = shared.codec_api.as_ref() {
        apply_bitrate(api, &cfg);
    }
    tracing::info!("the MFT changed its output type, set again");
    Ok(())
}

/// The parameter sets the MFT published on its output type, empty when it has none there.
fn sequence_header(shared: &Shared) -> Vec<u8> {
    // SAFETY: attribute reads on the type the live MFT hands back; the buffer is sized from the
    // length that same type just reported.
    let blob = unsafe {
        shared.mft.GetOutputCurrentType(0).and_then(|t| {
            let mut blob = vec![0u8; t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)? as usize];
            t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut blob, None)?;
            Ok(blob)
        })
    };
    let blob = blob.unwrap_or_default();
    parameter_set_prefix(shared.cfg.codec, &blob).map_or(Vec::new(), <[u8]>::to_vec)
}

/// Attach parameter sets to an IDR that arrives without them: the run an earlier IDR carried, or
/// else the MFT's own [`sequence_header`]. A no-op on every MFT that repeats them itself (all
/// three x64 vendors).
fn repeat_parameter_sets(shared: &Shared, au: Vec<u8>) -> Vec<u8> {
    let mut g = shared.q.lock();
    if let Some(prefix) = parameter_set_prefix(shared.cfg.codec, &au) {
        if g.extra.param_sets != prefix {
            g.extra.param_sets = prefix.to_vec();
        }
        return au;
    }
    if g.extra.param_sets.is_empty() {
        // Never call the MFT under the lock its own callback takes.
        drop(g);
        let header = sequence_header(shared);
        g = shared.q.lock();
        g.extra.param_sets = header;
    }
    let first = !std::mem::replace(&mut g.extra.headers_warned, true);
    let sets = &g.extra.param_sets;
    if sets.is_empty() {
        if first {
            tracing::warn!(
                "this MFT gave no VPS/SPS/PPS, in the stream or on its output type — no client \
                 can decode this key frame"
            );
        }
        return au;
    }
    if first {
        tracing::warn!(
            "this MFT does not repeat VPS/SPS/PPS on every IDR — prepending them so a client \
             that joins late can decode"
        );
    }
    [sets.as_slice(), au.as_slice()].concat()
}

pub struct MfEncoder {
    codec: Codec,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u64,
    /// Adapter the host picked. The session still binds to the first frame's device.
    adapter_luid: Option<LUID>,
    /// The NV12's range, as the capture video processor writes it ([`Self::set_full_range`]).
    full_range: bool,
    /// Slices per frame the client asked for ([`Self::set_slices`]).
    slices: u32,
    /// The minimum QP, 0 for the MFT's own minimum ([`Self::set_min_qp`]).
    min_qp: u8,
    vbv_frames: f64,
    /// Built by [`Self::prepare`]; rebuilt on a capturer-device change.
    inner: Option<Inner>,
    bound_device: isize,
    force_kf: bool,
    /// The MFT answered `IsSupported(AVEncVideoForceKeyFrame)`. `false` buys a periodic
    /// GOP instead, because a stream with neither cannot recover from loss at all.
    force_idr_ok: bool,
    /// The MFT lists the property and ignores it, across a restart too: every later open takes
    /// the periodic GOP.
    ignores_forced_keys: bool,
    /// Stall recovery since the last AU, cleared in `poll`.
    stall: Stall,
}

// SAFETY: COM interfaces are not auto-`Send`. Every call on this encoder runs on the one thread
// that owns it. `EventSink::Invoke` reaches the MFT from MF worker threads; the async MFT is
// free-threaded for exactly that, and all state the two sides share sits behind `Shared::q`.
// The immediate context the MFT also uses is multithread-protected in `MfEncoder::prepare`.
unsafe impl Send for MfEncoder {}

impl MfEncoder {
    /// Check the session against what the backend takes: 8-bit NV12, H.264 or HEVC. The MFT is
    /// activated by [`Self::prepare`].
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
        adapter_luid: Option<LUID>,
    ) -> Result<Self> {
        subtype(codec)?;
        // Depth follows delivered pixels, not negotiated depth ([`crate::ten_bit_input`]),
        // so a 10-bit-negotiated session over 8-bit capture encodes 8-bit rather than bailing.
        if crate::ten_bit_input(format, bit_depth) {
            bail!("Media Foundation encode is 8-bit 4:2:0 only (capturer delivered {format:?})");
        }
        if format != PixelFormat::Nv12 {
            bail!(
                "Media Foundation needs the video-processor NV12 capture path; capturer \
                 delivered {format:?} (no readback path by design — zero-copy invariant)"
            );
        }
        if chroma.is_444() {
            tracing::warn!("no Media Foundation MFT encodes 4:4:4 — encoding 4:2:0");
        }
        Ok(MfEncoder {
            codec,
            width,
            height,
            fps,
            bitrate_bps,
            adapter_luid,
            full_range: true,
            slices: 1,
            min_qp: 0,
            vbv_frames: crate::vbv_frames_env(),
            inner: None,
            bound_device: 0,
            force_kf: false,
            force_idr_ok: false,
            ignores_forced_keys: false,
            stall: Stall::Clear,
        })
    }

    /// Signal studio range instead of full, before the first frame: the capture video processor
    /// writes studio for a session advertised that way.
    pub fn set_full_range(&mut self, full: bool) {
        self.full_range = full;
    }

    /// Ask for `slices` per frame, before the first frame. An MFT without slice control keeps
    /// its own count, which the first-AU log line names.
    pub fn set_slices(&mut self, slices: u32) {
        self.slices = slices.clamp(1, 32);
    }

    /// The minimum QP; 0 leaves the MFT's own minimum. Call before the first frame. An MFT that
    /// refuses the property encodes without a minimum.
    pub fn set_min_qp(&mut self, qp: u8) {
        self.min_qp = qp;
    }

    fn encode_config(&self) -> EncodeConfig {
        EncodeConfig {
            codec: self.codec,
            width: self.width,
            height: self.height,
            fps: self.fps,
            bitrate_bps: self.bitrate_bps,
            full_range: self.full_range,
            slices: self.slices,
            min_qp: self.min_qp,
            vbv_frames: self.vbv_frames,
        }
    }

    /// Bring the MFT up on the capturer's device: unlock async, bind D3D, negotiate types,
    /// apply the property block, start streaming. Called at the open, so that a refusal sends the
    /// caller to its next backend, and by every submit, which rebuilds on another device or after
    /// a reset that dropped the MFT.
    pub fn prepare(&mut self, device: &ID3D11Device) -> Result<()> {
        let dev_raw = device.as_raw() as isize;
        if self.inner.is_some() && self.bound_device == dev_raw {
            return Ok(());
        }
        self.inner = None;
        self.bound_device = dev_raw;
        let cfg = self.encode_config();
        let activate = enumerate(self.codec, self.adapter_luid)?
            .into_iter()
            .next()
            .ok_or_else(|| {
                anyhow!(
                    "no hardware Media Foundation encoder for {:?} on the selected adapter",
                    self.codec
                )
            })?;
        let name = friendly_name(&activate);
        let brought = || -> Result<_> {
            // SAFETY: the whole bring-up runs on this encode thread. Every interface is an
            // owned windows-rs wrapper released on drop; `device.as_raw()` and the device
            // manager's raw pointer are borrowed for the duration of the synchronous calls
            // that consume them (the MFT AddRefs the manager it is handed), and the ring
            // textures are created on and used from this one device.
            unsafe {
                let mft: IMFTransform = activate
                    .ActivateObject()
                    .context("IMFActivate::ActivateObject(IMFTransform)")?;
                let attrs = mft.GetAttributes().context("IMFTransform::GetAttributes")?;
                if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 1 {
                    bail!("{name} is not an async MFT — this backend drives the event model only");
                }
                attrs
                    .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                    .context("MF_TRANSFORM_ASYNC_UNLOCK")?;
                let dctx = device
                    .GetImmediateContext()
                    .context("ID3D11Device immediate context")?;
                // MFT worker threads touch the device: protection must be on before the
                // manager reset, or the reset takes a device nobody else may use.
                if let Ok(mt) = dctx.cast::<ID3D11Multithread>() {
                    let _ = mt.SetMultithreadProtected(true);
                }
                let manager = if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0 {
                    let mut token = 0u32;
                    let mut mgr: Option<IMFDXGIDeviceManager> = None;
                    MFCreateDXGIDeviceManager(&mut token, &mut mgr)
                        .context("MFCreateDXGIDeviceManager")?;
                    let mgr =
                        mgr.ok_or_else(|| anyhow!("MFCreateDXGIDeviceManager returned none"))?;
                    mgr.ResetDevice(device, token)
                        .context("IMFDXGIDeviceManager::ResetDevice")?;
                    mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)
                        .context("MFT_MESSAGE_SET_D3D_MANAGER")?;
                    Some(mgr)
                } else {
                    // Without D3D awareness the MFT would want system-memory input, which the
                    // zero-copy contract has no path to produce.
                    bail!("{name} is not MF_SA_D3D11_AWARE — no D3D11 texture input path");
                };
                let codec_api: Option<ICodecAPI> = mft.cast().ok();
                let force_idr_ok = !self.ignores_forced_keys
                    && codec_api
                        .as_ref()
                        .is_some_and(|api| is_supported(api, &CODECAPI_AVEncVideoForceKeyFrame));
                if let Some(api) = codec_api.as_ref() {
                    apply_static_properties(api, &cfg, force_idr_ok);
                }
                let output = MFCreateMediaType().context("MFCreateMediaType (output)")?;
                describe_output(&output, &cfg)?;
                mft.SetOutputType(0, &output, 0)
                    .context("IMFTransform::SetOutputType")?;
                mft.SetInputType(0, &input_type(&cfg)?, 0)
                    .context("IMFTransform::SetInputType")?;
                // `process_output` always asks the MFT for its own sample. One that wants the
                // caller to allocate would fail every ProcessOutput instead, so refuse here and
                // let the caller's preference list move on to the next backend.
                let out_info = mft
                    .GetOutputStreamInfo(0)
                    .context("IMFTransform::GetOutputStreamInfo")?;
                let provides = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                    as u32;
                if out_info.dwFlags & provides == 0 {
                    bail!("{name} wants the caller to allocate output samples — unsupported here");
                }
                if let Some(api) = codec_api.as_ref() {
                    // Rate is dynamic: re-apply after the types so the MFT's own derivation
                    // from MF_MT_AVG_BITRATE cannot win.
                    apply_bitrate(api, &cfg);
                }
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: self.width,
                    Height: self.height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut ring = Vec::with_capacity(RING);
                for _ in 0..RING {
                    let mut t: Option<ID3D11Texture2D> = None;
                    device
                        .CreateTexture2D(&desc, None, Some(&mut t))
                        .context("CreateTexture2D (MF input ring)")?;
                    ring.push(t.context("MF input ring texture")?);
                }
                let events: IMFMediaEventGenerator = mft
                    .cast()
                    .context("MFT exposes no IMFMediaEventGenerator")?;
                mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                    .context("MFT_MESSAGE_NOTIFY_BEGIN_STREAMING")?;
                mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                    .context("MFT_MESSAGE_NOTIFY_START_OF_STREAM")?;
                Ok((mft, events, codec_api, manager, dctx, ring, force_idr_ok))
            }
        };
        let (mft, events, codec_api, manager, dctx, ring, force_idr_ok) = match brought() {
            Ok(t) => t,
            Err(e) => {
                // An activated MFT released without its shutdown leaks the vendor's worker
                // threads and GPU allocations for the process's life (see `Inner::drop`).
                // SAFETY: the activation object is live; this is its last use on this path.
                unsafe {
                    let _ = activate.ShutdownObject();
                }
                return Err(e);
            }
        };
        self.force_idr_ok = force_idr_ok;
        if !force_idr_ok {
            tracing::warn!(
                mft = %name,
                "this MFT makes no key frame on demand (AVEncVideoForceKeyFrame) — running a \
                 periodic GOP, so loss recovery waits for the next scheduled keyframe"
            );
        }
        let lists = |key| codec_api.as_ref().is_some_and(|api| is_supported(api, key));
        tracing::info!(
            mft = %name,
            codec = ?self.codec,
            width = self.width,
            height = self.height,
            fps = self.fps,
            force_idr = force_idr_ok,
            long_term_refs = lists(&CODECAPI_AVEncVideoLTRBufferControl),
            pick_reference = lists(&CODECAPI_AVEncVideoUseLTRFrame),
            gradual_refresh = lists(&CODECAPI_AVEncVideoGradualIntraRefresh),
            device = %format_args!("{:#x}", dev_raw as usize),
            "Media Foundation encode active (async MFT, zero-copy D3D11 NV12)"
        );
        // Until the `Inner` below exists nothing shuts the MFT down, so a failure here gets the
        // same `ShutdownObject` the activation arm above does.
        let (shared, sink) = match arm(mft.clone(), events, codec_api, cfg) {
            Ok(pair) => pair,
            Err(e) => {
                // SAFETY: the activation object is live; this is its last use on this path.
                unsafe {
                    let _ = activate.ShutdownObject();
                }
                return Err(e);
            }
        };
        self.inner = Some(Inner {
            shared,
            _sink: sink,
            mft,
            activate,
            _manager: manager,
            _device: device.clone(),
            dctx,
            ring,
            next: 0,
            frames_submitted: 0,
        });
        Ok(())
    }
}

impl MfEncoder {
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
                bail!("Media Foundation is D3D11-only; got a CPU frame (video processor lost?)")
            }
            FramePayload::Pixelless => {
                bail!("Media Foundation is D3D11-only; got a pixel-less frame")
            }
        };
        anyhow::ensure!(
            captured.format == PixelFormat::Nv12,
            "captured format {:?} != NV12 (capturer video-processor fallback mid-session — this \
             backend has no readback path)",
            captured.format
        );
        self.prepare(&frame.device)?;
        let opening = self.inner.as_ref().is_none_or(|i| i.frames_submitted == 0);
        let forced = std::mem::take(&mut self.force_kf) || opening;
        let fps = self.fps.max(1);
        let inner = self.inner.as_mut().expect("prepare succeeded");
        // Back-pressure before input credit: the AU the callback takes here frees the ring slot.
        // Both share one budget, so neither can grow its own timeout.
        let q = &inner.shared.q;
        q.wait_until(BUSY_BUDGET, "Media Foundation output", |o| {
            o.pending.len() < IN_FLIGHT_MAX
        })?;
        q.wait_until(BUSY_BUDGET, "Media Foundation input credit", |o| {
            o.extra.need_input > 0
        })?;
        let slot = inner.next;
        inner.next = (inner.next + 1) % RING;
        // SAFETY: single encode thread against the live MFT. The ring texture is owned
        // here and only rewritten after back-pressure released it; the DXGI surface buffer
        // and sample are owned wrappers the MFT AddRefs for as long as it reads them, and
        // `ProcessInput` is only reached with a `METransformNeedInput` credit in hand.
        let submitted = unsafe {
            let src: ID3D11Resource = frame.texture.cast().context("texture -> resource")?;
            let dst: ID3D11Resource = inner.ring[slot].cast().context("ring -> resource")?;
            inner
                .dctx
                .CopySubresourceRegion(&dst, 0, 0, 0, 0, &src, 0, None);
            let buffer =
                MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &inner.ring[slot], 0, false)
                    .context("MFCreateDXGISurfaceBuffer")?;
            // The DXGI buffer opens with length 0; MFTs that read it as a byte count
            // otherwise see an empty frame.
            if let Ok(len) = buffer
                .cast::<IMF2DBuffer>()
                .and_then(|b| b.GetContiguousLength())
            {
                let _ = buffer.SetCurrentLength(len);
            }
            let sample = MFCreateSample().context("MFCreateSample")?;
            sample.AddBuffer(&buffer).context("IMFSample::AddBuffer")?;
            sample.SetSampleTime((captured.pts_ns / 100) as i64)?;
            sample.SetSampleDuration(HNS_PER_SEC / i64::from(fps))?;
            if forced {
                if let Some(api) = inner.shared.codec_api.as_ref() {
                    set_advisory(
                        api,
                        &CODECAPI_AVEncVideoForceKeyFrame,
                        "ForceKeyFrame",
                        1u32,
                    );
                }
            }
            // The entry goes in BEFORE the MFT takes the frame: the event callback runs on the
            // MFT's own thread and can pop for this frame the moment ProcessInput returns, so
            // pushing after it races an empty queue and skews every later AU's pts by one frame.
            // Both under one lock: the credit this submit spends, and the entry the callback
            // pairs its next output with.
            {
                let forced = forced && self.force_idr_ok;
                let mut g = inner.shared.q.lock();
                g.extra.need_input = g.extra.need_input.saturating_sub(1);
                g.extra.keys.owed |= forced;
                g.pending.push_back(PendingMeta {
                    pts_ns: captured.pts_ns,
                    forced,
                });
            }
            inner.mft.ProcessInput(0, &sample, 0)
        };
        if let Err(e) = submitted {
            // The MFT never took the frame, so take its entry back off. An async MFT answers
            // MF_E_NOTACCEPTING to a call no METransformNeedInput asked for: that credit was
            // stale and stays spent. After any other refusal the MFT still wants a frame.
            let mut g = inner.shared.q.lock();
            g.pending.pop_back();
            g.extra.need_input += u32::from(e.code() != MF_E_NOTACCEPTING);
            bail!("IMFTransform::ProcessInput: {e}");
        }
        inner.frames_submitted += 1;
        Ok(())
    }
}

impl Encoder for MfEncoder {
    /// A frame the MFT did not take leaves the next one forced, so a keyframe asked for here is
    /// never lost.
    fn submit(&mut self, captured: &CapturedFrame) -> Result<()> {
        let submitted = self.try_submit(captured);
        if submitted.is_err() {
            self.force_kf = true;
        }
        submitted
    }

    fn request_keyframe(&mut self) {
        self.force_kf = true;
    }

    /// The MFT asked for a frame and has room for its unit, so `submit` would not wait. True
    /// before the MFT exists: the first submit builds it.
    fn can_submit(&self) -> bool {
        self.inner.as_ref().is_none_or(|i| {
            let g = i.shared.q.lock();
            g.extra.need_input > 0 && g.pending.len() < IN_FLIGHT_MAX
        })
    }

    fn caps(&self) -> EncoderCaps {
        EncoderCaps {
            // The capturer composites; this backend never reads `frame.cursor`.
            blends_cursor: false,
            // No open-source client uses the LTR ICodecAPI set on any vendor's MFT, so the
            // slot planner has nothing to drive. Loss recovery is IDR.
            supports_rfi: false,
            chroma_444: false,
            intra_refresh: false,
            intra_refresh_recovery: false,
            intra_refresh_period: 0,
            downscales_input: false,
            crops_input: false,
        }
    }

    /// Wait up to [`poll_budget_ms`] for the callback's oldest AU. Expiry is `Ok(None)`.
    /// Any AU ends the no-output streak.
    fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        let Some(inner) = self.inner.as_ref() else {
            return Ok(None);
        };
        let au = inner
            .shared
            .q
            .take_ready(poll_budget_ms(self.fps), self.codec)?;
        if au.is_some() {
            self.stall = Stall::Clear;
        }
        Ok(au)
    }

    /// The event sink's signal, once an MFT exists. Before the lazy open there is nothing to
    /// wait on, which a caller reads as "no completion signal" and polls instead.
    fn ready_event(&self) -> Option<isize> {
        self.inner.as_ref().map(|i| i.shared.q.raw())
    }

    /// Start over after a failed submit or poll, or a stall, with every owed frame forfeited:
    /// [`Inner::restart`], or a fresh MFT at the next submit when a restart is not enough. The
    /// next AU is a key frame either way.
    fn reset(&mut self) -> bool {
        self.force_kf = true;
        let (stall, rebuild) = self.stall.reset();
        self.stall = stall;
        let Some(inner) = self.inner.as_mut() else {
            return true;
        };
        let restarted = if inner.shared.q.lock().extra.keys.restart_did_not_help() {
            // The GOP length is fixed at the open.
            self.ignores_forced_keys = true;
            Err(anyhow!("the MFT ignores forced key frames"))
        } else if rebuild == Rebuild::Reopen {
            Err(anyhow!("no access unit since the last restart"))
        } else {
            inner.restart()
        };
        match restarted {
            Ok(()) => tracing::info!("Media Foundation encoder restarted in place"),
            Err(e) => {
                tracing::warn!(
                    reason = %format!("{e:#}"),
                    "Media Foundation encoder dropped — the next frame opens a fresh one"
                );
                self.inner = None;
                self.bound_device = 0;
            }
        }
        true
    }

    /// No-IDR ABR: re-set the mean/max rate on the live `ICodecAPI`. Every vendor
    /// documents these as dynamic; `false` sends the caller to a full rebuild.
    fn reconfigure_bitrate(&mut self, bps: u64) -> bool {
        let old = self.bitrate_bps;
        self.bitrate_bps = bps;
        let cfg = self.encode_config();
        let Some(inner) = self.inner.as_ref() else {
            return true; // Not open yet: the next bring-up carries the new rate.
        };
        let Some(api) = inner.shared.codec_api.as_ref() else {
            self.bitrate_bps = old;
            return false;
        };
        if apply_bitrate(api, &cfg) {
            inner.shared.bitrate_bps.store(bps, Ordering::Relaxed);
            return true;
        }
        tracing::warn!(
            mbps = bps / 1_000_000,
            "the MFT declined the in-place bitrate retarget — falling back to a rebuild"
        );
        self.bitrate_bps = old;
        false
    }

    fn flush(&mut self) -> Result<()> {
        let Some(inner) = self.inner.as_mut() else {
            return Ok(());
        };
        // SAFETY: the MFT is live on this thread; end-of-stream then drain is the
        // documented order, and both are synchronous no-argument messages.
        unsafe {
            inner
                .mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)
                .and_then(|()| inner.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0))
                .context("Media Foundation drain")?;
        }
        // Owed AUs arrive as HaveOutput events; surface them through `poll`.
        let _ = inner
            .shared
            .q
            .wait_until(BUSY_BUDGET, "Media Foundation drain", |o| {
                o.pending.is_empty()
            });
        // End-of-stream zeroed the MFT's input credit and it issues no more until a fresh
        // start-of-stream, so without this a later submit stalls out its whole budget.
        // Drop the stale count FIRST: the restart issues fresh METransformNeedInput on the
        // MFT's thread, and zeroing after it would drop that credit.
        inner.shared.q.lock().extra.need_input = 0;
        // SAFETY: the MFT is live on this thread; a synchronous no-argument message.
        unsafe {
            let _ = inner
                .mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
        Ok(())
    }
}

/// Can this adapter encode `codec` in hardware through Media Foundation? Enumeration is
/// the probe: an MFT that lists the pair opens it.
pub fn probe_can_encode(codec: Codec, adapter_luid: Option<LUID>) -> bool {
    enumerate(codec, adapter_luid).is_ok_and(|m| !m.is_empty())
}

/// No MFT encodes 10-bit for us: the whole backend is 8-bit 4:2:0 by design.
pub fn probe_can_encode_10bit(_codec: Codec, _adapter_luid: Option<LUID>) -> bool {
    false
}

/// Does this adapter have **any** hardware encoder MFT? The resolution policy's question:
/// an unknown-vendor GPU (Adreno) with an MFT is a GPU backend, not the software rung.
pub fn probe_has_hardware_encoder(adapter_luid: Option<LUID>) -> bool {
    probe_can_encode(Codec::H264, adapter_luid) || probe_can_encode(Codec::H265, adapter_luid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smoke_d3d11::nv12_texture;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use windows::core::{Ref, HRESULT};
    use windows::Win32::Foundation::{E_FAIL, E_UNEXPECTED};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        D3D11_SDK_VERSION,
    };
    use windows::Win32::Media::MediaFoundation::*;

    /// Enumeration must not crash; no MFT → empty list or a clean error.
    #[test]
    fn mf_enumeration_smoke() {
        for codec in [Codec::H264, Codec::H265] {
            match enumerate(codec, None) {
                Ok(found) => {
                    let names: Vec<_> = found.iter().map(friendly_name).collect();
                    tracing::debug!(?codec, ?names, "Media Foundation encoder MFTs");
                }
                Err(e) => tracing::debug!(?codec, error = %format!("{e:#}"), "no MFT enumeration"),
            }
        }
    }

    /// Probe answers are booleans (no panic) with or without a hardware MFT.
    #[test]
    fn probe_smoke() {
        for codec in [Codec::H264, Codec::H265, Codec::Av1] {
            let can = probe_can_encode(codec, None);
            assert!(!probe_can_encode_10bit(codec, None));
            tracing::debug!(?codec, can, "MF probe");
        }
        // AV1 is refused at the subtype gate, whatever the box has.
        assert!(!probe_can_encode(Codec::Av1, None));
    }

    /// The adapter the device sits on, as `MFT_ENUM_ADAPTER_LUID` wants it.
    fn adapter_luid_of(device: &ID3D11Device) -> Option<LUID> {
        use windows::Win32::Graphics::Dxgi::IDXGIDevice;
        // SAFETY: standard COM navigation on a live device; every interface is an owned
        // windows-rs wrapper released on drop, and `GetDesc` fills a plain out-struct.
        unsafe {
            let dxgi: IDXGIDevice = device.cast().ok()?;
            Some(dxgi.GetAdapter().ok()?.GetDesc().ok()?.AdapterLuid)
        }
    }

    fn init_tracing() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter("pf_encode_win=debug")
            .with_test_writer()
            .try_init();
    }

    struct AuMeta {
        keyframe: bool,
        annexb_start: bool,
        data: Vec<u8>,
    }

    /// What a live run encodes.
    #[derive(Clone, Copy)]
    struct Live {
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        /// A new noise picture per frame, not one still.
        noise: bool,
    }

    const STILL: Live = Live {
        width: 640,
        height: 480,
        fps: 30,
        bitrate_bps: 2_000_000,
        noise: false,
    };

    /// White noise as NV12, another picture for every `frame`.
    fn noise_nv12(live: Live, frame: u32) -> Vec<u8> {
        let mut x = u64::from(frame + 1) * 0x9E37_79B9_7F4A_7C15;
        let next = |_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        };
        (0..live.width * live.height * 3 / 2).map(next).collect()
    }

    const INPUT_BIND: u32 = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;

    /// Live encode on the MFT of [`live_adapter`](crate::smoke_d3d11::live_adapter). `None` = skip. `on_frame` runs before
    /// each submit, so a test can retarget or force mid-stream.
    fn drive_live(
        codec: Codec,
        live: Live,
        frames: u32,
        mut on_frame: impl FnMut(&mut MfEncoder, u32),
    ) -> Option<Vec<AuMeta>> {
        init_tracing();
        let mut device = None;
        let (adapter, kind) = crate::smoke_d3d11::live_adapter();
        // SAFETY: `D3D11CreateDevice` fills `device` only on success.
        unsafe {
            D3D11CreateDevice(
                adapter.as_ref(),
                kind,
                windows::Win32::Foundation::HMODULE::default(),
                // The device manager refuses a device without this and the MFT then fails
                // SET_D3D_MANAGER with a bare E_FAIL — the driver's pooled device carries it
                // for the same reason.
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .expect("d3d11 device");
        }
        let device: ID3D11Device = device.expect("device");
        let picture = |i: u32| {
            let nv12 = live.noise.then(|| noise_nv12(live, i));
            nv12_texture(
                &device,
                live.width,
                live.height,
                nv12.as_deref(),
                INPUT_BIND,
            )
        };
        let still = picture(0);
        // Bind the MFT to the device's OWN adapter, as a session does. A box with two vendors'
        // encoders hands `None` whichever the sort ranks first, and an MFT from one adapter
        // refuses a device from another with a bare E_FAIL at SET_D3D_MANAGER.
        let luid = adapter_luid_of(&device).expect("device LUID");
        if !probe_can_encode(codec, Some(luid)) {
            eprintln!("skipping: no hardware {codec:?} MFT on this box's render adapter");
            return None;
        }
        let mut enc = MfEncoder::open(
            codec,
            PixelFormat::Nv12,
            live.width,
            live.height,
            live.fps,
            live.bitrate_bps,
            8,
            ChromaFormat::Yuv420,
            Some(luid),
        )
        .expect("open");
        let mut aus = Vec::new();
        let mut push = |au: EncodedFrame| {
            aus.push(AuMeta {
                keyframe: au.keyframe,
                annexb_start: au.data.starts_with(&[0, 0, 0, 1]) || au.data.starts_with(&[0, 0, 1]),
                data: au.data,
            });
        };
        for i in 0..frames {
            on_frame(&mut enc, i);
            let frame = CapturedFrame {
                provenance: Default::default(),
                width: live.width,
                height: live.height,
                pts_ns: u64::from(i) * 1_000_000_000 / u64::from(live.fps),
                format: PixelFormat::Nv12,
                payload: FramePayload::D3d11(pf_frame::dxgi::D3d11Frame {
                    texture: if live.noise {
                        picture(i)
                    } else {
                        still.clone()
                    },
                    device: device.clone(),
                    pyro: None,
                }),
                cursor: None,
            };
            match enc.submit(&frame) {
                // A rate buffer too large for the MFT: what came out so far is the answer.
                Err(e) if live.noise => {
                    println!("{codec:?}: stopped at frame {i}: {e:#}");
                    return Some(aus);
                }
                r => r.expect("submit"),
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

    fn assert_stream_shape(aus: &[AuMeta], frames: u32) {
        assert!(
            aus.len() >= frames as usize - 5,
            "expected ~{frames} AUs, got {}",
            aus.len()
        );
        assert!(aus[0].keyframe, "first AU must be a keyframe");
        assert!(!aus[0].data.is_empty());
        assert!(aus[0].annexb_start, "first AU is not Annex-B");
    }

    #[test]
    #[ignore = "needs a hardware Media Foundation encoder"]
    fn mf_encode_live_smoke() {
        let Some(aus) = drive_live(Codec::H264, STILL, 30, |_, _| {}) else {
            return;
        };
        assert_stream_shape(&aus, 30);
    }

    /// The first IDR's SPS signals the range the encoder was given, and BT.709 or no colour
    /// description. Intel's MFT writes none from the media type; clients read none as BT.709.
    #[test]
    #[ignore = "needs a hardware Media Foundation encoder"]
    fn mf_live_colour_description() {
        for codec in [Codec::H264, Codec::H265] {
            for full_range in [false, true] {
                let Some(aus) = drive_live(codec, STILL, 5, |enc, i| {
                    if i == 0 {
                        enc.set_full_range(full_range);
                    }
                }) else {
                    continue;
                };
                let colour = match codec {
                    Codec::H264 => pf_bitstream::h264::H264Planner::new()
                        .plan_au(&aus[0].data)
                        .ok()
                        .map(|p| p.picture.colour),
                    _ => pf_bitstream::h265::H265Planner::new()
                        .plan_au(&aus[0].data)
                        .ok()
                        .map(|p| p.picture.colour),
                }
                .expect("first AU parses");
                let described = (
                    colour.colour_primaries,
                    colour.transfer_characteristics,
                    colour.matrix_coefficients,
                );
                assert!(
                    matches!(described, (1, 1, 1) | (2, 2, 2)),
                    "{codec:?}: BT.709 or unspecified, got {colour:?}"
                );
                assert_eq!(colour.video_full_range, full_range, "{codec:?} range");
            }
        }
    }

    #[test]
    #[ignore = "needs a hardware Media Foundation encoder"]
    fn mf_live_hevc() {
        let Some(aus) = drive_live(Codec::H265, STILL, 30, |_, _| {}) else {
            return;
        };
        assert_stream_shape(&aus, 30);
    }

    /// Mid-stream `reconfigure_bitrate` must accept and must not emit a keyframe.
    #[test]
    #[ignore = "needs a hardware Media Foundation encoder"]
    fn mf_live_bitrate_retarget() {
        let mut accepted = false;
        let Some(aus) = drive_live(Codec::H264, STILL, 60, |enc, i| {
            if i == 30 {
                accepted = enc.reconfigure_bitrate(6_000_000);
            }
        }) else {
            return;
        };
        assert_stream_shape(&aus, 60);
        assert!(accepted, "the in-place bitrate retarget was declined");
        assert!(
            !aus[1..].iter().any(|x| x.keyframe),
            "the bitrate retarget emitted a keyframe"
        );
    }

    /// `request_keyframe` must produce an IDR where it was asked for — the one device
    /// question that decides whether loss recovery works at all (design §6, Q1).
    #[test]
    #[ignore = "needs a hardware Media Foundation encoder"]
    fn mf_live_force_idr() {
        let Some(aus) = drive_live(Codec::H264, STILL, 60, |enc, i| {
            if i == 30 {
                enc.request_keyframe();
            }
        }) else {
            return;
        };
        assert_stream_shape(&aus, 60);
        let forced: Vec<usize> = aus
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, a)| a.keyframe)
            .map(|(i, _)| i)
            .collect();
        assert!(
            forced.iter().any(|&i| (28..=34).contains(&i)),
            "no IDR near the forced frame (keyframes at {forced:?}) — this MFT ignores \
             AVEncVideoForceKeyFrame; loss recovery must fall back to a periodic GOP"
        );
    }

    /// The unit an MFT reads `AVEncCommonBufferSize` in. One frame's share of 20 Mbit/s at 60 Hz
    /// is 41,666 bytes. Noise fills whatever the buffer allows, so the line whose largest unit
    /// after the key frame comes near that names the unit: `bits`, or `bits / 8` for bytes.
    #[test]
    #[ignore = "needs a hardware Media Foundation encoder"]
    fn mf_live_buffer_size_unit() {
        let live = Live {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_bps: 20_000_000,
            noise: true,
        };
        for codec in [Codec::H264, Codec::H265] {
            for (size, frames) in [
                ("bits / 8", 0.125),
                ("bits / 4", 0.25),
                ("bits / 2", 0.5),
                ("bits", 1.0),
                ("bits * 8", 8.0),
            ] {
                let Some(aus) = drive_live(codec, live, 180, |enc, i| {
                    if i == 0 {
                        enc.vbv_frames = frames;
                    }
                }) else {
                    return;
                };
                let sizes: Vec<_> = aus.iter().map(|a| a.data.len()).collect();
                println!(
                    "{codec:?} {size}: {} units, first {:?}, largest {:?}, mean {}",
                    sizes.len(),
                    &sizes[..sizes.len().min(6)],
                    sizes.iter().max(),
                    sizes.iter().sum::<usize>() / sizes.len().max(1)
                );
            }
        }
    }

    fn config() -> EncodeConfig {
        EncodeConfig {
            codec: Codec::H264,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_bps: 60_000_000,
            full_range: true,
            slices: 1,
            min_qp: 0,
            vbv_frames: 1.0,
        }
    }

    #[test]
    fn the_buffer_follows_the_shared_window() {
        assert_eq!(config().vbv_bits(), 1_000_000);
        let cfg = |vbv_frames| EncodeConfig {
            vbv_frames,
            ..config()
        };
        assert_eq!(cfg(2.5).vbv_bits(), 2_500_000);
        assert_eq!(cfg(0.0).vbv_bits(), 1);
        assert_eq!(cfg(1e9).vbv_bits(), u32::MAX);
    }

    #[test]
    fn a_picture_is_never_cut_into_more_slices_than_asked() {
        let rows = |height, slices| {
            let cfg = EncodeConfig {
                height,
                slices,
                ..config()
            };
            cfg.rows_per_slice()
        };
        // 1080 lines are 68 rows; a size over that is refused.
        assert_eq!(rows(1080, 1), 68);
        assert_eq!(rows(1080, 0), 68);
        assert_eq!(rows(1080, 4), 17);
        for (height, slices) in [(1080, 8), (1440, 7), (480, 32), (16, 4)] {
            let cut = u32::div_ceil(height, 16).div_ceil(rows(height, slices));
            assert!((1..=slices).contains(&cut), "{height}/{slices}: {cut}");
        }
    }

    #[test]
    fn a_forced_key_frame_is_missed_only_when_none_came() {
        let mut keys = ForcedKeys::default();
        assert!(!keys.missed_by(false, false), "nothing was forced");
        // It lands on the frame ahead of the forced one.
        keys.owed = true;
        assert!(!keys.missed_by(false, true));
        assert!(!keys.missed_by(true, false));
        assert!(!keys.restart_did_not_help());
        // Ignored, then honoured by the restarted stream's first frame.
        keys.owed = true;
        assert!(keys.missed_by(true, false));
        assert!(!keys.restart_did_not_help());
        assert!(!keys.missed_by(true, true));
        // Ignored by the restarted stream too.
        for restarts in [false, true] {
            keys.owed = true;
            assert!(keys.missed_by(true, false));
            assert_eq!(keys.restart_did_not_help(), restarts);
        }
    }

    /// How [`FakeMft`] behaves, and what it holds.
    #[derive(Default)]
    struct Script {
        /// Whether each frame taken becomes a key frame, for the units not collected yet.
        units: VecDeque<bool>,
        opening: bool,
        /// Answer the next `ProcessInput` with this.
        refuse: Option<HRESULT>,
        /// Answer the next `ProcessOutput` with a stream change.
        change_type: bool,
        /// Keep every `ProcessOutput` inside the call until a flush.
        hold_output: bool,
        /// Make no key frame at all.
        no_keys: bool,
        /// Frame size and range of the output type as last set.
        output: Option<(u64, u32)>,
        /// What the output type publishes as its sequence header.
        header: Vec<u8>,
    }

    /// An async MFT that keeps Microsoft's event rules: a request for input at the start of a
    /// stream and after each frame taken, and one `HaveOutput` per unit.
    #[implement(IMFTransform, IMFMediaEventGenerator)]
    struct FakeMft {
        events: IMFMediaEventQueue,
        script: Arc<Mutex<Script>>,
    }

    impl FakeMft {
        fn announce(&self, kind: MF_EVENT_TYPE) -> windows::core::Result<()> {
            // SAFETY: a plain event without a value on the fake's own live queue.
            unsafe {
                self.events
                    .QueueEventParamVar(kind.0 as u32, &GUID::zeroed(), S_OK, ptr::null())
            }
        }
    }

    impl IMFMediaEventGenerator_Impl for FakeMft_Impl {
        fn GetEvent(
            &self,
            _: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS,
        ) -> windows::core::Result<IMFMediaEvent> {
            Err(E_NOTIMPL.into())
        }
        fn BeginGetEvent(
            &self,
            callback: Ref<IMFAsyncCallback>,
            state: Ref<windows::core::IUnknown>,
        ) -> windows::core::Result<()> {
            // SAFETY: forwards the caller's own arguments to the live queue.
            unsafe { self.events.BeginGetEvent(callback.as_ref(), state.as_ref()) }
        }
        fn EndGetEvent(&self, result: Ref<IMFAsyncResult>) -> windows::core::Result<IMFMediaEvent> {
            // SAFETY: as above.
            unsafe { self.events.EndGetEvent(result.as_ref()) }
        }
        fn QueueEvent(
            &self,
            kind: u32,
            extended: *const GUID,
            status: HRESULT,
            value: *const windows::Win32::System::Com::StructuredStorage::PROPVARIANT,
        ) -> windows::core::Result<()> {
            // SAFETY: as above.
            unsafe {
                self.events
                    .QueueEventParamVar(kind, extended, status, value)
            }
        }
    }

    impl IMFTransform_Impl for FakeMft_Impl {
        fn ProcessMessage(&self, message: MFT_MESSAGE_TYPE, _: usize) -> windows::core::Result<()> {
            let mut s = self.script.lock().unwrap();
            if message == MFT_MESSAGE_COMMAND_FLUSH {
                s.units.clear();
                s.hold_output = false;
            }
            if message == MFT_MESSAGE_NOTIFY_START_OF_STREAM {
                s.opening = true;
                self.announce(METransformNeedInput)?;
            }
            Ok(())
        }
        fn ProcessInput(&self, _: u32, _: Ref<IMFSample>, _: u32) -> windows::core::Result<()> {
            let mut s = self.script.lock().unwrap();
            if let Some(refused) = s.refuse.take() {
                return Err(refused.into());
            }
            let key = std::mem::take(&mut s.opening) && !s.no_keys;
            s.units.push_back(key);
            self.announce(METransformNeedInput)?;
            self.announce(METransformHaveOutput)
        }
        fn ProcessOutput(
            &self,
            _: u32,
            _: u32,
            out: *mut MFT_OUTPUT_DATA_BUFFER,
            _: *mut u32,
        ) -> windows::core::Result<()> {
            let key = {
                let mut s = self.script.lock().unwrap();
                if s.change_type {
                    return Err(MF_E_TRANSFORM_STREAM_CHANGE.into());
                }
                s.units.pop_front().ok_or(E_UNEXPECTED)?
            };
            while self.script.lock().unwrap().hold_output {
                std::thread::sleep(Duration::from_millis(1));
            }
            let au: &[u8] = if key { &IDR } else { &[0, 0, 0, 1, 0x41, 9] };
            // SAFETY: the buffer holds `au.len()` bytes and is written while locked; `out` is the
            // caller's one buffer, whose empty `pSample` this replaces.
            unsafe {
                let buffer = MFCreateMemoryBuffer(au.len() as u32)?;
                let mut p = ptr::null_mut();
                buffer.Lock(&mut p, None, None)?;
                p.copy_from_nonoverlapping(au.as_ptr(), au.len());
                buffer.Unlock()?;
                buffer.SetCurrentLength(au.len() as u32)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetUINT32(&MFSampleExtension_CleanPoint, u32::from(key))?;
                (*out).pSample = ManuallyDrop::new(Some(sample));
            }
            Ok(())
        }
        fn GetOutputAvailableType(&self, _: u32, _: u32) -> windows::core::Result<IMFMediaType> {
            // SAFETY: a new empty type.
            unsafe { MFCreateMediaType() }
        }
        fn SetOutputType(
            &self,
            _: u32,
            output: Ref<IMFMediaType>,
            _: u32,
        ) -> windows::core::Result<()> {
            let mut s = self.script.lock().unwrap();
            // SAFETY: attribute reads on the caller's live type.
            s.output = output.as_ref().and_then(|t| unsafe {
                Some((
                    t.GetUINT64(&MF_MT_FRAME_SIZE).ok()?,
                    t.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).ok()?,
                ))
            });
            if std::mem::take(&mut s.change_type) {
                self.announce(METransformHaveOutput)?;
            }
            Ok(())
        }
        fn GetOutputCurrentType(&self, _: u32) -> windows::core::Result<IMFMediaType> {
            // SAFETY: an attribute write on a new type.
            unsafe {
                let t = MFCreateMediaType()?;
                t.SetBlob(
                    &MF_MT_MPEG_SEQUENCE_HEADER,
                    &self.script.lock().unwrap().header,
                )?;
                Ok(t)
            }
        }
        fn GetStreamLimits(
            &self,
            _: *mut u32,
            _: *mut u32,
            _: *mut u32,
            _: *mut u32,
        ) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn GetStreamCount(&self, _: *mut u32, _: *mut u32) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn GetStreamIDs(
            &self,
            _: u32,
            _: *mut u32,
            _: u32,
            _: *mut u32,
        ) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn GetInputStreamInfo(
            &self,
            _: u32,
            _: *mut MFT_INPUT_STREAM_INFO,
        ) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn GetOutputStreamInfo(&self, _: u32) -> windows::core::Result<MFT_OUTPUT_STREAM_INFO> {
            Err(E_NOTIMPL.into())
        }
        fn GetAttributes(&self) -> windows::core::Result<IMFAttributes> {
            Err(E_NOTIMPL.into())
        }
        fn GetInputStreamAttributes(&self, _: u32) -> windows::core::Result<IMFAttributes> {
            Err(E_NOTIMPL.into())
        }
        fn GetOutputStreamAttributes(&self, _: u32) -> windows::core::Result<IMFAttributes> {
            Err(E_NOTIMPL.into())
        }
        fn DeleteInputStream(&self, _: u32) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn AddInputStreams(&self, _: u32, _: *const u32) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn GetInputAvailableType(&self, _: u32, _: u32) -> windows::core::Result<IMFMediaType> {
            Err(E_NOTIMPL.into())
        }
        fn SetInputType(&self, _: u32, _: Ref<IMFMediaType>, _: u32) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn GetInputCurrentType(&self, _: u32) -> windows::core::Result<IMFMediaType> {
            Err(E_NOTIMPL.into())
        }
        fn GetInputStatus(&self, _: u32) -> windows::core::Result<u32> {
            Err(E_NOTIMPL.into())
        }
        fn GetOutputStatus(&self) -> windows::core::Result<u32> {
            Err(E_NOTIMPL.into())
        }
        fn SetOutputBounds(&self, _: i64, _: i64) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn ProcessEvent(&self, _: u32, _: Ref<IMFMediaEvent>) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
    }

    /// An H.264 IDR slice with no parameter sets, and the sets.
    const IDR: [u8; 6] = [0, 0, 0, 1, 0x65, 9];
    const SETS: [u8; 12] = [0, 0, 0, 1, 0x67, 0xAA, 0, 0, 0, 1, 0x68, 0xBB];

    /// An encoder that runs on [`FakeMft`] and the software D3D11 device.
    struct Rig {
        enc: MfEncoder,
        script: Arc<Mutex<Script>>,
        texture: ID3D11Texture2D,
        device: ID3D11Device,
    }

    impl Rig {
        fn new(script: Script) -> Rig {
            init_tracing();
            mf_startup().expect("MFStartup");
            com_init_mta();
            let mut device = None;
            // SAFETY: the out-param fills only on success.
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    windows::Win32::Foundation::HMODULE::default(),
                    D3D11_CREATE_DEVICE_FLAG::default(),
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )
            }
            .expect("WARP device");
            let device: ID3D11Device = device.expect("device");
            let texture = || nv12_texture(&device, 64, 64, None, INPUT_BIND);
            let mut enc = MfEncoder::open(
                Codec::H264,
                PixelFormat::Nv12,
                64,
                64,
                60,
                2_000_000,
                8,
                ChromaFormat::Yuv420,
                None,
            )
            .expect("open");
            let script = Arc::new(Mutex::new(script));
            // SAFETY: MF is started; the queue, the activation object and the fake are owned.
            let (mft, activate, dctx) = unsafe {
                let mft = IMFTransform::from(FakeMft {
                    events: MFCreateEventQueue().expect("event queue"),
                    script: script.clone(),
                });
                mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                    .expect("start");
                let activate = MFCreateTransformActivate().expect("activate");
                (mft, activate, device.GetImmediateContext().expect("dctx"))
            };
            let events = mft.cast().expect("generator");
            let (shared, sink) =
                arm(mft.clone(), events, None, enc.encode_config()).expect("arm the sink");
            enc.force_idr_ok = true;
            enc.bound_device = device.as_raw() as isize;
            enc.inner = Some(Inner {
                shared,
                _sink: sink,
                mft,
                activate,
                _manager: None,
                _device: device.clone(),
                dctx,
                ring: (0..RING).map(|_| texture()).collect(),
                next: 0,
                frames_submitted: 0,
            });
            let texture = texture();
            Rig {
                enc,
                script,
                texture,
                device,
            }
        }

        fn submit(&mut self, pts_ns: u64) -> Result<()> {
            self.enc.submit(&CapturedFrame {
                provenance: Default::default(),
                width: 64,
                height: 64,
                pts_ns,
                format: PixelFormat::Nv12,
                payload: FramePayload::D3d11(pf_frame::dxgi::D3d11Frame {
                    texture: self.texture.clone(),
                    device: self.device.clone(),
                    pyro: None,
                }),
                cursor: None,
            })
        }

        /// The next AU or failure `poll` reports.
        fn next(&mut self) -> Result<EncodedFrame> {
            for _ in 0..500 {
                if let Some(au) = self.enc.poll()? {
                    return Ok(au);
                }
            }
            panic!("no access unit and no failure");
        }

        fn wait(&self, what: &str, ready: impl Fn(&MfEncoder) -> bool) {
            for _ in 0..5000 {
                if ready(&self.enc) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            panic!("{what}");
        }

        fn credit(&self) -> u32 {
            let shared = &self.enc.inner.as_ref().expect("a live MFT").shared;
            shared.q.lock().extra.need_input
        }
    }

    #[test]
    fn a_stream_change_keeps_the_frame_it_interrupts() {
        let mut rig = Rig::new(Script {
            change_type: true,
            ..Script::default()
        });
        for pts in [700, 1400] {
            rig.submit(pts).expect("submit");
            assert_eq!(rig.next().expect("unit").pts_ns, pts);
        }
        let output = rig.script.lock().unwrap().output;
        let range = MFNominalRange_0_255.0 as u32;
        assert_eq!(output, Some((pack2(64, 64), range)));
    }

    /// Two frames are in flight at the reset: the sink is inside `ProcessOutput` for the first,
    /// and the second frame's events wait behind it.
    #[test]
    fn a_restart_shuts_the_old_stream_out() {
        let mut rig = Rig::new(Script {
            hold_output: true,
            header: SETS.to_vec(),
            ..Script::default()
        });
        rig.submit(1).expect("submit");
        rig.submit(2).expect("submit");
        let event = rig.enc.ready_event();
        assert!(rig.enc.reset());
        assert!(rig.enc.inner.is_some(), "restarted in place");
        assert_eq!(rig.enc.ready_event(), event);
        for (pts, keyframe) in [(3, true), (4, false)] {
            rig.submit(pts).expect("submit");
            let au = rig.next().expect("unit");
            assert_eq!((au.pts_ns, au.keyframe), (pts, keyframe));
            assert_eq!(au.data.starts_with(&SETS), keyframe);
        }
        rig.wait("one request for input is open", |e| e.can_submit());
        assert_eq!(rig.credit(), 1);
    }

    #[test]
    fn a_refused_frame_spends_only_a_stale_credit() {
        for (refused, credit) in [(E_FAIL, 1), (MF_E_NOTACCEPTING, 0)] {
            let mut rig = Rig::new(Script {
                refuse: Some(refused),
                ..Script::default()
            });
            rig.wait("the first request for input", |e| e.can_submit());
            rig.submit(1).expect_err("refused");
            assert_eq!(rig.credit(), credit, "{refused:?}");
            assert_eq!(rig.enc.can_submit(), credit > 0);
            assert!(rig.enc.force_kf, "the key frame is still owed");
        }
    }

    #[test]
    fn a_key_frame_never_leaves_without_parameter_sets_the_mft_has() {
        for header in [SETS.to_vec(), Vec::new()] {
            let mut rig = Rig::new(Script {
                header: header.clone(),
                ..Script::default()
            });
            rig.submit(1).expect("submit");
            let au = rig.next().expect("unit");
            assert_eq!(au.data, [header.as_slice(), &IDR].concat());
        }
    }

    #[test]
    fn a_restart_that_brings_no_key_frame_ends_in_a_periodic_gop() {
        let mut rig = Rig::new(Script {
            no_keys: true,
            ..Script::default()
        });
        for restarted in [true, false] {
            rig.submit(1).expect("submit");
            assert!(rig.next().is_err(), "the forced key frame is missing");
            assert!(rig.enc.reset());
            assert_eq!(rig.enc.inner.is_some(), restarted);
            assert_eq!(rig.enc.ignores_forced_keys, !restarted);
        }
    }
}
