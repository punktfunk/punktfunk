//! The colour shaders on the box GPU: a small picture through the session's own pipeline
//! layout, cursor plane and reframe, its planes read back with no encoder behind them. Every
//! expected code is computed here in f64.

#![allow(unsafe_op_in_unsafe_fn)]

use super::*;
use crate::vk_reframe::Reframe;
use crate::vk_util::{box_node, select_physical_device};
use pf_frame::CursorOverlay;

/// One `rgb2yuv*.comp`. A `pq` one is BT.2020 over PQ codes, the others BT.709 over sRGB codes.
struct Shader {
    name: &'static str,
    spv: &'static [u8],
    bits: u32,
    pq: bool,
    /// 4:2:0, stored as whole codes. The 4:4:4 shaders store the fraction.
    halved: bool,
}

const HDR: Shader = Shader {
    name: "rgb2yuv10",
    spv: include_bytes!("rgb2yuv10.spv"),
    bits: 10,
    pq: true,
    halved: true,
};
const HDR_444: Shader = Shader {
    name: "rgb2yuv444_10",
    spv: include_bytes!("rgb2yuv444_10.spv"),
    halved: false,
    ..HDR
};
const SDR_10: Shader = Shader {
    name: "rgb2yuv10_709",
    spv: include_bytes!("rgb2yuv10_709.spv"),
    pq: false,
    ..HDR
};
const SDR: Shader = Shader {
    name: "rgb2yuv",
    spv: include_bytes!("rgb2yuv.spv"),
    bits: 8,
    ..SDR_10
};

/// The code of 203-nit white in 10-bit PQ.
const PQ_WHITE: u32 = 594;

impl Shader {
    fn top(&self) -> f64 {
        f64::from((1 << self.bits) - 1)
    }

    /// The code of SDR white in this shader's source.
    fn white(&self) -> u32 {
        if self.pq {
            PQ_WHITE
        } else {
            (1 << self.bits) - 1
        }
    }

    /// A signal in 0..1 as light: nits, or 0..1 for sRGB.
    fn light(&self, e: f64) -> f64 {
        if self.pq {
            let p = e.powf(1.0 / 78.84375);
            let y = (p - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * p);
            10_000.0 * y.powf(1.0 / 0.1593017578125)
        } else if e <= 0.04045 {
            e / 12.92
        } else {
            ((e + 0.055) / 1.055).powf(2.4)
        }
    }

    fn signal(&self, light: f64) -> f64 {
        if self.pq {
            let p = (light / 10_000.0).powf(0.1593017578125);
            ((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p)).powf(78.84375)
        } else if light <= 0.0031308 {
            light * 12.92
        } else {
            1.055 * light.powf(1.0 / 2.4) - 0.055
        }
    }

    /// Y', Cb and Cr of a 0..1 signal in codes, before rounding (H.273).
    fn ycc(&self, full: bool, [r, g, b]: [f64; 3]) -> [f64; 3] {
        let (kr, kb) = if self.pq {
            (0.2627, 0.0593)
        } else {
            (0.2126, 0.0722)
        };
        let unit = f64::from(1 << (self.bits - 8));
        let (black, luma, chroma) = if full {
            (0.0, self.top(), self.top())
        } else {
            (16.0 * unit, 219.0 * unit, 224.0 * unit)
        };
        let y = kr * r + (1.0 - kr - kb) * g + kb * b;
        [
            black + luma * y,
            128.0 * unit + chroma * (b - y) / (2.0 - 2.0 * kb),
            128.0 * unit + chroma * (r - y) / (2.0 - 2.0 * kr),
        ]
    }
}

/// Planes read back, in codes, row by row.
struct Planes {
    y: Vec<f64>,
    cbcr: Vec<[f64; 2]>,
}

/// A compute queue on the box GPU. Nothing it makes is freed before the test process ends.
struct Gpu {
    dev: ash::Device,
    mem: vk::PhysicalDeviceMemoryProperties,
    queue: vk::Queue,
    pool: vk::CommandPool,
    sampler: vk::Sampler,
    light: vk::Buffer,
    _loader: (ash::Entry, ash::Instance),
}

