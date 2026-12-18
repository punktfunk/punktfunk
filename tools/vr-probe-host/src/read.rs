//! Rows of a lent buffer, copied out through Vulkan: a tiled buffer has no CPU layout to map.

use anyhow::{bail, Context, Result};
use ash::vk;
use pf_frame::DmabufFrame;
use pf_vr::proto::{XB24, XB30};
use std::collections::HashMap;
use std::os::fd::AsRawFd;

/// Rows copied per frame, at most.
const ROWS: usize = 4;
/// The widest frame the copy buffer holds, in pixels.
const MAX_WIDTH: usize = 8192;

pub struct Reader {
    _entry: ash::Entry,
    instance: ash::Instance,
    dev: ash::Device,
    queue: vk::Queue,
    family: u32,
    foreign: u32,
    memory_props: vk::PhysicalDeviceMemoryProperties,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    buf: vk::Buffer,
    buf_memory: vk::DeviceMemory,
    mapped: *const u8,
    /// Per buffer of the live pool, its import.
    images: HashMap<u32, (vk::Image, vk::DeviceMemory)>,
    generation: u32,
}

impl Reader {
    pub fn new() -> Result<Reader> {
        // SAFETY: loads the system's Vulkan loader; the entry outlives what is made from it.
        let entry = unsafe { ash::Entry::load() }.context("load libvulkan")?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        // SAFETY: plain creation and queries; everything made is owned by the `Reader` and
        // destroyed in `Drop`.
        unsafe {
            let instance = entry.create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app),
                None,
            )?;
            let pdev = instance
                .enumerate_physical_devices()?
                .into_iter()
                .max_by_key(
                    |&p| match instance.get_physical_device_properties(p).device_type {
                        vk::PhysicalDeviceType::DISCRETE_GPU => 2,
                        vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
                        _ => 0,
                    },
                )
                .context("no vulkan device")?;
            let family = instance
                .get_physical_device_queue_family_properties(pdev)
                .iter()
                .position(|f| f.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                .context("no graphics queue")? as u32;
            let names = [
                ash::khr::external_memory_fd::NAME.as_ptr(),
                ash::ext::external_memory_dma_buf::NAME.as_ptr(),
                ash::ext::image_drm_format_modifier::NAME.as_ptr(),
                ash::ext::queue_family_foreign::NAME.as_ptr(),
            ];
            let priority = [1.0];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priority)];
            let dev = instance.create_device(
                pdev,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_extension_names(&names),
                None,
            )?;
            let queue = dev.get_device_queue(family, 0);
            let memory_props = instance.get_physical_device_memory_properties(pdev);
            let pool = dev.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?;
            let cmd = dev.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .command_buffer_count(1),
            )?[0];
            let fence = dev.create_fence(&vk::FenceCreateInfo::default(), None)?;
            let size = (ROWS * MAX_WIDTH * 4) as u64;
            let buf = dev.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(size)
                    .usage(vk::BufferUsageFlags::TRANSFER_DST),
                None,
            )?;
            let req = dev.get_buffer_memory_requirements(buf);
            let host =
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let ty =
                memory_type(&memory_props, req.memory_type_bits, host).context("no host memory")?;
            let buf_memory = dev.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(ty),
                None,
            )?;
            dev.bind_buffer_memory(buf, buf_memory, 0)?;
            let mapped = dev.map_memory(buf_memory, 0, size, vk::MemoryMapFlags::empty())?;
            Ok(Reader {
                _entry: entry,
                instance,
                dev,
                queue,
                family,
                foreign: vk::QUEUE_FAMILY_FOREIGN_EXT,
                memory_props,
                pool,
                cmd,
                fence,
                buf,
                buf_memory,
                mapped: mapped.cast(),
                images: HashMap::new(),
                generation: 0,
            })
        }
    }

    /// Rows `ys` of buffer `index` of pool `generation`, `width` 4-byte pixels each.
    pub fn rows(
        &mut self,
        d: &DmabufFrame,
        (width, height): (u32, u32),
        (generation, index): (u32, u32),
        ys: &[u32],
    ) -> Result<Vec<Vec<u8>>> {
        if ys.len() > ROWS || width as usize > MAX_WIDTH {
            bail!("{} rows of {width} pixels", ys.len());
        }
        if generation != self.generation {
            self.forget();
            self.generation = generation;
        }
        let image = match self.images.get(&index) {
            Some(&(image, _)) => image,
            None => {
                // SAFETY: a fresh import on the live device, owned by `images` until `forget`.
                let made = unsafe { self.import(d, width, height)? };
                self.images.insert(index, made);
                made.0
            }
        };
        let colour = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let barrier = |from, to, (src, dst)| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .old_layout(from)
                .new_layout(to)
                .src_queue_family_index(src)
                .dst_queue_family_index(dst)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                .subresource_range(colour)
        };
        let src = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        let general = vk::ImageLayout::GENERAL;
        let regions: Vec<_> = ys
            .iter()
            .enumerate()
            .map(|(i, &y)| {
                vk::BufferImageCopy::default()
                    .buffer_offset((i * MAX_WIDTH * 4) as u64)
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_offset(vk::Offset3D {
                        x: 0,
                        y: y as i32,
                        z: 0,
                    })
                    .image_extent(vk::Extent3D {
                        width,
                        height: 1,
                        depth: 1,
                    })
            })
            .collect();
        // SAFETY: the command buffer and fence are idle (each call waits for its copy); the image
        // is live and the frame's hold keeps the driver from writing it meanwhile.
        unsafe {
            let dev = &self.dev;
            dev.reset_command_buffer(self.cmd, vk::CommandBufferResetFlags::empty())?;
            dev.begin_command_buffer(self.cmd, &vk::CommandBufferBeginInfo::default())?;
            let acquire = [barrier(general, src, (self.foreign, self.family))];
            dev.cmd_pipeline_barrier(
                self.cmd,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &acquire,
            );
            dev.cmd_copy_image_to_buffer(self.cmd, image, src, self.buf, &regions);
            let release = [barrier(src, general, (self.family, self.foreign))];
            dev.cmd_pipeline_barrier(
                self.cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &release,
            );
            dev.end_command_buffer(self.cmd)?;
            dev.reset_fences(&[self.fence])?;
            let cmds = [self.cmd];
            dev.queue_submit(
                self.queue,
                &[vk::SubmitInfo::default().command_buffers(&cmds)],
                self.fence,
            )?;
            dev.wait_for_fences(&[self.fence], true, 1_000_000_000)?;
            Ok((0..ys.len())
                .map(|i| {
                    std::slice::from_raw_parts(
                        self.mapped.add(i * MAX_WIDTH * 4),
                        width as usize * 4,
                    )
                    .to_vec()
                })
                .collect())
        }
    }

    /// # Safety
    /// The device is live; the caller owns what comes back.
    unsafe fn import(
        &self,
        d: &DmabufFrame,
        width: u32,
        height: u32,
    ) -> Result<(vk::Image, vk::DeviceMemory)> {
        let format = match d.fourcc {
            XB24 => vk::Format::R8G8B8A8_UNORM,
            XB30 => vk::Format::A2B10G10R10_UNORM_PACK32,
            f => bail!("fourcc {f:#x}"),
        };
        let planes = [vk::SubresourceLayout {
            offset: u64::from(d.offset),
            row_pitch: u64::from(d.stride),
            ..Default::default()
        }];
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(d.modifier)
            .plane_layouts(&planes);
        let dmabuf = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(dmabuf);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::TRANSFER_SRC)
            .push_next(&mut external)
            .push_next(&mut explicit);
        let fd = d.fd.try_clone()?;
        // SAFETY: per the contract; the image is destroyed if the import fails, and the
        // descriptor passes to the memory only when the allocation succeeds.
        unsafe {
            let image = self.dev.create_image(&info, None)?;
            let req = self.dev.get_image_memory_requirements(image);
            let Some(ty) = memory_type(
                &self.memory_props,
                req.memory_type_bits,
                vk::MemoryPropertyFlags::empty(),
            ) else {
                self.dev.destroy_image(image, None);
                bail!("no memory type for the import");
            };
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let mut import = vk::ImportMemoryFdInfoKHR::default()
                .handle_type(dmabuf)
                .fd(fd.as_raw_fd());
            let alloc = vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(ty)
                .push_next(&mut import)
                .push_next(&mut dedicated);
            let memory = match self.dev.allocate_memory(&alloc, None) {
                Ok(m) => {
                    let _ = std::os::fd::IntoRawFd::into_raw_fd(fd);
                    m
                }
                Err(e) => {
                    self.dev.destroy_image(image, None);
                    return Err(e.into());
                }
            };
            if let Err(e) = self.dev.bind_image_memory(image, memory, 0) {
                self.dev.destroy_image(image, None);
                self.dev.free_memory(memory, None);
                return Err(e.into());
            }
            Ok((image, memory))
        }
    }

    fn forget(&mut self) {
        for (_, (image, memory)) in self.images.drain() {
            // SAFETY: every copy waited for its fence, so no use of these is in flight.
            unsafe {
                self.dev.destroy_image(image, None);
                self.dev.free_memory(memory, None);
            }
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.forget();
        // SAFETY: nothing is in flight (each copy waited); the objects are this value's own.
        unsafe {
            self.dev.destroy_buffer(self.buf, None);
            self.dev.free_memory(self.buf_memory, None);
            self.dev.destroy_fence(self.fence, None);
            self.dev.destroy_command_pool(self.pool, None);
            self.dev.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

fn memory_type(
    props: &vk::PhysicalDeviceMemoryProperties,
    bits: u32,
    want: vk::MemoryPropertyFlags,
) -> Option<u32> {
    (0..props.memory_type_count).find(|&i| {
        bits >> i & 1 == 1 && props.memory_types[i as usize].property_flags.contains(want)
    })
}
