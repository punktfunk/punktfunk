//! Gate probes for `design/intel-windows-zero-copy-conversion.md` §4, run by hand on an Intel
//! box. They print what the hardware did and write streams the rig decodes (`qsv-levels.py`).
//! The two `qsv_live_` tests hold what passed: profile, chroma, depth, signalling, and that the
//! texture is read in place.
//! `gate_slices_live` counts the slices the encoder cuts for each count asked.
//! `gate_clip_live` times encodes over a raw game clip and weighs each frame against its budget.
//!
//! `cargo test -p pf-encode-win --features qsv -- --ignored gate_ --nocapture --test-threads 1`
//!
//! The picture: eight bars in the top half, the same bars reversed below, a black band in the
//! last 16 rows. Bar 7 is a grey that steps per frame, so the decoded order shows; the seam
//! shows a vertical chroma shift, the band what the encoder made of rows past the texture.

use super::*;
use crate::convert::{HdrP010Converter, VideoConverter};
use pf_frame::d3d11_map::MappedSubresource;
use std::path::Path;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ,
    D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_P010,
    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R16G16_UNORM, DXGI_FORMAT_R16_UNORM,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4};

const FRAMES: u32 = 10;
const RT_SRV: u32 = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;

/// A device on the first Intel VPL adapter; `None` skips.
fn intel_device() -> Option<ID3D11Device> {
    let (_l, impls) = intel_loader().ok()?;
    let imp = impls.iter().find(|i| i.luid_valid)?;
    let luid = LUID {
        LowPart: u32::from_le_bytes(imp.luid[..4].try_into().ok()?),
        HighPart: i32::from_le_bytes(imp.luid[4..].try_into().ok()?),
    };
    // SAFETY: test-only COM on one thread; `EnumAdapterByLuid` gets the LUID the runtime
    // reported, and `D3D11CreateDevice` fills `device` only on success.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1().ok()?;
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(luid).ok()?;
        let mut device = None;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            Default::default(),
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .ok()?;
        device
    }
}

fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("pf_encode=debug,pf_encode_win=debug")
        .with_test_writer()
        .try_init();
}

/// ST 2084 PQ of `nits`, 0..1.
fn pq(nits: f64) -> f64 {
    let (m1, m2, c1, c2, c3) = (0.1593017578125, 78.84375, 0.8359375, 18.8515625, 18.6875);
    let y = (nits.max(0.0) / 10000.0).powf(m1);
    ((c1 + c2 * y) / (1.0 + c3 * y)).powf(m2)
}

/// SDR bars, 8-bit R'G'B'. `qsv-levels.py` holds the same tables.
fn bars_sdr(frame: u32) -> [[u32; 3]; 8] {
    let g = 16 + 24 * frame;
    [
        [255, 255, 255],
        [191, 191, 0],
        [0, 191, 191],
        [0, 191, 0],
        [191, 0, 191],
        [191, 0, 0],
        [0, 0, 191],
        [g, g, g],
    ]
}

/// HDR bars, 10-bit BT.2020 PQ R'G'B': greys at 20/80/320/1000 nits, then the primaries.
fn bars_hdr(frame: u32) -> [[u32; 3]; 8] {
    let c = |n: f64| (pq(n) * 1023.0).round() as u32;
    let g = 64 + 80 * frame;
    [
        [c(20.0); 3],
        [c(80.0); 3],
        [c(320.0); 3],
        [c(1000.0); 3],
        [600, 0, 0],
        [0, 600, 0],
        [0, 0, 600],
        [g, g, g],
    ]
}

/// FP16 scRGB bars (1.0 = 80 nits): the same greys, then the BT.709 primaries at 80 nits.
fn bars_scrgb(frame: u32) -> [[f32; 3]; 8] {
    let g = 0.125 * (frame + 1) as f32;
    [
        [0.25; 3],
        [1.0; 3],
        [4.0; 3],
        [12.5; 3],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        [g; 3],
    ]
}

/// f32 → f16 bits for zero and positive normal values, which is all the bars hold.
fn f16_bits(v: f32) -> u16 {
    if v == 0.0 {
        return 0;
    }
    let b = v.to_bits();
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    ((exp as u16) << 10) | ((b >> 13) & 0x3ff) as u16
}

/// BT.709 full-range 8-bit Y'CbCr of 8-bit R'G'B', as the video processor's NV12 carries it.
fn ycbcr709(rgb: [u32; 3]) -> [u32; 3] {
    let [r, g, b] = rgb.map(|c| c as f64 / 255.0);
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    [
        255.0 * y,
        128.0 + 255.0 * (b - y) / 1.8556,
        128.0 + 255.0 * (r - y) / 1.5748,
    ]
    .map(|v| v.round().clamp(0.0, 255.0) as u32)
}

/// BT.2020 non-constant-luminance full-range 10-bit Y'CbCr of 10-bit R'G'B'.
fn ycbcr2020(rgb: [u32; 3]) -> [u32; 3] {
    let [r, g, b] = rgb.map(|c| c as f64 / 1023.0);
    let y = 0.2627 * r + 0.6780 * g + 0.0593 * b;
    [
        1023.0 * y,
        512.0 + 1023.0 * (b - y) / 1.8814,
        512.0 + 1023.0 * (r - y) / 1.4746,
    ]
    .map(|v| v.round().clamp(0.0, 1023.0) as u32)
}

