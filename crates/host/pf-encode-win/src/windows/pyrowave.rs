//! Windows PyroWave host encoder: separate-plane zero-copy D3D11→Vulkan through
//! pyrowave's own compat device (`design/pyrowave-windows-host-zerocopy.md`).
//! Intra-only wavelet; Windows twin of `enc/linux/pyrowave.rs`.
//!
//! Pyrowave owns the Vulkan device, on the GPU of the session's D3D11 device
//! ([`Gpu::open`]). Capture CSC writes two shareable D3D11
//! planes — full-res Y + CbCr (half-res at 4:2:0), R8/R8G8 or R16/R16G16 at 10-bit,
//! full range — imported as NT handles. Separate single/two-component textures import at
//! any size; a planar NV12 does not. A shared D3D11 fence imported as a Vulkan timeline orders the
//! wavelet read after convert. `encode_gpu` runs acquire/encode/release
//! in one pyrowave submission (`VK_QUEUE_FAMILY_EXTERNAL`). Every AU is a
//! keyframe; framing is [`crate::pyrowave_wire`].
//!
//! Capture: pf-encode-session `targets.rs` (`Targets::frame`). Y on `D3d11Frame::texture`,
//! CbCr + fence on `D3d11Frame::pyro`.
// `unsafe_op_in_unsafe_fn` off: this file is pyrowave-sys + D3D11/Vulkan interop.
// Clearing it means deleting markers with no caller contract, not wrapping each call.
#![allow(unsafe_op_in_unsafe_fn)]

// Every `unsafe` block in this module carries a `// SAFETY:` proof (the workspace denies
// `clippy::undocumented_unsafe_blocks`).

use crate::pyrowave_ffi::{forward_log, packetize_to, pw_check, Packets};
use crate::pyrowave_wire::{self, AuLayout, AuStream, FrameBudget};
use crate::{EncodedFrame, Encoder, EncoderCaps};
use anyhow::{bail, Context, Result};
use pf_frame::{CapturedFrame, FramePayload};
use pyrowave_sys as pw;
use std::collections::VecDeque;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET, D3D11_RESOURCE_MISC_SHARED,
    D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIResource1};
use windows::Win32::System::Threading::GetCurrentProcess;

/// Headroom over the per-frame rate budget for block headers + meta.
const BS_SLACK: usize = 256 * 1024;
/// Import-cache cap, above the driver's target ring (`SLOTS` in pf-vdisplay `encode/pool.rs`).
const IMPORT_CACHE_CAP: usize = 8;

/// Texture COM address plus the extent it was imported at.
type PlaneKey = (isize, u32, u32);

// Vulkan #define / flags not emitted by pyrowave-sys bindgen (only C-API-reachable
// enums are). bindgen aliases those as `u32`, so these spec literals assign as-is.
const VK_IMAGE_USAGE_TRANSFER_SRC_BIT: u32 = 0x0000_0001;
const VK_IMAGE_USAGE_TRANSFER_DST_BIT: u32 = 0x0000_0002;
const VK_IMAGE_USAGE_SAMPLED_BIT: u32 = 0x0000_0004;
/// Usage of an imported plane; open confirms the import with this same value.
const PLANE_USAGE: u32 =
    VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
/// `VK_QUEUE_FAMILY_EXTERNAL` (`~0u32 - 1`): D3D11 owns the image; pyrowave
/// acquire/release transitions across the interop boundary.
const VK_QUEUE_FAMILY_EXTERNAL: u32 = 0xFFFF_FFFE;

/// Vulkan formats of the Y and CbCr planes: 16-bit UNORM for a ≥10-bit session, else 8-bit.
fn plane_formats(ten_bit: bool) -> (pw::VkFormat, pw::VkFormat) {
    if ten_bit {
        (
            pw::VkFormat_VK_FORMAT_R16_UNORM,
            pw::VkFormat_VK_FORMAT_R16G16_UNORM,
        )
    } else {
        (
            pw::VkFormat_VK_FORMAT_R8_UNORM,
            pw::VkFormat_VK_FORMAT_R8G8_UNORM,
        )
    }
}

/// A plane like the ones a session hands over: `picture`'s luma, shareable, on `d3d`.
fn trial_plane(d3d: &ID3D11Device, picture: Picture) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: picture.width,
        Height: picture.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: if picture.ten_bit {
            DXGI_FORMAT_R16_UNORM
        } else {
            DXGI_FORMAT_R8_UNORM
        },
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED.0) as u32,
    };
    let mut plane = None;
    // SAFETY: `desc` is fully initialized and `plane` a live out-param.
    unsafe { d3d.CreateTexture2D(&desc, None, Some(&mut plane)) }
        .context("create a shareable PyroWave plane")?;
    plane.context("CreateTexture2D returned no texture")
}

