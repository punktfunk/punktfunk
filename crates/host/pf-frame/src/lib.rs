//! Capture↔encode frame vocabulary.
//!
//! [`PixelFormat`], [`CapturedFrame`], and [`FramePayload`] are the types both sides
//! speak. Leaf crate so `pf-capture` and `pf-encode` share them without depending on
//! each other. GPU payloads own the backends below: `FramePayload::Cuda` is a
//! [`pf_zerocopy::DeviceBuffer`], `FramePayload::D3d11` a [`dxgi::D3d11Frame`].
//!
//! Same seam: [`hdr`] (HDR10 static metadata / SEI, the HDR capture latch),
//! [`health`] (capture-stall classifier), [`recovery`] (its escalation ladder),
//! [`metronome`] (periodic-stall detector), [`pace`] (stream-rate credit and timestamps
//! for a faster panel), [`thread_qos`], [`session_tuning`], and on Windows [`dxgi`]
//! (capture identity + D3D11 device), [`d3d11_map`] (a `Map` as a borrow) and [`privilege`]
//! (token privileges).

pub mod hdr;
pub use hdr::HdrMeta;
pub mod health;
pub mod metronome;
pub mod pace;
pub mod recovery;
pub mod session_tuning;
pub mod thread_qos;

#[cfg(target_os = "windows")]
pub mod d3d11_map;
#[cfg(target_os = "windows")]
pub mod dxgi;
#[cfg(target_os = "windows")]
pub mod privilege;

/// Capture negotiates this; each encoder maps it to its own input surface. Linux backends
/// widen a 24-bit CPU payload to 4 bytes (`pf_encode`'s `cpu_ingest`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Bgrx,
    Rgbx,
    Bgra,
    Rgba,
    Rgb,
    Bgr,
    /// Packed `R10G10B10A2` (DXGI `R10G10B10A2_UNORM`), 4 bpp. HDR capture writes BT.2020 PQ
    /// here; NVENC ingests it as `ABGR10` for HEVC Main10 / HDR10.
    Rgb10a2,
    /// Same `R10G10B10A2` memory as [`Rgb10a2`](Self::Rgb10a2), but sRGB expanded 8→10 — not PQ.
    /// Separate so the encoder's colour signalling cannot stamp PQ VUI on SDR frames (BT.709).
    Rgb10a2Sdr,
    /// 8-bit BT.709 YUV 4:2:0 (DXGI `NV12`) at the session's range ([`OutputFormat::full_range`]).
    /// D3D11 video-processor output so CSC does not contend with the 3D engine; NVENC ingests
    /// `NV12` natively (no RGB→YUV).
    Nv12,
    /// 10-bit YUV 4:2:0 (DXGI `P010`) at the session's range: BT.2020 PQ, or BT.709 SDR from
    /// gamescope on Linux. The session's HDR verdict says which, never the format. NVENC
    /// `YUV420_10BIT`.
    P010,
    /// 10-bit biplanar YUV 4:4:4, with both planes at full resolution and samples in the
    /// high ten bits of each 16-bit word. macOS CoreVideo x444/xf44.
    P410,
    /// Linear scRGB half floats (DXGI `R16G16B16A16_FLOAT`), 8 bpp: what Windows composes an
    /// HDR or SDR wide-colour desktop in. 1.0 is 80 nits, BT.709 primaries. GPU-only; AMF
    /// ingests it as `RGBA_F16`.
    RgbaF16,
    /// Planar 8-bit YUV 4:4:4 (BT.709, the session's range). GPU-only ([`FramePayload::Cuda`],
    /// `PlaneLayout::Yuv444`); never a CPU payload. NVENC Range-Extensions.
    Yuv444,
    /// Packed `x:R:G:B 2:10:10:10` LE (SPA `xRGB_210LE`, DRM `XR30`, NVENC `ARGB10`).
    /// As a u32: B 0-9, G 10-19, R 20-29. Linux 10-bit screencast: BT.2020 PQ, or BT.709 SDR
    /// from gamescope. Not used on Windows.
    X2Rgb10,
    /// Packed `x:B:G:R 2:10:10:10` LE (SPA `xBGR_210LE`, DRM `XB30`, NVENC `ABGR10`).
    /// As a u32: R 0-9, G 10-19, B 20-29 — same memory as Windows [`Rgb10a2`](Self::Rgb10a2).
    /// Do not fold into `Rgb10a2`: Linux vs Windows HDR stay distinct.
    X2Bgr10,
}

