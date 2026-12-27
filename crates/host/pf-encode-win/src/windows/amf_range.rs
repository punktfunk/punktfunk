//! Whether a GPU's own RGB→YUV conversion, the one AMF runs on a BGRA or FP16 input, writes the
//! range the encoder asks for. From BGRA, RDNA4 writes studio samples whatever it is told, under
//! the full-range flag the encoder sets (RX 9070 XT measured, RX 9060 XT reported); RDNA2 and
//! RDNA3 write what they are told. A session on such a GPU advertises and encodes studio, so
//! every client shows what arrives, and the encoder keeps reading the desktop's own surface.
//!
//! From FP16, the HDR desktop, RDNA4 writes full range when told to. Studio, which a client may
//! ask for, is taken from FP16 only where it was measured; elsewhere from our converter's P010.
//!
//! The answer is measured, not looked up: one half-black, half-white picture through AMF on the
//! render adapter, decoded back with Windows' own H.264 decoder, or for HEVC Main10 with AMF's.

use crate::amf::{decode_main10_luma, AmfEncoder};
use crate::mf::{com_init_mta, mf_startup};
use crate::{ChromaFormat, Codec, Encoder};
use anyhow::{anyhow, bail, Context, Result};
use pf_frame::{CapturedFrame, FramePayload, PixelFormat};
use std::mem::ManuallyDrop;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264DecoderMFT, IMFSample, IMFTransform, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFMediaType_Video, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

/// The probe picture, black on the left half and white on the right. 256×128 clears every
/// VCN's smallest H.264 frame.
pub(crate) const W: u32 = 256;
pub(crate) const H: u32 = 128;

/// How long one measurement may take before it counts as unanswered: a wedged driver must not
/// hold a session's start.
const BUDGET: Duration = Duration::from_secs(5);

/// The same for the FP16 measurement, which runs inside an encoder's open: the host gives up on
/// an open after 5 s.
const FP16_BUDGET: Duration = Duration::from_secs(2);

/// How long an unanswered measurement stays unasked. A session's start asks more than once and
/// must get one answer, and a GPU that never answers must not cost every ask its budget.
const RETRY_AFTER: Duration = Duration::from_secs(30);

/// The black and white the probe decoded back, as 8-bit luma.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Levels {
    pub black: u8,
    pub white: u8,
}

impl Levels {
    /// Full range decodes black near 0 and white near 255; studio near 16 and 235.
    pub fn full_range(self) -> bool {
        self.black <= 8 && self.white >= 247
    }

    /// Studio range decodes black near 16 and white near 235. Range applied twice, or not at
    /// all, is neither this nor [`Self::full_range`].
    pub fn studio_range(self) -> bool {
        self.black.abs_diff(16) <= 4 && self.white.abs_diff(235) <= 4
    }
}

/// A LUID as `(LowPart, HighPart)`; `None` is the OS default adapter.
type AdapterKey = Option<(u32, i32)>;

/// One kind of measurement per adapter, kept for the process once it has answered. An unanswered
/// one is asked again after [`RETRY_AFTER`].
struct Measured(Mutex<Vec<(AdapterKey, Option<Levels>, Instant)>>);

impl Measured {
    const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    /// The answer for `adapter` at `now`, from `measure` where none is kept.
    fn ask_at(
        &self,
        now: Instant,
        adapter: Option<LUID>,
        measure: impl FnOnce() -> Option<Levels>,
    ) -> Option<Levels> {
        let key: AdapterKey = adapter.map(|l| (l.LowPart, l.HighPart));
        // Held across the measurement, so a second session waits for the first one's answer.
        let mut seen = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let kept = seen.iter().position(|(k, ..)| *k == key);
        if let Some((_, levels, at)) = kept.map(|i| seen[i]) {
            if levels.is_some() || now.saturating_duration_since(at) < RETRY_AFTER {
                return levels;
            }
        }
        let levels = measure();
        match kept {
            Some(i) => seen[i] = (key, levels, now),
            None => seen.push((key, levels, now)),
        }
        levels
    }
}