/// Whether `pw_dev` takes the imports a frame makes: `plane` itself, the CbCr format as a D3D11
/// texture with [`PLANE_USAGE`], and the fence as a D3D12 fence. Upstream's
/// `pyrowave_device_confirm_interop_support` also wants handle types and STORAGE usage this path
/// never uses.
///
/// # Safety
/// `pw_dev` is a live pyrowave device and `plane` a [`trial_plane`] of `picture`.
unsafe fn try_imports(
    pw_dev: pw::pyrowave_device,
    plane: &ID3D11Texture2D,
    picture: Picture,
) -> Result<()> {
    let (yf, cf) = plane_formats(picture.ten_bit);
    let bits = if picture.ten_bit { 16 } else { 8 };
    let y = Gpu::import_plane(pw_dev, plane, yf, picture.width, picture.height)
        .with_context(|| format!("import the {bits}-bit Y plane as a D3D11 texture"))?;
    pw::pyrowave_image_destroy(y);
    let cbcr = pw::pyrowave_device_confirm_image_import_support(
        pw_dev,
        pw::VkExternalMemoryHandleTypeFlagBits_VK_EXTERNAL_MEMORY_HANDLE_TYPE_D3D11_TEXTURE_BIT,
        cf,
        PLANE_USAGE,
    );
    anyhow::ensure!(
        cbcr,
        "the device can't import the {bits}-bit CbCr plane as a D3D11 texture"
    );
    let fence = pw::pyrowave_device_confirm_semaphore_import_support(
        pw_dev,
        pw::VkExternalSemaphoreHandleTypeFlagBits_VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_D3D12_FENCE_BIT,
    );
    anyhow::ensure!(
        fence,
        "the device can't import the capture fence as a D3D12 fence"
    );
    Ok(())
}

// Do not raise GPU scheduling here. `pf-frame`'s `dxgi::elevate_gpu_priority_of` owns
// that process-wide (`PUNKTFUNK_GPU_PRIORITY_CLASS`); a second owner races it.

/// What a [`Gpu`] is opened for: the planes' extent, chroma and depth.
#[derive(Clone, Copy)]
struct Picture {
    width: u32,
    height: u32,
    /// 4:4:4 = full-res CbCr plane + `Chroma444` pyrowave objects.
    chroma444: bool,
    /// Depth ≥10: the FP16 CSC writes P010-style full-range codes into 16-bit UNORM planes.
    ten_bit: bool,
}

/// Everything Vulkan: pyrowave's device on the session's GPU, its encoder, and its imports of
/// the capture ring. [`Encoder::reset`] replaces it as one.
struct Gpu {
    dev: pw::pyrowave_device,
    // Null only inside `Gpu::open`.
    enc: pw::pyrowave_encoder,
    // Vulkan timeline alias of the capturer's D3D11 fence; null until first-frame import.
    sync: pw::pyrowave_sync_object,
    // Plane imports and the fence above belong to one ring: the one this encoder drains
    // for its whole life. A second ring needs a new encoder.
    y_images: Vec<(PlaneKey, pw::pyrowave_image)>,
    cbcr_images: Vec<(PlaneKey, pw::pyrowave_image)>,
}

pub struct PyroWaveEncoder {
    /// The device the session's planes live on. A reset opens [`Gpu`] on it again.
    d3d: ID3D11Device,
    /// `None` from a frame that failed until the next reset.
    gpu: Option<Gpu>,
    picture: Picture,
    /// The sequence header says BT.2020/PQ; otherwise BT.709. Implies `Picture::ten_bit`.
    pq: bool,
    budget: FrameBudget,
    /// Boundary and streamed-AU cursor. Encode is synchronous, so an AU is complete before
    /// its first chunk leaves.
    stream: AuStream,
    bitstream: Vec<u8>,
    /// The last frame's packets and wire layout, kept so the next frame reuses their memory.
    packets: Packets,
    layout: AuLayout,
    pending: VecDeque<EncodedFrame>,
}

// SAFETY: encode thread only; pyrowave handles are owned and only touched from
// that thread. Pyrowave submits GPU work only inside the API calls we make.
// D3D11 texture pointers travel as `isize` cache keys, never dereferenced here, and
// `ID3D11Device` is free-threaded.
unsafe impl Send for PyroWaveEncoder {}

impl Gpu {
    /// Open pyrowave's Vulkan device on the GPU of `d3d`, and an encoder on it.
    ///
    /// That GPU has the adapter's PCI ids, and its LUID where the driver reports one. In
    /// session 0 none does, and two cards of one model share their ids, so the GPU is the first
    /// one that imports a plane made on `d3d`.
    fn open(d3d: &ID3D11Device, picture: Picture) -> Result<Self> {
        // SAFETY: plain queries on a live device.
        let adapter = unsafe {
            d3d.cast::<IDXGIDevice>()
                .and_then(|d| d.GetAdapter())
                .and_then(|a| a.GetDesc())
        }
        .context("read the session device's adapter")?;
        let (vid, pid) = (adapter.VendorId, adapter.DeviceId);
        let gpu = format!("{vid:04x}:{pid:04x}");
        let mut luid = pw::pyrowave_luid { luid: [0; 8] };
        luid.luid[..4].copy_from_slice(&adapter.AdapterLuid.LowPart.to_le_bytes());
        luid.luid[4..].copy_from_slice(&adapter.AdapterLuid.HighPart.to_le_bytes());
        let plane = trial_plane(d3d, picture)?;
        // A failed device open names its step in the log, ahead of the bare result code below.
        forward_log();

        let mut refused = None;
        let mut skip = 0;
        loop {
            let mut dev: pw::pyrowave_device = std::ptr::null_mut();
            // The device asks for MEDIUM queue priority, which patch 0005 raises. HIGH or REALTIME
            // would move the encode to the async compute queue.
            // SAFETY: `luid` and the out-param are live locals.
            let made =
                unsafe { pw::pyrowave_create_device_on_adapter(vid, pid, &luid, skip, &mut dev) };
            if let Err(none_left) = pw_check(made, "create_device_on_adapter") {
                return Err(refused.unwrap_or(none_left)).with_context(|| {
                    format!("open a PyroWave Vulkan device for GPU {gpu} (render adapter)")
                });
            }
            let mut opened = Self {
                dev,
                enc: std::ptr::null_mut(),
                sync: std::ptr::null_mut(),
                y_images: Vec::new(),
                cbcr_images: Vec::new(),
            };
            // SAFETY: `dev` is the live device just created, and `plane` a shareable texture of
            // `picture`'s luma format and size.
            if let Err(e) = unsafe { try_imports(dev, &plane, picture) } {
                refused = Some(e);
                skip += 1;
                continue;
            }
            let einfo = pw::pyrowave_encoder_create_info {
                device: dev,
                width: picture.width as i32,
                height: picture.height as i32,
                chroma: if picture.chroma444 {
                    pw::pyrowave_chroma_subsampling_PYROWAVE_CHROMA_SUBSAMPLING_444
                } else {
                    pw::pyrowave_chroma_subsampling_PYROWAVE_CHROMA_SUBSAMPLING_420
                },
            };
            // SAFETY: `einfo` names the live device; the out-param is a field of a live local.
            let made = unsafe { pw::pyrowave_encoder_create(&einfo, &mut opened.enc) };
            pw_check(made, "encoder_create")?;
            tracing::info!(gpu, "PyroWave Vulkan device open");
            return Ok(opened);
        }
    }

