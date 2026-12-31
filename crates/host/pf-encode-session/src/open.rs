//! Opening a backend for one `SET_ENCODE`: [`open_backend`] is one `open` per
//! [`OpenSpec::backend`], [`open_listed`] walks the request's preference list and answers with
//! the wire reply. The thread that calls them, and where its frames come from, is each side's.
//!
//! PyroWave's private Vulkan instance goes through the box's implicit layers unless the
//! process's environment switches them off first
//! ([`pf_driver_proto::encode::VULKAN_LAYER_SWITCHES`]).

use pf_driver_proto::encode::{
    self as wire, EncoderCapsWire, SetEncodeReply, SetEncodeRequest, backend,
};
use pf_encode_win::{ChromaFormat, Codec, Encoder, EncoderApi, EncoderCaps, MinQp};
use pf_frame::HdrMeta;
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::Interface;

use crate::Fail;
use crate::targets::{InputKind, pixel_format};

pub use pf_driver_proto::encode::backend::NAMES as BACKEND_NAMES;

/// A development knob by name, read per open: the driver answers from the machine
/// environment, the capture worker from its own.
pub type Knob<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The adapter a session's device sits on. NVENC, AMF, QSV and Media Foundation open by its
/// LUID; PyroWave reads the device itself.
#[derive(Clone, Copy, Debug)]
pub struct AdapterId {
    pub luid: LUID,
    pub vendor_id: u32,
    pub device_id: u32,
}

impl AdapterId {
    /// Read the adapter behind `device` once.
    pub fn of(device: &ID3D11Device) -> Option<Self> {
        // SAFETY: plain queries on a live device; each result is checked before use.
        let desc = unsafe {
            device
                .cast::<IDXGIDevice>()
                .ok()?
                .GetAdapter()
                .ok()?
                .GetDesc()
                .ok()?
        };
        Some(Self {
            luid: desc.AdapterLuid,
            vendor_id: desc.VendorId,
            device_id: desc.DeviceId,
        })
    }
}

/// A failed `SET_ENCODE` as the wire reply: `status` from the session's domain, the stage tag
/// in `name`.
pub fn fail_reply(status: u32, (error, name): Fail) -> SetEncodeReply {
    let mut reply = SetEncodeReply {
        status,
        error,
        ..bytemuck::Zeroable::zeroed()
    };
    let n = name.len().min(32);
    reply.name[..n].copy_from_slice(&name.as_bytes()[..n]);
    reply
}

/// `pf_frame::HdrMeta` from its 28 `repr(C)` bytes. All zero is the host's `None`: no mastering
/// volume, never a 0-nit one.
pub fn hdr_meta(bytes: &[u8; 28]) -> Option<HdrMeta> {
    if bytes.iter().all(|&b| b == 0) {
        return None;
    }
    Some(bytemuck::pod_read_unaligned(bytes))
}

/// The request's `open` spec for backend `backend` of its list. The input comes from
/// [`InputKind::choose`], so a 4:4:4 session gets an input that carries it (or a backend whose
/// own caps already say 4:2:0) — never a P010 pick under a reply promising full chroma.
/// The slice count passes through as the client asked.
pub fn spec_for(req: &SetEncodeRequest, backend: u32, knob: Knob<'_>) -> Result<OpenSpec, Fail> {
    let (hdr, chroma444) = (req.hdr == 1, req.chroma == 1);
    // 10-bit SDR (depth 10, HDR off) picks a BT.709 P010 input on AMF and QSV; `choose`
    // ignores it elsewhere.
    let ten_bit = req.bit_depth >= 10;
    let sdr_fp16 = req.flags & wire::SET_ENCODE_FLAG_SDR_FP16 != 0;
    // `None`: this backend reads no FP16 SDR desktop, so it never opens on one.
    let chosen =
        InputKind::choose(backend, hdr, ten_bit, chroma444, sdr_fp16).ok_or((-4, "fp16"))?;
    // `PFVD_AMF_NV12` (read per open) skips AMF's own colour conversion and opens on the YUV
    // this side converts: the A/B for an encoder whose conversion looks or runs worse.
    let kind = match chosen.fallback(backend) {
        Some(second) if backend == backend::AMF && knob("PFVD_AMF_NV12").is_some() => second,
        _ => chosen,
    };
    Ok(OpenSpec {
        backend,
        codec: codec_from_wire(req.codec).ok_or((-4, "codec"))?,
        kind,
        width: req.width,
        height: req.height,
        fps: req.fps.max(1),
        bitrate_bps: u64::from(req.bitrate_kbps) * 1000,
        bit_depth: if req.bit_depth >= 10 { 10 } else { 8 },
        chroma: if chroma444 {
            ChromaFormat::Yuv444
        } else {
            ChromaFormat::Yuv420
        },
        slices: req.slices,
        single_reference: req.flags & wire::SET_ENCODE_FLAG_SINGLE_REFERENCE != 0,
        min_qp: MinQp::from_wire(req.knobs.min_qp),
        full_range: req.flags & wire::SET_ENCODE_FLAG_STUDIO_RANGE == 0,
        hdr_meta: hdr.then(|| hdr_meta(&req.hdr_meta)).flatten(),
    })
}

