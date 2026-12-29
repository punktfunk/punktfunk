//! The GPU driver's own video upscaler on a D3D11 video processor: NVIDIA RTX Video Super
//! Resolution and Intel's video super resolution. Both are private extensions of the
//! processor, set with the values Chromium, VLC and MPC Video Renderer send.
//!
//! A request that succeeds proves nothing. On NVIDIA the driver's own switch decides, and
//! with it off the processor scales as it does without the request. [`probe`] therefore
//! scales one picture before the request and after it, and names the upscaler only where
//! the two results differ.
//!
//! [`crate::video_d3d11`]'s hand-off ring sends [`request`] on the processor it builds
//! at the size the presenter draws the picture at.

use crate::video_d3d11::create_device;
use crate::video_vk::VENDOR_NVIDIA;
use anyhow::{Context as _, Result};
use std::ffi::c_void;
use std::ptr;
use std::time::Instant;
use windows::core::{Interface, GUID};
use windows::Win32::d3d11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, ID3D11VideoContext1, ID3D11VideoDevice,
    ID3D11VideoProcessor, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};

/// Intel's PCI vendor id. `video_caps` has one too, but only where the ladder is built.
const VENDOR_INTEL: u32 = 0x8086;

/// Whose driver upscales.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverUpscaler {
    Nvidia,
    Intel,
}

impl DriverUpscaler {
    /// The upscaler a GPU of this PCI vendor may have. AMD has none on the video processor.
    pub fn for_vendor(vendor_id: u32) -> Option<DriverUpscaler> {
        match vendor_id {
            VENDOR_NVIDIA => Some(DriverUpscaler::Nvidia),
            VENDOR_INTEL => Some(DriverUpscaler::Intel),
            _ => None,
        }
    }
}

const NVIDIA_PPE: GUID = GUID::from_u128(0xd43ce1b3_1f4b_48ac_baee_c3c25375e6f7);
const NVIDIA_VERSION_1: u32 = 1;
const NVIDIA_METHOD_SUPER_RESOLUTION: u32 = 2;

/// NVIDIA's stream extension block.
#[repr(C)]
struct NvidiaExtension {
    version: u32,
    method: u32,
    enable: u32,
}

const INTEL_VPE: GUID = GUID::from_u128(0xedd1d4b9_8659_4cbc_a4d6_9831a2163ac3);
const INTEL_FN_VERSION: u32 = 0x01;
const INTEL_FN_MODE: u32 = 0x20;
const INTEL_FN_SCALING: u32 = 0x37;
const INTEL_VERSION_3: u32 = 3;
const INTEL_MODE_PREPROC: u32 = 1;
const INTEL_SCALING_SUPER_RESOLUTION: u32 = 2;

/// Intel's extension block: a function and a pointer to its one `u32` argument.
#[repr(C)]
struct IntelExtension {
    function: u32,
    param: *mut c_void,
}