/// Which bar covers `(x, y)`; `None` in the black band.
fn bar_at(x: u32, y: u32, (w, h): (u32, u32)) -> Option<usize> {
    if y >= h - 16 {
        return None;
    }
    let k = ((x * 8) / w).min(7) as usize;
    Some(if y < h / 2 { k } else { 7 - k })
}

fn texture(
    device: &ID3D11Device,
    format: DXGI_FORMAT,
    (w, h): (u32, u32),
    bind: u32,
    init: Option<(&[u8], u32)>,
) -> ID3D11Texture2D {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let data = init.map(|(bytes, pitch)| D3D11_SUBRESOURCE_DATA {
        pSysMem: bytes.as_ptr().cast(),
        SysMemPitch: pitch,
        SysMemSlicePitch: 0,
    });
    let mut t = None;
    // SAFETY: a complete description; `data` points into `init`, which outlives the call.
    unsafe { device.CreateTexture2D(&desc, data.as_ref().map(|d| d as *const _), Some(&mut t)) }
        .expect("texture");
    t.expect("texture")
}

/// One frame of the picture in `format`.
fn picture(
    device: &ID3D11Device,
    format: PixelFormat,
    size: (u32, u32),
    frame: u32,
    bind: u32,
) -> ID3D11Texture2D {
    let (w, h) = size;
    let mut px: Vec<u8> = Vec::new();
    let (dxgi, pitch) = match format {
        PixelFormat::Bgra => {
            let b = bars_sdr(frame);
            for y in 0..h {
                for x in 0..w {
                    let [r, g, bl] = bar_at(x, y, size).map_or([0; 3], |k| b[k]);
                    px.extend([bl as u8, g as u8, r as u8, 255]);
                }
            }
            (DXGI_FORMAT_B8G8R8A8_UNORM, w * 4)
        }
        PixelFormat::RgbaF16 => {
            let b = bars_scrgb(frame);
            for y in 0..h {
                for x in 0..w {
                    let [r, g, bl] = bar_at(x, y, size).map_or([0.0; 3], |k| b[k]);
                    for c in [r, g, bl, 1.0] {
                        px.extend(f16_bits(c).to_le_bytes());
                    }
                }
            }
            (DXGI_FORMAT_R16G16B16A16_FLOAT, w * 8)
        }
        PixelFormat::Nv12 => {
            let b = bars_sdr(frame).map(ycbcr709);
            let black = ycbcr709([0; 3]);
            let at = |x, y| bar_at(x, y, size).map_or(black, |k| b[k]);
            for y in 0..h {
                for x in 0..w {
                    px.push(at(x, y)[0] as u8);
                }
            }
            for cy in 0..h / 2 {
                for cx in 0..w / 2 {
                    let [_, cb, cr] = at(cx * 2, cy * 2);
                    px.extend([cb as u8, cr as u8]);
                }
            }
            (DXGI_FORMAT_NV12, w)
        }
        PixelFormat::P010 => {
            let b = bars_hdr(frame).map(ycbcr2020);
            let black = ycbcr2020([0; 3]);
            let at = |x, y| bar_at(x, y, size).map_or(black, |k| b[k]);
            for y in 0..h {
                for x in 0..w {
                    px.extend(((at(x, y)[0] << 6) as u16).to_le_bytes());
                }
            }
            for cy in 0..h / 2 {
                for cx in 0..w / 2 {
                    let [_, cb, cr] = at(cx * 2, cy * 2);
                    px.extend(((cb << 6) as u16).to_le_bytes());
                    px.extend(((cr << 6) as u16).to_le_bytes());
                }
            }
            (DXGI_FORMAT_P010, w * 2)
        }
        _ => unreachable!("not a probed input"),
    };
    texture(device, dxgi, size, bind, Some((&px, pitch)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Feed {
    /// A copy into one of the runtime's surfaces, the path when our allocator is refused.
    Runtime,
    /// Our allocator, a copy into our ring at the coded size.
    Copy,
    /// Our allocator, the caller's texture where it lies.
    InPlace,
    /// In place with shader-resource binds only, as a swap-chain surface carries.
    Swapchain,
}

/// What a survey stream starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Src {
    /// Frames in this format, copied into the ring.
    Plain(PixelFormat),
    /// BGRA through the video processor into P010 under BT.709 (`EncodeInput::P010Sdr`), at
    /// full range (`true`) or studio.
    VpSdr10(bool),
}

/// Profile, chroma format idc, luma depth and colour from the first AU's SPS (H.264/HEVC) or
/// sequence header (AV1).
fn sps(
    codec: Codec,
    aus: &[EncodedFrame],
) -> Option<(u8, u8, u8, pf_bitstream::h264::ColourDescription)> {
    let first = &aus.first()?.data;
    match codec {
        Codec::H264 => pf_bitstream::h264::H264Planner::new()
            .plan_au(first)
            .ok()
            .map(|p| {
                let p = p.picture;
                let depth = p.bit_depth_luma_minus8 + 8;
                (p.profile_idc, p.chroma_format_idc, depth, p.colour)
            }),
        Codec::H265 => pf_bitstream::h265::H265Planner::new()
            .plan_au(first)
            .ok()
            .map(|p| {
                let p = p.picture;
                let depth = p.bit_depth_luma_minus8 + 8;
                (p.general_profile_idc, p.chroma_format_idc, depth, p.colour)
            }),
        Codec::Av1 => pf_bitstream::av1::sequence_info(first).map(|s| {
            let depth = match (s.high_bitdepth, s.twelve_bit) {
                (false, _) => 8,
                (true, false) => 10,
                (true, true) => 12,
            };
            let chroma = match (s.mono_chrome, s.subsampling_x, s.subsampling_y) {
                (true, _, _) => 0,
                (false, true, true) => 1,
                (false, true, false) => 2,
                (false, false, false) => 3,
                (false, false, true) => 4,
            };
            let colour = pf_bitstream::h264::ColourDescription {
                colour_primaries: s.color_primaries,
                transfer_characteristics: s.transfer_characteristics,
                matrix_coefficients: s.matrix_coefficients,
                video_full_range: s.full_range,
            };
            (s.profile, chroma, depth, colour)
        }),
        Codec::PyroWave => None,
    }
}

/// What one encode left: its AUs, and (allocator, textures with a `MemId`, copy-ring length).
type Encoded = (Vec<EncodedFrame>, Option<(bool, usize, usize)>);

/// Ten frames through a three-texture ring, as the driver's pool feeds it. Several `slices` also
/// retarget the bitrate halfway, whose Reset must take the count. `Err` names the step the
/// encoder refused.
fn encode(
    device: &ID3D11Device,
    codec: Codec,
    src: Src,
    size: (u32, u32),
    feed: Feed,
    slices: u32,
) -> std::result::Result<Encoded, String> {
    let (format, depth, hdr, full_range) = match src {
        Src::Plain(PixelFormat::P010) => (PixelFormat::P010, 10, true, true),
        Src::Plain(f) => (f, 8, false, true),
        Src::VpSdr10(full_range) => (PixelFormat::P010, 10, false, full_range),
    };
    let mut enc = QsvEncoder::open(
        codec,
        format,
        size.0,
        size.1,
        30,
        8_000_000,
        depth,
        ChromaFormat::Yuv420,
        hdr,
        None,
    )
    .map_err(|e| format!("open refused: {e:#}"))?;
    enc.set_full_range(full_range);
    enc.set_slices(slices);
    enc.runtime_surfaces = feed == Feed::Runtime;
    if matches!(feed, Feed::InPlace | Feed::Swapchain) {
        enc.set_input_ring_depth(2);
    }
    if hdr {
        enc.set_hdr_meta(Some(pf_frame::HdrMeta {
            display_primaries: [[13250, 34500], [7500, 3000], [34000, 16000]],
            white_point: [15635, 16450],
            max_display_mastering_luminance: 10_000_000,
            min_display_mastering_luminance: 500,
            max_cll: 1000,
            max_fall: 400,
        }));
    }
    enc.prepare(device)
        .map_err(|e| format!("Init refused: {e:#}"))?;
    let bind = if feed == Feed::Swapchain {
        D3D11_BIND_SHADER_RESOURCE.0 as u32
    } else {
        RT_SRV
    };
    let ring: Vec<_> = (0..3)
        .map(|_| picture(device, format, size, 0, bind))
        .collect();
    // SAFETY: the device is live on this thread.
    let ctx = unsafe { device.GetImmediateContext() }.expect("context");
    let vp = matches!(src, Src::VpSdr10(_)).then(|| {
        VideoConverter::new(device, &ctx, size.0, size.1, DXGI_FORMAT_P010, full_range).expect("VP")
    });
    let mut out: Vec<EncodedFrame> = Vec::new();
    for i in 0..FRAMES {
        if slices > 1 && i == FRAMES / 2 && !enc.reconfigure_bitrate(12_000_000) {
            return Err("bitrate retarget refused".into());
        }
        let slot = &ring[i as usize % ring.len()];
        // With depth 2 and three textures the slot's last frame is synced before it is written.
        match &vp {
            Some(vp) => {
                let bgra = picture(device, PixelFormat::Bgra, size, i, RT_SRV);
                vp.convert(&bgra, slot).expect("VP convert");
            }
            None => {
                let src = picture(device, format, size, i, 0);
                // SAFETY: same device, size and format.
                unsafe { ctx.CopyResource(slot, &src) };
            }
        }
        let frame = CapturedFrame {
            provenance: Default::default(),
            width: size.0,
            height: size.1,
            pts_ns: i as u64 * 33_333_333,
            format,
            payload: FramePayload::D3d11(pf_frame::dxgi::D3d11Frame {
                texture: slot.clone(),
                device: device.clone(),
                pyro: None,
            }),
            cursor: None,
        };
        enc.submit_indexed(&frame, i)
            .map_err(|e| format!("submit {i} refused: {e:#}"))?;
        while let Some(au) = enc.poll().expect("poll") {
            out.push(au);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("drain") {
        out.push(au);
    }
    let own = enc
        .inner
        .as_ref()
        .map(|i| (i.alloc.is_some(), i.mem_ids.len(), i.ring.len()));
    Ok((out, own))
}

/// [`encode`], with the stream written to `dir` and a line printed either way.
fn survey_one(
    device: &ID3D11Device,
    dir: &Path,
    codec: Codec,
    src: Src,
    size: (u32, u32),
    feed: Feed,
) {
    let name = match src {
        Src::Plain(f) => format!("{f:?}-{}", if f == PixelFormat::P010 { 10 } else { 8 }),
        Src::VpSdr10(true) => "P010Sdr-10".into(),
        Src::VpSdr10(false) => "P010SdrStudio-10".into(),
    };
    let tag = format!("{codec:?}-{name}-{feed:?}-{}x{}", size.0, size.1);
    let started = std::time::Instant::now();
    let (aus, own) = match encode(device, codec, src, size, feed, 1) {
        Ok(x) => x,
        Err(e) => return println!("gate {tag}: {e}"),
    };
    let ext = match codec {
        Codec::H264 => "h264",
        Codec::H265 => "h265",
        Codec::Av1 | Codec::PyroWave => "obu",
    };
    let bytes: Vec<u8> = aus.iter().flat_map(|a| a.data.iter().copied()).collect();
    std::fs::write(dir.join(format!("{tag}.{ext}")), &bytes).expect("write stream");
    println!(
        "gate {tag}: {} AUs in {:?}, {} bytes, (allocator, textures, copy ring) {own:?}, \
         (profile, chroma, depth, colour) {:?}",
        aus.len(),
        started.elapsed(),
        bytes.len(),
        sps(codec, &aus)
    );
}

/// NV12 read in place at the display size (1080 rows, shader-resource binds only) encodes
/// 8-bit 4:2:0 with BT.709 signalled, on H.264 and HEVC. A runtime that copies instead of
/// reading in place fails here. The decoded levels are the rig's (`qsv-levels.py`).
#[test]
#[ignore = "needs an Intel GPU with QSV"]
fn qsv_live_nv12_reads_in_place_as_bt709_420() {
    let Some(device) = intel_device() else {
        eprintln!("skipping: no Intel adapter");
        return;
    };
    for (codec, profile) in [(Codec::H264, 100), (Codec::H265, 1)] {
        let (aus, own) = encode(
            &device,
            codec,
            Src::Plain(PixelFormat::Nv12),
            (1920, 1080),
            Feed::Swapchain,
            1,
        )
        .unwrap_or_else(|e| panic!("{codec:?}: {e}"));
        assert_eq!(aus.len(), FRAMES as usize, "{codec:?}: one AU per frame");
        assert_eq!(own, Some((true, 3, 0)), "{codec:?}: read in place, no copy");
        let (got_profile, chroma, depth, colour) = sps(codec, &aus).expect("SPS");
        assert_eq!((got_profile, chroma, depth), (profile, 1, 8), "{codec:?}");
        assert_eq!(
            (colour.colour_primaries, colour.matrix_coefficients),
            (1, 1),
            "{codec:?}: BT.709"
        );
    }
}

/// 10-bit SDR: the video processor's BT.709 P010 encodes HEVC Main10 and AV1 10-bit signalled
/// BT.709 at the range the processor wrote, not the BT.2020 PQ an HDR P010 carries. A codec
/// the GPU declines at 10-bit is skipped.
#[test]
#[ignore = "needs an Intel GPU with QSV"]
fn qsv_live_p010_sdr_signals_bt709() {
    let Some(device) = intel_device() else {
        eprintln!("skipping: no Intel adapter");
        return;
    };
    for (codec, want_profile) in [(Codec::H265, 2), (Codec::Av1, 0)] {
        if probe_can_encode_10bit(codec, None) != Some(true) {
            eprintln!("skipping {codec:?}: this GPU declines it at 10-bit");
            continue;
        }
        for full_range in [true, false] {
            let src = Src::VpSdr10(full_range);
            let (aus, own) = encode(&device, codec, src, (1920, 1080), Feed::InPlace, 1)
                .unwrap_or_else(|e| panic!("{codec:?}: {e}"));
            assert_eq!(aus.len(), FRAMES as usize, "{codec:?}: one AU per frame");
            assert_eq!(own, Some((true, 3, 0)), "{codec:?}: read in place, no copy");
            let (profile, chroma, depth, colour) = sps(codec, &aus).expect("sequence header");
            assert_eq!(
                (profile, chroma, depth),
                (want_profile, 1, 10),
                "{codec:?}: 10-bit 4:2:0"
            );
            assert_eq!(
                (
                    colour.colour_primaries,
                    colour.transfer_characteristics,
                    colour.matrix_coefficients,
                    colour.video_full_range
                ),
                (1, 1, 1, full_range),
                "{codec:?}: BT.709, full range {full_range}"
            );
        }
    }
}

/// Asks for 1, 4, 8 and 16 slices of H.264 and HEVC and prints the slice NAL units each access
/// unit carries. Streams land in `%TEMP%\pf_qsv_slices`. The `slices_accepted` log line above
/// each result is the runtime's answer. Fails after the last line if any ask over one came back
/// as one slice, or if the bitrate retarget cost a keyframe.
#[test]
#[ignore = "gate probe: needs an Intel GPU, prints, writes streams"]
fn gate_slices_live() {
    init_tracing();
    let Some(device) = intel_device() else {
        eprintln!("skipping: no Intel adapter");
        return;
    };
    let dir = std::env::temp_dir().join("pf_qsv_slices");
    std::fs::create_dir_all(&dir).expect("stream dir");
    let mut bad = Vec::new();
    for (codec, ext) in [(Codec::H264, "h264"), (Codec::H265, "h265")] {
        for size in [(1920, 1080), (3840, 2160)] {
            for asked in [1, 4, 8, 16] {
                let tag = format!("{codec:?} {}x{} asked {asked}", size.0, size.1);
                let src = Src::Plain(PixelFormat::Nv12);
                let aus = match encode(&device, codec, src, size, Feed::InPlace, asked) {
                    Ok((aus, _)) => aus,
                    Err(e) => {
                        println!("SLICES {tag}: {e}");
                        bad.push(tag);
                        continue;
                    }
                };
                let counted: Vec<_> = aus
                    .iter()
                    .map(|a| crate::parameter_sets::slice_count(codec, &a.data))
                    .collect();
                let keys = aus.iter().filter(|a| a.keyframe).count();
                println!("SLICES {tag}: slice NALs per AU {counted:?}, {keys} keyframe(s)");
                let bytes: Vec<u8> = aus.iter().flat_map(|a| a.data.iter().copied()).collect();
                let name = format!("{codec:?}-{}-{asked}.{ext}", size.1);
                std::fs::write(dir.join(name), &bytes).expect("write stream");
                let cut = asked == 1 || counted.iter().all(|&n| n > 1);
                if aus.len() != FRAMES as usize || keys != 1 || !cut {
                    bad.push(tag);
                }
            }
        }
    }
    assert!(bad.is_empty(), "not sliced as asked: {bad:?}");
}

/// NV12, HDR P010 and the video processor's BT.709 P010 through every feed at 640×480, then
/// HEVC at 1080 and 1800 rows. Streams land in `%TEMP%\pf_qsv_gates` for `qsv-levels.py`.
/// `fourcc` names the inputs left out; the plan holds what they measured.
#[test]
#[ignore = "gate probe: needs an Intel GPU, prints, writes streams"]
fn gate_input_survey_live() {
    use PixelFormat::{Nv12, P010};
    init_tracing();
    let Some(device) = intel_device() else {
        eprintln!("skipping: no Intel adapter");
        return;
    };
    let dir = std::env::temp_dir().join("pf_qsv_gates");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("stream dir");
    let vga = (640, 480);
    for codec in [Codec::H264, Codec::H265, Codec::Av1] {
        for src in [Src::Plain(Nv12), Src::Plain(P010), Src::VpSdr10(true)] {
            if codec == Codec::H264 && matches!(src, Src::Plain(P010) | Src::VpSdr10(_)) {
                continue;
            }
            for feed in [Feed::Runtime, Feed::Copy, Feed::InPlace] {
                survey_one(&device, &dir, codec, src, vga, feed);
            }
        }
    }
    for size in [(1920, 1080), (2880, 1800)] {
        for src in [Src::Plain(Nv12), Src::Plain(P010), Src::VpSdr10(true)] {
            for feed in [Feed::Copy, Feed::Swapchain] {
                // A video-processor output is a render target, never a swap-chain surface.
                if matches!(src, Src::VpSdr10(_)) && feed == Feed::Swapchain {
                    continue;
                }
                survey_one(&device, &dir, Codec::H265, src, size, feed);
            }
        }
    }
}

/// A P010 texture's Y plane, then its interleaved CbCr rows, as 10-bit codes.
fn read_p010(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    tex: &ID3D11Texture2D,
    (w, h): (u32, u32),
) -> Vec<u16> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_P010,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut stage = None;
    // SAFETY: a complete staging description and a live out-param.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut stage)) }.expect("staging");
    let stage: ID3D11Texture2D = stage.expect("staging");
    // SAFETY: both textures belong to `device`, whose immediate context `ctx` is.
    unsafe { ctx.CopyResource(&stage, tex) };
    let m = MappedSubresource::texture(ctx, &stage, D3D11_MAP_READ).expect("map");
    m.chunks(m.row_pitch())
        .flat_map(|row| row[..2 * w as usize].chunks_exact(2))
        .map(|v| u16::from_le_bytes([v[0], v[1]]) >> 6)
        .collect()
}

/// G5: the video processor's FP16 scRGB → P010 PQ against the shader's, bar by bar. With
/// `PF_GATE_SECS` it then runs the VP convert at 4K60 that long, for the rig's engine sampler.
#[test]
#[ignore = "gate probe: needs a GPU, prints"]
fn gate_vp_hdr10_live() {
    init_tracing();
    let Some(device) = intel_device() else {
        eprintln!("skipping: no Intel adapter");
        return;
    };
    // SAFETY: the device is live on this thread.
    let ctx = unsafe { device.GetImmediateContext() }.expect("context");
    let size = (640, 480);
    let (w, h) = size;
    let src = picture(&device, PixelFormat::RgbaF16, size, 0, RT_SRV);
    let vp_out = texture(&device, DXGI_FORMAT_P010, size, RT_SRV, None);
    let sh_out = texture(&device, DXGI_FORMAT_P010, size, RT_SRV, None);
    let vp = match VideoConverter::new_hdr10(&device, &ctx, w, h) {
        Ok(c) => c,
        Err(e) => {
            println!("gate G5: {e:#}");
            return;
        }
    };
    println!("gate G5: CheckVideoProcessorFormatConversion says yes");
    vp.convert(&src, &vp_out).expect("VP convert");
    let shader = HdrP010Converter::new(&device, w, h, true).expect("shader");
    let y = HdrP010Converter::plane_rtv(&device, &sh_out, DXGI_FORMAT_R16_UNORM).expect("Y");
    let uv = HdrP010Converter::plane_rtv(&device, &sh_out, DXGI_FORMAT_R16G16_UNORM).expect("UV");
    let mut srv = None;
    // SAFETY: `src` is a live shader-resource texture on `device`; `srv` a valid out-param.
    unsafe { device.CreateShaderResourceView(&src, None, Some(&mut srv)) }.expect("srv");
    shader
        .convert(&ctx, &srv.expect("srv"), &y, &uv, w, h)
        .expect("shader convert");
    let (a, b) = (
        read_p010(&device, &ctx, &vp_out, size),
        read_p010(&device, &ctx, &sh_out, size),
    );
    let px = |p: &[u16], x: u32, y: u32| {
        let c = ((h + y / 2) * w + (x / 2) * 2) as usize;
        [p[(y * w + x) as usize], p[c], p[c + 1]]
    };
    let mut worst = 0;
    for k in 0..8 {
        let (x, y) = (k * w / 8 + w / 16, h / 4);
        let (va, vb) = (px(&a, x, y), px(&b, x, y));
        let d = (0..3).map(|i| va[i].abs_diff(vb[i])).max().unwrap_or(0);
        worst = worst.max(d);
        println!("gate G5 bar {k}: VP {va:?} shader {vb:?}");
    }
    println!("gate G5: worst difference {worst} code values of 1023");
    let secs: u64 = std::env::var("PF_GATE_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if secs == 0 {
        return;
    }
    let big = (3840, 2160);
    let src = picture(&device, PixelFormat::RgbaF16, big, 0, RT_SRV);
    let out = texture(&device, DXGI_FORMAT_P010, big, RT_SRV, None);
    let vp = VideoConverter::new_hdr10(&device, &ctx, big.0, big.1).expect("VP at 4K");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    let mut n = 0u32;
    while std::time::Instant::now() < end {
        vp.convert(&src, &out).expect("VP convert");
        // SAFETY: a single call on the live immediate context.
        unsafe { ctx.Flush() };
        n += 1;
        std::thread::sleep(std::time::Duration::from_micros(16_667));
    }
    println!("gate G5 cost: {n} VP converts at 4K");
}

/// Per-frame cost at 4K60 HEVC for one input and feed (`PF_GATE_FMT` nv12|p010,
/// `PF_GATE_FEED` runtime|copy|inplace, `PF_GATE_SECS` for each run), at `AsyncDepth` 1 and
/// then 2: submit-to-AU p50/p99 while the rig samples each engine's load by process.
#[test]
#[ignore = "gate probe: needs an Intel GPU, prints"]
fn gate_cost_live() {
    init_tracing();
    let Some(device) = intel_device() else {
        eprintln!("skipping: no Intel adapter");
        return;
    };
    let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.into());
    let (format, depth) = match var("PF_GATE_FMT", "nv12").as_str() {
        "p010" => (PixelFormat::P010, 10),
        _ => (PixelFormat::Nv12, 8),
    };
    let feed = match var("PF_GATE_FEED", "runtime").as_str() {
        "copy" => Feed::Copy,
        "inplace" => Feed::InPlace,
        _ => Feed::Runtime,
    };
    let secs: u64 = var("PF_GATE_SECS", "10").parse().unwrap_or(10);
    let size = (3840, 2160);
    let ring: Vec<_> = (0..3)
        .map(|i| picture(&device, format, size, i, RT_SRV))
        .collect();
    for async_depth in [1, 2] {
        let mut enc = QsvEncoder::open(
            Codec::H265,
            format,
            size.0,
            size.1,
            60,
            40_000_000,
            depth,
            ChromaFormat::Yuv420,
            depth == 10,
            None,
        )
        .expect("open");
        enc.async_depth = async_depth;
        enc.runtime_surfaces = feed == Feed::Runtime;
        if feed == Feed::InPlace {
            enc.set_input_ring_depth(2);
        }
        enc.prepare(&device).expect("prepare");
        let start = std::time::Instant::now();
        let mut sent = std::collections::HashMap::new();
        let mut lat = Vec::new();
        let mut i = 0u32;
        while start.elapsed().as_secs() < secs {
            let pts = i as u64 * 16_666_667;
            let frame = CapturedFrame {
                provenance: Default::default(),
                width: size.0,
                height: size.1,
                pts_ns: pts,
                format,
                payload: FramePayload::D3d11(pf_frame::dxgi::D3d11Frame {
                    texture: ring[i as usize % ring.len()].clone(),
                    device: device.clone(),
                    pyro: None,
                }),
                cursor: None,
            };
            sent.insert(pts, std::time::Instant::now());
            enc.submit_indexed(&frame, i).expect("submit");
            // Until this frame's own AU, so the time is submit to AU and not a poll budget.
            let give_up = std::time::Instant::now() + std::time::Duration::from_millis(200);
            while sent.contains_key(&pts) && std::time::Instant::now() < give_up {
                let Some(au) = enc.poll().expect("poll") else {
                    continue;
                };
                if let Some(t) = sent.remove(&au.pts_ns) {
                    lat.push(t.elapsed().as_secs_f64() * 1000.0);
                }
            }
            i += 1;
            let next = start + std::time::Duration::from_nanos(i as u64 * 16_666_667);
            std::thread::sleep(next.saturating_duration_since(std::time::Instant::now()));
        }
        lat.sort_by(f64::total_cmp);
        let q = |p: f64| lat.get(((lat.len() as f64 - 1.0) * p) as usize).copied();
        println!(
            "gate cost {format:?} {feed:?} AsyncDepth {async_depth}: {} frames, submit-to-AU \
             p50 {:?} ms p99 {:?} ms",
            lat.len(),
            q(0.5),
            q(0.99)
        );
    }
}

/// Bytes of `au` that are picture, and bytes of filler NAL units. Trailing zero bytes of a NAL
/// count as neither. An AV1 unit has no NAL units: all of it counts as picture.
fn picture_and_filler(au: &[u8], codec: Codec) -> (usize, usize) {
    if codec == Codec::Av1 {
        return (au.len(), 0);
    }
    let hevc = codec == Codec::H265;
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= au.len() {
        if au[i..i + 3] == [0, 0, 1] {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let (mut picture, mut filler) = (0, 0);
    for (k, &s) in starts.iter().enumerate() {
        let nal = &au[s..starts.get(k + 1).map_or(au.len(), |&n| n - 3)];
        let Some(&head) = nal.first() else { continue };
        let len = nal.iter().rposition(|&b| b != 0).map_or(0, |p| p + 1);
        if (hevc && (head >> 1) & 0x3f == 38) || (!hevc && head & 0x1f == 12) {
            filler += len;
        } else {
            picture += len;
        }
    }
    (picture, filler)
}

/// Encode time and size over a raw NV12 clip (`PF_BENCH_IN`, `PF_BENCH_W`/`_H` 1920x1080,
/// `_FPS` 60, `_KBPS` 30000, `_CODEC` hevc|av1, `_PACE`, `_STEP_KBPS` from the middle frame on,
/// `_OUT` keeps the stream). Prints one line: submit-to-AU percentiles over the P frames, and
/// how many bytes are picture against the one-frame budget.
#[test]
#[ignore = "gate probe: needs an Intel GPU and a clip, prints"]
fn gate_clip_live() {
    init_tracing();
    let Ok(path) = std::env::var("PF_BENCH_IN") else {
        eprintln!("skipping: PF_BENCH_IN unset");
        return;
    };
    let Some(device) = intel_device() else {
        eprintln!("skipping: no Intel adapter");
        return;
    };
    let var = |k: &str, d: u64| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let (w, h) = (
        var("PF_BENCH_W", 1920) as u32,
        var("PF_BENCH_H", 1080) as u32,
    );
    let fps = var("PF_BENCH_FPS", 60) as u32;
    let mut kbps = var("PF_BENCH_KBPS", 30_000);
    let step = var("PF_BENCH_STEP_KBPS", 0);
    let pace = var("PF_BENCH_PACE", 0) != 0;
    let codec = match std::env::var("PF_BENCH_CODEC").as_deref() {
        Ok("hevc") => Codec::H265,
        Ok("av1") => Codec::Av1,
        _ => Codec::H264,
    };
    let clip = std::fs::read(&path).expect("clip");
    let frame_len = (w * h * 3 / 2) as usize;
    let frames = clip.len() / frame_len;
    let mut enc = QsvEncoder::open(
        codec,
        PixelFormat::Nv12,
        w,
        h,
        fps,
        kbps * 1000,
        8,
        ChromaFormat::Yuv420,
        false,
        None,
    )
    .expect("open");
    enc.prepare(&device).expect("prepare");
    let ring: Vec<_> = (0..3)
        .map(|_| texture(&device, DXGI_FORMAT_NV12, (w, h), RT_SRV, None))
        .collect();
    // SAFETY: the device is live on this thread.
    let ctx = unsafe { device.GetImmediateContext() }.expect("context");
    let mut stream = Vec::new();
    let (mut lat, mut idr) = (Vec::new(), (0.0, 0));
    let (mut total, mut picture, mut filler) = (0usize, 0usize, 0usize);
    let (mut over, mut max_ratio, mut max_pic_ratio) = (0, 0f64, 0f64);
    let start = std::time::Instant::now();
    for i in 0..frames {
        if step != 0 && i == frames / 2 {
            assert!(enc.reconfigure_bitrate(step * 1000), "retarget");
            kbps = step;
        }
        let src = texture(
            &device,
            DXGI_FORMAT_NV12,
            (w, h),
            0,
            Some((&clip[i * frame_len..(i + 1) * frame_len], w)),
        );
        let slot = &ring[i % ring.len()];
        // SAFETY: same device, size and format.
        unsafe { ctx.CopyResource(slot, &src) };
        if pace {
            let next = start + std::time::Duration::from_secs_f64(i as f64 / fps as f64);
            std::thread::sleep(next.saturating_duration_since(std::time::Instant::now()));
        }
        let frame = CapturedFrame {
            provenance: Default::default(),
            width: w,
            height: h,
            pts_ns: i as u64 * 1_000_000_000 / fps as u64,
            format: PixelFormat::Nv12,
            payload: FramePayload::D3d11(pf_frame::dxgi::D3d11Frame {
                texture: slot.clone(),
                device: device.clone(),
                pyro: None,
            }),
            cursor: None,
        };
        let t = std::time::Instant::now();
        enc.submit_indexed(&frame, i as u32).expect("submit");
        let au = loop {
            if let Some(au) = enc.poll().expect("poll") {
                break au;
            }
            assert!(t.elapsed().as_millis() < 500, "no AU for frame {i}");
        };
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let budget = (kbps * 1000 / 8) as f64 / fps as f64;
        let (pic, fill) = picture_and_filler(&au.data, codec);
        if au.keyframe {
            idr = (ms, au.data.len());
        } else {
            lat.push(ms);
            over += usize::from(au.data.len() as f64 > budget);
            max_ratio = max_ratio.max(au.data.len() as f64 / budget);
            max_pic_ratio = max_pic_ratio.max(pic as f64 / budget);
        }
        total += au.data.len();
        picture += pic;
        filler += fill;
        stream.extend_from_slice(&au.data);
    }
    lat.sort_by(f64::total_cmp);
    let q = |p: f64| lat[((lat.len() as f64 - 1.0) * p) as usize];
    let kbit = |b: usize| b as f64 * 8.0 * fps as f64 / frames as f64 / 1000.0;
    println!(
        "BENCH {codec:?} {frames} frames: idr {:.2} ms {} B | p50 {:.2} p90 {:.2} p99 {:.2} max {:.2} \
         mean {:.2} ms | kbps {:.0} picture {:.0} filler {:.0} | max/budget {:.2} picture {:.2} \
         over {over}",
        idr.0,
        idr.1,
        q(0.5),
        q(0.9),
        q(0.99),
        q(1.0),
        lat.iter().sum::<f64>() / lat.len() as f64,
        kbit(total),
        kbit(picture),
        kbit(filler),
        max_ratio,
        max_pic_ratio,
    );
    if let Ok(out) = std::env::var("PF_BENCH_OUT") {
        std::fs::write(out, &stream).expect("write stream");
    }
}

/// Whether this GPU takes HEVC 4:4:4 at 8 bits (AYUV) and at 10 (Y410), with VDEnc and
/// without: one line each with the Query status and what the runtime left of the ask.
#[test]
#[ignore = "gate probe: needs an Intel GPU, prints"]
fn gate_hevc_444_query() {
    let Ok((_loader, session, api)) = create_session(None) else {
        eprintln!("skipping: no Intel VPL session");
        return;
    };
    println!("gate 4:4:4 on VPL {}.{}", api.0, api.1);
    for (name, fourcc, depth) in [
        ("AYUV", vpl::MFX_FOURCC_AYUV, 8u16),
        ("Y410", vpl::MFX_FOURCC_Y410, 10),
    ] {
        for low_power in [true, false] {
            let ask = || {
                let mut set = build_params(&EncodeConfig {
                    codec: Codec::H265,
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
                    low_power,
                    slices: 0,
                    single_reference: false,
                    min_qp: 0,
                });
                let mut co3 = Box::new(vpl::mfxExtCodingOption3::default());
                co3.Header.BufferId = vpl::MFX_EXTBUFF_CODING_OPTION3 as u32;
                co3.Header.BufferSz = std::mem::size_of::<vpl::mfxExtCodingOption3>() as u32;
                co3.TargetChromaFormatPlus1 = vpl::MFX_CHROMAFORMAT_YUV444 as u16 + 1;
                co3.TargetBitDepthLuma = depth;
                co3.TargetBitDepthChroma = depth;
                set.ptrs.push(&mut co3.Header);
                set.par.ExtParam = set.ptrs.as_mut_ptr();
                set.par.NumExtParam = set.ptrs.len() as u16;
                let mfx = mfx_of(&mut set.par);
                mfx.CodecProfile = vpl::MFX_PROFILE_HEVC_REXT as u16;
                mfx.FrameInfo.FourCC = fourcc as u32;
                mfx.FrameInfo.ChromaFormat = vpl::MFX_CHROMAFORMAT_YUV444 as u16;
                mfx.FrameInfo.BitDepthLuma = depth;
                mfx.FrameInfo.BitDepthChroma = depth;
                (set, co3)
            };
            let (mut q_in, _co3_in) = ask();
            let (mut q_out, co3) = ask();
            // SAFETY: the session is live; both blocks and every buffer they name outlive the
            // synchronous call.
            let sts =
                unsafe { vpl::MFXVideoENCODE_Query(session.0, &mut q_in.par, &mut q_out.par) };
            let mfx = mfx_of(&mut q_out.par);
            let info = &mfx.FrameInfo;
            println!(
                "gate 4:4:4 {name} VDEnc {low_power}: status {sts}, profile {}, fourcc {:#x}, \
                 chroma {}, depth {}, target chroma+1 {}, low power {}",
                mfx.CodecProfile,
                info.FourCC,
                info.ChromaFormat,
                info.BitDepthLuma,
                co3.TargetChromaFormatPlus1,
                mfx.LowPower
            );
        }
    }
}