impl PixelFormat {
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            PixelFormat::Rgb | PixelFormat::Bgr => 3,
            // Three full-res 1-byte planes; GPU-only (no CPU payload).
            PixelFormat::Yuv444 => 3,
            PixelFormat::P410 => 6,
            PixelFormat::RgbaF16 => 8,
            _ => 4,
        }
    }

    /// Linux packed 10-bit RGB. Not Windows `Rgb10a2`.
    pub fn is_rgb10(self) -> bool {
        matches!(self, PixelFormat::X2Rgb10 | PixelFormat::X2Bgr10)
    }

    /// Packed Linux 10-bit RGB or a 10-bit biplanar YUV buffer. The session determines
    /// its colour space.
    pub fn is_ten_bit(self) -> bool {
        self.is_rgb10() || matches!(self, PixelFormat::P010 | PixelFormat::P410)
    }
}

#[cfg(test)]
mod cursor_crop_tests {
    use super::{crop_cursor_rgba, CURSOR_OVERLAY_MAX};

    #[test]
    fn an_oversized_cursor_keeps_its_top_left_rows_unsheared() {
        let (w, h) = (CURSOR_OVERLAY_MAX + 32, 3);
        let rgba: Vec<u8> = (0..w * h).flat_map(|i| i.to_le_bytes()).collect();
        let (out, cw, ch) = crop_cursor_rgba(rgba, w, h);
        assert_eq!((cw, ch), (CURSOR_OVERLAY_MAX, 3));
        assert_eq!(out.len(), (cw * ch * 4) as usize);
        // Row 1 starts at source pixel `w`, not at the byte after row 0's crop.
        assert_eq!(out[(cw * 4) as usize..][..4], w.to_le_bytes());
    }

    #[test]
    fn a_cursor_within_the_cap_passes_through() {
        let rgba = vec![7u8; 32 * 32 * 4];
        assert_eq!(crop_cursor_rgba(rgba.clone(), 32, 32), (rgba, 32, 32));
    }
}

#[cfg(test)]
mod pixel_format_tests {
    use super::PixelFormat;

    #[test]
    fn p010_is_ten_bit_but_not_packed_rgb() {
        assert!(PixelFormat::P010.is_ten_bit());
        assert!(!PixelFormat::P010.is_rgb10());
        assert!(PixelFormat::P410.is_ten_bit());
        assert!(!PixelFormat::P410.is_rgb10());
        assert!(PixelFormat::X2Bgr10.is_ten_bit());
        assert!(!PixelFormat::Nv12.is_ten_bit());
        assert!(!PixelFormat::Bgrx.is_ten_bit());
    }
}

/// SPA/our [`PixelFormat`] → DRM FourCC for dmabuf import and the modifier offer. SPA `BGRx`
/// is DRM `XRGB8888` (memory B,G,R,X). [`PixelFormat::from_drm_fourcc`] is the inverse.
#[cfg(target_os = "linux")]
pub fn drm_fourcc(format: PixelFormat) -> Option<u32> {
    use pf_zerocopy::drm;
    use PixelFormat::*;
    Some(match format {
        Bgrx => drm::XR24,
        Bgra => drm::AR24,
        Rgbx => drm::XB24,
        Rgba => drm::AB24,
        // One LINEAR dmabuf, Y then interleaved UV.
        Nv12 => drm::NV12,
        X2Rgb10 => drm::XR30,
        X2Bgr10 => drm::XB30,
        P010 => drm::P010,
        // 24-bit packed RGB/BGR have no dmabuf import here; use the CPU path.
        // Rgb10a2/Rgb10a2Sdr/RgbaF16 are Windows formats; Yuv444 is convert output, never a
        // capture source.
        Rgb | Bgr | Rgb10a2 | Rgb10a2Sdr | RgbaF16 | Yuv444 | P410 => return None,
    })
}