impl Gpu {
    unsafe fn open() -> Result<Gpu> {
        let entry = ash::Entry::load()?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let instance = entry.create_instance(
            &vk::InstanceCreateInfo::default().application_info(&app),
            None,
        )?;
        let pd = select_physical_device(&instance, &box_node())?.pd;
        let family = instance
            .get_physical_device_queue_family_properties(pd)
            .iter()
            .position(|q| q.queue_flags.contains(vk::QueueFlags::COMPUTE))
            .context("a compute queue")? as u32;
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family)
            .queue_priorities(&[1.0])];
        // `r8`, `rg8`, `r16` and `rg16` storage images.
        let features =
            vk::PhysicalDeviceFeatures::default().shader_storage_image_extended_formats(true);
        let mut sync2 =
            vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true);
        let dev = instance.create_device(
            pd,
            &vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_features(&features)
                .push_next(&mut sync2),
            None,
        )?;
        let mem = instance.get_physical_device_memory_properties(pd);
        let pool = dev.create_command_pool(
            &vk::CommandPoolCreateInfo::default().queue_family_index(family),
            None,
        )?;
        Ok(Gpu {
            queue: dev.get_device_queue(family, 0),
            pool,
            sampler: dev.create_sampler(&vk::SamplerCreateInfo::default(), None)?,
            light: WordsCache::new(&dev, &mem, 0)?.light(),
            dev,
            mem,
            _loader: (entry, instance),
        })
    }

    /// `picture` (`size.0` codes a row) through `shader`, scaled to `out` first when that is
    /// given, with `pointer` drawn as a session of the shader's colour draws it.
    unsafe fn convert(
        &self,
        shader: &Shader,
        full: bool,
        size: (u32, u32),
        picture: &[[u32; 3]],
        pointer: Option<&CursorOverlay>,
        out: Option<(u32, u32)>,
    ) -> Result<Planes> {
        let dev = &self.dev;
        let (w, h) = out.unwrap_or(size);
        let div = 1 + u32::from(shader.halved);
        let ten = shader.bits == 10;
        let (rgb, luma, chroma) = if ten {
            (
                vk::Format::A2R10G10B10_UNORM_PACK32,
                vk::Format::R16_UNORM,
                vk::Format::R16G16_UNORM,
            )
        } else {
            (
                vk::Format::B8G8R8A8_UNORM,
                vk::Format::R8_UNORM,
                vk::Format::R8G8_UNORM,
            )
        };
        let image = |format, (w, h), usage| make_plain_image(dev, &self.mem, format, w, h, usage);
        let sampled = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
        let stored = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC;
        let src = image(rgb, size, sampled)?;
        let y = image(luma, (w, h), stored)?;
        let uv = image(chroma, (w / div, h / div), stored)?;
        let mut cursor = CursorPlane::new(dev, &self.mem)?;

        let staged = picture.len() * 4;
        let up = make_host_buffer(
            dev,
            &self.mem,
            staged as u64,
            vk::BufferUsageFlags::TRANSFER_SRC,
        )?;
        let mut bytes = MappedMemory::map(dev, up.memory, staged)?;
        for (at, [r, g, b]) in bytes.chunks_exact_mut(4).zip(picture) {
            let word = r << (2 * shader.bits) | g << shader.bits | b;
            at.copy_from_slice(&word.to_le_bytes());
        }
        drop(bytes);
        let sample = if ten { 2 } else { 1 };
        let y_bytes = (w * h) as usize * sample;
        let all_bytes = y_bytes + (w / div * (h / div)) as usize * 2 * sample;
        let down = make_host_buffer(
            dev,
            &self.mem,
            all_bytes as u64,
            vk::BufferUsageFlags::TRANSFER_DST,
        )?;

        let (dsl, layout) = csc_layout(dev)?;
        let set = self.csc_set(dsl, [y.view, uv.view], cursor.img.view)?;
        let pipe = self.pipeline(shader.spv, layout, full)?;
        let mut reframe = Reframe::default();
        if let Some(out) = out {
            reframe = Reframe::new(dev, &self.mem, [0, 0, size.0, size.1], out, shader.pq, 1)?;
        }

        let cmd = dev.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(self.pool)
                .command_buffer_count(1),
        )?[0];
        dev.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
        let (undefined, general) = (vk::ImageLayout::UNDEFINED, vk::ImageLayout::GENERAL);
        let dst = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
        self.barrier(cmd, src.image, undefined, dst);
        dev.cmd_copy_buffer_to_image(cmd, up.buffer, src.image, dst, &[region(0, size)]);
        let read = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        self.barrier(cmd, src.image, dst, read);
        let mut cursor_pc = cursor.prep(dev, cmd, pointer, shader.pq)?;
        let mut view = src.view;
        if out.is_some() {
            view = reframe.record(
                dev,
                cmd,
                0,
                self.sampler,
                view,
                cursor.img.view,
                cursor_pc,
                None,
                self.light,
            );
            cursor_pc = [0; 4];
        }
        bind_rgb(dev, self.sampler, set, view, None, self.light);
        self.barrier(cmd, y.image, undefined, general);
        self.barrier(cmd, uv.image, undefined, general);
        let compute = vk::PipelineBindPoint::COMPUTE;
        dev.cmd_bind_pipeline(cmd, compute, pipe);
        dev.cmd_bind_descriptor_sets(cmd, compute, layout, 0, &[set], &[]);
        let push = csc_push(cursor_pc, None);
        dev.cmd_push_constants(cmd, layout, vk::ShaderStageFlags::COMPUTE, 0, &push);
        dev.cmd_dispatch(cmd, (w / div).div_ceil(8), (h / div).div_ceil(8), 1);
        self.barrier(cmd, y.image, general, general);
        self.barrier(cmd, uv.image, general, general);
        let planes = [
            (y.image, region(0, (w, h))),
            (uv.image, region(y_bytes as u64, (w / div, h / div))),
        ];
        for (image, region) in planes {
            dev.cmd_copy_image_to_buffer(cmd, image, general, down.buffer, &[region]);
        }
        let host = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)];
        dev.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().memory_barriers(&host));
        dev.end_command_buffer(cmd)?;
        let submit = [vk::SubmitInfo::default().command_buffers(std::slice::from_ref(&cmd))];
        dev.queue_submit(self.queue, &submit, vk::Fence::null())?;
        dev.queue_wait_idle(self.queue)?;

        let bytes = MappedMemory::map(dev, down.memory, all_bytes)?;
        // A 10-bit code sits in the high bits of its word.
        let codes: Vec<f64> = if ten {
            let word = |b: &[u8]| f64::from(u16::from_le_bytes([b[0], b[1]])) / 64.0;
            bytes.chunks_exact(2).map(word).collect()
        } else {
            bytes.iter().map(|&b| f64::from(b)).collect()
        };
        let (y, uv) = codes.split_at((w * h) as usize);
        Ok(Planes {
            y: y.to_vec(),
            cbcr: uv.chunks_exact(2).map(|c| [c[0], c[1]]).collect(),
        })
    }

    /// A set of [`csc_layout`] with everything but the source bound.
    unsafe fn csc_set(
        &self,
        dsl: vk::DescriptorSetLayout,
        planes: [vk::ImageView; 2],
        cursor: vk::ImageView,
    ) -> Result<vk::DescriptorSet> {
        let sizes = [
            (vk::DescriptorType::COMBINED_IMAGE_SAMPLER, 2),
            (vk::DescriptorType::STORAGE_IMAGE, 2),
            (vk::DescriptorType::STORAGE_BUFFER, 2),
        ]
        .map(|(ty, n)| vk::DescriptorPoolSize::default().ty(ty).descriptor_count(n));
        let pool = self.dev.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&sizes),
            None,
        )?;
        let set = self.dev.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(pool)
                .set_layouts(&[dsl]),
        )?[0];
        let stored = planes.map(|view| {
            [vk::DescriptorImageInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::GENERAL)]
        });
        let pointer = [vk::DescriptorImageInfo::default()
            .sampler(self.sampler)
            .image_view(cursor)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let bind = |binding, ty, info| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding)
                .descriptor_type(ty)
                .image_info(info)
        };
        self.dev.update_descriptor_sets(
            &[
                bind(1, vk::DescriptorType::STORAGE_IMAGE, &stored[0]),
                bind(2, vk::DescriptorType::STORAGE_IMAGE, &stored[1]),
                bind(3, vk::DescriptorType::COMBINED_IMAGE_SAMPLER, &pointer),
            ],
            &[],
        );
        Ok(set)
    }

    unsafe fn pipeline(
        &self,
        spv: &[u8],
        layout: vk::PipelineLayout,
        full: bool,
    ) -> Result<vk::Pipeline> {
        let code = ash::util::read_spv(&mut std::io::Cursor::new(spv))?;
        let module = self
            .dev
            .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?;
        // `FULL_RANGE` is constant 0.
        let range = vk::Bool32::from(full).to_ne_bytes();
        let entry = [vk::SpecializationMapEntry::default().size(range.len())];
        let spec = vk::SpecializationInfo::default()
            .map_entries(&entry)
            .data(&range);
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(module)
            .name(c"main")
            .specialization_info(&spec);
        let pipes = self.dev.create_compute_pipelines(
            vk::PipelineCache::null(),
            &[vk::ComputePipelineCreateInfo::default()
                .layout(layout)
                .stage(stage)],
            None,
        );
        Ok(pipes.map_err(|(_, e)| e)?[0])
    }

    /// Everything before it, then everything after.
    unsafe fn barrier(
        &self,
        cmd: vk::CommandBuffer,
        image: vk::Image,
        old: vk::ImageLayout,
        new: vk::ImageLayout,
    ) {
        let all = vk::PipelineStageFlags2::ALL_COMMANDS;
        let access = vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE;
        let barrier = [vk::ImageMemoryBarrier2::default()
            .src_stage_mask(all)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(all)
            .dst_access_mask(access)
            .old_layout(old)
            .new_layout(new)
            .image(image)
            .subresource_range(color_range(0))];
        self.dev.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&barrier),
        );
    }
}