    /// Import one capturer plane (`R8`/`R16` Y or `R8G8`/`R16G16` CbCr) into
    /// pyrowave's Vulkan device. Creates a fresh shared NT handle (`SHARED |
    /// SHARED_NTHANDLE`); `pyrowave_image_create` takes ownership and closes it
    /// only on success, so this fn closes on every failure return.
    ///
    /// # Safety
    /// `texture` is a live shareable `ID3D11Texture2D` of `vk_format`, size `w`×`h`,
    /// on `pw_dev`'s GPU. The returned image is owned by the caller. `pw_dev` is
    /// by value so cache closures do not double-borrow the encoder.
    unsafe fn import_plane(
        pw_dev: pw::pyrowave_device,
        texture: &ID3D11Texture2D,
        vk_format: pw::VkFormat,
        w: u32,
        h: u32,
    ) -> Result<pw::pyrowave_image> {
        let res: IDXGIResource1 = texture
            .cast()
            .context("ID3D11Texture2D -> IDXGIResource1 (plane not created shareable?)")?;
        // GENERIC_ALL (0x1000_0000): access the interop helper hands the shared handle.
        let handle: HANDLE = res
            .CreateSharedHandle(None, 0x1000_0000, PCWSTR::null())
            .context("IDXGIResource1::CreateSharedHandle(plane texture)")?;

        // Zeroed so pNext/queue-family/initialLayout stay 0 (null / UNDEFINED);
        // bindgen `Default` for the raw-pointer fields is not reliable.
        let mut ici: pw::VkImageCreateInfo = std::mem::zeroed();
        ici.sType = pw::VkStructureType_VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
        ici.imageType = pw::VkImageType_VK_IMAGE_TYPE_2D;
        ici.format = vk_format;
        ici.extent = pw::VkExtent3D {
            width: w,
            height: h,
            depth: 1,
        };
        ici.mipLevels = 1;
        ici.arrayLayers = 1;
        ici.samples = pw::VkSampleCountFlagBits_VK_SAMPLE_COUNT_1_BIT;
        ici.tiling = pw::VkImageTiling_VK_IMAGE_TILING_OPTIMAL;
        ici.usage = PLANE_USAGE;
        ici.sharingMode = pw::VkSharingMode_VK_SHARING_MODE_EXCLUSIVE;
        let info = pw::pyrowave_image_create_info {
            device: pw_dev,
            external_handle: handle.0 as usize as pw::pyrowave_os_handle,
            handle_type:
                pw::VkExternalMemoryHandleTypeFlagBits_VK_EXTERNAL_MEMORY_HANDLE_TYPE_D3D11_TEXTURE_BIT,
            image_create_info: &ici,
        };
        let mut image: pw::pyrowave_image = std::ptr::null_mut();
        if let Err(e) = pw_check(pw::pyrowave_image_create(&info, &mut image), "image_create") {
            // pyrowave consumes the handle only on success; on failure it is still
            // ours and this is the single close.
            let _ = CloseHandle(handle);
            return Err(e);
        }
        Ok(image)
    }

    /// Cache a plane import by `(texture address, width, height)`. Evict oldest
    /// past [`IMPORT_CACHE_CAP`]. The key holds no reference: an address names one
    /// texture only while the ring outlives this encoder. The session loop owns the
    /// encoder and borrows the ring, so it does.
    ///
    /// # Safety
    /// Same contract as [`import_plane`].
    unsafe fn cached_plane(
        cache: &mut Vec<(PlaneKey, pw::pyrowave_image)>,
        make: impl FnOnce() -> Result<pw::pyrowave_image>,
        key: PlaneKey,
    ) -> Result<pw::pyrowave_image> {
        if let Some((_, img)) = cache.iter().find(|(k, _)| *k == key) {
            return Ok(*img);
        }
        let img = make()?;
        if cache.len() >= IMPORT_CACHE_CAP {
            let (_, old) = cache.remove(0);
            pw::pyrowave_image_destroy(old);
        }
        cache.push((key, img));
        Ok(img)
    }

