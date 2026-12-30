//! Where white sits in an HDR capture. ScreenCaptureKit's PQ puts a unit of white at 100 nits;
//! the stream carries it at 203 (BT.2408), where every client anchors SDR. No capture setting
//! and no display property moves it, so one Metal compute pass does: packed 10-bit RGB in, each
//! channel through [`plan::lift_white`], BT.2020 Y'CbCr out at the session's chroma in the
//! 10-bit biplanar buffer the encoder takes as it is.
//!
//! The pass runs on the capture queue and waits for the GPU: the encoder reads the surface next,
//! and nothing else orders the two.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use anyhow::{anyhow, bail, Context, Result};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_video::{
    kCVImageBufferChromaLocationTopFieldKey, kCVImageBufferChromaLocation_Left,
    kCVImageBufferColorPrimariesKey, kCVImageBufferColorPrimaries_ITU_R_2020,
    kCVImageBufferTransferFunctionKey, kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ,
    kCVImageBufferYCbCrMatrixKey, kCVImageBufferYCbCrMatrix_ITU_R_2020, kCVPixelBufferHeightKey,
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey,
    CVAttachmentMode, CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetIOSurface, CVPixelBufferGetWidth, CVPixelBufferGetWidthOfPlane,
    CVPixelBufferPool,
};
use objc2_foundation::NSString;
use objc2_io_surface::IOSurfaceRef;
use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder, MTLCommandQueue,
    MTLComputeCommandEncoder, MTLComputePipelineState, MTLCreateSystemDefaultDevice, MTLDevice,
    MTLLibrary, MTLOrigin, MTLPixelFormat, MTLRegion, MTLSize, MTLTexture, MTLTextureDescriptor,
    MTLTextureUsage,
};

use super::plan;

/// One thread per chroma sample. A 4:2:0 sample sits on the left column of its block, where the
/// Apple and desktop clients draw it whatever the stream names: weights 1 2 1 across the
/// columns around it, over both rows. The weights apply to light in nits, and the mean is encoded
/// to PQ once; six equal pixels keep their signal as it is. The 4:4:4 kernel writes each pixel's
/// own chroma.
const SHADER: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct Quant { float luma_scale; float luma_offset; float chroma_scale; float chroma_offset; };

static float3 lifted(texture2d<float, access::read> src,
                     texture2d<float, access::read> lut, uint2 at) {
    uint3 code = uint3(src.read(at).rgb * 1023.0 + 0.5);
    return float3(lut.read(uint2(code.r, 0)).r, lut.read(uint2(code.g, 0)).r,
                  lut.read(uint2(code.b, 0)).r);
}

// PQ (ST 2084) signal in 0..1 to light in nits, and back.
static float3 pq_to_nits(float3 e) {
    float3 p = pow(max(e, float3(0.0)), float3(1.0 / 78.84375));
    return 10000.0 * pow(max(p - 0.8359375, float3(0.0)) / (18.8515625 - 18.6875 * p),
                         float3(1.0 / 0.1593017578125));
}
static float3 nits_to_pq(float3 n) {
    float3 p = pow(clamp(n / 10000.0, 0.0, 1.0), float3(0.1593017578125));
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), float3(78.84375));
}

static float2 chroma_codes(float3 rgb, constant Quant &q) {
    const float3 k = float3(0.2627, 0.6780, 0.0593);
    float y = dot(rgb, k);
    float2 c = float2((rgb.b - y) / 1.8814, (rgb.r - y) / 1.4746);
    return clamp(round(q.chroma_offset + q.chroma_scale * c), 0.0, 1023.0);
}