/// `true` when AMF's RGB conversion on `adapter_luid` writes full range. Unanswered — no AMF, no
/// decoder, no answer in [`BUDGET`] — is `false`: studio shows right on every GPU, full only
/// where it was seen.
pub fn rgb_writes_full_range(adapter_luid: Option<LUID>) -> bool {
    static SEEN: Measured = Measured::new();
    SEEN.ask_at(Instant::now(), adapter_luid, || {
        bounded("8-bit desktop", BUDGET, move || measure(adapter_luid))
    })
    .is_some_and(Levels::full_range)
}

/// `true` when AMF's conversion of an FP16 desktop on `adapter_luid` writes studio range when
/// told to. Unanswered is `false`: the encoder then takes a P010 our converter wrote.
pub(crate) fn fp16_writes_studio(adapter_luid: Option<LUID>) -> bool {
    static SEEN: Measured = Measured::new();
    SEEN.ask_at(Instant::now(), adapter_luid, || {
        bounded("HDR desktop at studio range", FP16_BUDGET, move || {
            measure_fp16(adapter_luid, false)
        })
    })
    .is_some_and(Levels::studio_range)
}

/// `measure` on its own thread, logged: the H.264 decoder needs the multithreaded apartment,
/// which a caller's thread may already have refused, and a stuck driver gives up only the
/// thread. `input` names the conversion measured.
fn bounded(
    input: &'static str,
    budget: Duration,
    measure: impl FnOnce() -> Result<Levels> + Send + 'static,
) -> Option<Levels> {
    let (tx, rx) = std::sync::mpsc::channel();
    let answer = std::thread::Builder::new()
        .name("pf-amf-range".into())
        .spawn(move || {
            let _ = tx.send(measure());
        })
        .context("spawn the range probe")
        .and_then(|_| {
            rx.recv_timeout(budget)
                .map_err(|_| anyhow!("no answer within {budget:?}"))?
        });
    match answer {
        Ok(l) => {
            tracing::info!(
                input,
                black = l.black,
                white = l.white,
                full_range = l.full_range(),
                studio_range = l.studio_range(),
                "AMF colour conversion range measured on the render GPU"
            );
            Some(l)
        }
        Err(e) => {
            tracing::warn!(
                input,
                error = %format!("{e:#}"),
                "AMF colour conversion range not measured — it counts as wrong until it is"
            );
            None
        }
    }
}

/// Encode the probe picture through AMF as a session does on BGRA at full range, decode it back
/// and read the middle of each half.
pub fn measure(adapter_luid: Option<LUID>) -> Result<Levels> {
    let device = pf_frame::dxgi::probe_device(adapter_luid, Default::default())
        .ok_or_else(|| anyhow!("no D3D11 device on the render adapter"))?;
    let texture = bars_texture(&device)?;
    let mut enc = AmfEncoder::open(
        Codec::H264,
        PixelFormat::Bgra,
        W,
        H,
        30,
        2_000_000,
        8,
        ChromaFormat::Yuv420,
        false,
        adapter_luid,
    )?;
    let first = first_unit(&mut enc, &device, &texture, PixelFormat::Bgra)?;
    Ok(levels(&decode_h264_luma(&first)?))
}