fn region(offset: u64, (width, height): (u32, u32)) -> vk::BufferImageCopy {
    vk::BufferImageCopy::default()
        .buffer_offset(offset)
        .image_subresource(
            vk::ImageSubresourceLayers::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .layer_count(1),
        )
        .image_extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        })
}

/// Colours that change from pixel to pixel, so no two taps of a chroma footprint agree by
/// rule, then eight columns of one colour. Both ranges, 4:2:0.
fn chroma_is_the_average_of_light(shader: &Shader) {
    const W: u32 = 32;
    const H: u32 = 8;
    let white = shader.white();
    let part = |share: f64| (f64::from(white) * share).round() as u32;
    let colours = [
        [0, 0, 0],
        [white, 0, 0],
        [white, white, white],
        [part(0.4), 0, part(0.23)],
        [white, part(0.86), 0],
        [part(0.04), part(0.08), part(0.24)],
        [part(0.1), white, part(0.77)],
    ];
    let at = |x: u32, y: u32| {
        let i = if x < 24 { x * 3 + y * 2 + x * y } else { 5 };
        colours[i as usize % colours.len()]
    };
    let picture: Vec<_> = (0..W * H).map(|i| at(i % W, i / W)).collect();
    // SAFETY: a device of this test's own, driven from this thread alone.
    let gpu = unsafe { Gpu::open() }.expect("a Vulkan compute device");
    for full in [true, false] {
        // SAFETY: as above; `picture` holds `W * H` pixels.
        let got =
            unsafe { gpu.convert(shader, full, (W, H), &picture, None, None) }.expect("convert");
        let what = format!("{} full {full}", shader.name);
        for (i, (&got, codes)) in got.y.iter().zip(&picture).enumerate() {
            let want = shader.ycc(full, codes.map(|c| f64::from(c) / shader.top()))[0];
            assert_eq!(got, want.round(), "{what}: luma {i}, exact {want:.3}");
        }
        for (i, got) in got.cbcr.iter().enumerate() {
            let (x, y) = (i as u32 % (W / 2) * 2, i as u32 / (W / 2) * 2);
            let light = |channel: usize| {
                let columns = [(x.saturating_sub(1), 1.0), (x, 2.0), (x + 1, 1.0)];
                let tap = |x, y| shader.light(f64::from(at(x, y)[channel]) / shader.top());
                let sum: f64 = columns
                    .iter()
                    .map(|&(x, weight)| weight * (tap(x, y) + tap(x, y + 1)))
                    .sum();
                shader.signal(sum / 8.0)
            };
            let [_, cb, cr] = shader.ycc(full, [light(0), light(1), light(2)]);
            for (got, want) in got.iter().zip([cb, cr]) {
                assert!(
                    (got - want).abs() < 0.6,
                    "{what}: chroma ({}, {}) is {got}, want {want:.2}",
                    x / 2,
                    y / 2
                );
            }
        }
    }
}