kernel void lift(texture2d<float, access::read> src [[texture(0)]],
                 texture2d<float, access::read> lut [[texture(1)]],
                 texture2d<float, access::write> luma [[texture(2)]],
                 texture2d<float, access::write> chroma [[texture(3)]],
                 constant Quant &q [[buffer(0)]],
                 uint2 gid [[thread_position_in_grid]]) {
    if (gid.x >= chroma.get_width() || gid.y >= chroma.get_height()) { return; }
    const float3 k = float3(0.2627, 0.6780, 0.0593);
    const int2 last = int2(src.get_width() - 1, src.get_height() - 1);
    float3 taps[6], low = float3(1.0), high = float3(0.0);
    for (int j = 0; j < 2; j++) {
        for (int i = -1; i < 2; i++) {
            uint2 at = uint2(clamp(int2(gid) * 2 + int2(i, j), int2(0), last));
            float3 rgb = lifted(src, lut, at);
            taps[j * 3 + i + 1] = rgb;
            low = min(low, rgb);
            high = max(high, rgb);
            if (i < 0) { continue; }
            float code = round(q.luma_offset + q.luma_scale * dot(rgb, k));
            luma.write(float4(code * 64.0 / 65535.0), at);
        }
    }
    float3 mean = high;
    if (any(low != high)) {
        float3 nits = float3(0.0);
        for (int n = 0; n < 6; n++) { nits += pq_to_nits(taps[n]) * (n % 3 == 1 ? 0.25 : 0.125); }
        mean = nits_to_pq(nits);
    }
    float2 code = chroma_codes(mean, q);
    chroma.write(float4(code * 64.0 / 65535.0, 0.0, 0.0), gid);
}

kernel void lift444(texture2d<float, access::read> src [[texture(0)]],
                    texture2d<float, access::read> lut [[texture(1)]],
                    texture2d<float, access::write> luma [[texture(2)]],
                    texture2d<float, access::write> chroma [[texture(3)]],
                    constant Quant &q [[buffer(0)]],
                    uint2 gid [[thread_position_in_grid]]) {
    if (gid.x >= chroma.get_width() || gid.y >= chroma.get_height()) { return; }
    const float3 k = float3(0.2627, 0.6780, 0.0593);
    float3 rgb = lifted(src, lut, gid);
    float y = round(q.luma_offset + q.luma_scale * dot(rgb, k));
    luma.write(float4(y * 64.0 / 65535.0), gid);
    float2 code = chroma_codes(rgb, q);
    chroma.write(float4(code * 64.0 / 65535.0, 0.0, 0.0), gid);
}
"#;

/// Threads a side in one group; the kernel returns for those past the chroma plane.
const GROUP: usize = 16;

/// The device's half of the pass: the compiled kernel and the white table. Compiling takes a
/// few hundred milliseconds, so the process does it once and every capture shares the result.
struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    pipeline_444: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    lut: Retained<ProtocolObject<dyn MTLTexture>>,
}

// SAFETY: a Metal device, command queue, pipeline state and texture may each be used from any
// thread; this holds no command buffer or encoder.
unsafe impl Send for Gpu {}
// SAFETY: as above; nothing here changes after `new`.
unsafe impl Sync for Gpu {}

/// The pass for one capture: its output format and its buffers.
pub(crate) struct Lift {
    gpu: &'static Gpu,
    /// The output buffer's format, and its 10-bit code scales.
    code: u32,
    quant: [f32; 4],
    /// Output buffers of the last frame size.
    pool: Mutex<Option<(usize, usize, CFRetained<CVPixelBufferPool>)>>,
    /// Frames converted, and the microseconds they took together.
    spent: [AtomicU64; 2],
}

// SAFETY: a `CVPixelBufferPool` may be used from any thread, and this one is replaced only
// under its mutex; the rest is `Sync` already.
unsafe impl Send for Lift {}
// SAFETY: as above.
unsafe impl Sync for Lift {}