/// Ask `vp`'s driver to scale stream 0 with its video upscaler. A processor that is to
/// stop is built anew without the request.
///
/// # Safety
/// `vp` is a live processor of the device `context` belongs to.
pub(crate) unsafe fn request(
    context: &ID3D11VideoContext1,
    vp: &ID3D11VideoProcessor,
    which: DriverUpscaler,
) -> Result<()> {
    match which {
        DriverUpscaler::Nvidia => {
            let block = NvidiaExtension {
                version: NVIDIA_VERSION_1,
                method: NVIDIA_METHOD_SUPER_RESOLUTION,
                enable: 1,
            };
            // SAFETY: a COM call on the live context and processor; `block` outlives it and
            // the size passed is its own.
            unsafe {
                context.VideoProcessorSetStreamExtension(
                    vp,
                    0,
                    &NVIDIA_PPE,
                    size_of::<NvidiaExtension>() as u32,
                    ptr::from_ref(&block).cast(),
                )
            }
            .ok()
            .context("set NVIDIA super resolution")
        }
        DriverUpscaler::Intel => {
            let size = size_of::<IntelExtension>() as u32;
            // The interface version and the mode belong to the output, the scaling to the stream.
            for (function, value, stream) in [
                (INTEL_FN_VERSION, INTEL_VERSION_3, false),
                (INTEL_FN_MODE, INTEL_MODE_PREPROC, false),
                (INTEL_FN_SCALING, INTEL_SCALING_SUPER_RESOLUTION, true),
            ] {
                let mut param: u32 = value;
                let block = IntelExtension {
                    function,
                    param: ptr::from_mut(&mut param).cast(),
                };
                let data = ptr::from_ref(&block).cast();
                // SAFETY: a COM call on the live context and processor; `block` and the
                // `u32` it points at outlive it, and the size passed is the block's own.
                unsafe {
                    if stream {
                        context.VideoProcessorSetStreamExtension(vp, 0, &INTEL_VPE, size, data)
                    } else {
                        context.VideoProcessorSetOutputExtension(vp, &INTEL_VPE, size, data)
                    }
                }
                .ok()
                .with_context(|| format!("set Intel super resolution (function {function:#x})"))?;
            }
            Ok(())
        }
    }
}

/// The probe's picture and the size it is scaled to: a common stream size at 1.5 times.
const PROBE_IN: (u32, u32) = (1280, 720);
const PROBE_OUT: (u32, u32) = (1920, 1080);
/// Blits per pass. The first ones let the driver settle; the last one is compared.
const PROBE_BLITS: u32 = 6;
/// Mean difference per byte, in 8-bit levels, above which the two passes count as two
/// different scalers. The same scaler twice differs by nothing.
const PROBE_DIFFERS: f64 = 0.25;

/// What [`probe`] saw of one adapter.
#[derive(Clone, Copy, Debug)]
pub struct Probe {
    pub which: DriverUpscaler,
    /// Mean difference per byte between the picture scaled with and without the request.
    pub difference: f64,
    /// Time per blit with and without the request, in milliseconds. Each covers
    /// [`PROBE_BLITS`] blits and one readback, and the first holds the upscaler's start.
    pub on_ms: f64,
    pub off_ms: f64,
    /// Time per blit with the request once it has started, over the longer run a caller of
    /// [`measure`] asked for.
    pub steady_ms: Option<f64>,
}

impl Probe {
    /// The driver's upscaler drew the first picture.
    pub fn runs(&self) -> bool {
        self.difference > PROBE_DIFFERS
    }
}

/// Whether the driver's video upscaler runs on the adapter `luid` right now: one picture
/// scaled without the request and with it, compared. `None` for a vendor with no upscaler,
/// a request the driver refuses, and an upscaler that is switched off in the driver.
pub fn probe(luid: Option<[u8; 8]>, vendor_id: u32) -> Option<DriverUpscaler> {
    let which = DriverUpscaler::for_vendor(vendor_id)?;
    match measure(luid, which, false, 0) {
        Ok(p) => {
            tracing::info!(
                vendor = ?p.which,
                runs = p.runs(),
                difference = format_args!("{:.2}", p.difference),
                on_ms = format_args!("{:.2}", p.on_ms),
                off_ms = format_args!("{:.2}", p.off_ms),
                "driver video upscaler probed"
            );
            p.runs().then_some(which)
        }
        Err(e) => {
            tracing::info!(vendor = ?which, error = %format!("{e:#}"),
                "driver video upscaler unavailable");
            None
        }
    }
}