#[test]
#[ignore = "needs a real Vulkan 1.3 compute device (run on a GPU host, not the build box)"]
fn hdr_chroma_is_the_average_of_light() {
    chroma_is_the_average_of_light(&HDR);
}

#[test]
#[ignore = "needs a real Vulkan 1.3 compute device (run on a GPU host, not the build box)"]
fn sdr_chroma_is_the_average_of_light() {
    chroma_is_the_average_of_light(&SDR);
    chroma_is_the_average_of_light(&SDR_10);
}

/// A pointer from clear to solid, black and white, over black and over white. Its coverage
/// mixes light on a PQ picture and codes on an SDR one, in the converter and in the reframe.
#[test]
#[ignore = "needs a real Vulkan 1.3 compute device (run on a GPU host, not the build box)"]
fn the_pointer_mixes_light_over_a_pq_picture() {
    const SIDE: u32 = 16;
    const COVERAGE: [u8; 4] = [0, 77, 128, 255];
    // Black and white pointer rows; black and white picture columns.
    let ink = |y: u32| if y < SIDE / 2 { 0u8 } else { 255 };
    let lit = |x: u32| x >= SIDE / 2;
    let rgba: Vec<u8> = (0..SIDE * SIDE)
        .flat_map(|i| {
            let ink = ink(i / SIDE);
            [ink, ink, ink, COVERAGE[(i % SIDE % 4) as usize]]
        })
        .collect();
    let pointer = CursorOverlay {
        x: 0,
        y: 0,
        w: SIDE,
        h: SIDE,
        rgba: std::sync::Arc::new(rgba.clone()),
        serial: 1,
        hot_x: 0,
        hot_y: 0,
        visible: true,
    };
    // SAFETY: a device of this test's own, driven from this thread alone.
    let gpu = unsafe { Gpu::open() }.expect("a Vulkan compute device");
    for shader in [&HDR, &HDR_444, &SDR_10, &SDR] {
        let uploaded = if shader.pq {
            pf_frame::hdr::srgb_rgba_to_pq(&rgba)
        } else {
            rgba.clone()
        };
        let picture: Vec<_> = (0..SIDE * SIDE)
            .map(|i| [if lit(i % SIDE) { shader.white() } else { 0 }; 3])
            .collect();
        for out in [None, Some((SIDE, SIDE))] {
            // SAFETY: as above; `picture` holds `SIDE * SIDE` pixels.
            let got =
                unsafe { gpu.convert(shader, true, (SIDE, SIDE), &picture, Some(&pointer), out) }
                    .expect("convert");
            for (i, got) in got.y.iter().enumerate() {
                let under = f64::from(picture[i][0]) / shader.top();
                let over = f64::from(uploaded[i * 4]) / 255.0;
                let a = f64::from(rgba[i * 4 + 3]) / 255.0;
                let mix = |over: f64, under: f64| under + (over - under) * a;
                let want = if shader.pq && a > 0.0 && a < 1.0 {
                    shader.signal(mix(shader.light(over), shader.light(under)))
                } else {
                    mix(over, under)
                };
                // Half a code of rounding. The reframe's half floats may cut half a code more.
                let slack = if out.is_some() { 1.1 } else { 0.6 };
                assert!(
                    (got - want * shader.top()).abs() < slack,
                    "{} reframed {}: pixel {i} is {got}, want {:.2}",
                    shader.name,
                    out.is_some(),
                    want * shader.top()
                );
            }
        }
    }
}