impl Gpu {
    /// The process's one [`Gpu`], made at the first HDR capture.
    fn shared() -> Result<&'static Gpu> {
        static GPU: OnceLock<std::result::Result<Gpu, String>> = OnceLock::new();
        let made = GPU.get_or_init(|| Gpu::new().map_err(|e| format!("{e:#}")));
        made.as_ref().map_err(|e| anyhow!("{e}"))
    }

    fn new() -> Result<Gpu> {
        let device = MTLCreateSystemDefaultDevice().context("no Metal device")?;
        let queue = device.newCommandQueue().context("make a Metal queue")?;
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADER), None)
            .map_err(|e| anyhow!("compile the lift kernel: {}", e.localizedDescription()))?;
        let function = library
            .newFunctionWithName(&NSString::from_str("lift"))
            .context("find the lift kernel")?;
        let pipeline = device
            .newComputePipelineStateWithFunction_error(&function)
            .map_err(|e| anyhow!("build the lift pipeline: {}", e.localizedDescription()))?;
        let function = library
            .newFunctionWithName(&NSString::from_str("lift444"))
            .context("find the 4:4:4 lift kernel")?;
        let pipeline_444 = device
            .newComputePipelineStateWithFunction_error(&function)
            .map_err(|e| {
                anyhow!(
                    "build the 4:4:4 lift pipeline: {}",
                    e.localizedDescription()
                )
            })?;
        let table = plan::lift_white();
        let lut = texture(
            &device,
            None,
            MTLPixelFormat::R16Unorm,
            (table.len(), 1),
            false,
        )?;
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: table.len(),
                height: 1,
                depth: 1,
            },
        };
        // SAFETY: `table` holds one row of `region`'s width in 16-bit texels, the texture's
        // format, and outlives the call, which copies it.
        unsafe {
            lut.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region,
                0,
                NonNull::from(&table).cast(),
                std::mem::size_of_val(&table),
            );
        }
        Ok(Gpu {
            device,
            queue,
            pipeline,
            pipeline_444,
            lut,
        })
    }
}

impl Lift {
    /// The pass that writes 10-bit biplanar buffers at the chroma and range of `code`.
    pub(crate) fn new(code: u32) -> Result<Lift> {
        Ok(Lift {
            gpu: Gpu::shared()?,
            code,
            quant: plan::quantizer(code).context("the lift writes 10-bit YCbCr only")?,
            pool: Mutex::new(None),
            spent: Default::default(),
        })
    }

    /// The mean time one [`Self::convert`] took, in microseconds.
    pub(crate) fn mean_us(&self) -> u64 {
        let [frames, us] = &self.spent;
        us.load(Ordering::Relaxed) / frames.load(Ordering::Relaxed).max(1)
    }

    /// `src` (packed 10-bit RGB, PQ) as a new 10-bit YCbCr buffer, white lifted, tagged
    /// BT.2020 PQ. Returns once the GPU has written it.
    pub(crate) fn convert(&self, src: &CVPixelBuffer) -> Result<CFRetained<CVPixelBuffer>> {
        let start = Instant::now();
        let out = self.run(src)?;
        self.spent[0].fetch_add(1, Ordering::Relaxed);
        self.spent[1].fetch_add(start.elapsed().as_micros() as u64, Ordering::Relaxed);
        Ok(out)
    }