/// [`measure`] on every GPU of this PC whose vendor has an upscaler, by adapter name.
pub fn measure_all(
    auto_processing: bool,
    steady_blits: u32,
) -> Result<Vec<(String, Result<Probe>)>> {
    // SAFETY: DXGI factory creation takes no pointer and returns an owned factory.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.context("CreateDXGIFactory1")?;
    Ok(crate::video_d3d11::adapters(&factory)
        .filter_map(|(_, desc)| {
            let which = DriverUpscaler::for_vendor(desc.VendorId)?;
            let mut luid = [0u8; 8];
            luid[..4].copy_from_slice(&desc.AdapterLuid.LowPart.to_le_bytes());
            luid[4..].copy_from_slice(&desc.AdapterLuid.HighPart.to_le_bytes());
            let name = String::from_utf16_lossy(&desc.Description);
            let name = name.trim_end_matches('\0').to_owned();
            let probe = measure(Some(luid), which, auto_processing, steady_blits);
            Some((name, probe))
        })
        .collect())
}

/// Scale the probe picture without the request and then with it, on a device of its own.
/// The hand-off ring keeps the driver's automatic processing off, so [`probe`] does too;
/// `auto_processing` is for a look at what the driver does with it on. `steady_blits` more
/// blits with the request are timed afterwards; zero skips them.
pub fn measure(
    luid: Option<[u8; 8]>,
    which: DriverUpscaler,
    auto_processing: bool,
    steady_blits: u32,
) -> Result<Probe> {
    let (device, context) = create_device(luid)?;
    let video_device: ID3D11VideoDevice = device.cast().context("no ID3D11VideoDevice")?;
    let video_context: ID3D11VideoContext1 = context.cast().context("no ID3D11VideoContext1")?;
    let rate = DXGI_RATIONAL {
        Numerator: 60,
        Denominator: 1,
    };
    let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        InputFrameRate: rate,
        InputWidth: PROBE_IN.0,
        InputHeight: PROBE_IN.1,
        OutputFrameRate: rate,
        OutputWidth: PROBE_OUT.0,
        OutputHeight: PROBE_OUT.1,
        Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    };
    let source = texture(
        &device,
        PROBE_IN,
        DXGI_FORMAT_NV12,
        D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
        Some(&picture()),
    )?;
    let target = texture(
        &device,
        PROBE_OUT,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
        None,
    )?;
    let staging = texture(&device, PROBE_OUT, DXGI_FORMAT_B8G8R8A8_UNORM, 0, None)?;
    let iv_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
        FourCC: 0,
        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
        ..Default::default()
    };
    let ov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
        ..Default::default()
    };
    let (mut in_view, mut out_view) = (None, None);
    // SAFETY: COM calls on the live video device and context over the textures made above
    // and borrowed local descriptors; each out-param is checked before use. The processor is
    // set up as the hand-off ring sets its own.
    let (vp, in_view, out_view) = unsafe {
        let enumerator = video_device
            .CreateVideoProcessorEnumerator(&content)
            .context("CreateVideoProcessorEnumerator")?;
        let vp = video_device
            .CreateVideoProcessor(&enumerator, 0)
            .context("CreateVideoProcessor")?;
        video_device
            .CreateVideoProcessorInputView(&source, &enumerator, &iv_desc, Some(&mut in_view))
            .ok()
            .context("CreateVideoProcessorInputView")?;
        video_device
            .CreateVideoProcessorOutputView(&target, &enumerator, &ov_desc, Some(&mut out_view))
            .ok()
            .context("CreateVideoProcessorOutputView")?;
        video_context.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, auto_processing);
        video_context.VideoProcessorSetStreamColorSpace1(
            &vp,
            0,
            DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
        );
        video_context
            .VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        (
            vp,
            in_view.context("no input view")?,
            out_view.context("no output view")?,
        )
    };
    let pass = |blits: u32| -> Result<(Vec<u8>, f64)> {
        let started = Instant::now();
        for _ in 0..blits {
            let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(Some(in_view.clone())),
                ..Default::default()
            }];
            // SAFETY: a COM call on the live context over this processor and its views;
            // the stream's one reference is dropped right after, on every path.
            let blt = unsafe {
                let blt = video_context.VideoProcessorBlt(&vp, &out_view, 0, &streams);
                std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
                blt
            };
            blt.ok().context("VideoProcessorBlt")?;
        }
        let bytes = read_back(&context, &target, &staging)?;
        let ms = started.elapsed().as_secs_f64() * 1000.0 / f64::from(blits);
        Ok((bytes, ms))
    };
    let (without, off_ms) = pass(PROBE_BLITS)?;
    // SAFETY: `vp` is this device's live processor.
    unsafe { request(&video_context, &vp, which) }?;
    let (with, on_ms) = pass(PROBE_BLITS)?;
    let steady_ms = match steady_blits {
        0 => None,
        blits => Some(pass(blits)?.1),
    };
    let total: u64 = (with.iter().zip(&without))
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    Ok(Probe {
        which,
        difference: total as f64 / with.len().max(1) as f64,
        on_ms,
        off_ms,
        steady_ms,
    })
}