fn caps_wire(c: EncoderCaps) -> EncoderCapsWire {
    EncoderCapsWire {
        supports_rfi: u32::from(c.supports_rfi),
        chroma_444: u32::from(c.chroma_444),
        intra_refresh: u32::from(c.intra_refresh),
        intra_refresh_recovery: u32::from(c.intra_refresh_recovery),
        intra_refresh_period: c.intra_refresh_period,
        blends_cursor: u32::from(c.blends_cursor),
    }
}

/// Each vendor's own backend and its PCI vendor id: NVIDIA, AMD, Intel.
const OWN_BACKENDS: [(u32, u32); 3] = [
    (backend::NVENC, 0x10DE),
    (backend::AMF, 0x1002),
    (backend::QSV, 0x8086),
];

/// The backends to try on an adapter of `vendor_id`, for the `listed` ones. A vendor's backend
/// opens on that vendor's cards alone, and a monitor can move to another card after the host
/// wrote its list: another vendor's backend gives its place to the adapter's own, or drops out
/// where the vendor has none.
fn backends_on(listed: &[u32], vendor_id: u32) -> Vec<u32> {
    let own = OWN_BACKENDS.iter().find(|(_, v)| *v == vendor_id);
    let mut tried = Vec::new();
    for &backend in listed.iter().take_while(|&&b| b != 0) {
        let foreign = OWN_BACKENDS
            .iter()
            .any(|&(b, v)| b == backend && v != vendor_id);
        let fit = if foreign {
            own.map(|&(b, _)| b)
        } else {
            Some(backend)
        };
        tried.extend(fit.filter(|b| !tried.contains(b)));
    }
    tried
}

/// Walk the request's backend list in order, as [`backends_on`] fits it to `adapter`; the first
/// that opens wins. A backend that refuses its input is tried down its [`InputKind::fallback`]
/// chain before the next one.
/// `Err` is the last failure as the wire reply — no silent fallback past the list.
/// `open_backend` returns a backend with its session open, so `reply.caps` describes the live
/// encoder rather than its defaults — the host reads those caps once.
pub fn open_listed(
    req: &SetEncodeRequest,
    adapter: &AdapterId,
    device: &ID3D11Device,
    knob: Knob<'_>,
) -> Result<(Box<dyn Encoder>, OpenSpec, SetEncodeReply), SetEncodeReply> {
    let mut last: Fail = (-1, "nobackend");
    for backend in backends_on(&req.backends, adapter.vendor_id) {
        let first = match spec_for(req, backend, knob) {
            Ok(s) => s,
            Err(f) => {
                last = f;
                continue;
            }
        };
        let ladder = std::iter::successors(Some(first), |s| {
            s.kind.fallback(backend).map(|kind| OpenSpec { kind, ..*s })
        });
        for spec in ladder {
            match open_backend(&spec, adapter, device, knob) {
                Ok(mut enc) => {
                    if req.wire_chunk_bytes != 0 {
                        enc.set_wire_chunking(req.wire_chunk_bytes as usize);
                    }
                    let applied = enc.applied_bitrate_bps().unwrap_or(spec.bitrate_bps);
                    let mut reply = fail_reply(
                        wire::SET_ENCODE_OK,
                        (0, BACKEND_NAMES[backend as usize - 1]),
                    );
                    reply.backend_opened = backend;
                    reply.caps = caps_wire(enc.caps());
                    reply.applied_bitrate_kbps = (applied / 1000) as u32;
                    return Ok((enc, spec, reply));
                }
                Err(f) => last = f,
            }
        }
    }
    Err(fail_reply(wire::SET_ENCODE_NO_BACKEND, last))
}