    fn run(&self, src: &CVPixelBuffer) -> Result<CFRetained<CVPixelBuffer>> {
        let (w, h) = (CVPixelBufferGetWidth(src), CVPixelBufferGetHeight(src));
        let out = self.buffer(w, h)?;
        let chroma = (
            CVPixelBufferGetWidthOfPlane(&out, 1),
            CVPixelBufferGetHeightOfPlane(&out, 1),
        );
        // Three textures are made per frame. The GPU wait dwarfs that; cache them by surface
        // if a profile ever names them.
        let from =
            CVPixelBufferGetIOSurface(Some(src)).context("the captured buffer has no surface")?;
        let to =
            CVPixelBufferGetIOSurface(Some(&out)).context("the output buffer has no surface")?;
        let source = texture(
            &self.gpu.device,
            Some((&from, 0)),
            MTLPixelFormat::BGR10A2Unorm,
            (w, h),
            false,
        )?;
        let luma = texture(
            &self.gpu.device,
            Some((&to, 0)),
            MTLPixelFormat::R16Unorm,
            (w, h),
            true,
        )?;
        let cbcr = texture(
            &self.gpu.device,
            Some((&to, 1)),
            MTLPixelFormat::RG16Unorm,
            chroma,
            true,
        )?;
        let commands = (self.gpu.queue.commandBuffer()).context("make a command buffer")?;
        let pass = commands
            .computeCommandEncoder()
            .context("make a compute pass")?;
        let pipeline = if matches!(&self.code.to_be_bytes(), b"x444" | b"xf44") {
            &self.gpu.pipeline_444
        } else {
            &self.gpu.pipeline
        };
        pass.setComputePipelineState(pipeline);
        // SAFETY: four live textures at the indices the kernel declares, each retained past
        // `waitUntilCompleted`; `quant` is the kernel's 16-byte `Quant`, copied by the call.
        unsafe {
            for (index, t) in [&source, &self.gpu.lut, &luma, &cbcr]
                .into_iter()
                .enumerate()
            {
                pass.setTexture_atIndex(Some(t), index);
            }
            pass.setBytes_length_atIndex(
                NonNull::from(&self.quant).cast(),
                std::mem::size_of_val(&self.quant),
                0,
            );
        }
        let groups = MTLSize {
            width: chroma.0.div_ceil(GROUP),
            height: chroma.1.div_ceil(GROUP),
            depth: 1,
        };
        let side = MTLSize {
            width: GROUP,
            height: GROUP,
            depth: 1,
        };
        pass.dispatchThreadgroups_threadsPerThreadgroup(groups, side);
        pass.endEncoding();
        commands.commit();
        commands.waitUntilCompleted();
        if commands.status() != MTLCommandBufferStatus::Completed {
            let why = commands
                .error()
                .map(|e| e.localizedDescription().to_string());
            bail!(
                "the lift pass did not complete: {}",
                why.unwrap_or_default()
            );
        }
        // SAFETY: a live buffer no reader has seen yet; static keys and values.
        unsafe {
            for (key, value) in [
                (
                    kCVImageBufferColorPrimariesKey,
                    kCVImageBufferColorPrimaries_ITU_R_2020,
                ),
                (
                    kCVImageBufferTransferFunctionKey,
                    kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ,
                ),
                (
                    kCVImageBufferYCbCrMatrixKey,
                    kCVImageBufferYCbCrMatrix_ITU_R_2020,
                ),
            ] {
                out.set_attachment(key, value, CVAttachmentMode::ShouldPropagate);
            }
            if matches!(&self.code.to_be_bytes(), b"x420" | b"xf20") {
                out.set_attachment(
                    kCVImageBufferChromaLocationTopFieldKey,
                    kCVImageBufferChromaLocation_Left,
                    CVAttachmentMode::ShouldPropagate,
                );
            }
        }
        Ok(out)
    }

    /// A buffer of `w` by `h` from the pool, which is made again when the size changes.
    fn buffer(&self, w: usize, h: usize) -> Result<CFRetained<CVPixelBuffer>> {
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(&*pool, Some((pw, ph, _)) if (*pw, *ph) == (w, h)) {
            *pool = Some((w, h, new_pool(w, h, self.code)?));
        }
        let (_, _, pool) = pool.as_ref().context("no buffer pool")?;
        let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
        // SAFETY: a live pool and a valid out pointer.
        let status =
            unsafe { CVPixelBufferPool::create_pixel_buffer(None, pool, NonNull::from(&mut out)) };
        let buffer = NonNull::new(out).filter(|_| status == 0);
        // SAFETY: a successful create hands over one retain.
        buffer
            .map(|b| unsafe { CFRetained::from_raw(b) })
            .ok_or_else(|| anyhow!("take a {w}x{h} buffer from the pool: CVReturn {status}"))
    }
}