    /// Import the capturer's shared fence as a Vulkan timeline. Pyrowave takes
    /// ownership and closes the handle, so this duplicates the capturer's
    /// persistent handle (needed for a later rebuild's re-import).
    ///
    /// # Safety
    /// `handle` is the capturer's live shared D3D11/D3D12 fence NT handle on
    /// `self.dev`'s GPU.
    unsafe fn import_fence(&mut self, handle: isize) -> Result<()> {
        let mut dup = HANDLE::default();
        DuplicateHandle(
            GetCurrentProcess(),
            HANDLE(handle as *mut core::ffi::c_void),
            GetCurrentProcess(),
            &mut dup,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
        .context("DuplicateHandle(shared fence for pyrowave import)")?;
        let info = pw::pyrowave_sync_object_create_info {
            device: self.dev,
            external_handle: dup.0 as usize as pw::pyrowave_os_handle,
            // D3D11 fence == D3D12 fence on Windows 10+; import as TIMELINE.
            handle_type:
                pw::VkExternalSemaphoreHandleTypeFlagBits_VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_D3D12_FENCE_BIT,
            semaphore_type: pw::VkSemaphoreType_VK_SEMAPHORE_TYPE_TIMELINE,
            import_flags: 0,
        };
        let mut sync: pw::pyrowave_sync_object = std::ptr::null_mut();
        if let Err(e) = pw_check(
            pw::pyrowave_sync_object_create(&info, &mut sync),
            "sync_object_create",
        ) {
            // pyrowave closes the handle only on success; close the dup on failure.
            let _ = CloseHandle(dup);
            return Err(e);
        }
        self.sync = sync;
        Ok(())
    }
}

impl Drop for Gpu {
    /// Destroys the device, or leaves it open when the GPU never finished the last encode:
    /// Vulkan may not free what a running encode reads, and Granite's teardown waits for it
    /// without a bound.
    fn drop(&mut self) {
        // SAFETY: owned handles, destroyed once; encoder/images/sync go before the device they
        // borrow (pyrowave.h). `enc` is null only when `open` failed before it was made.
        unsafe {
            if !self.enc.is_null() {
                if !pw::pyrowave_encoder_encode_is_ready(self.enc) {
                    tracing::warn!(
                        "pyrowave: the GPU never finished the last encode; its Vulkan device \
                         stays open"
                    );
                    return;
                }
                pw::pyrowave_encoder_destroy(self.enc);
            }
            for (_, img) in self.y_images.drain(..).chain(self.cbcr_images.drain(..)) {
                pw::pyrowave_image_destroy(img);
            }
            if !self.sync.is_null() {
                pw::pyrowave_sync_object_destroy(self.sync);
            }
            pw::pyrowave_device_destroy(self.dev);
        }
    }
}

impl PyroWaveEncoder {
    // The device adds one to the mode tuple; a struct for one caller buys nothing.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        // The device the session's planes are made on: its GPU encodes them.
        device: &ID3D11Device,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        chroma: crate::ChromaFormat,
        // The depth of the planes, not the session's: an 8-bit desktop is 8-bit planes in both.
        bit_depth: u8,
        // BT.2020 PQ; a 10-bit session without it is SDR wide colour, BT.709.
        hdr: bool,
    ) -> Result<Self> {
        let picture = Picture {
            width,
            height,
            chroma444: chroma.is_444(),
            ten_bit: bit_depth >= 10,
        };
        let pq = hdr && picture.ten_bit;
        if !picture.chroma444 && (width % 2 != 0 || height % 2 != 0) {
            bail!("pyrowave 4:2:0 needs even dimensions (got {width}x{height})");
        }
        let chroma = if picture.chroma444 { "4:4:4" } else { "4:2:0" };
        // Against the chroma actually being opened, not hardcoded 4:4:4. A 4:4:4 →
        // 4:2:0 downgrade hands oversized modes here as 4:2:0.
        if !crate::pyrowave_mode_fits_rdo(width, height, picture.chroma444) {
            bail!(
                "pyrowave {chroma} at {width}x{height} exceeds the rate controller's 16-bit block \
                 index (see pyrowave-sys patches/0002 note) — lower the resolution"
            );
        }
        let gpu = Gpu::open(device, picture)?;
        let budget = FrameBudget::new(bitrate_bps, fps.max(1), width, height);
        tracing::info!(
            mode = %format!("{width}x{height}@{}", budget.fps),
            budget_kib = budget.bytes / 1024,
            chroma,
            ten_bit = picture.ten_bit,
            hdr = pq,
            "PyroWave encoder open (Windows separate-plane zero-copy, intra-only wavelet)"
        );
        Ok(Self {
            d3d: device.clone(),
            gpu: Some(gpu),
            picture,
            pq,
            budget,
            stream: AuStream::default(),
            bitstream: Vec::new(),
            packets: Packets::default(),
            layout: AuLayout::default(),
            pending: VecDeque::new(),
        })
    }

