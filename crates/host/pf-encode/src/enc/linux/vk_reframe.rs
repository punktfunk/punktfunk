//! The host's reframe on the compute queue (`reframe.comp`): the crop of each captured picture,
//! scaled to the session's size in two separable passes, feeding the CSC. One set of images
//! per ring slot, so a frame still in flight never shares them.
// `unsafe_op_in_unsafe_fn` off, as in `vk_util.rs`: every body here is raw ash calls.
#![allow(unsafe_op_in_unsafe_fn)]

use crate::vk_csc::LinearSrc;
use crate::vk_util::{color_range, make_plain_image, make_table_buffer};
use anyhow::Result;
use ash::vk;
use pf_zerocopy::vkdev::{VkBufferAlloc, VkImageAlloc};

// Source `reframe.comp`; regenerate with `glslangValidator -V reframe.comp -o reframe.spv`.
const REFRAME_SPV: &[u8] = include_bytes!("reframe.spv");
/// `{ivec2 origin, ivec2 extent, ivec2 cur_origin, ivec2 cur_size, uvec3 lin}`.
const PUSH_BYTES: usize = 44;
const FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
/// The kernel stops widening at a 10x downscale, whose 60 taps fit the cap.
const MAX_STRETCH: f64 = 10.0;
const MAX_TAPS: i32 = 64;

fn lanczos3(x: f64) -> f64 {
    let px = std::f64::consts::PI * x.abs();
    if x.abs() < 1e-5 {
        1.0
    } else if x.abs() >= 3.0 {
        0.0
    } else {
        3.0 * px.sin() * (px / 3.0).sin() / (px * px)
    }
}

/// One axis's kernel as `reframe.comp` reads it: the taps of each output pixel, then a row for
/// each of them, its weights summing to 1. A 1:1 axis copies: no taps and no rows.
fn kernel(extent: u32, out: u32) -> (u32, Vec<u32>) {
    if extent == out {
        return (0, Vec::new());
    }
    // Source texels per output pixel; texel `i` covers `i..i + 1`.
    let step = f64::from(extent) / f64::from(out);
    let stretch = step.clamp(1.0, MAX_STRETCH);
    let support = 3.0 * stretch;
    let row = |o: u32| {
        let centre = (f64::from(o) + 0.5) * step;
        let first = (centre - support - 0.5).floor() as i32 + 1;
        let last = ((centre + support - 0.5).ceil() as i32 - 1).min(first + MAX_TAPS - 1);
        let weight = |i| lanczos3((f64::from(i) + 0.5 - centre) / stretch);
        (first, last, (first..=last).map(weight).collect::<Vec<_>>())
    };
    let rows: Vec<_> = (0..out).map(row).collect();
    let taps = rows.iter().map(|r| r.2.len()).max().unwrap_or(0);
    let mut words = Vec::with_capacity(rows.len() * (taps + 2));
    for (first, last, weights) in rows {
        let total: f64 = weights.iter().sum();
        words.extend([first as u32, last as u32]);
        let padded = weights.into_iter().chain(std::iter::repeat(0.0)).take(taps);
        words.extend(padded.map(|w| ((w / total) as f32).to_bits()));
    }
    (taps as u32, words)
}

#[derive(Default)]
struct Slot {
    /// `out_w × crop_h`: the x pass. Nits when a PQ picture is scaled, else the source's codes.
    tmp: VkImageAlloc,
    /// `out_w × out_h`: the y pass, the CSC's source.
    dst: VkImageAlloc,
    set_x: vk::DescriptorSet,
    set_y: vk::DescriptorSet,
}

#[derive(Default)]
pub(crate) struct Reframe {
    pub(crate) crop: [u32; 4],
    out: (u32, u32),
    /// The x pass, then the y pass.
    pipes: [vk::Pipeline; 2],
    /// Both axes' [`kernel`] rows, x first.
    weights: VkBufferAlloc,
    layout: vk::PipelineLayout,
    dsl: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    slots: Vec<Slot>,
}