/// A pool of IOSurface-backed `code` buffers, which the GPU writes and the encoder reads
/// with no copy.
fn new_pool(w: usize, h: usize, code: u32) -> Result<CFRetained<CVPixelBufferPool>> {
    // An empty dictionary asks for default IOSurface properties.
    let surface = CFDictionary::<CFString, CFType>::empty();
    let numbers = [i64::from(code), w as i64, h as i64].map(CFNumber::new_i64);
    let surface: &CFType = surface.as_opaque().as_ref();
    // SAFETY: immutable keys CoreVideo exports.
    let keys = unsafe {
        [
            kCVPixelBufferPixelFormatTypeKey,
            kCVPixelBufferWidthKey,
            kCVPixelBufferHeightKey,
            kCVPixelBufferIOSurfacePropertiesKey,
        ]
    };
    let [format, width, height] = &numbers;
    let values: [&CFType; 4] = [format.as_ref(), width.as_ref(), height.as_ref(), surface];
    let attrs = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    let mut out: *mut CVPixelBufferPool = std::ptr::null_mut();
    // SAFETY: an attributes dictionary of the documented types and a valid out pointer.
    let status = unsafe {
        CVPixelBufferPool::create(None, None, Some(attrs.as_opaque()), NonNull::from(&mut out))
    };
    let pool = NonNull::new(out).filter(|_| status == 0);
    // SAFETY: a successful create hands over one retain.
    pool.map(|p| unsafe { CFRetained::from_raw(p) })
        .ok_or_else(|| anyhow!("make a {w}x{h} buffer pool: CVReturn {status}"))
}