/// A texture of `size`: one the GPU draws with `bind` flags, or with none a staging copy
/// the CPU reads. `pixels` fills it, laid out with a row pitch of the width.
fn texture(
    device: &ID3D11Device,
    size: (u32, u32),
    format: DXGI_FORMAT,
    bind: i32,
    pixels: Option<&[u8]>,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: if bind == 0 {
            D3D11_USAGE_STAGING
        } else {
            D3D11_USAGE_DEFAULT
        },
        BindFlags: bind as u32,
        CPUAccessFlags: if bind == 0 {
            D3D11_CPU_ACCESS_READ as u32
        } else {
            0
        },
        MiscFlags: 0,
    };
    let init = pixels.map(|px| D3D11_SUBRESOURCE_DATA {
        pSysMem: px.as_ptr().cast(),
        SysMemPitch: size.0,
        SysMemSlicePitch: 0,
    });
    let mut out = None;
    // SAFETY: a COM call on the live device over local descriptors; `pixels` outlives it
    // and holds every row the format reads at this pitch. The out-param is checked.
    unsafe { device.CreateTexture2D(&desc, init.as_ref().map(ptr::from_ref), Some(&mut out)) }
        .ok()
        .with_context(|| format!("create a {}x{} {format:?} texture", size.0, size.1))?;
    out.context("no texture")
}

/// The probe's NV12 picture: luma blocks, diagonal edges and fine noise, with grey chroma.
/// An upscaler that reconstructs detail treats all three unlike a plain filter does.
fn picture() -> Vec<u8> {
    let (w, h) = (PROBE_IN.0 as usize, PROBE_IN.1 as usize);
    let mut px = vec![128u8; w * h * 3 / 2];
    for y in 0..h {
        for x in 0..w {
            let block = ((x / 16) * 31 + (y / 16) * 17) % 7 * 24;
            let edge = if (x + y) % 96 < 48 { 40 } else { 0 };
            let noise = (x * 7 + y * 13) % 5 * 3;
            px[y * w + x] = (16 + block + edge + noise).min(235) as u8;
        }
    }
    px
}

/// `target`'s bytes, row by row without the mapping's padding. The map waits for every
/// blit before it.
fn read_back(
    context: &ID3D11DeviceContext,
    target: &ID3D11Texture2D,
    staging: &ID3D11Texture2D,
) -> Result<Vec<u8>> {
    let row = PROBE_OUT.0 as usize * 4;
    let mut out = Vec::with_capacity(row * PROBE_OUT.1 as usize);
    // SAFETY: both textures belong to `context`'s device and share size and format. A
    // mapped staging texture is readable for `RowPitch` bytes per row over its height,
    // which covers every row read here; `Unmap` pairs the `Map`.
    unsafe {
        context.CopyResource(staging, target);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map))
            .ok()
            .context("map the probe's readback")?;
        let pitch = map.RowPitch as usize;
        for y in 0..PROBE_OUT.1 as usize {
            let line = std::slice::from_raw_parts(map.pData.cast::<u8>().add(y * pitch), row);
            out.extend_from_slice(line);
        }
        context.Unmap(staging, 0);
    }
    Ok(out)
}