impl Reframe {
    /// Build the stage for `slots` ring slots. `pq` says the source and the cursor hold PQ codes:
    /// they are scaled and blended as light. On error everything built so far is released.
    pub(crate) unsafe fn new(
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        crop: [u32; 4],
        out: (u32, u32),
        pq: bool,
        slots: usize,
    ) -> Result<Reframe> {
        let mut me = Reframe {
            crop,
            out,
            ..Default::default()
        };
        match me.build(device, mem_props, pq, slots) {
            Ok(()) => Ok(me),
            Err(e) => {
                me.destroy(device);
                Err(e)
            }
        }
    }

    unsafe fn build(
        &mut self,
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        pq: bool,
        slots: usize,
    ) -> Result<()> {
        let binding = |b: u32, t: vk::DescriptorType| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(b)
                .descriptor_type(t)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        };
        let bindings = [
            binding(0, vk::DescriptorType::COMBINED_IMAGE_SAMPLER),
            binding(1, vk::DescriptorType::STORAGE_IMAGE),
            binding(2, vk::DescriptorType::COMBINED_IMAGE_SAMPLER),
            binding(3, vk::DescriptorType::STORAGE_BUFFER),
            binding(4, vk::DescriptorType::STORAGE_BUFFER),
            binding(5, vk::DescriptorType::STORAGE_BUFFER),
        ];
        self.dsl = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
            None,
        )?;
        let dsls = [self.dsl];
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(PUSH_BYTES as u32)];
        self.layout = device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&dsls)
                .push_constant_ranges(&ranges),
            None,
        )?;
        let (taps_x, mut words) = kernel(self.crop[2], self.out.0);
        let (taps_y, rows_y) = kernel(self.crop[3], self.out.1);
        let start_y = words.len() as u32;
        words.extend(rows_y);
        if words.is_empty() {
            words.push(0); // a crop alone has no rows, and Vulkan refuses an empty buffer
        }
        self.weights = make_table_buffer(device, mem_props, &words)?;

        let spv = ash::util::read_spv(&mut std::io::Cursor::new(REFRAME_SPV))?;
        let shader =
            device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&spv), None)?;
        // A crop alone keeps its codes: a round trip through nits would move some by one.
        let nits = pq && (self.crop[2], self.crop[3]) != self.out;
        let entries: [_; 5] = std::array::from_fn(|id| {
            vk::SpecializationMapEntry::default()
                .constant_id(id as u32)
                .offset(4 * id as u32)
                .size(4)
        });
        // `PQ`, `NITS`, `AXIS`, `TAPS`, `ROWS`: a pipeline holds only the code its pass runs.
        let constants = [[0, taps_x, 0], [1, taps_y, start_y]].map(|[axis, taps, rows]| {
            [pq.into(), nits.into(), axis, taps, rows]
                .map(u32::to_ne_bytes)
                .concat()
        });
        let specs = constants.each_ref().map(|bytes| {
            vk::SpecializationInfo::default()
                .map_entries(&entries)
                .data(bytes)
        });
        let infos = specs.each_ref().map(|spec| {
            vk::ComputePipelineCreateInfo::default()
                .layout(self.layout)
                .stage(
                    vk::PipelineShaderStageCreateInfo::default()
                        .stage(vk::ShaderStageFlags::COMPUTE)
                        .module(shader)
                        .name(c"main")
                        .specialization_info(spec),
                )
        });
        let pipes = device.create_compute_pipelines(vk::PipelineCache::null(), &infos, None);
        device.destroy_shader_module(shader, None);
        // A failed call still returns the pipelines it made, null where it made none.
        let (pipes, failed) = match pipes {
            Ok(pipes) => (pipes, None),
            Err((pipes, e)) => (pipes, Some(e)),
        };
        self.pipes = std::array::from_fn(|i| pipes.get(i).copied().unwrap_or_default());
        if let Some(e) = failed {
            return Err(e.into());
        }

        let n = slots as u32;
        let sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(4 * n),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_IMAGE)
                .descriptor_count(2 * n),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(6 * n),
        ];
        self.pool = device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(2 * n)
                .pool_sizes(&sizes),
            None,
        )?;
        let usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED;
        for _ in 0..slots {
            self.slots.push(Slot::default());
            let slot = self.slots.last_mut().expect("just pushed");
            slot.tmp =
                make_plain_image(device, mem_props, FORMAT, self.out.0, self.crop[3], usage)?;
            slot.dst = make_plain_image(device, mem_props, FORMAT, self.out.0, self.out.1, usage)?;
            let layouts = [self.dsl, self.dsl];
            let sets = device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.pool)
                    .set_layouts(&layouts),
            )?;
            (slot.set_x, slot.set_y) = (sets[0], sets[1]);
            let weights = [vk::DescriptorBufferInfo::default()
                .buffer(self.weights.buffer)
                .range(vk::WHOLE_SIZE)];
            let bind = |set| {
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(5)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&weights)
            };
            device.update_descriptor_sets(&[bind(slot.set_x), bind(slot.set_y)], &[]);
        }
        Ok(())
    }

    /// Whether a `width × height` capture holds the crop.
    pub(crate) fn covers(&self, width: u32, height: u32) -> bool {
        let [x, y, w, h] = self.crop;
        x + w <= width && y + h <= height
    }

    /// Record both passes for `slot` into `cmd`, reading `src` and `cursor` (both
    /// `SHADER_READ_ONLY_OPTIMAL`, sampled through `sampler`) with the cursor at
    /// `[x, y, w, h]` in source pixels. A LINEAR source is read as `lin`'s words instead of
    /// `src`; `light` (`WordsCache::light`) fills that binding where no pass reads it. Returns
    /// the slot's picture in the source's coding, left `SHADER_READ_ONLY_OPTIMAL` for the CSC.
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn record(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        slot: usize,
        sampler: vk::Sampler,
        src: vk::ImageView,
        cursor: vk::ImageView,
        cursor_rect: [i32; 4],
        lin: Option<LinearSrc>,
        light: vk::Buffer,
    ) -> vk::ImageView {
        let s = &self.slots[slot];
        let [cx, cy, cw, ch] = self.crop.map(|v| v as i32);
        let (ow, oh) = self.out;
        let sampled = |view| {
            [vk::DescriptorImageInfo::default()
                .sampler(sampler)
                .image_view(view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)]
        };
        let storage = |view| {
            [vk::DescriptorImageInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::GENERAL)]
        };
        let (src_x, out_x, cur) = (sampled(src), storage(s.tmp.view), sampled(cursor));
        let (src_y, out_y) = (sampled(s.tmp.view), storage(s.dst.view));
        fn write<'a>(
            set: vk::DescriptorSet,
            binding: u32,
            ty: vk::DescriptorType,
            info: &'a [vk::DescriptorImageInfo],
        ) -> vk::WriteDescriptorSet<'a> {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding)
                .descriptor_type(ty)
                .image_info(info)
        }
        let sampler_ty = vk::DescriptorType::COMBINED_IMAGE_SAMPLER;
        let storage_ty = vk::DescriptorType::STORAGE_IMAGE;
        let words = |buffer| {
            [vk::DescriptorBufferInfo::default()
                .buffer(buffer)
                .range(vk::WHOLE_SIZE)]
        };
        let (words_x, tables) = (words(lin.map_or(light, |l| l.buffer)), words(light));
        let write_words = |set, binding, info| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(info)
        };
        device.update_descriptor_sets(
            &[
                write(s.set_x, 0, sampler_ty, &src_x),
                write(s.set_x, 1, storage_ty, &out_x),
                write(s.set_x, 2, sampler_ty, &cur),
                write_words(s.set_x, 3, &words_x),
                write_words(s.set_x, 4, &tables),
                write(s.set_y, 0, sampler_ty, &src_y),
                write(s.set_y, 1, storage_ty, &out_y),
                write(s.set_y, 2, sampler_ty, &cur),
                write_words(s.set_y, 3, &tables),
                write_words(s.set_y, 4, &tables),
            ],
            &[],
        );
        // `src_access`: a pass's `imageStore`s must be made available before the next reads.
        let barrier = |img, old, new, src_access, dst_access| {
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .src_access_mask(src_access)
                .dst_access_mask(dst_access)
                .old_layout(old)
                .new_layout(new)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(img)
                .subresource_range(color_range(0))
        };
        let (undefined, general, read) = (
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::GENERAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        );
        let none = vk::AccessFlags2::NONE;
        let write_access = vk::AccessFlags2::SHADER_WRITE;
        let read_access = vk::AccessFlags2::SHADER_READ;
        device.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&[
                barrier(s.tmp.image, undefined, general, none, write_access),
                barrier(s.dst.image, undefined, general, none, write_access),
            ]),
        );

        let pass = |pipe,
                    set,
                    origin: [i32; 2],
                    extent: [i32; 2],
                    cursor: [i32; 4],
                    lin: [u32; 3],
                    groups: (u32, u32)| {
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, pipe);
            device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &[set],
                &[],
            );
            let [ox, oy] = origin;
            let [ew, eh] = extent;
            let [cx, cy, cw, ch] = cursor;
            let words = [ox, oy, ew, eh, cx, cy, cw, ch].map(|v| v as u32);
            let mut bytes = [0u8; PUSH_BYTES];
            for (at, word) in bytes.chunks_exact_mut(4).zip(words.iter().chain(&lin)) {
                at.copy_from_slice(&word.to_ne_bytes());
            }
            device.cmd_push_constants(cmd, self.layout, vk::ShaderStageFlags::COMPUTE, 0, &bytes);
            device.cmd_dispatch(cmd, groups.0.div_ceil(16), groups.1.div_ceil(16), 1);
        };
        pass(
            self.pipes[0],
            s.set_x,
            [cx, cy],
            [cw, ch],
            cursor_rect,
            lin.map_or([0; 3], |l| [l.fmt, l.off_w, l.pitch_w]),
            (ow, ch as u32),
        );
        device.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&[barrier(
                s.tmp.image,
                general,
                read,
                write_access,
                read_access,
            )]),
        );
        pass(
            self.pipes[1],
            s.set_y,
            [0, 0],
            [ow as i32, ch],
            [0; 4],
            [0; 3],
            (ow, oh),
        );
        device.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&[barrier(
                s.dst.image,
                general,
                read,
                write_access,
                read_access,
            )]),
        );
        s.dst.view
    }

    /// Release everything. The device must be idle for this stage; null handles are skipped.
    pub(crate) unsafe fn destroy(&mut self, device: &ash::Device) {
        for s in self.slots.drain(..) {
            s.tmp.destroy(device);
            s.dst.destroy(device);
        }
        device.destroy_descriptor_pool(self.pool, None);
        for pipe in self.pipes {
            device.destroy_pipeline(pipe, None);
        }
        self.weights.destroy(device);
        device.destroy_pipeline_layout(self.layout, None);
        device.destroy_descriptor_set_layout(self.dsl, None);
        *self = Reframe::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each row's weights sum to 1 and balance on the pixel's centre in the source, and no
    /// weight sits outside `first..=last`.
    #[test]
    fn every_kernel_row_is_centred_on_its_pixel() {
        for (extent, out) in [
            (3840, 2560),
            (3840, 1920),
            (2560, 1366),
            (1280, 1920),
            (3840, 256),
        ] {
            let (taps, words) = kernel(extent, out);
            assert!((6..=MAX_TAPS as u32).contains(&taps), "{taps} taps");
            assert_eq!(words.len(), (out * (taps + 2)) as usize);
            for (o, row) in words.chunks_exact(taps as usize + 2).enumerate() {
                let (first, last) = (row[0] as i32, row[1] as i32);
                let used = (last - first + 1) as usize;
                let weights: Vec<_> = row[2..].iter().map(|&w| f32::from_bits(w)).collect();
                assert!(weights[used..].iter().all(|&w| w == 0.0));
                let at = |i: usize| f64::from(first) + i as f64 + 0.5;
                let sum: f64 = weights.iter().map(|&w| f64::from(w)).sum();
                let middle: f64 = (0..used).map(|i| at(i) * f64::from(weights[i])).sum();
                let centre = (o as f64 + 0.5) * f64::from(extent) / f64::from(out);
                let what = format!("{extent} to {out}, pixel {o}");
                assert!((sum - 1.0).abs() < 1e-6, "{what}: sum {sum}");
                assert!(
                    (middle - centre).abs() < 0.05,
                    "{what}: {middle}, not {centre}"
                );
            }
        }
        assert_eq!(kernel(1080, 1080), (0, Vec::new()));
    }
}