/// [`measure`] as an HDR session does on FP16, HEVC Main10 at `full_range`. White is the
/// 10000 nits PQ ends at.
pub(crate) fn measure_fp16(adapter_luid: Option<LUID>, full_range: bool) -> Result<Levels> {
    let device = pf_frame::dxgi::probe_device(adapter_luid, D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
        .ok_or_else(|| anyhow!("no D3D11 device on the render adapter"))?;
    // Little-endian half floats: 0.0, 125.0 (10000 nits of scRGB) and an alpha of 1.0.
    let (white, one) = ([0xD0, 0x57], [0x00, 0x3C]);
    let texture = halves_texture(
        &device,
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        [[0; 2], [0; 2], [0; 2], one].as_flattened(),
        [white, white, white, one].as_flattened(),
    )?;
    let mut enc = AmfEncoder::open(
        Codec::H265,
        PixelFormat::RgbaF16,
        W,
        H,
        30,
        2_000_000,
        10,
        ChromaFormat::Yuv420,
        true,
        adapter_luid,
    )?;
    enc.set_full_range(full_range);
    let first = first_unit(&mut enc, &device, &texture, PixelFormat::RgbaF16)?;
    Ok(levels(&decode_main10_luma(&device, &first, W, H)?))
}

/// The first access unit `enc` makes of `texture`.
fn first_unit(
    enc: &mut AmfEncoder,
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    format: PixelFormat,
) -> Result<Vec<u8>> {
    let mut aus = Vec::new();
    for pts in 1..=2 {
        enc.submit(&CapturedFrame {
            provenance: Default::default(),
            width: W,
            height: H,
            pts_ns: pts,
            format,
            payload: FramePayload::D3d11(pf_frame::dxgi::D3d11Frame {
                texture: texture.clone(),
                device: device.clone(),
                pyro: None,
            }),
            cursor: None,
        })?;
        aus.extend(enc.poll()?);
    }
    enc.flush()?;
    while let Some(au) = enc.poll()? {
        aus.push(au);
    }
    let first = aus.into_iter().next();
    Ok(first.context("AMF returned no access unit")?.data)
}

/// The middle of each half of a decoded probe picture.
fn levels(luma: &[u8]) -> Levels {
    Levels {
        black: patch(luma, W / 4, H / 2),
        white: patch(luma, 3 * W / 4, H / 2),
    }
}

/// The probe picture as a BGRA texture on `device`.
pub(crate) fn bars_texture(device: &ID3D11Device) -> Result<ID3D11Texture2D> {
    halves_texture(
        device,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        &[0, 0, 0, 255],
        &[255, 255, 255, 255],
    )
}

/// A `W`×`H` texture of `format`: the pixel `left` on the left half, `right` on the right.
fn halves_texture(
    device: &ID3D11Device,
    format: DXGI_FORMAT,
    left: &[u8],
    right: &[u8],
) -> Result<ID3D11Texture2D> {
    let half = W as usize / 2;
    let px = [left.repeat(half), right.repeat(half)]
        .concat()
        .repeat(H as usize);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: W,
        Height: H,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: px.as_ptr().cast(),
        SysMemPitch: W * left.len() as u32,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    // SAFETY: `desc` and `init` are fully initialised locals and `px` outlives the call, which
    // copies the pixels in.
    unsafe { device.CreateTexture2D(&desc, Some(&init), Some(&mut texture)) }
        .context("CreateTexture2D (range probe)")?;
    texture.ok_or_else(|| anyhow!("CreateTexture2D returned no texture"))
}

/// Mean of the 16×16 luma block centred on (`cx`, `cy`).
pub(crate) fn patch(luma: &[u8], cx: u32, cy: u32) -> u8 {
    let sum: u32 = (cy - 8..cy + 8)
        .flat_map(|y| (cx - 8..cx + 8).map(move |x| u32::from(luma[(y * W + x) as usize])))
        .sum();
    (sum / 256) as u8
}

/// One H.264 IDR through Windows' software H.264 decoder: its luma plane, `W`×`H`.
pub(crate) fn decode_h264_luma(au: &[u8]) -> Result<Vec<u8>> {
    mf_startup()?;
    com_init_mta();
    // SAFETY: every MF object here is owned by this function and used on this thread. Locked
    // buffer pointers are written or read only within the length the buffer reports, and
    // `MFT_OUTPUT_DATA_BUFFER`'s `ManuallyDrop` members are reclaimed with `take` on every path.
    unsafe {
        let mft: IMFTransform =
            CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)
                .context("create the Windows H.264 decoder")?;
        let input = MFCreateMediaType()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        input.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(W) << 32) | u64::from(H))?;
        mft.SetInputType(0, &input, 0)
            .context("decoder input type")?;
        set_nv12_output(&mft)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        let len = u32::try_from(au.len()).context("access unit size")?;
        let buffer = MFCreateMemoryBuffer(len)?;
        let mut p = std::ptr::null_mut();
        buffer.Lock(&mut p, None, None)?;
        std::ptr::copy_nonoverlapping(au.as_ptr(), p, au.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(len)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(0)?;
        mft.ProcessInput(0, &sample, 0).context("decoder input")?;
        mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        // A format change comes first, then the picture.
        for _ in 0..4 {
            let info = mft.GetOutputStreamInfo(0)?;
            let provides = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            let ours = if provides {
                None
            } else {
                let out = MFCreateMemoryBuffer(info.cbSize.max(W * H * 3 / 2))?;
                let s = MFCreateSample()?;
                s.AddBuffer(&out)?;
                Some(s)
            };
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(ours),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let call = mft.ProcessOutput(0, &mut out, &mut status);
            let picture: Option<IMFSample> = ManuallyDrop::take(&mut out[0].pSample);
            let _events = ManuallyDrop::take(&mut out[0].pEvents);
            match call {
                Ok(()) => {
                    let picture =
                        picture.ok_or_else(|| anyhow!("the decoder returned no sample"))?;
                    return luma_of(&mft, &picture);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => set_nv12_output(&mft)?,
                Err(e) => return Err(e).context("decoder output"),
            }
        }
        bail!("the decoder returned no picture")
    }
}