    /// One synchronous frame: cache-import planes + fence, encode, packetize. The packets, the
    /// layout and the AU buffer reuse the last frame's memory. An error drops the Vulkan side:
    /// only [`Encoder::reset`] makes the encoder usable again.
    ///
    /// The decoder takes a unit 4 to 7 sequence numbers past the last one it saw, modulo 8, for
    /// an old one. Stamped from `wire_index`, an encoder opened mid-stream goes on from the one
    /// before it. `None` counts this encoder's own frames.
    ///
    /// # Safety
    /// Encode thread only; every pyrowave call takes handles this struct owns.
    unsafe fn encode_frame(
        &mut self,
        frame: &CapturedFrame,
        wire_index: Option<u32>,
    ) -> Result<()> {
        let Picture {
            width: w,
            height: h,
            chroma444,
            ten_bit,
        } = self.picture;
        // Planes are imported at the encoder's configured extent. A capturer ring
        // recreate at a new mode would be read under a stale `VkImageCreateInfo`;
        // refuse — the session must reopen the encoder.
        anyhow::ensure!(
            frame.width == w && frame.height == h,
            "pyrowave: captured frame {}x{} != encoder {w}x{h} (the capturer recreated its ring at \
             a new mode — the encoder must be reopened)",
            frame.width,
            frame.height,
        );
        let FramePayload::D3d11(d3d) = &frame.payload else {
            bail!("pyrowave (Windows) needs a D3D11 frame (the capturer must be in pyrowave mode)")
        };
        let share = d3d.pyro.as_ref().context(
            "pyrowave (Windows): the frame carries no PyroWave payload — the capturer was not opened \
             in pyrowave mode (session_plan::output_format must set OutputFormat::pyrowave)",
        )?;

        let mut gpu = self
            .gpu
            .take()
            .context("pyrowave: encode after an error, before a reset")?;

        // First frame, or a rebuilt encoder: the capturer repeats the persistent
        // handle every frame so a fresh encoder can re-import it.
        if gpu.sync.is_null() {
            let h = share
                .fence_handle
                .context("pyrowave (Windows): frame carried no shared fence handle")?;
            gpu.import_fence(h)?;
        }

        // `pw_dev` is Copy so the cache closures do not borrow `gpu` alongside
        // `&mut gpu.*_images`.
        let (cw, ch) = if chroma444 { (w, h) } else { (w / 2, h / 2) };
        let (yf, cf) = plane_formats(ten_bit);
        let pw_dev = gpu.dev;
        let y_img = {
            let key = (d3d.texture.as_raw() as isize, w, h);
            let tex = &d3d.texture;
            Gpu::cached_plane(
                &mut gpu.y_images,
                || Gpu::import_plane(pw_dev, tex, yf, w, h),
                key,
            )?
        };
        let cbcr_img = {
            let key = (share.cbcr.as_raw() as isize, cw, ch);
            let tex = &share.cbcr;
            Gpu::cached_plane(
                &mut gpu.cbcr_images,
                || Gpu::import_plane(pw_dev, tex, cf, cw, ch),
                key,
            )?
        };

        // Y IDENTITY; Cb/Cr from the interleaved CbCr image via R/G swizzle
        // (same hand-off as Linux). GENERAL layout: pyrowave accepts it as-is.
        let y_vk = pw::pyrowave_image_get_handle(y_img);
        let cbcr_vk = pw::pyrowave_image_get_handle(cbcr_img);
        let plane = |image, pw_w, pw_h, fmt, swizzle| pw::pyrowave_image_view {
            image,
            width: pw_w,
            height: pw_h,
            image_format: fmt,
            view_format: fmt,
            mip_level: 0,
            layer: 0,
            aspect: pw::VkImageAspectFlagBits_VK_IMAGE_ASPECT_COLOR_BIT,
            swizzle,
            layout: pw::VkImageLayout_VK_IMAGE_LAYOUT_GENERAL,
        };
        let buffers = pw::pyrowave_gpu_buffers {
            planes: [
                plane(
                    y_vk,
                    w,
                    h,
                    yf,
                    pw::VkComponentSwizzle_VK_COMPONENT_SWIZZLE_IDENTITY,
                ),
                plane(
                    cbcr_vk,
                    cw,
                    ch,
                    cf,
                    pw::VkComponentSwizzle_VK_COMPONENT_SWIZZLE_R,
                ),
                plane(
                    cbcr_vk,
                    cw,
                    ch,
                    cf,
                    pw::VkComponentSwizzle_VK_COMPONENT_SWIZZLE_G,
                ),
            ],
        };

        // Acquire waits the capturer fence so the wavelet read is after CSC;
        // release returns the images to D3D11. Pyrowave owns the submission.
        let refs = [
            pw::pyrowave_gpu_external_reference {
                image: y_img,
                queue_family_index: VK_QUEUE_FAMILY_EXTERNAL,
            },
            pw::pyrowave_gpu_external_reference {
                image: cbcr_img,
                queue_family_index: VK_QUEUE_FAMILY_EXTERNAL,
            },
        ];
        let acquire = pw::pyrowave_gpu_sync_operation {
            images: refs.as_ptr(),
            num_images: refs.len(),
            sync: pw::pyrowave_sync_point {
                semaphore: pw::pyrowave_sync_object_get_semaphore(gpu.sync),
                value: share.fence_value,
            },
        };
        let release = pw::pyrowave_gpu_sync_operation {
            images: refs.as_ptr(),
            num_images: refs.len(),
            // Null semaphore: encode is synchronous and out-ring depth keeps the
            // slot unused until the next encode completes (same as NVENC).
            sync: std::mem::zeroed(),
        };
        let rc = pw::pyrowave_rate_control {
            maximum_bitstream_size: self.budget.rate_control(self.stream.wire_chunk.is_some()),
        };
        if let Some(index) = wire_index {
            pw_check(
                pw::pyrowave_encoder_set_next_sequence(gpu.enc, index & pw::PYROWAVE_SEQUENCE_MASK),
                "set_next_sequence",
            )?;
        }
        pw_check(
            pw::pyrowave_encoder_encode_gpu(gpu.enc, &acquire, &release, &buffers, &rc),
            "encode_gpu",
        )?;

        let wire_chunk = self.stream.wire_chunk;
        let cap = self.budget.bytes + BS_SLACK;
        self.bitstream.resize(cap, 0);
        packetize_to(
            gpu.enc,
            &mut self.bitstream,
            cap,
            wire_chunk,
            self.pq,
            &mut self.packets,
        )?;
        self.gpu = Some(gpu);
        let (pkts, head) = (&self.packets.spans, self.packets.head);
        let au =
            pyrowave_wire::build_au_with(&mut self.layout, pkts, &self.bitstream, wire_chunk, head);
        if wire_chunk.is_some() {
            self.budget.observe(pkts, au.len());
        }
        self.pending.push_back(EncodedFrame {
            data: au,
            pts_ns: frame.pts_ns,
            keyframe: true,
            recovery_anchor: false,
            recovery_point: false,
            recovery_close: false,
            chunk_aligned: wire_chunk.is_some(),
        });
        Ok(())
    }
}