/// Everything one backend `open` takes, in the backends' own vocabulary.
#[derive(Clone, Copy, Debug)]
pub struct OpenSpec {
    /// 1 NVENC, 2 AMF, 3 QSV, 4 PyroWave, 5 Media Foundation.
    pub backend: u32,
    pub codec: Codec,
    pub kind: InputKind,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u64,
    pub bit_depth: u8,
    pub chroma: ChromaFormat,
    /// H.264/HEVC slices per frame the client takes; `0` and `1` are single-slice. Every backend
    /// but PyroWave is asked for this count, and the encoder sets the final one.
    pub slices: u32,
    /// [`wire::SET_ENCODE_FLAG_SINGLE_REFERENCE`]: NVENC, AMF and QSV keep one reference picture.
    pub single_reference: bool,
    /// The session's minimum QP; the backend that opens takes its own number from it.
    pub min_qp: MinQp,
    /// The range the host advertised: full, or studio under
    /// [`wire::SET_ENCODE_FLAG_STUDIO_RANGE`]. Every backend but PyroWave and every converter
    /// on this side follow it.
    pub full_range: bool,
    /// The display's mastering volume. `None` outside HDR.
    pub hdr_meta: Option<HdrMeta>,
}

/// A [`wire::codec`] id as the backends name the codec.
pub fn codec_from_wire(codec: u32) -> Option<Codec> {
    Some(match codec {
        wire::codec::H264 => Codec::H264,
        wire::codec::HEVC => Codec::H265,
        wire::codec::AV1 => Codec::Av1,
        wire::codec::PYROWAVE => Codec::PyroWave,
        _ => return None,
    })
}

/// The depth of the planes [`Targets`](crate::targets::Targets) makes for PyroWave: 16-bit
/// codes for HDR and for SDR from an FP16 desktop. A 10-bit session of an 8-bit desktop gets
/// 8-bit planes.
#[cfg(any(feature = "pyrowave", test))]
fn plane_depth(kind: InputKind) -> u8 {
    if pixel_format(kind) == pf_frame::PixelFormat::P010 {
        10
    } else {
        8
    }
}