/// Pick the decoder's NV12 output type.
///
/// # Safety
/// `mft` is a live transform owned by the calling thread.
unsafe fn set_nv12_output(mft: &IMFTransform) -> Result<()> {
    for i in 0.. {
        // SAFETY: the caller's contract; the type is owned here and handed back to the MFT.
        let t = unsafe { mft.GetOutputAvailableType(0, i) }.context("decoder output types")?;
        // SAFETY: an attribute read on a live media type.
        if unsafe { t.GetGUID(&MF_MT_SUBTYPE) }? == MFVideoFormat_NV12 {
            // SAFETY: as above.
            return unsafe { mft.SetOutputType(0, &t, 0) }.context("decoder NV12 output");
        }
    }
    unreachable!("the range ends only with an error")
}

/// The luma plane of a decoded NV12 sample, `W`×`H`, at the output type's stride.
///
/// # Safety
/// `mft` and `picture` are live and owned by the calling thread.
unsafe fn luma_of(mft: &IMFTransform, picture: &IMFSample) -> Result<Vec<u8>> {
    // SAFETY: the caller's contract. The locked pointer is read only inside the length the
    // same call reported, and the buffer is unlocked before it drops.
    unsafe {
        let stride = mft
            .GetOutputCurrentType(0)
            .and_then(|t| t.GetUINT32(&MF_MT_DEFAULT_STRIDE))
            .map_or(W, |s| s as i32 as u32);
        let buffer = picture.ConvertToContiguousBuffer()?;
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut p, None, Some(&mut len))?;
        let need = (stride * (H - 1) + W) as usize;
        let luma = if p.is_null() || (len as usize) < need || stride < W {
            None
        } else {
            let all = std::slice::from_raw_parts(p, len as usize);
            Some(
                (0..H)
                    .flat_map(|y| all[(y * stride) as usize..(y * stride + W) as usize].iter())
                    .copied()
                    .collect::<Vec<u8>>(),
            )
        };
        let _ = buffer.Unlock();
        luma.ok_or_else(|| anyhow!("decoded picture is {len} bytes at stride {stride}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_tell_studio_from_full_and_from_neither() {
        let read = |black, white| {
            let l = Levels { black, white };
            (l.full_range(), l.studio_range())
        };
        assert_eq!(read(1, 254), (true, false));
        assert_eq!(read(16, 234), (false, true));
        // Studio applied twice, then full samples squeezed at one end only.
        assert_eq!(read(30, 218), (false, false));
        assert_eq!(read(16, 254), (false, false));
    }

    /// An answer is kept for good, a miss only for [`RETRY_AFTER`], each for its own adapter.
    #[test]
    fn a_missed_measurement_is_asked_again_and_an_answered_one_is_not() {
        let cell = Measured::new();
        let start = Instant::now();
        let answer = Levels {
            black: 1,
            white: 254,
        };
        let unasked = || -> Option<Levels> { panic!("asked again") };
        assert_eq!(cell.ask_at(start, None, || None), None);
        assert_eq!(cell.ask_at(start, None, unasked), None);
        let other = Some(LUID {
            LowPart: 7,
            HighPart: 0,
        });
        assert_eq!(cell.ask_at(start, other, || Some(answer)), Some(answer));
        let later = start + RETRY_AFTER;
        assert_eq!(cell.ask_at(later, None, || Some(answer)), Some(answer));
        for adapter in [None, other] {
            assert_eq!(
                cell.ask_at(later + RETRY_AFTER, adapter, unasked),
                Some(answer)
            );
        }
    }
}