impl Encoder for PyroWaveEncoder {
    fn submit(&mut self, frame: &CapturedFrame) -> Result<()> {
        // SAFETY: encode thread only; `encode_frame` uses handles this struct owns
        // and pyrowave waits its own fence before packetize returns.
        unsafe { self.encode_frame(frame, None) }
    }

    fn submit_indexed(&mut self, frame: &CapturedFrame, wire_index: u32) -> Result<()> {
        // SAFETY: as in `submit`.
        unsafe { self.encode_frame(frame, Some(wire_index)) }
    }

    fn caps(&self) -> EncoderCaps {
        // No RFI (every frame is intra). Report the opened chroma: a hardcoded
        // `default()` would report a 4:4:4 session as 4:2:0.
        EncoderCaps {
            // The Windows capturer composites the pointer; this backend never reads it.
            blends_cursor: false,
            chroma_444: self.picture.chroma444,
            ..EncoderCaps::default()
        }
    }

    fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        self.stream.check_whole_poll()?;
        Ok(self.pending.pop_front())
    }

    fn complete_at_submit(&self) -> bool {
        true
    }

    // Cutting lives in [`AuStream`] (compiles on every platform). This file cannot be built
    // off Windows, so the helper is the verified path.
    fn supports_chunked_poll(&self) -> bool {
        self.stream.supports_chunked_poll()
    }

    fn poll_chunk(&mut self) -> Result<Option<crate::AuChunk>> {
        if let Some(chunk) = self.stream.next_open() {
            return Ok(Some(chunk));
        }
        // No wait: `submit` already encoded synchronously, so `pending` is complete.
        Ok(self.pending.pop_front().and_then(|f| self.stream.cut(f)))
    }

    fn reset(&mut self) -> bool {
        // Drop the cursor before `pending.clear()` so the next `poll_chunk` cannot
        // splice a dead AU's tail onto a fresh one.
        self.stream.reset();
        self.pending.clear();
        // The old device goes first: its buffers and imports hold video memory the new one needs.
        self.gpu = None;
        match Gpu::open(&self.d3d, self.picture) {
            Ok(gpu) => {
                self.gpu = Some(gpu);
                true
            }
            Err(e) => {
                tracing::error!(error = %format!("{e:#}"), "PyroWave device did not reopen");
                false
            }
        }
    }

    fn reconfigure_bitrate(&mut self, bps: u64) -> bool {
        self.budget.retarget(bps);
        true
    }

    fn applied_bitrate_bps(&self) -> Option<u64> {
        Some(self.budget.applied_bitrate_bps())
    }

    fn set_wire_chunking(&mut self, shard_payload: usize) {
        if self.stream.set_chunking(shard_payload) {
            tracing::info!(
                shard_payload,
                "pyrowave: datagram-aligned packetization on (partial-frame loss mode)"
            );
        }
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pyrowave_ffi::oracle;
    use pf_frame::d3d11_map::MappedSubresource;
    use pf_frame::dxgi::{D3d11Frame, PyroFrameShare};
    use pf_frame::PixelFormat;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device5, ID3D11DeviceContext, ID3D11DeviceContext4, ID3D11Fence,
        D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FENCE_FLAG_SHARED,
        D3D11_MAP_WRITE, D3D11_SDK_VERSION, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_R16G16_UNORM, DXGI_FORMAT_R8G8_UNORM,
    };

    /// Shareable plane texture (`bpp` bytes/texel) filled with `bytes` via staging.
    /// Same SHARED|SHARED_NTHANDLE + RENDER_TARGET flags as the capturer out-ring.
    ///
    /// # Safety
    /// `context` is `device`'s immediate context. `bytes` is one texel, `bpp` long.
    unsafe fn make_plane(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        w: u32,
        h: u32,
        format: DXGI_FORMAT,
        bpp: usize,
        bytes: &[u8],
    ) -> ID3D11Texture2D {
        let mut desc = D3D11_TEXTURE2D_DESC {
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
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED.0)
                as u32,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .expect("CreateTexture2D(plane default)");
        let tex = tex.unwrap();
        desc.BindFlags = 0;
        desc.MiscFlags = 0;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE.0 as u32;
        let mut staging: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut staging))
            .expect("CreateTexture2D(plane staging)");
        let staging = staging.unwrap();
        {
            let mut mapped = MappedSubresource::texture(context, &staging, D3D11_MAP_WRITE)
                .expect("Map(plane staging)");
            let pitch = mapped.row_pitch();
            for row in mapped.bytes_mut().chunks_mut(pitch) {
                for texel in row[..w as usize * bpp].chunks_exact_mut(bpp) {
                    texel.copy_from_slice(bytes);
                }
            }
        }
        context.CopyResource(&tex, &staging);
        tex
    }

    /// A device of `kind`; a hardware one on [`live_adapter`](crate::smoke_d3d11::live_adapter).
    fn d3d11(kind: D3D_DRIVER_TYPE) -> (ID3D11Device, ID3D11DeviceContext) {
        // A refused open names its step in PyroWave's own log.
        let _ = tracing_subscriber::fmt().with_test_writer().try_init();
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let (adapter, kind) = match kind {
            D3D_DRIVER_TYPE_HARDWARE => crate::smoke_d3d11::live_adapter(),
            software => (None, software),
        };
        // SAFETY: plain device creation into live locals.
        unsafe {
            D3D11CreateDevice(
                adapter.as_ref(),
                kind,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .expect("D3D11CreateDevice");
        (device.unwrap(), context.unwrap())
    }

    /// A captured frame of solid `[y, cb, cr]` in separate shareable planes, with its fence
    /// signalled after the fills (capturer convert→signal order).
    ///
    /// # Safety
    /// `context` is `device`'s immediate context, on a real D3D11 GPU.
    unsafe fn solid_frame(
        (device, context): &(ID3D11Device, ID3D11DeviceContext),
        w: u32,
        h: u32,
        hdr: bool,
        chroma444: bool,
        [y, cb, cr]: [u8; 3],
    ) -> CapturedFrame {
        // 16-bit fills are v8 * 257 (0xVV,0xVV LE); UNORM equals v8/255 exactly, so the 8-bit
        // decode means equal the fills in every mode.
        let (cw, ch) = if chroma444 { (w, h) } else { (w / 2, h / 2) };
        let plane = |w, h, format, bytes: &[u8]| {
            make_plane(device, context, w, h, format, bytes.len(), bytes)
        };
        let (y_tex, cbcr_tex) = if hdr {
            (
                plane(w, h, DXGI_FORMAT_R16_UNORM, &[y, y]),
                plane(cw, ch, DXGI_FORMAT_R16G16_UNORM, &[cb, cb, cr, cr]),
            )
        } else {
            (
                plane(w, h, DXGI_FORMAT_R8_UNORM, &[y]),
                plane(cw, ch, DXGI_FORMAT_R8G8_UNORM, &[cb, cr]),
            )
        };
        let dev5: ID3D11Device5 = device.cast().expect("ID3D11Device5");
        let mut fence: Option<ID3D11Fence> = None;
        dev5.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence)
            .expect("CreateFence");
        let fence = fence.unwrap();
        let fence_handle = fence
            .CreateSharedHandle(None, 0x1000_0000, windows::core::PCWSTR::null())
            .expect("fence CreateSharedHandle");
        let ctx4: ID3D11DeviceContext4 = context.cast().expect("ID3D11DeviceContext4");
        ctx4.Signal(&fence, 1).expect("Signal");
        context.Flush();
        CapturedFrame {
            provenance: Default::default(),
            width: w,
            height: h,
            pts_ns: 0,
            format: if hdr {
                PixelFormat::P010
            } else {
                PixelFormat::Nv12
            },
            payload: FramePayload::D3d11(D3d11Frame {
                texture: y_tex,
                device: device.clone(),
                pyro: Some(PyroFrameShare {
                    cbcr: cbcr_tex,
                    fence_handle: Some(fence_handle.0 as isize),
                    fence_value: 1,
                }),
            }),
            cursor: None,
        }
    }

    /// Zero-copy smoke: solid Y≠Cb≠Cr in separate shareable planes → encode →
    /// decode. Distinct fills so a plane swap cannot hide. Returns plane means.
    /// PyroWave opens on the D3D11 device's GPU, as the host does.
    ///
    /// # Safety
    /// Real D3D11 + Vulkan 1.3 GPU; all COM/FFI handles are locally owned.
    unsafe fn run_case(w: u32, h: u32, hdr: bool, chroma444: bool) -> (f64, f64, f64) {
        let d3d = d3d11(D3D_DRIVER_TYPE_HARDWARE);
        let mut enc = PyroWaveEncoder::open(
            &d3d.0,
            w,
            h,
            60,
            100_000_000,
            if chroma444 {
                crate::ChromaFormat::Yuv444
            } else {
                crate::ChromaFormat::Yuv420
            },
            if hdr { 10 } else { 8 },
            hdr,
        )
        .expect("PyroWaveEncoder::open");
        let frame = solid_frame(&d3d, w, h, hdr, chroma444, [100, 180, 60]);
        enc.submit(&frame).expect("submit");
        let au = enc.poll().expect("poll").expect("one AU per frame");
        assert!(au.keyframe, "every pyrowave AU is a keyframe");
        assert!(!au.data.is_empty(), "AU is non-empty");
        // Dense AU starts with the 8-byte sequence header. Byte 7: range `0x40` clear (full),
        // left siting `0x80` set (`pyrowave_wire::stamp_color_bits`).
        assert_eq!(
            au.data[7] & 0xc0,
            0x80,
            "sequence header must signal full range with left-sited chroma"
        );
        if hdr {
            assert_eq!(
                au.data[7] & 0x38,
                0x38,
                "HDR sequence header must signal BT.2020 primaries + PQ + BT.2020 matrix"
            );
        }
        let planes = oracle::decode_planes(w, h, &[&au.data], chroma444);
        oracle::plane_means(&planes[0])
    }

    /// A stream goes on over a rebuilt encoder: the client's decoder shows the first unit after
    /// it. A new encoder counts from 0, which after index 3 reads as an old unit.
    #[test]
    #[ignore = "needs a real D3D11 + Vulkan-1.3 GPU (run on the Windows host, not the build box)"]
    fn the_first_unit_after_a_reset_decodes() {
        let d3d = d3d11(D3D_DRIVER_TYPE_HARDWARE);
        let (w, h) = (1280, 720);
        let mut enc = PyroWaveEncoder::open(
            &d3d.0,
            w,
            h,
            60,
            100_000_000,
            crate::ChromaFormat::Yuv420,
            8,
            false,
        )
        .expect("PyroWaveEncoder::open");
        let mut aus = Vec::new();
        for (index, luma) in [(3, 60), (4, 200)] {
            // SAFETY: the context is the device's own, both made above on the real GPU.
            let frame = unsafe { solid_frame(&d3d, w, h, false, false, [luma, 128, 128]) };
            enc.submit_indexed(&frame, index).expect("submit_indexed");
            aus.push(enc.poll().expect("poll").expect("one AU per frame").data);
            assert!(enc.reset(), "the encoder rebuilds in place");
        }
        // SAFETY: both AUs are whole dense units of this mode.
        let planes = unsafe { oracle::decode_planes(w, h, &[&aus[0], &aus[1]], false) };
        for (planes, luma) in planes.iter().zip([60.0, 200.0]) {
            let (y, ..) = oracle::plane_means(planes);
            assert!((y - luma).abs() < 6.0, "luma {y:.1}, filled {luma}");
        }
    }

    /// End-to-end on a real GPU. `#[ignore]`d; build anywhere, run on the GPU host:
    /// `cargo test -p pf-encode-win --features pyrowave --no-run`
    /// then `<bin> --ignored --nocapture pyrowave_win_smoke`.
    /// Square plus real streaming sizes: NVIDIA D3D11→Vulkan import is size-sensitive.
    #[test]
    #[ignore = "needs a real D3D11 + Vulkan-1.3 GPU (run on the Windows host, not the build box)"]
    fn pyrowave_win_smoke() {
        // SDR 4:2:0 across streaming sizes (NVIDIA import size check), then the
        // other (hdr, chroma) modes at two sizes — R16 and full-res-chroma imports.
        let mut cases = vec![
            (1024u32, 1024u32, false, false),
            (1280, 720, false, false),
            (1920, 1080, false, false),
            (2560, 1440, false, false),
        ];
        for &(hdr, c444) in &[(false, true), (true, false), (true, true)] {
            cases.push((1280, 720, hdr, c444));
            cases.push((1920, 1080, hdr, c444));
        }
        for (w, h, hdr, c444) in cases {
            // SAFETY: single-threaded test; `run_case` owns every COM/FFI handle it touches.
            let (ym, cbm, crm) = unsafe { run_case(w, h, hdr, c444) };
            eprintln!(
                "{w}x{h} hdr={hdr} 444={c444}: decoded means Y={ym:.1} Cb={cbm:.1} Cr={crm:.1} \
                 (expect 100/180/60)"
            );
            assert!(
                (ym - 100.0).abs() < 6.0 && (cbm - 180.0).abs() < 6.0 && (crm - 60.0).abs() < 6.0,
                "{w}x{h} hdr={hdr} 444={c444}: round-trip means (Y {ym:.1}, Cb {cbm:.1}, \
                 Cr {crm:.1}) drifted from the filled 100/180/60 — plane mapping/format wrong"
            );
        }
    }

    /// The lines a `tracing` subscriber on this thread writes.
    #[derive(Clone, Default)]
    struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Windows' software device, which Vulkan does not list: the open fails, and the log names
    /// the GPUs Vulkan does list.
    #[test]
    #[ignore = "needs a Vulkan driver (run on the Windows host, not the build box)"]
    fn a_gpu_that_does_not_open_logs_the_gpus_vulkan_lists() {
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let opened = tracing::subscriber::with_default(subscriber, || {
            PyroWaveEncoder::open(
                &d3d11(D3D_DRIVER_TYPE_WARP).0,
                1280,
                720,
                60,
                20_000_000,
                crate::ChromaFormat::Yuv420,
                8,
                false,
            )
        });
        let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        eprintln!("{log}");
        assert!(opened.is_err());
        assert!(
            log.contains("no Vulkan GPU matching 1414:008c opened. The loader lists:"),
            "the failed open logged no GPU list"
        );
    }
}