/// One backend open on `adapter`, signalling the range of `spec`. `Err` carries the stage tag;
/// the backend's message is logged.
/// `device` is the one the source's frames carry: every backend opens on it here, so a refusal
/// reaches the caller's list and the caps read describes the hardware. NVENC, AMF and QSV get the
/// HDR metadata first: a session takes some of it only when it is created.
pub fn open_backend(
    spec: &OpenSpec,
    adapter: &AdapterId,
    device: &ID3D11Device,
    knob: Knob<'_>,
) -> Result<Box<dyn Encoder>, Fail> {
    // NVENC is the only arm that reads a knob.
    #[cfg(not(feature = "nvenc"))]
    let _ = knob;
    let (w, h, fps, bps) = (spec.width, spec.height, spec.fps, spec.bitrate_bps);
    let (depth, chroma) = (spec.bit_depth, spec.chroma);
    let format = pixel_format(spec.kind);
    // P010 serves both HDR and 10-bit SDR; the kind is the only thing that tells them apart, so
    // the backend's colour signalling follows it, not the (identical) P010 pixel label.
    let hdr = matches!(
        spec.kind,
        InputKind::P010 | InputKind::Rgb10 | InputKind::Fp16 | InputKind::Planar { hdr: true, .. }
    );
    let luid = Some(adapter.luid);
    let min_qp = |api| (spec.min_qp).limit(api, adapter.vendor_id, spec.codec, depth, hdr);
    // NVENC, QSV and PyroWave are x86-64 only: a side built without their feature refuses
    // their ids here and the host falls through to Media Foundation.
    let opened: anyhow::Result<Box<dyn Encoder>> = match spec.backend {
        #[cfg(feature = "nvenc")]
        backend::NVENC => pf_encode_win::nvenc::NvencD3d11Encoder::open(
            spec.codec,
            format,
            w,
            h,
            fps,
            bps,
            depth,
            chroma,
            spec.slices,
            luid,
        )
        .and_then(|mut e| {
            // The drive loop parks on handles, so the session opens async and hands its
            // completion events out through `ready_event` — no retrieve thread, no sampling.
            // `PFVD_NVENC_EVENTS=0` (read per open) falls back to the sync session and the
            // loop's bounded-poll arm: the A/B for a GPU whose async encode retires slower
            // than its sync one.
            e.use_completion_events(knob("PFVD_NVENC_EVENTS").as_deref() != Some("0"));
            e.set_full_range(spec.full_range);
            e.set_single_reference(spec.single_reference);
            e.set_min_qp(spec.min_qp);
            e.set_hdr_meta(spec.hdr_meta);
            // All three of these defer their session to the first frame, and the host reads the
            // caps in our reply once per session: open it here or it caches the defaults.
            e.prepare_d3d11(device, format, w, h)?;
            Ok(Box::new(e) as Box<dyn Encoder>)
        }),
        backend::AMF => pf_encode_win::amf::AmfEncoder::open(
            spec.codec, format, w, h, fps, bps, depth, chroma, hdr, luid,
        )
        .and_then(|mut e| {
            e.set_full_range(spec.full_range);
            e.set_slices(spec.slices);
            e.set_single_reference(spec.single_reference);
            e.set_min_qp(min_qp(EncoderApi::Amf));
            e.set_hdr_meta(spec.hdr_meta);
            e.prepare(device)?;
            Ok(Box::new(e) as Box<dyn Encoder>)
        }),
        #[cfg(feature = "qsv")]
        backend::QSV => pf_encode_win::qsv::QsvEncoder::open(
            spec.codec, format, w, h, fps, bps, depth, chroma, hdr, luid,
        )
        .and_then(|mut e| {
            e.set_full_range(spec.full_range);
            e.set_slices(spec.slices);
            e.set_single_reference(spec.single_reference);
            e.set_min_qp(min_qp(EncoderApi::Qsv));
            e.set_hdr_meta(spec.hdr_meta);
            e.prepare(device)?;
            Ok(Box::new(e) as Box<dyn Encoder>)
        }),
        #[cfg(feature = "pyrowave")]
        backend::PYROWAVE => {
            // The process environment carries `VULKAN_LAYER_SWITCHES` (module doc).
            pf_encode_win::pyrowave::PyroWaveEncoder::open(
                device,
                w,
                h,
                fps,
                bps,
                chroma,
                plane_depth(spec.kind),
                hdr,
            )
            .map(|e| Box::new(e) as Box<dyn Encoder>)
        }
        backend::MEDIA_FOUNDATION => pf_encode_win::mf::MfEncoder::open(
            spec.codec, format, w, h, fps, bps, depth, chroma, luid,
        )
        .and_then(|mut e| {
            e.set_full_range(spec.full_range);
            e.set_slices(spec.slices);
            e.set_min_qp(min_qp(EncoderApi::MediaFoundation));
            e.prepare(device)?;
            Ok(Box::new(e) as Box<dyn Encoder>)
        }),
        _ => return Err((-1, "backend")),
    };
    opened.map_err(|e| {
        tracing::warn!("encode: backend {} open failed: {e:#}", spec.backend);
        (-1, "open")
    })
}

pub fn qpc_now() -> u64 {
    let mut qpc = 0i64;
    // SAFETY: plain FFI; `qpc` is a valid local out-param.
    let _ = unsafe { QueryPerformanceCounter(&mut qpc) };
    qpc as u64
}

pub fn qpc_frequency() -> u64 {
    let mut hz = 0i64;
    // SAFETY: plain FFI; `hz` is a valid local out-param.
    let _ = unsafe { QueryPerformanceFrequency(&mut hz) };
    (hz as u64).max(1)
}

