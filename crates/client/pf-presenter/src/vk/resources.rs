//! Video-image, CPU-plane and staging-buffer rebuilds.

use super::gpu::{destroy_image_with_memory, image_with_memory};
use super::{CpuPlanes, Presenter, Staging, VideoImage};
use anyhow::{Context as _, Result};
use ash::vk;
use pf_client_core::video::CpuPlanarFrame;

/// Each plane starts on a 16-byte boundary so `bufferOffset` is a multiple
/// of 4 at any picture size — a 1-byte-per-texel odd width would otherwise
/// land a later plane on an odd offset.
fn plane_staging_offsets(f: &CpuPlanarFrame) -> ([usize; 3], usize) {
    let mut offsets = [0usize; 3];
    let mut at = 0usize;
    for (i, off) in offsets.iter_mut().enumerate() {
        let (w, h) = f.plane_dims(i);
        *off = at;
        at += (w as usize * h as usize).next_multiple_of(16);
    }
    (offsets, at)
}

impl CpuPlanes {
    /// Only once the GPU is done with them (the fence or queue wait on this path). Null handles
    /// are a no-op, so [`Presenter::rebuild_cpu_planes`] can unwind a build that failed part-way.
    pub(super) fn destroy(self, device: &ash::Device) {
        for i in 0..3 {
            destroy_image_with_memory(device, (self.images[i], self.memory[i], self.views[i]));
        }
    }
}

impl Staging {
    /// Null handles and a null `ptr` are a no-op, so a build that failed part-way
    /// unwinds here.
    pub(super) fn destroy(self, device: &ash::Device) {
        // SAFETY: handles owned by `self`. GPU idle: fence/queue-wait on this
        // path, or never submitted. Unmapped before its memory is freed.
        unsafe {
            if !self.ptr.is_null() {
                device.unmap_memory(self.memory);
            }
            device.destroy_buffer(self.buffer, None);
            device.free_memory(self.memory, None);
        }
    }
}

impl Presenter {
    /// Copy `f` into side `at`'s staging buffer, sizing its plane images and the buffer first.
    /// Touches no queue: a failed rebuild must fail before acquire, same rule as the
    /// hardware imports.
    pub(super) fn stage_frame(&mut self, at: usize, f: &CpuPlanarFrame) -> Result<[usize; 3]> {
        if self.sides[at]
            .cpu_planes
            .as_ref()
            .is_none_or(|p| p.width != f.width || p.height != f.height)
        {
            self.rebuild_cpu_planes(at, f.width, f.height)?;
        }
        let (offsets, needed) = plane_staging_offsets(f);
        if (self.sides[at].staging.as_ref()).is_none_or(|s| s.capacity < needed) {
            self.rebuild_staging(at, needed)?;
        }
        let s = self.sides[at].staging.as_ref().unwrap();
        for (i, off) in offsets.iter().enumerate() {
            let plane = f.plane(i);
            // SAFETY: `s.ptr` maps a HOST_VISIBLE allocation of
            // `s.capacity >= needed` bytes; `plane_staging_offsets` placed
            // `off + plane.len()` inside `needed`; src and dst are distinct.
            unsafe { std::ptr::copy_nonoverlapping(plane.as_ptr(), s.ptr.add(*off), plane.len()) };
        }
        Ok(offsets)
    }

    /// Replace side `at`'s CPU plane images at `width`×`height`. The redraw replay goes with
    /// the old views it samples: the planar set names them until the next CPU frame binds,
    /// and that frame's plan records the replay again.
    fn rebuild_cpu_planes(&mut self, at: usize, width: u32, height: u32) -> Result<()> {
        // Old images are only referenced by our command buffers.
        self.quiesce_own()?;
        if let Some(p) = self.sides[at].cpu_planes.take() {
            p.destroy(&self.device);
        }
        self.sides[at].cpu_direct = None;
        let (cw, ch) = CpuPlanarFrame::chroma_dims(width, height);
        let dims = [(width, height), (cw, ch), (cw, ch)];
        // Build into the owning value, not loose arrays: three fallible planes,
        // and `destroy` treats `VK_NULL_HANDLE` as a no-op so a prefix unwinds.
        let mut planes = CpuPlanes {
            images: [vk::Image::null(); 3],
            memory: [vk::DeviceMemory::null(); 3],
            views: [vk::ImageView::null(); 3],
            width,
            height,
            initialized: false,
        };
        for (i, dim) in dims.into_iter().enumerate() {
            if let Err(e) = self.build_cpu_plane(&mut planes, i, dim) {
                planes.destroy(&self.device);
                return Err(e);
            }
        }
        tracing::info!(width, height, "software plane images (re)built");
        self.sides[at].cpu_planes = Some(planes);
        Ok(())
    }