/// White lines one pixel wide on black, scaled across them, along them and both, with the other
/// axis copied. A PQ picture keeps its light and gains no pixel brighter than its white. An SDR
/// one is filtered on its codes, which keeps less. A crop with no scale keeps every code.
#[test]
#[ignore = "needs a real Vulkan 1.3 compute device (run on a GPU host, not the build box)"]
fn an_hdr_downscale_keeps_the_light_of_thin_lines() {
    const SIDE: u32 = 96;
    // SAFETY: a device of this test's own, driven from this thread alone.
    let gpu = unsafe { Gpu::open() }.expect("a Vulkan compute device");
    let sdr_444 = Shader {
        name: "rgb2yuv444_10_709",
        spv: include_bytes!("rgb2yuv444_10_709.spv"),
        ..SDR_10
    };
    let sdr_444 = Shader {
        halved: false,
        ..sdr_444
    };
    for shader in [&HDR_444, &sdr_444] {
        let white = f64::from(shader.white());
        let light = |code: f64| shader.light(code / shader.top());
        for vertical in [true, false] {
            let line = |i: u32| if vertical { i % SIDE } else { i / SIDE };
            let picture: Vec<_> = (0..SIDE * SIDE)
                .map(|i| [if line(i) % 4 == 1 { shader.white() } else { 0 }; 3])
                .collect();
            for small in [96, 64, 48] {
                let across = if vertical {
                    (small, SIDE)
                } else {
                    (SIDE, small)
                };
                for out in [across, (small, small)] {
                    // SAFETY: as above; `picture` holds `SIDE * SIDE` pixels.
                    let got = unsafe {
                        gpu.convert(shader, true, (SIDE, SIDE), &picture, None, Some(out))
                    }
                    .expect("convert");
                    let what = format!("{} vertical {vertical} to {out:?}", shader.name);
                    if small == SIDE {
                        for (got, want) in got.y.iter().zip(&picture) {
                            let want = f64::from(want[0]);
                            assert!((got - want).abs() < 0.3, "{what}: {got} for code {want}");
                        }
                        continue;
                    }
                    let brightest = got.y.iter().copied().fold(0.0, f64::max);
                    assert!(
                        brightest < white + 0.5,
                        "{what}: brightest code {brightest}"
                    );
                    let mean = got.y.iter().map(|&c| light(c)).sum::<f64>() / got.y.len() as f64;
                    let kept = mean / (light(white) / 4.0);
                    let range = if shader.pq { 0.8..=1.2 } else { 0.2..=0.7 };
                    assert!(range.contains(&kept), "{what}: {kept:.3} of the light");
                }
            }
        }
    }
}

/// Every 10-bit PQ code, one column each, with the rows halved: the way into nits and back
/// returns the code it started from.
#[test]
#[ignore = "needs a real Vulkan 1.3 compute device (run on a GPU host, not the build box)"]
fn an_hdr_downscale_keeps_every_flat_code() {
    let picture: Vec<_> = (0..1024 * 8).map(|i| [i % 1024; 3]).collect();
    // SAFETY: a device of this test's own, driven from this thread alone; `picture` holds
    // 1024 by 8 pixels.
    let got = unsafe {
        let gpu = Gpu::open().expect("a Vulkan compute device");
        gpu.convert(&HDR_444, true, (1024, 8), &picture, None, Some((1024, 4)))
    }
    .expect("convert");
    for (i, got) in got.y.iter().enumerate() {
        let code = (i % 1024) as f64;
        assert!((got - code).abs() < 0.7, "code {code} comes back as {got}");
    }
}