pub fn qpc_to_ns(qpc: u64, hz: u64) -> u64 {
    (u128::from(qpc) * 1_000_000_000 / u128::from(hz)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::Targets;
    use bytemuck::Zeroable;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11DeviceContext,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R16_UNORM,
        DXGI_FORMAT_R16G16_UNORM,
    };

    /// The adapter's own backend takes the place of another vendor's; Media Foundation and
    /// PyroWave open on any card and keep theirs, and a fitting list is untouched.
    #[test]
    fn another_vendors_backend_gives_way_to_the_adapters_own() {
        use backend::{AMF, MEDIA_FOUNDATION as MF, NVENC, PYROWAVE, QSV};
        const QUALCOMM: u32 = 0x4D4F_4351;
        for (listed, vendor, want) in [
            ([NVENC, MF, 0, 0], 0x10DE, vec![NVENC, MF]),
            ([NVENC, MF, 0, 0], 0x8086, vec![QSV, MF]),
            ([QSV, 0, 0, 0], 0x1002, vec![AMF]),
            ([NVENC, AMF, 0, 0], 0x1002, vec![AMF]),
            ([AMF, MF, 0, 0], QUALCOMM, vec![MF]),
            ([PYROWAVE, 0, 0, 0], QUALCOMM, vec![PYROWAVE]),
            ([MF, 0, 0, 0], 0x10DE, vec![MF]),
        ] {
            assert_eq!(
                backends_on(&listed, vendor),
                want,
                "{listed:?} on {vendor:#x}"
            );
        }
    }

    /// The request's slice count reaches the spec the backend opens with.
    #[test]
    fn the_spec_takes_the_request_slices() {
        for slices in [0, 1, 8] {
            let req = SetEncodeRequest {
                codec: wire::codec::HEVC,
                bit_depth: 8,
                width: 1920,
                height: 1080,
                fps: 60,
                slices,
                ..SetEncodeRequest::zeroed()
            };
            let spec = spec_for(&req, backend::NVENC, &|_| None).expect("an NVENC spec");
            assert_eq!(spec.slices, slices);
        }
    }

    /// The one-reference flag reaches the spec, and no other flag sets it.
    #[test]
    fn the_spec_takes_the_reference_limit() {
        for (flags, single) in [
            (0, false),
            (wire::SET_ENCODE_FLAG_STUDIO_RANGE, false),
            (wire::SET_ENCODE_FLAG_SINGLE_REFERENCE, true),
        ] {
            let req = SetEncodeRequest {
                codec: wire::codec::H264,
                bit_depth: 8,
                width: 1920,
                height: 1080,
                fps: 60,
                flags,
                ..SetEncodeRequest::zeroed()
            };
            let spec = spec_for(&req, backend::NVENC, &|_| None).expect("an NVENC spec");
            assert_eq!(spec.single_reference, single, "flags {flags}");
        }
    }

    /// The request's minimum QP reaches the spec, and a host that sends none sets none.
    #[test]
    fn the_spec_takes_the_minimum_qp() {
        for (sent, want) in [(0, MinQp::Off), (18, MinQp::At(18)), (255, MinQp::Auto)] {
            let mut req = SetEncodeRequest {
                codec: wire::codec::HEVC,
                bit_depth: 8,
                width: 1920,
                height: 1080,
                fps: 60,
                ..SetEncodeRequest::zeroed()
            };
            req.knobs.min_qp = sent;
            let spec = spec_for(&req, backend::NVENC, &|_| None).expect("an NVENC spec");
            assert_eq!(spec.min_qp, want);
        }
    }

    /// An HDR request's metadata reaches the spec the backend opens with. An SDR request's
    /// bytes are not read, and all zero is no metadata.
    #[test]
    fn the_spec_takes_the_hdr_metadata() {
        let meta = HdrMeta {
            max_cll: 1000,
            ..HdrMeta::default()
        };
        for (hdr, sent, want) in [
            (1, Some(meta), Some(meta)),
            (1, None, None),
            (0, Some(meta), None),
        ] {
            let mut req = SetEncodeRequest {
                codec: wire::codec::HEVC,
                bit_depth: 10,
                hdr,
                width: 1920,
                height: 1080,
                fps: 60,
                ..SetEncodeRequest::zeroed()
            };
            if let Some(m) = sent {
                req.hdr_meta.copy_from_slice(bytemuck::bytes_of(&m));
            }
            let spec = spec_for(&req, backend::AMF, &|_| None).expect("an AMF spec");
            assert_eq!(spec.hdr_meta, want, "hdr {hdr}, sent {sent:?}");
        }
    }

    /// The studio flag reaches the spec; an older host that sends none gets full range.
    #[test]
    fn the_spec_takes_the_advertised_range() {
        for (flags, full) in [(0, true), (wire::SET_ENCODE_FLAG_STUDIO_RANGE, false)] {
            let req = SetEncodeRequest {
                codec: wire::codec::H264,
                bit_depth: 8,
                width: 1920,
                height: 1080,
                fps: 60,
                flags,
                ..SetEncodeRequest::zeroed()
            };
            let spec = spec_for(&req, backend::AMF, &|_| None).expect("an AMF spec");
            assert_eq!(spec.full_range, full, "flags {flags}");
        }
    }

    /// An MFT that refuses the size is a refused open, not an "opened" encoder that fails every
    /// submit.
    #[test]
    #[ignore = "needs a hardware Media Foundation encoder"]
    fn a_media_foundation_refusal_is_no_backend() {
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
        };
        let mut device = None;
        // SAFETY: plain device creation; the out-param is a live local checked below.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        }
        .expect("a GPU");
        let device = device.expect("device");
        let adapter = AdapterId::of(&device).expect("adapter");
        let open = |width, height| {
            let req = SetEncodeRequest {
                codec: wire::codec::H264,
                bit_depth: 8,
                width,
                height,
                fps: 60,
                bitrate_kbps: 20_000,
                backends: [backend::MEDIA_FOUNDATION, 0, 0, 0],
                ..SetEncodeRequest::zeroed()
            };
            open_listed(&req, &adapter, &device, &|_| None).map(|_| ())
        };
        assert!(open(1280, 720).is_ok(), "the MFT takes 720p");
        let Err(reply) = open(16_384, 16_384) else {
            panic!("the open answered before the MFT did");
        };
        assert_eq!(reply.status, wire::SET_ENCODE_NO_BACKEND);
    }

    /// PyroWave opens at the depth of the planes it is handed, whatever depth the session has.
    #[test]
    fn pyrowave_opens_at_the_depth_of_its_planes() {
        let (dev, ctx) = warp();
        for bits in 0..16u32 {
            let [hdr, ten_bit, fp16, chroma444] = [0, 1, 2, 3].map(|bit| bits >> bit & 1);
            let req = SetEncodeRequest {
                codec: wire::codec::PYROWAVE,
                bit_depth: if ten_bit == 1 { 10 } else { 8 },
                hdr,
                chroma: chroma444,
                flags: fp16 * wire::SET_ENCODE_FLAG_SDR_FP16,
                width: 256,
                height: 256,
                fps: 60,
                ..SetEncodeRequest::zeroed()
            };
            let spec = spec_for(&req, backend::PYROWAVE, &|_| None).expect("a PyroWave spec");
            let mut targets =
                Targets::new(spec.kind, &dev, &ctx, (256, 256), 1, true).expect("the planes");
            let frame = targets.frame(0, 0, None).expect("slot 0");
            let pf_frame::FramePayload::D3d11(frame) = &frame.payload else {
                panic!("a D3D11 frame")
            };
            let planes = [&frame.texture, &frame.pyro.as_ref().expect("CbCr").cbcr];
            let formats = planes.map(|plane| {
                let mut desc = Default::default();
                // SAFETY: a live texture and a live out-param.
                unsafe { plane.GetDesc(&mut desc) };
                desc.Format
            });
            let opened = match plane_depth(spec.kind) {
                10 => [DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM],
                _ => [DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM],
            };
            assert_eq!(
                formats, opened,
                "hdr {hdr}, ten_bit {ten_bit}, fp16 {fp16}, 4:4:4 {chroma444}"
            );
        }
    }

    /// Windows' software device, which every runner has.
    fn warp() -> (ID3D11Device, ID3D11DeviceContext) {
        let (mut dev, mut ctx) = (None, None);
        // SAFETY: plain device creation into live locals.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        }
        .expect("a WARP device");
        (dev.expect("device"), ctx.expect("context"))
    }
}