    /// One R8 plane into slot `i` of `planes`: all three handles or none, so a
    /// failure leaves the caller only whole earlier planes to destroy.
    fn build_cpu_plane(&self, planes: &mut CpuPlanes, i: usize, (w, h): (u32, u32)) -> Result<()> {
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R8_UNORM)
            .extent(vk::Extent3D {
                width: w,
                height: h,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let (image, memory, view) = image_with_memory(
            &self.device,
            &self.mem_props,
            &info,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )?;
        planes.images[i] = image;
        planes.memory[i] = memory;
        planes.views[i] = view;
        Ok(())
    }

    /// Rebuild side `at`'s video image when its picture size changes. Every lane's CSC target.
    pub(super) fn ensure_video_image(&mut self, at: usize, width: u32, height: u32) -> Result<()> {
        if self.sides[at]
            .video
            .as_ref()
            .is_none_or(|v| v.width != width || v.height != height)
        {
            self.rebuild_video_image(at, width, height)?;
            tracing::info!(width, height, "video image (re)built");
        }
        Ok(())
    }

    fn rebuild_video_image(&mut self, at: usize, width: u32, height: u32) -> Result<()> {
        // Old image is only referenced by our command buffers.
        self.quiesce_own()?;
        if let Some(v) = self.sides[at].video.take() {
            v.destroy(&self.device); // `quiesce_own` above: GPU idle on it
        }
        // COLOR_ATTACHMENT is the CSC render target; SAMPLED feeds the scale pass.
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(super::VIDEO_FORMAT)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(
                vk::ImageUsageFlags::TRANSFER_DST
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::SAMPLED,
            )
            .initial_layout(vk::ImageLayout::UNDEFINED);
        // View + framebuffer always: Vulkan Video needs the CSC pass on every device.
        let render_pass = self.csc.pass.render_pass;
        let video = VideoImage::build(&self.device, &self.mem_props, &info, render_pass)
            .context("video image")?;
        self.sides[at].video = Some(video);
        Ok(())
    }

    fn rebuild_staging(&mut self, at: usize, capacity: usize) -> Result<()> {
        self.quiesce_own()?;
        if let Some(s) = self.sides[at].staging.take() {
            s.destroy(&self.device); // `quiesce_own` above: GPU idle on it
        }
        // SAFETY: `device` is live; create-info is a local that outlives the call.
        let buffer = unsafe {
            self.device.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(capacity as u64)
                    .usage(vk::BufferUsageFlags::TRANSFER_SRC)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE),
                None,
            )
        }
        .context("vkCreateBuffer (staging)")?;
        let mut memory = vk::DeviceMemory::null();
        let mapped = (|| {
            // SAFETY: `buffer` was created above and is owned here.
            let reqs = unsafe { self.device.get_buffer_memory_requirements(buffer) };
            memory = self.allocate(
                reqs,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )?;
            // SAFETY: `buffer` and `memory` were created above; neither is bound yet.
            unsafe { self.device.bind_buffer_memory(buffer, memory, 0) }
                .context("vkBindBufferMemory")?;
            // SAFETY: `memory` is HOST_VISIBLE, bound above, and not mapped yet.
            unsafe {
                self.device
                    .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
            }
            .context("vkMapMemory")
        })();
        let staging = Staging {
            buffer,
            memory,
            ptr: std::ptr::null_mut(),
            capacity,
        };
        match mapped {
            Ok(ptr) => {
                self.sides[at].staging = Some(Staging {
                    ptr: ptr.cast(),
                    ..staging
                })
            }
            Err(e) => {
                staging.destroy(&self.device);
                return Err(e);
            }
        }
        Ok(())
    }
}