/// A 2D texture of `size`: on `plane` of a surface, or the device's own. `write` lets the
/// kernel write it.
fn texture(
    device: &ProtocolObject<dyn MTLDevice>,
    plane: Option<(&IOSurfaceRef, usize)>,
    format: MTLPixelFormat,
    size: (usize, usize),
    write: bool,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>> {
    // SAFETY: a plain descriptor for a 2D texture with no mipmaps.
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, size.0, size.1, false,
        )
    };
    descriptor.setUsage(if write {
        MTLTextureUsage::ShaderWrite
    } else {
        MTLTextureUsage::ShaderRead
    });
    let made = match plane {
        Some((surface, index)) => {
            device.newTextureWithDescriptor_iosurface_plane(&descriptor, surface, index)
        }
        None => device.newTextureWithDescriptor(&descriptor),
    };
    made.with_context(|| format!("make a {}x{} {format:?} texture", size.0, size.1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_video::{
        CVPixelBufferCreate, CVPixelBufferGetBaseAddress, CVPixelBufferGetBaseAddressOfPlane,
        CVPixelBufferGetBytesPerRow, CVPixelBufferGetBytesPerRowOfPlane,
        CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    };

    const X420: u32 = u32::from_be_bytes(*b"x420");
    const X444: u32 = u32::from_be_bytes(*b"x444");
    const L10R: u32 = u32::from_be_bytes(*b"l10r");

    /// The pass, or `None` on a machine with no GPU to run it.
    fn lift() -> Option<Lift> {
        let lift = Lift::new(X420);
        if let Err(e) = &lift {
            eprintln!("skipped: {e:#}");
        }
        lift.ok()
    }

    /// A packed 10-bit RGB buffer of `w` by `h`, each pixel `rgb(x, y)`.
    fn source(
        w: usize,
        h: usize,
        rgb: impl Fn(usize, usize) -> [u32; 3],
    ) -> CFRetained<CVPixelBuffer> {
        let surface = CFDictionary::<CFString, CFType>::empty();
        // SAFETY: an immutable key CoreVideo exports.
        let key = unsafe { kCVPixelBufferIOSurfacePropertiesKey };
        let attrs =
            CFDictionary::<CFString, CFDictionary>::from_slices(&[key], &[surface.as_opaque()]);
        let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
        // SAFETY: a plain create; the buffer is locked across the writes, each inside its row.
        unsafe {
            let made = CVPixelBufferCreate(
                None,
                w,
                h,
                L10R,
                Some(attrs.as_opaque()),
                NonNull::from(&mut out),
            );
            assert_eq!(made, 0);
            let buffer = CFRetained::from_raw(NonNull::new(out).unwrap());
            CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
            let base = CVPixelBufferGetBaseAddress(&buffer).cast::<u8>();
            let pitch = CVPixelBufferGetBytesPerRow(&buffer);
            for y in 0..h {
                for x in 0..w {
                    let [r, g, b] = rgb(x, y);
                    let px = (3 << 30) | (r << 20) | (g << 10) | b;
                    base.add(y * pitch + x * 4)
                        .cast::<u32>()
                        .write_unaligned(px);
                }
            }
            CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
            buffer
        }
    }

    /// The 10-bit `(Y', Cb, Cr)` at pixel `(x, y)` of a biplanar buffer.
    fn read(buffer: &CVPixelBuffer, x: usize, y: usize) -> [u16; 3] {
        // SAFETY: the buffer is locked across the reads, each inside its plane.
        unsafe {
            CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
            let luma = CVPixelBufferGetBaseAddressOfPlane(buffer, 0).cast::<u8>();
            let chroma = CVPixelBufferGetBaseAddressOfPlane(buffer, 1).cast::<u8>();
            let lp = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0);
            let cp = CVPixelBufferGetBytesPerRowOfPlane(buffer, 1);
            let sub = if CVPixelBufferGetWidthOfPlane(buffer, 1) == CVPixelBufferGetWidth(buffer) {
                1
            } else {
                2
            };
            let at =
                |base: *mut u8, offset: usize| base.add(offset).cast::<u16>().read_unaligned() >> 6;
            let out = [
                at(luma, y * lp + x * 2),
                at(chroma, (y / sub) * cp + (x / sub) * 4),
                at(chroma, (y / sub) * cp + (x / sub) * 4 + 2),
            ];
            CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
            out
        }
    }

    /// What the kernel must write for a pixel of 10-bit PQ `rgb`, by the same arithmetic.
    fn expected(rgb: [u32; 3]) -> [f64; 3] {
        expected_mean(&[(rgb, 1.0)])
    }

    /// What the kernel must write for the mean light of `taps`, each a 10-bit PQ pixel and its
    /// weight, before rounding.
    fn expected_mean(taps: &[([u32; 3], f64)]) -> [f64; 3] {
        let lut = plan::lift_white();
        let nits = |code: u32| {
            let p = (f64::from(lut[code as usize]) / 65535.0).powf(1.0 / 78.84375);
            let light = (p - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * p);
            10_000.0 * light.powf(1.0 / 0.1593017578125)
        };
        let [r, g, b] = std::array::from_fn(|c| {
            plan::pq_signal(taps.iter().map(|(rgb, weight)| nits(rgb[c]) * weight).sum())
        });
        let y = 0.2627 * r + 0.6780 * g + 0.0593 * b;
        [
            64.0 + 876.0 * y,
            512.0 + 896.0 * (b - y) / 1.8814,
            512.0 + 896.0 * (r - y) / 1.4746,
        ]
    }

    /// The kernel on a real GPU: white moves to 203 nits, grey stays neutral, red stays red.
    #[test]
    fn the_pass_lifts_white_and_keeps_colour() {
        let Some(lift) = lift() else { return };
        let white = (plan::pq_signal(100.0) * 1023.0).round() as u32;
        // Sixteen-pixel columns, so each 2x2 chroma block holds one colour.
        let colours = [[0, 0, 0], [white; 3], [white, 0, 0], [300, 520, 700]];
        let out = lift
            .convert(&source(64, 16, |x, _| colours[x / 16]))
            .unwrap();
        for (i, rgb) in colours.into_iter().enumerate() {
            let got = read(&out, i * 16 + 8, 8);
            for (plane, (got, want)) in got.into_iter().zip(expected(rgb)).enumerate() {
                let off = (f64::from(got) - want).abs();
                assert!(off <= 1.0, "colour {i} plane {plane}: {got} vs {want}");
            }
        }
        // White: the 10-bit studio code of 203 nits, and no colour.
        let code = (64.0 + 876.0 * plan::pq_signal(203.0)).round() as i32;
        let [y, cb, cr] = read(&out, 24, 8).map(i32::from);
        assert!((y - code).abs() <= 1, "white is {y}, want {code}");
        assert_eq!((cb, cr), (512, 512), "white has no colour");
    }

    /// The light of a coloured column one pixel wide reaches the chroma samples beside it by its
    /// distance from them: samples sit on the even columns.
    #[test]
    fn a_420_chroma_sample_sits_on_its_left_column() {
        let Some(lift) = lift() else { return };
        let colour = [640, 0, 0];
        // The first sample's left neighbour is its own column again.
        for (column, weights) in [
            (0, [0.75, 0.0, 0.0]),
            (2, [0.0, 0.5, 0.0]),
            (3, [0.0, 0.25, 0.25]),
        ] {
            let paint = |x, _| if x == column { colour } else { [0; 3] };
            let out = lift.convert(&source(16, 4, paint)).unwrap();
            for (sample, weight) in weights.into_iter().enumerate() {
                let got = read(&out, sample * 2, 1);
                let want = expected_mean(&[(colour, weight), ([0; 3], 1.0 - weight)]);
                for plane in 1..3 {
                    let off = (f64::from(got[plane]) - want[plane]).abs();
                    assert!(
                        off <= 1.0,
                        "column {column}, sample {sample}, plane {plane}: {} vs {}",
                        got[plane],
                        want[plane]
                    );
                }
            }
        }
    }

    /// Thin detail keeps its colour at 4:2:0: every chroma sample is the PQ code of its six
    /// pixels' mean light, within the rounding to 10 bits.
    #[test]
    fn a_mixed_420_footprint_averages_light() {
        let Some(lift) = lift() else { return };
        let white = (plan::pq_signal(100.0) * 1023.0).round() as u32;
        const W: usize = 24;
        const H: usize = 12;
        // Red lines one pixel wide on black, on odd and even columns, then on odd and even rows.
        let lines = |x: usize, y: usize| {
            let on = if y < 6 { x % 5 == 0 } else { y % 3 == 0 };
            [if on { white } else { 0 }, 0, 0]
        };
        // Black strokes on white, upright and level. An upright stroke's edges fall inside a
        // pixel, which keeps red on its left side and blue on its right.
        let text = |x: usize, y: usize| match (x % 7, y % 5) {
            (_, 4) | (3, _) => [0; 3],
            (2, _) => [white, 0, 0],
            (4, _) => [0, 0, white],
            _ => [white; 3],
        };
        let check = |name: &str, paint: &dyn Fn(usize, usize) -> [u32; 3]| {
            let out = lift.convert(&source(W, H, paint)).unwrap();
            for (x, y) in (0..H / 2).flat_map(|y| (0..W / 2).map(move |x| (x * 2, y * 2))) {
                let columns = [(x.saturating_sub(1), 0.125), (x, 0.25), (x + 1, 0.125)];
                let taps: Vec<_> = [y, y + 1]
                    .into_iter()
                    .flat_map(|y| columns.map(|(x, weight)| (paint(x, y), weight)))
                    .collect();
                let (got, want) = (read(&out, x, y), expected_mean(&taps));
                for plane in 1..3 {
                    let off = (f64::from(got[plane]) - want[plane]).abs();
                    assert!(
                        off <= 0.55,
                        "{name} at {x},{y} plane {plane}: {} vs {}",
                        got[plane],
                        want[plane]
                    );
                }
            }
        };
        check("red lines", &lines);
        check("black text", &text);
    }

    /// A flat area is not decoded and encoded again: its 4:2:0 codes are the 4:4:4 kernel's,
    /// which averages nothing, bit for bit.
    #[test]
    fn a_flat_420_footprint_keeps_its_codes() {
        let Some(lift) = lift() else { return };
        let full = Lift::new(X444).expect("4:4:4 lift pipeline");
        // Four-pixel columns: the footprint of each column's second chroma sample is inside it.
        let colour = |i: usize| [i * 7, i * 401, i * 613].map(|c| (c % 1024) as u32);
        let src = source(4096 * 4, 2, |x, _| colour(x / 4));
        let (out, want) = (lift.convert(&src).unwrap(), full.convert(&src).unwrap());
        for i in 0..4096 {
            let x = i * 4 + 2;
            assert_eq!(read(&out, x, 0), read(&want, x, 0), "{:?}", colour(i));
        }
    }

    /// Adjacent pixels keep their different chroma samples instead of averaging them.
    #[test]
    fn the_444_pass_keeps_single_pixel_colour_edges() {
        if MTLCreateSystemDefaultDevice().is_none() {
            return;
        }
        let lift = Lift::new(X444).expect("4:4:4 lift pipeline");
        let colours = [[640, 0, 0], [0, 0, 640], [520; 3]];
        let out = lift.convert(&source(12, 4, |x, _| colours[x % 3])).unwrap();
        assert_eq!(CVPixelBufferGetWidthOfPlane(&out, 1), 12);
        assert_eq!(CVPixelBufferGetHeightOfPlane(&out, 1), 4);
        for (x, rgb) in colours.into_iter().enumerate() {
            for (got, want) in read(&out, x, 1).into_iter().zip(expected(rgb)) {
                assert!(
                    (f64::from(got) - want).abs() <= 1.0,
                    "pixel {x}: {got} vs {want}"
                );
            }
        }
    }

    /// An odd size: the last column and row have half a chroma block, and still get written.
    #[test]
    fn an_odd_size_is_written_to_its_edge() {
        let Some(lift) = lift() else { return };
        let white = (plan::pq_signal(100.0) * 1023.0).round() as u32;
        let out = lift.convert(&source(33, 17, |_, _| [white; 3])).unwrap();
        let want = expected([white; 3]).map(|v| v.round() as u16);
        assert_eq!(read(&out, 32, 16), want);
        assert_eq!(read(&out, 0, 0), want);
    }

    /// What one frame costs on this machine's GPU. Run by hand:
    /// `cargo test -p pf-capture --release -- --ignored --nocapture the_pass_takes`
    #[test]
    #[ignore = "a timing, not a check"]
    fn the_pass_takes() {
        if MTLCreateSystemDefaultDevice().is_none() {
            return;
        }
        for (w, h) in [(1920, 1080), (3840, 2160), (5120, 1440)] {
            let src = source(w, h, |x, _| [(x % 1024) as u32; 3]);
            for (name, code) in [("4:2:0", X420), ("4:4:4", X444)] {
                let lift = Lift::new(code).unwrap();
                for _ in 0..20 {
                    lift.convert(&src).unwrap();
                }
                // A stream holds a few frames at a time, so the pool hands buffers back out.
                let mut held = std::collections::VecDeque::new();
                let start = Instant::now();
                for _ in 0..200 {
                    held.push_back(lift.convert(&src).unwrap());
                    if held.len() > 4 {
                        held.pop_front();
                    }
                }
                let us = start.elapsed().as_micros() / 200;
                eprintln!("{w}x{h} {name}: {us} us a frame");
            }
        }
    }
}