#[cfg(target_os = "linux")]
impl PixelFormat {
    /// The inverse of [`drm_fourcc`]. A fourcc no capture produces (`AR30`, `AB30`) is `None`.
    pub fn from_drm_fourcc(fourcc: u32) -> Option<PixelFormat> {
        use pf_zerocopy::drm;
        Some(match fourcc {
            drm::XR24 => PixelFormat::Bgrx,
            drm::AR24 => PixelFormat::Bgra,
            drm::XB24 => PixelFormat::Rgbx,
            drm::AB24 => PixelFormat::Rgba,
            drm::NV12 => PixelFormat::Nv12,
            drm::XR30 => PixelFormat::X2Rgb10,
            drm::XB30 => PixelFormat::X2Bgr10,
            drm::P010 => PixelFormat::P010,
            _ => return None,
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod drm_fourcc_tests {
    use super::{drm_fourcc, PixelFormat};

    /// Both directions agree: every format with a fourcc maps back to itself, and every
    /// fourcc with a format maps back to its code.
    #[test]
    fn drm_fourcc_round_trips() {
        use PixelFormat::*;
        let all = [
            Bgrx, Rgbx, Bgra, Rgba, Rgb, Bgr, Rgb10a2, Rgb10a2Sdr, Nv12, P010, P410, RgbaF16,
            Yuv444, X2Rgb10, X2Bgr10,
        ];
        let mut mapped = 0;
        for f in all {
            if let Some(code) = drm_fourcc(f) {
                assert_eq!(PixelFormat::from_drm_fourcc(code), Some(f), "{f:?}");
                mapped += 1;
            }
        }
        assert_eq!(mapped, 8);
        use pf_zerocopy::drm;
        let codes = [
            drm::XR24,
            drm::AR24,
            drm::XB24,
            drm::AB24,
            drm::XR30,
            drm::AR30,
            drm::XB30,
            drm::AB30,
            drm::NV12,
            drm::P010,
        ];
        for code in codes {
            if let Some(f) = PixelFormat::from_drm_fourcc(code) {
                assert_eq!(drm_fourcc(f), Some(code), "{code:#x}");
            }
        }
        assert_eq!(PixelFormat::from_drm_fourcc(drm::AR30), None);
    }
}

/// What a virtual-output capturer produces, resolved once per session and passed into
/// `capture_virtual_output`. Capture must not re-derive the encode backend from this —
/// a mismatch would put CPU frames on a GPU encoder. Linux portal capture ignores it
/// (PipeWire negotiates its own format).
#[derive(Clone, Copy, Debug)]
pub struct OutputFormat {
    /// GPU-resident frames: D3D11 on Windows (zero-copy for NVENC/AMF/QSV), dmabuf or CUDA on
    /// Linux. `false` for the software encoder, and for Linux NVENC 4:4:4 without zero-copy.
    pub gpu: bool,
    /// 10-bit HDR: IDD-push FP16 → `P010` (or `Rgb10a2` for 4:4:4). `false` = SDR, 8-bit or
    /// (`ten_bit_sdr`) 10-bit.
    pub hdr: bool,
    /// 10-bit SDR (`bit_depth == 10`, HDR off). Windows IDD-push expands BGRA 8→10 into
    /// [`PixelFormat::Rgb10a2Sdr`]; on Linux it makes the pipewire capturer keep packed RGB
    /// (skip the NV12 convert) so direct-NVENC can widen 8→10. NVENC encodes Main10 under
    /// BT.709 VUI. Mutually exclusive with `hdr`.
    pub ten_bit_sdr: bool,
    /// The source composites 10-bit SDR itself (Linux: our gamescope from `+pfhdr26`), so the
    /// capturer offers its P010 and packed 10-bit formats under BT.709 ahead of 8-bit. Implies
    /// `ten_bit_sdr`. Always `false` on Windows.
    pub sdr10_native: bool,
    /// Full-chroma 4:4:4: capturer must not subsample. Windows IDD-push passes BGRA through
    /// (skip BGRA→NV12) so NVENC CSCs to 4:4:4 under the VUI matrix. Linux converts tiled
    /// dmabufs to planar YUV444; without zero-copy it takes CPU RGB that NVENC converts to
    /// 4:4:4 itself. `false` on every 4:2:0 session.
    pub chroma_444: bool,
    /// PyroWave session. Windows: the IDD-push out-ring must be `SHARED | SHARED_NTHANDLE`
    /// with a shared fence after each convert (`design/pyrowave-windows-host-zerocopy.md`);
    /// never BGRA-passthrough. Linux: raw-dmabuf passthrough. `false` for every other codec.
    pub pyrowave: bool,
    /// This session's encoder can ingest producer-native NV12
    /// (`pf_encode::Resolved::native_nv12_ok`: the AMD/Intel passthrough or NVENC's raw lane).
    /// Capture offers gamescope the NV12 pod only when set: every other Linux arm reads packed
    /// RGB. Always `false` on Windows.
    pub nv12_native: bool,
    /// Cursor-forward channel: Windows IDD-push delivers the driver's hardware-cursor
    /// section so DWM stops compositing the pointer; capturer surfaces it via
    /// `Capturer::cursor()`. Ignored on Linux (`SPA_META_Cursor` already separates it).
    pub hw_cursor: bool,
    /// The range of the YUV that capture converts or asks a producer for (Linux SDR: the NV12
    /// and P010 pods, the zero-copy converters). `false` is studio. The encoder signals the same
    /// range from `pf_encode::OpenParams::full_range`. Ignored on Windows, whose driver converts.
    pub full_range: bool,
}

impl OutputFormat {
    /// The spike and `mirror-test` paths, which do not build a [`SessionPlan`]. `gpu` is the
    /// encoder's residency (`pf_encode::Resolved::is_gpu`); capture never re-derives it.
    /// Sessions use `SessionPlan::output_format()` instead.
    pub fn resolve(hdr: bool, gpu: bool) -> Self {
        OutputFormat {
            gpu,
            hdr,
            // No 10-bit SDR, 4:4:4, PyroWave or cursor-forward: a session plan sets them.
            ten_bit_sdr: false,
            sdr10_native: false,
            chroma_444: false,
            pyrowave: false,
            hw_cursor: false,
            // No codec here to ask `Resolved::native_nv12_ok`, so capture offers packed RGB.
            nv12_native: false,
            full_range: true,
        }
    }
}

/// Encode-time cursor bitmap for GPU payloads (Cuda/Dmabuf) whose pixels never hit the CPU.
/// CPU de-pad composites inline and leaves this `None`. `rgba` is `Arc` so every frame is a
/// refcount bump; `serial` changes only with the image so the encoder re-uploads on change
/// and otherwise moves a push-constant.
#[derive(Clone)]
pub struct CursorOverlay {
    /// Top-left in frame pixels (already = reported position − hotspot).
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    /// Straight-alpha RGBA, `w*h*4`.
    pub rgba: std::sync::Arc<Vec<u8>>,
    /// Bumps when `rgba`/`w`/`h` change; stable across position-only moves.
    pub serial: u64,
    /// Hotspot within `w`×`h`. Blend paths ignore it (`x`/`y` are already adjusted); the
    /// cursor-forward channel ships it so a locally-drawn OS cursor points at the right pixel.
    pub hot_x: u32,
    pub hot_y: u32,
    /// Compositor pointer visibility. `false` = host app hid the pointer. The encode loop
    /// strips invisible overlays before any blend, so encoders may treat `Some` as "draw it".
    pub visible: bool,
}

/// Side of every encoder's cursor texture. The blends upload it as one contiguous block, so a
/// wider bitmap must be cut down before it becomes an overlay ([`crop_cursor_rgba`]).
pub const CURSOR_OVERLAY_MAX: u32 = 256;

/// `rgba` (`w`×`h`, 4 bytes a pixel) cut to its top-left [`CURSOR_OVERLAY_MAX`] square. The
/// top-left and the hotspot stay put; only pixels past the cap are lost.
pub fn crop_cursor_rgba(rgba: Vec<u8>, w: u32, h: u32) -> (Vec<u8>, u32, u32) {
    let (cw, ch) = (w.min(CURSOR_OVERLAY_MAX), h.min(CURSOR_OVERLAY_MAX));
    if (cw, ch) == (w, h) {
        return (rgba, w, h);
    }
    let (row, src_row) = (cw as usize * 4, w as usize * 4);
    let out = rgba
        .chunks_exact(src_row)
        .take(ch as usize)
        .flat_map(|r| &r[..row])
        .copied()
        .collect();
    (out, cw, ch)
}

impl CursorOverlay {
    /// The bitmap to blend into a BT.2020 PQ frame ([`hdr::srgb_rgba_to_pq`]), cached per bitmap.
    pub fn pq_rgba(&self) -> std::sync::Arc<Vec<u8>> {
        hdr::pq_rgba_cached(&self.rgba)
    }
}

/// Where a captured frame's pixels came from. Host wall-clock PTS advances on every delivered
/// frame — repeats and cursor regenerations included — so it can never prove the SOURCE
/// (compositor/DWM presentation) made progress; this can. Only [`Source`](Self::Source) may feed
/// capture health, source cadence, or recovery-stability decisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameOrigin {
    /// A NEW source image from the compositor/DWM presentation path (or a capturer that does not
    /// distinguish — Linux compositor buffers, synthetic sources — where every delivery is one).
    Source,
    /// Unchanged source pixels re-composed only to move/redraw the cursor overlay (Windows
    /// IDD-push). Encodable and sendable, but no evidence the desktop image changed.
    CursorRegen,
    /// A repeat of the previous frame (a stream hold) — not a captured image at all. Maps to the
    /// existing repeat wire behavior; never serialized separately.
    Hold,
}

/// Frame provenance: [`FrameOrigin`] plus the source progress clocks. `UNTRACKED` (the default)
/// is a capturer that delivers only real frames and tracks no sequence — origin `Source`, both
/// clocks 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Provenance {
    pub origin: FrameOrigin,
    /// Monotonic count of NEW source images this capturer delivered — advances only for
    /// [`FrameOrigin::Source`] and survives ring rebuilds. `0` = untracked.
    pub source_seq: u64,
    /// The source's own present timestamp (Windows: raw QPC ticks from the driver's
    /// `PresentDisplayQPCTime`). Opaque and monotonic; compare, never convert. `0` = unknown.
    pub source_qpc: u64,
}

impl Provenance {
    pub const UNTRACKED: Self = Self {
        origin: FrameOrigin::Source,
        source_seq: 0,
        source_qpc: 0,
    };

    pub fn source(source_seq: u64, source_qpc: u64) -> Self {
        Self {
            origin: FrameOrigin::Source,
            source_seq,
            source_qpc,
        }
    }

    /// A cursor-only regeneration over the LAST source image (`source_seq` unchanged).
    pub fn cursor_regen(source_seq: u64) -> Self {
        Self {
            origin: FrameOrigin::CursorRegen,
            source_seq,
            source_qpc: 0,
        }
    }

    /// A hold/repeat of the last delivered frame (`source_seq` unchanged).
    pub fn hold(source_seq: u64) -> Self {
        Self {
            origin: FrameOrigin::Hold,
            source_seq,
            source_qpc: 0,
        }
    }
}

impl Default for Provenance {
    fn default() -> Self {
        Self::UNTRACKED
    }
}

/// A captured frame. [`format`](Self::format)/dimensions describe the pixels regardless of
/// where they live — [`payload`](Self::payload) is a CPU buffer (the spike/fallback path), a
/// GPU buffer already on the device (the zero-copy path), or no pixels at all
/// ([`FramePayload::Pixelless`]).
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub pts_ns: u64,
    pub format: PixelFormat,
    pub payload: FramePayload,
    /// Encode-time overlay for GPU payloads; `None` when already composited on the CPU de-pad path.
    pub cursor: Option<CursorOverlay>,
    /// Where these pixels came from ([`FrameOrigin`]) and the source progress clocks.
    pub provenance: Provenance,
}

/// Keeps a producer's buffer behind a zero-copy frame out of the producer's pool.
///
/// A dmabuf fd stops the BO from being freed, not from being re-rendered into. Capture
/// attaches this to every raw-passthrough frame it publishes and requeues
/// only when the last clone drops. An async reader (Vulkan encoder ring) clones it into
/// the slot and drops it on the slot fence so stability covers the read window. A
/// consumer that finishes while the frame is alive needs no extra clone.
///
/// Opaque: the guard lives in capture; everyone else only clones and drops.
#[cfg(target_os = "linux")]
pub type FrameHold = std::sync::Arc<dyn std::any::Any + Send + Sync>;

/// A captured frame still in a DMA-BUF. Packed RGB is one plane. Native Linux NV12
/// travels in one fd: Y at `offset`, interleaved UV at `plane1` when the producer
/// reported it. A producer that did not sent one block: the encoder places the UV, at
/// `offset + stride * frame_height` with the shared `stride` unless it knows the driver's layout.
///
/// Owns a *dup* of the buffer's fd so encode can import after capture returns. Content
/// stability across the read window is [`hold`](Self::hold).
#[cfg(target_os = "linux")]
pub struct DmabufFrame {
    pub fd: std::os::fd::OwnedFd,
    /// DRM FourCC (`XR24` for BGRx, `NV12` for native 4:2:0).
    pub fourcc: u32,
    /// DRM format modifier (0 = LINEAR).
    pub modifier: u64,
    /// Second-plane `(offset, stride)` in the same fd (NV12 UV). `None` = not reported,
    /// placed as above. Always `None` for packed RGB.
    pub plane1: Option<(u32, u32)>,
    pub offset: u32,
    pub stride: u32,
    /// Deferred-requeue hold. Every frame a capturer builds carries one: a pool that cannot
    /// spare a buffer publishes no dmabuf frame. `None` is a frame an encoder built for
    /// itself, a probe or a worker's copy of a host frame, with no producer to hold off.
    pub hold: Option<FrameHold>,
    /// Failure state for this producer identity; encoder imports update its scoped latch.
    pub health: pf_zerocopy::ZeroCopyHealth,
    /// Encoder rejection marks this capture broken so the next tick rebuilds its offer.
    pub rebuild: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// A captured frame still in its `CVPixelBuffer`. ScreenCaptureKit hands out IOSurface-backed
/// buffers and VideoToolbox encodes them with no copy. [`CapturedFrame::format`] names the
/// layout the buffer holds.
#[cfg(target_os = "macos")]
pub struct PixelBufferFrame(pub objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>);

// SAFETY: a `CVPixelBuffer` retains and releases atomically, and its pixels are only reached
// under `CVPixelBufferLockBaseAddress`. The frame owns one retain.
#[cfg(target_os = "macos")]
unsafe impl Send for PixelBufferFrame {}
// SAFETY: as above; a shared reference can only retain or lock.
#[cfg(target_os = "macos")]
unsafe impl Sync for PixelBufferFrame {}

pub enum FramePayload {
    /// Tightly-packed CPU pixels in `format`, `width*height*bytes_per_pixel` (no row padding).
    Cpu(Vec<u8>),
    /// No pixels: the encoder already holds the picture (the IDD driver, or a capture worker).
    /// The loop asks it what access units it owes instead of submitting the frame.
    Pixelless,
    /// Pitched buffer on the shared CUDA context (packed 32-bit, NV12 or YUV444: its `layout()`).
    /// Dmabuf already imported into this owned buffer.
    #[cfg(target_os = "linux")]
    Cuda(pf_zerocopy::DeviceBuffer),
    /// Raw DMA-BUF: packed RGB for GPU CSC, or producer-native NV12. Encoder imports without a host copy.
    #[cfg(target_os = "linux")]
    Dmabuf(DmabufFrame),
    /// GPU-resident D3D11 texture (Windows zero-copy: NVENC, AMF, QSV, PyroWave). Owns the
    /// copied frame.
    #[cfg(target_os = "windows")]
    D3d11(dxgi::D3d11Frame),
    /// IOSurface-backed `CVPixelBuffer` (macOS zero-copy: VideoToolbox encodes it in place).
    #[cfg(target_os = "macos")]
    PixelBuffer(PixelBufferFrame),
}

impl CapturedFrame {
    pub fn is_cuda(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            matches!(self.payload, FramePayload::Cuda(_))
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    pub fn is_dmabuf(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            matches!(self.payload, FramePayload::Dmabuf(_))
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }
}
