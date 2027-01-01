//! The video scale: a placed frame drawn into the swapchain in two passes, by the filter
//! ladder `punktfunk_core::video_fit` names (`scale.frag`) or by the upscaler
//! ([`Filter::Upscale`]: FSR 1, `easu.frag` then `rcas.frag`).
//!
//! The ladder's pass one filters x from the frame into an RGBA16F intermediate
//! `dst_w × frame_h` (float keeps Lanczos overshoot for the second pass, and holds nits when
//! that pass averages the light of a PQ picture). Pass two filters y into the destination
//! rect and clears the bars. Whole-number scales on both axes never reach the ladder: a
//! NEAREST blit is exact and costs nothing extra.
//!
//! The upscaler's pass one draws the frame's visible region into the same intermediate at
//! `dst_w × dst_h`, and pass two sharpens it into the destination rect. Without the sharpen
//! pass, pass one draws into the destination rect and needs no intermediate.

use crate::csc::{build_fullscreen_pipeline, color_pass, fill_or_destroy};
use crate::vk::gpu::{subresource_range, Barrier, Pass, RenderImage};
use anyhow::{Context as _, Result};
use ash::vk;
pub(crate) use pf_client_core::video_upscale::upscales;
pub use pf_client_core::video_upscale::Upscale;
use pf_client_core::video_upscale::{easu_params, rcas_params, EASU_PARAMS_LEN};
use punktfunk_core::video_fit::{Kernel, Placement};

const MID_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;

/// `scale.frag` push constants, field for field.
#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    origin: f32,
    step: f32,
    dst_offset: f32,
    other_offset: f32,
    axis: i32,
    kernel: i32,
    size: i32,
    other_size: i32,
    src_pq: i32,
    dst_pq: i32,
}

impl Params {
    /// The push-constant bytes, in declaration order.
    fn to_ne_bytes(self) -> [[u8; 4]; 10] {
        [
            self.origin.to_ne_bytes(),
            self.step.to_ne_bytes(),
            self.dst_offset.to_ne_bytes(),
            self.other_offset.to_ne_bytes(),
            self.axis.to_ne_bytes(),
            self.kernel.to_ne_bytes(),
            self.size.to_ne_bytes(),
            self.other_size.to_ne_bytes(),
            self.src_pq.to_ne_bytes(),
            self.dst_pq.to_ne_bytes(),
        ]
    }
}

/// How [`ScalePass`] draws a placed frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    /// The filter ladder: one kernel per axis.
    Ladder,
    Upscale(Upscale),
}

#[derive(Default)]
pub struct ScalePass {
    /// The output pass into the swapchain image; its layouts serve the mid pass too.
    pass: Pass,
    set_src: vk::DescriptorSet,
    set_mid: vk::DescriptorSet,
    mid_pass: vk::RenderPass,
    mid_pipeline: vk::Pipeline,
    mid: Option<RenderImage>,
    /// The upscale pipelines' layout: the pass's set, with FSR 1's push-constant block.
    up_layout: vk::PipelineLayout,
    /// The upscale pass into the intermediate, and into the output when nothing sharpens.
    easu_mid: vk::Pipeline,
    easu_out: vk::Pipeline,
    /// The sharpen pass into the output.
    rcas_out: vk::Pipeline,
}

/// Whether `p` needs the shader: any fractional axis. Whole-number axes blit exactly.
pub fn needs_filter(p: &Placement) -> bool {
    let fractional = |k| matches!(k, Kernel::CatmullRom | Kernel::Lanczos);
    !p.is_empty() && (fractional(p.kernel_x()) || fractional(p.kernel_y()))
}

/// The shader path `p` takes, if any: `upscale` where the picture grows on both axes,
/// else the ladder for a fractional axis. `None` blits.
pub fn filter_for(upscale: Option<Upscale>, p: &Placement) -> Option<Filter> {
    match upscale {
        Some(u) if !p.is_empty() && upscales((p.scale_x, p.scale_y)) => Some(Filter::Upscale(u)),
        _ => needs_filter(p).then_some(Filter::Ladder),
    }
}

fn kernel_id(k: Kernel) -> i32 {
    match k {
        Kernel::Copy | Kernel::Nearest => 0,
        Kernel::CatmullRom => 1,
        Kernel::Lanczos => 2,
    }
}

/// Whether the ladder's intermediate holds a PQ picture as nits, not codes: Lanczos averages
/// light, so its y pass reads nits.
fn mid_holds_nits(p: &Placement) -> bool {
    p.kernel_y() == Kernel::Lanczos
}

impl ScalePass {
    /// `out_format` is the swapchain's. The output pass comes from `csc::color_pass`, so the
    /// overlay's per-image framebuffers serve it. A failed step destroys what was made.
    pub fn new(device: &ash::Device, out_format: vk::Format) -> Result<ScalePass> {
        let fill = |p: &mut ScalePass| p.fill(device, out_format);
        fill_or_destroy(device, fill, Self::destroy)
    }

    fn fill(&mut self, device: &ash::Device, out_format: vk::Format) -> Result<()> {
        // SAFETY: CREATE per the crate contract.
        self.pass.sampler = unsafe {
            device.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::NEAREST)
                    .min_filter(vk::Filter::NEAREST)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )
        }?;
        let samplers = [self.pass.sampler];
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)
            .immutable_samplers(&samplers)];
        // SAFETY: CREATE per the crate contract.
        self.pass.set_layout = unsafe {
            device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )
        }?;
        let set_layouts = [self.pass.set_layout];
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)
            .size(std::mem::size_of::<Params>() as u32)];
        // SAFETY: CREATE per the crate contract.
        self.pass.pipeline_layout = unsafe {
            device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&set_layouts)
                    .push_constant_ranges(&push),
                None,
            )
        }?;
        let pool_sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(2)];
        // SAFETY: CREATE per the crate contract.
        self.pass.desc_pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(2)
                    .pool_sizes(&pool_sizes),
                None,
            )
        }?;
        let two_layouts = [self.pass.set_layout; 2];
        // SAFETY: ALLOCATE per the crate contract; the pool holds two sets.
        let sets = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.pass.desc_pool)
                    .set_layouts(&two_layouts),
            )
        }?;
        (self.set_src, self.set_mid) = (sets[0], sets[1]);

        self.mid_pass = color_pass(
            device,
            MID_FORMAT,
            vk::AttachmentLoadOp::DONT_CARE,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        )?;
        self.pass.render_pass = color_pass(
            device,
            out_format,
            vk::AttachmentLoadOp::CLEAR,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        )?;
        let frag = pf_client_core::video_csc_spv::SCALE_FRAG;
        let layout = self.pass.pipeline_layout;
        self.mid_pipeline =
            build_fullscreen_pipeline(device, self.mid_pass, layout, frag, false, None)?;
        self.pass.pipeline =
            build_fullscreen_pipeline(device, self.pass.render_pass, layout, frag, false, None)?;

        let up_push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)
            .size(EASU_PARAMS_LEN as u32)];
        // SAFETY: CREATE per the crate contract.
        self.up_layout = unsafe {
            device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&set_layouts)
                    .push_constant_ranges(&up_push),
                None,
            )
        }?;
        let (easu, rcas) = (
            pf_client_core::video_csc_spv::EASU_FRAG,
            pf_client_core::video_csc_spv::RCAS_FRAG,
        );
        let (up, out) = (self.up_layout, self.pass.render_pass);
        self.easu_mid = build_fullscreen_pipeline(device, self.mid_pass, up, easu, false, None)?;
        self.easu_out = build_fullscreen_pipeline(device, out, up, easu, false, None)?;
        self.rcas_out = build_fullscreen_pipeline(device, out, up, rcas, false, None)?;
        Ok(())
    }

    /// Size the intermediate `filter` needs for `p` (device-local memory from `mem_props`)
    /// and bind `src` (a view in SHADER_READ_ONLY_OPTIMAL at record time). Only while no
    /// submitted command buffer references this pass.
    pub fn prepare(
        &mut self,
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        frame_h: u32,
        p: &Placement,
        src: vk::ImageView,
        filter: Filter,
    ) -> Result<()> {
        let mid_size = match filter {
            Filter::Ladder => Some((p.dst_w, frame_h)),
            Filter::Upscale(u) => u.sharpen.then_some((p.dst_w, p.dst_h)),
        };
        if let Some((w, h)) = mid_size {
            if (self.mid.as_ref()).is_none_or(|m| (m.width, m.height) != (w, h)) {
                self.destroy_mid(device);
                self.mid = Some(self.build_mid(device, mem_props, w, h)?);
            }
        }
        // The intermediate's set is written only once the image exists.
        let views = [
            Some((self.set_src, src)),
            self.mid.as_ref().map(|m| (self.set_mid, m.view)),
        ];
        let infos = views.map(|v| {
            v.map(|(set, view)| {
                let info = vk::DescriptorImageInfo::default()
                    .image_view(view)
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
                (set, [info])
            })
        });
        let writes: Vec<_> = (infos.iter().flatten())
            .map(|(set, info)| {
                vk::WriteDescriptorSet::default()
                    .dst_set(*set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .image_info(info)
            })
            .collect();
        // SAFETY: no submitted command buffer references these sets (caller's fence
        // contract); the views outlive the write.
        unsafe { device.update_descriptor_sets(&writes, &[]) };
        Ok(())
    }

    /// Record `filter`'s passes after [`ScalePass::prepare`] for the same placement and
    /// filter. `frame` is the source image's size. `target` is a framebuffer compatible with
    /// the output pass (an overlay framebuffer) over `extent`; it ends in
    /// COLOR_ATTACHMENT_OPTIMAL with the bars cleared black. `pq`: the source and the target
    /// hold PQ codes, which the ladder filters by the HDR rule in `scale.frag`; the upscaler
    /// draws codes of either kind alike.
    ///
    /// # Safety
    /// `cmd` is recording, the source is in SHADER_READ_ONLY_OPTIMAL, and `target` is live.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn record(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        frame: (u32, u32),
        p: &Placement,
        target: vk::Framebuffer,
        extent: vk::Extent2D,
        filter: Filter,
        pq: bool,
    ) {
        // SAFETY: the caller's recording contract, passed on whole.
        unsafe {
            match filter {
                Filter::Ladder => self.record_ladder(device, cmd, frame, p, target, extent, pq),
                Filter::Upscale(u) => self.record_upscale(device, cmd, frame, p, target, extent, u),
            }
        }
    }

    /// The destination rect of `p` and the whole of `extent`, as the output pass takes them.
    fn output_rects(p: &Placement, extent: vk::Extent2D) -> (vk::Rect2D, vk::Rect2D) {
        let dst = vk::Rect2D {
            offset: vk::Offset2D {
                x: p.dst_x as i32,
                y: p.dst_y as i32,
            },
            extent: vk::Extent2D {
                width: p.dst_w,
                height: p.dst_h,
            },
        };
        let full = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent,
        };
        (dst, full)
    }

    /// The second pass samples what the first wrote into `mid`. ALL_COMMANDS also waits out
    /// the pass's final layout move, which its implicit external dependency leaves open.
    fn mid_barrier(device: &ash::Device, cmd: vk::CommandBuffer, mid: &RenderImage) {
        let sampled = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        Barrier {
            image: mid.image,
            range: subresource_range(),
            layouts: (sampled, sampled),
            stages: (
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
            ),
            access: (
                vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                vk::AccessFlags::SHADER_READ,
            ),
            queues: (vk::QUEUE_FAMILY_IGNORED, vk::QUEUE_FAMILY_IGNORED),
        }
        .record(device, cmd);
    }

    /// The upscaler: `frame`'s visible region at the destination size, then the sharpen pass
    /// into the destination rect when `upscale.sharpen`.
    ///
    /// # Safety
    /// Same as [`ScalePass::record`].
    #[allow(clippy::too_many_arguments)]
    unsafe fn record_upscale(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        frame: (u32, u32),
        p: &Placement,
        target: vk::Framebuffer,
        extent: vk::Extent2D,
        upscale: Upscale,
    ) {
        let src = (p.src_x, p.src_y, p.src_w, p.src_h);
        let (dst, full) = Self::output_rects(p, extent);
        let out = self.pass.render_pass;
        if !upscale.sharpen {
            let params = easu_params(frame, src, (p.dst_x, p.dst_y, p.dst_w, p.dst_h));
            let pass = (out, self.easu_out, target);
            // SAFETY: the caller's recording contract; `target` is live.
            unsafe {
                self.draw(
                    device,
                    cmd,
                    pass,
                    full,
                    dst,
                    self.set_src,
                    self.up_layout,
                    &params,
                )
            };
            return;
        }
        let Some(mid) = &self.mid else { return };
        let mid_rect = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: vk::Extent2D {
                width: mid.width,
                height: mid.height,
            },
        };
        let params = easu_params(frame, src, (0, 0, p.dst_w, p.dst_h));
        let pass = (self.mid_pass, self.easu_mid, mid.framebuffer);
        // SAFETY: the caller's recording contract; the intermediate is live (`prepare`).
        unsafe {
            self.draw(
                device,
                cmd,
                pass,
                mid_rect,
                mid_rect,
                self.set_src,
                self.up_layout,
                &params,
            )
        };
        Self::mid_barrier(device, cmd, mid);
        let params = rcas_params((p.dst_x, p.dst_y));
        let pass = (out, self.rcas_out, target);
        // SAFETY: the caller's recording contract; `target` is live.
        unsafe {
            self.draw(
                device,
                cmd,
                pass,
                full,
                dst,
                self.set_mid,
                self.up_layout,
                &params,
            )
        };
    }

    /// The filter ladder: x into the intermediate, then y into the destination rect.
    ///
    /// # Safety
    /// Same as [`ScalePass::record`].
    #[allow(clippy::too_many_arguments)]
    unsafe fn record_ladder(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        frame: (u32, u32),
        p: &Placement,
        target: vk::Framebuffer,
        extent: vk::Extent2D,
        pq: bool,
    ) {
        let Some(mid) = &self.mid else { return };
        let mid_pq = pq && !mid_holds_nits(p);
        let mid_rect = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: vk::Extent2D {
                width: mid.width,
                height: mid.height,
            },
        };
        let horizontal = Params {
            origin: p.src_x as f32,
            step: (1.0 / p.scale_x) as f32,
            dst_offset: 0.0,
            other_offset: 0.0,
            axis: 0,
            kernel: kernel_id(p.kernel_x()),
            size: frame.0 as i32,
            other_size: frame.1 as i32,
            src_pq: pq.into(),
            dst_pq: mid_pq.into(),
        };
        let layout = self.pass.pipeline_layout;
        // SAFETY: the caller's recording contract; the intermediate is live (`prepare`).
        unsafe {
            self.draw(
                device,
                cmd,
                (self.mid_pass, self.mid_pipeline, mid.framebuffer),
                mid_rect,
                mid_rect,
                self.set_src,
                layout,
                horizontal.to_ne_bytes().as_flattened(),
            )
        };
        Self::mid_barrier(device, cmd, mid);
        let (dst, full) = Self::output_rects(p, extent);
        let vertical = Params {
            origin: p.src_y as f32,
            step: (1.0 / p.scale_y) as f32,
            dst_offset: p.dst_y as f32,
            other_offset: p.dst_x as f32,
            axis: 1,
            kernel: kernel_id(p.kernel_y()),
            size: frame.1 as i32,
            other_size: mid.width as i32,
            src_pq: mid_pq.into(),
            dst_pq: pq.into(),
        };
        // SAFETY: the caller's recording contract; `target` is live.
        unsafe {
            self.draw(
                device,
                cmd,
                (self.pass.render_pass, self.pass.pipeline, target),
                full,
                dst,
                self.set_mid,
                layout,
                vertical.to_ne_bytes().as_flattened(),
            )
        };
    }

    /// One fullscreen-triangle pass: `area` is the render (and clear) area, `rect` the
    /// viewport and scissor, `constants` the fragment push constants of `layout`.
    ///
    /// # Safety
    /// Same as [`ScalePass::record`].
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        (pass, pipeline, framebuffer): (vk::RenderPass, vk::Pipeline, vk::Framebuffer),
        area: vk::Rect2D,
        rect: vk::Rect2D,
        set: vk::DescriptorSet,
        layout: vk::PipelineLayout,
        constants: &[u8],
    ) {
        // SAFETY: RECORD per the crate contract (`record`'s caller).
        unsafe {
            let clear = [vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: [0.0, 0.0, 0.0, 1.0],
                },
            }];
            device.cmd_begin_render_pass(
                cmd,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(pass)
                    .framebuffer(framebuffer)
                    .render_area(area)
                    .clear_values(&clear),
                vk::SubpassContents::INLINE,
            );
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            device.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    x: rect.offset.x as f32,
                    y: rect.offset.y as f32,
                    width: rect.extent.width as f32,
                    height: rect.extent.height as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            device.cmd_set_scissor(cmd, 0, &[rect]);
            device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                layout,
                0,
                &[set],
                &[],
            );
            device.cmd_push_constants(cmd, layout, vk::ShaderStageFlags::FRAGMENT, 0, constants);
            device.cmd_draw(cmd, 3, 1, 0, 0);
            device.cmd_end_render_pass(cmd);
        }
    }

    fn build_mid(
        &self,
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        width: u32,
        height: u32,
    ) -> Result<RenderImage> {
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(MID_FORMAT)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        RenderImage::build(device, mem_props, &info, self.mid_pass)
            .context("scale intermediate image")
    }

    fn destroy_mid(&mut self, device: &ash::Device) {
        if let Some(m) = self.mid.take() {
            m.destroy(device);
        }
    }

    /// Only after the GPU is done with every command buffer that recorded this pass.
    pub fn destroy(&mut self, device: &ash::Device) {
        self.destroy_mid(device);
        // SAFETY: DESTROY — the caller's GPU-idle proof covers these.
        unsafe {
            for pipeline in [
                self.mid_pipeline,
                self.easu_mid,
                self.easu_out,
                self.rcas_out,
            ] {
                device.destroy_pipeline(pipeline, None);
            }
            device.destroy_pipeline_layout(self.up_layout, None);
            device.destroy_render_pass(self.mid_pass, None);
        }
        self.pass.destroy(device);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use punktfunk_core::video_fit::{place, VideoFit};

    type Px = [f32; 4];

    /// PQ signal in 0..1 to nits.
    pub(crate) fn pq_to_nits(e: f64) -> f64 {
        let p = e.max(0.0).powf(1.0 / 78.84375);
        10_000.0
            * ((p - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * p)).powf(1.0 / 0.1593017578125)
    }

    /// Nits to PQ signal in 0..1.
    pub(crate) fn nits_to_pq(n: f64) -> f64 {
        let p = (n / 10_000.0).clamp(0.0, 1.0).powf(0.1593017578125);
        ((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p)).powf(78.84375)
    }

    /// One `A2B10G10R10` texel, opaque, from 10-bit R, G and B codes.
    pub(crate) fn pack10(c: [u32; 3]) -> [u8; 4] {
        (3 << 30 | c[2] << 20 | c[1] << 10 | c[0]).to_le_bytes()
    }

    /// The 10-bit R, G and B codes of an `A2B10G10R10` texel.
    pub(crate) fn unpack10(px: [u8; 4]) -> [u32; 3] {
        let v = u32::from_le_bytes(px);
        [v & 1023, v >> 10 & 1023, v >> 20 & 1023]
    }

    /// [`ladder`] of an SDR picture.
    fn reference(src: &[Px], frame: (u32, u32), view: (u32, u32), p: &Placement) -> Vec<Px> {
        ladder(src, frame, view, p, false)
    }

    /// `scale.frag`'s arithmetic on the CPU, pass for pass, on a picture in PQ codes when `pq`.
    /// Pixel centres sit at +0.5, as `gl_FragCoord` does.
    fn ladder(src: &[Px], frame: (u32, u32), view: (u32, u32), p: &Placement, pq: bool) -> Vec<Px> {
        fn rgb(t: Px, f: fn(f64) -> f64) -> Px {
            let [r, g, b] = [t[0], t[1], t[2]].map(|c| f(f64::from(c)) as f32);
            [r, g, b, t[3]]
        }
        fn axis(
            kernel: i32,
            s: f32,
            step: f32,
            size: i32,
            (src_pq, dst_pq): (bool, bool),
            fetch: impl Fn(i32) -> Px,
        ) -> Px {
            let store = |c: Px| match (src_pq && kernel != 2, dst_pq) {
                (true, false) => rgb(c, pq_to_nits),
                (false, true) => rgb(c, nits_to_pq),
                _ => c,
            };
            if kernel == 0 {
                return store(fetch((s.floor() as i32).clamp(0, size - 1)));
            }
            let stretch = if kernel == 2 {
                step.clamp(1.0, 10.0)
            } else {
                1.0
            };
            let support = if kernel == 2 { 3.0 } else { 2.0 } * stretch;
            let first = (s - support - 0.5).floor() as i32 + 1;
            let last = (((s + support - 0.5).ceil() as i32) - 1).min(first + 63);
            let (mut acc, mut total) = ([0f32; 4], 0f32);
            let (mut lo, mut hi) = ([f32::MAX; 4], [f32::MIN; 4]);
            for i in first..=last {
                let x = ((i as f32 + 0.5 - s) / stretch).abs();
                let w = if kernel == 2 {
                    if x < 1e-5 {
                        1.0
                    } else if x >= 3.0 {
                        0.0
                    } else {
                        let px = std::f32::consts::PI * x;
                        3.0 * px.sin() * (px / 3.0).sin() / (px * px)
                    }
                } else if x < 1.0 {
                    (1.5 * x - 2.5) * x * x + 1.0
                } else if x < 2.0 {
                    ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
                } else {
                    0.0
                };
                let mut t = fetch(i.clamp(0, size - 1));
                if src_pq && kernel == 2 {
                    t = rgb(t, pq_to_nits);
                }
                for c in 0..4 {
                    acc[c] += w * t[c];
                    if kernel == 2 || x < 1.0 {
                        lo[c] = lo[c].min(t[c]);
                        hi[c] = hi[c].max(t[c]);
                    }
                }
                total += w;
            }
            let mut out = [acc[0] / total, acc[1] / total, acc[2] / total, 1.0];
            if src_pq || dst_pq {
                for c in 0..3 {
                    out[c] = out[c].clamp(lo[c], hi[c]);
                }
            }
            store(out)
        }
        let mid_pq = pq && !mid_holds_nits(p);
        let (fw, fh) = (frame.0 as i32, frame.1 as i32);
        let mid_w = p.dst_w as i32;
        let (kx, ky) = (kernel_id(p.kernel_x()), kernel_id(p.kernel_y()));
        let mut mid = vec![[0f32; 4]; (mid_w * fh) as usize];
        for my in 0..fh {
            for mx in 0..mid_w {
                let s = p.src_x as f32 + (mx as f32 + 0.5) * (1.0 / p.scale_x) as f32;
                let step = (1.0 / p.scale_x) as f32;
                mid[(my * mid_w + mx) as usize] = axis(kx, s, step, fw, (pq, mid_pq), |i| {
                    src[(my * fw + i) as usize]
                });
            }
        }
        let mut out = vec![[0.0, 0.0, 0.0, 1.0]; (view.0 * view.1) as usize];
        for y in p.dst_y..p.dst_y + p.dst_h {
            for x in p.dst_x..p.dst_x + p.dst_w {
                let d = y as f32 + 0.5 - p.dst_y as f32;
                let s = p.src_y as f32 + d * (1.0 / p.scale_y) as f32;
                let col = (x - p.dst_x) as i32;
                let step = (1.0 / p.scale_y) as f32;
                out[(y * view.0 + x) as usize] = axis(ky, s, step, fh, (mid_pq, pq), |i| {
                    mid[(i * mid_w + col) as usize]
                });
            }
        }
        out
    }

    fn pattern(frame: (u32, u32)) -> Vec<[u8; 4]> {
        (0..frame.0 * frame.1)
            .map(|i| {
                let h = i.wrapping_mul(2_654_435_761);
                [(h >> 24) as u8, (h >> 16) as u8, (h >> 8) as u8, 255]
            })
            .collect()
    }

    fn unorm(px: &[[u8; 4]]) -> Vec<Px> {
        px.iter().map(|p| p.map(|c| f32::from(c) / 255.0)).collect()
    }

    #[test]
    fn a_constant_frame_stays_constant_under_every_kernel() {
        let frame = (40, 30);
        let src = vec![[0.25, 0.5, 0.75, 1.0]; 1200];
        for view in [(52, 39), (30, 22), (7, 5), (100, 31)] {
            for fit in [VideoFit::Fit, VideoFit::Crop, VideoFit::Stretch] {
                let p = place(fit, view, frame);
                let out = reference(&src, frame, view, &p);
                let px = out[((p.dst_y + p.dst_h / 2) * view.0 + p.dst_x + p.dst_w / 2) as usize];
                for c in 0..3 {
                    assert!((px[c] - src[0][c]).abs() < 1e-4, "{fit:?} {view:?} {px:?}");
                }
            }
        }
    }

    #[test]
    fn lanczos_greys_out_a_pixel_checkerboard_instead_of_aliasing() {
        let frame = (64, 64);
        let src: Vec<Px> = (0..64 * 64)
            .map(|i| {
                let v = ((i % 64 + i / 64) % 2) as f32;
                [v, v, v, 1.0]
            })
            .collect();
        let view = (32, 32);
        let p = place(VideoFit::Fit, view, frame);
        assert_eq!(p.kernel_x(), Kernel::Lanczos);
        let out = reference(&src, frame, view, &p);
        for px in &out[(8 * 32)..(24 * 32)] {
            assert!((px[0] - 0.5).abs() < 0.02, "{px:?}");
        }
    }

    #[test]
    fn one_to_one_copies_the_frame() {
        let frame = (16, 9);
        let src = unorm(&pattern(frame));
        let p = place(VideoFit::Fit, frame, frame);
        // Copy on both axes never reaches the shader, but the pass must still be exact.
        assert!(!needs_filter(&p));
        assert_eq!(reference(&src, frame, frame, &p), src);
    }

    /// The ladder on 10-bit PQ codes, as a test asks for it: source, frame, view, placement.
    type Hdr<'a> = &'a dyn Fn(&[[u32; 3]], (u32, u32), (u32, u32), &Placement) -> Vec<[u32; 3]>;

    fn hdr_reference(
        src: &[[u32; 3]],
        frame: (u32, u32),
        view: (u32, u32),
        p: &Placement,
    ) -> Vec<[u32; 3]> {
        let px: Vec<Px> = (src.iter())
            .map(|t| [t[0], t[1], t[2], 1023].map(|c| c as f32 / 1023.0))
            .collect();
        (ladder(&px, frame, view, p, true).iter())
            .map(|t| [t[0], t[1], t[2]].map(|c| (c.clamp(0.0, 1.0) * 1023.0).round() as u32))
            .collect()
    }

    /// 10-bit codes from `low` up to `low + span`, a different one in every channel.
    fn hdr_pattern(frame: (u32, u32), low: u32, span: u32) -> Vec<[u32; 3]> {
        (0..frame.0 * frame.1)
            .map(|i| {
                let h = i.wrapping_mul(2_654_435_761);
                [h >> 22, h >> 12, h >> 2].map(|v| low + (v & 1023) % (span + 1))
            })
            .collect()
    }

    /// An HDR upscale never leaves the range of the source texels nearest to it.
    fn an_hdr_upscale_overshoots_nothing(run: Hdr<'_>) {
        let frame = (64u32, 36u32);
        let strokes: Vec<_> = (0..frame.0 * frame.1)
            .map(|i| [if i % frame.0 % 6 < 2 { 0 } else { 594 }; 3])
            .collect();
        for src in [hdr_pattern(frame, 0, 1023), strokes] {
            for view in [(80, 45), (96, 54), (150, 85)] {
                let p = place(VideoFit::Stretch, view, frame);
                assert_eq!(p.kernel_x(), Kernel::CatmullRom);
                let nearest = |d: u32, scale: f64, size: u32| {
                    let at = (f64::from(d) + 0.5) / scale - 0.5;
                    let edge = f64::from(size - 1);
                    [at.floor(), at.floor() + 1.0].map(|i| i.clamp(0.0, edge) as u32)
                };
                let out = run(&src, frame, view, &p);
                for (i, got) in out.iter().enumerate() {
                    let (x, y) = (i as u32 % view.0, i as u32 / view.0);
                    let columns = nearest(x, p.scale_x, frame.0);
                    let taps = nearest(y, p.scale_y, frame.1)
                        .map(|y| columns.map(|x| src[(y * frame.0 + x) as usize]));
                    for c in 0..3 {
                        let taps = taps.as_flattened().iter().map(|t| t[c]);
                        let (lo, hi) = (taps.clone().min().unwrap(), taps.max().unwrap());
                        assert!(
                            got[c] + 1 >= lo && got[c] <= hi + 1,
                            "{view:?} ({x}, {y}) channel {c}: {} outside {lo}..={hi}",
                            got[c]
                        );
                    }
                }
            }
        }
    }

    /// An HDR downscale of 1 px lines keeps their light and puts nothing above them.
    fn an_hdr_downscale_keeps_the_light_of_thin_lines(run: Hdr<'_>) {
        let frame = (96u32, 96u32);
        // 594 is SDR white, 203 nits.
        for (line, field) in [(594, 0), (0, 594)] {
            for upright in [true, false] {
                let src: Vec<_> = (0..frame.0 * frame.1)
                    .map(|i| if upright { i % frame.0 } else { i / frame.0 })
                    .map(|at| [if at % 4 == 1 { line } else { field }; 3])
                    .collect();
                for view in [(64, 64), (48, 48)] {
                    let p = place(VideoFit::Fit, view, frame);
                    let out = run(&src, frame, view, &p);
                    let light = |px: &[[u32; 3]]| {
                        let nits = px.iter().map(|t| pq_to_nits(f64::from(t[0]) / 1023.0));
                        nits.sum::<f64>() / px.len() as f64
                    };
                    let kept = light(&out) / light(&src);
                    let peak = out.iter().map(|t| t[0]).max().unwrap();
                    let what = format!("{line} on {field}, upright {upright}, {view:?}");
                    assert!((0.8..=1.2).contains(&kept), "{what}: kept {kept:.2}");
                    assert!(peak <= 595, "{what}: peak {peak}");
                }
            }
        }
    }

    #[test]
    fn an_hdr_picture_scales_inside_its_taps() {
        an_hdr_upscale_overshoots_nothing(&hdr_reference);
        an_hdr_downscale_keeps_the_light_of_thin_lines(&hdr_reference);
    }

    #[test]
    fn the_upscaler_takes_growth_on_both_axes_and_leaves_the_rest_to_the_ladder() {
        let frame = (64, 36);
        let up = Upscale { sharpen: true };
        let rows = [
            // Twice the size: the ladder would blit, the upscaler draws.
            ((128, 72), None, None),
            ((128, 72), Some(up), Some(Filter::Upscale(up))),
            ((96, 54), None, Some(Filter::Ladder)),
            ((96, 54), Some(up), Some(Filter::Upscale(up))),
            // The same size and a smaller one never upscale.
            ((64, 36), Some(up), None),
            ((48, 27), Some(up), Some(Filter::Ladder)),
        ];
        for (view, upscale, want) in rows {
            let p = place(VideoFit::Fit, view, frame);
            assert_eq!(filter_for(upscale, &p), want, "{view:?} {upscale:?}");
        }
        // Stretched wider and flatter: one axis shrinks.
        let p = place(VideoFit::Stretch, (128, 27), frame);
        assert_eq!(filter_for(Some(up), &p), Some(Filter::Ladder));
    }

    /// The upscaler on a real Vulkan device, with and without the sharpen pass: a flat frame
    /// stays flat inside its rect with black bars around it, and a vertical edge lands where
    /// the placement puts it. Needs an ICD, as the test below.
    #[test]
    #[ignore = "needs a Vulkan device"]
    fn the_upscaler_keeps_flat_colour_and_places_an_edge_on_a_device() {
        let frame = (64u32, 36u32);
        let flat = vec![[64u8, 128, 191, 255]; (frame.0 * frame.1) as usize];
        // Black left of column 40, white from it on.
        let edge: Vec<[u8; 4]> = (0..frame.0 * frame.1)
            .map(|i| {
                if i % frame.0 < 40 {
                    [0, 0, 0, 255]
                } else {
                    [255; 4]
                }
            })
            .collect();
        let cases = [
            (VideoFit::Fit, (128, 90)),  // 2×, bars above and below
            (VideoFit::Fit, (110, 56)),  // 1.56×, bars left and right
            (VideoFit::Crop, (128, 48)), // 2×, rows cropped away
        ];
        let gpu = gpu::Gpu::new().expect("a Vulkan device");
        for sharpen in [false, true] {
            let filter = Filter::Upscale(Upscale { sharpen });
            for (fit, view) in cases {
                let p = place(fit, view, frame);
                assert_eq!(filter_for(Some(Upscale { sharpen }), &p), Some(filter));
                let inside = |x: u32, y: u32| {
                    (p.dst_x..p.dst_x + p.dst_w).contains(&x)
                        && (p.dst_y..p.dst_y + p.dst_h).contains(&y)
                };
                let got = gpu
                    .run(&flat, frame, view, &p, filter)
                    .expect("upscale ran");
                for (i, g) in got.iter().enumerate() {
                    let (x, y) = (i as u32 % view.0, i as u32 / view.0);
                    let want = if inside(x, y) {
                        flat[0]
                    } else {
                        [0, 0, 0, 255]
                    };
                    for c in 0..3 {
                        assert!(
                            (i32::from(g[c]) - i32::from(want[c])).abs() <= 1,
                            "flat {fit:?} {view:?} sharpen {sharpen} at ({x}, {y}): {g:?}"
                        );
                    }
                }
                let got = gpu
                    .run(&edge, frame, view, &p, filter)
                    .expect("upscale ran");
                let row = p.dst_y + p.dst_h / 2;
                let line: Vec<u8> = (p.dst_x..p.dst_x + p.dst_w)
                    .map(|x| got[(row * view.0 + x) as usize][0])
                    .collect();
                // Never back down across the edge, give or take one code of rounding.
                let rises = line.windows(2).all(|w| w[0] <= w[1].saturating_add(1));
                assert!(rises, "{fit:?} {view:?} sharpen {sharpen}: {line:?}");
                let at = ((40.0 - p.src_x) * p.scale_x).round() as usize;
                assert!(
                    line[at - 3] <= 8 && line[at + 2] >= 247,
                    "{fit:?} {view:?} sharpen {sharpen}: edge not at {at}: {line:?}"
                );
            }
        }
    }

    /// The shader on a real Vulkan device against [`reference`]. Needs an ICD; lavapipe
    /// does: `apt install mesa-vulkan-drivers`, then `cargo test -p pf-presenter scale --
    /// --ignored`.
    #[test]
    #[ignore = "needs a Vulkan device"]
    fn the_shader_matches_the_reference_on_a_device() {
        let frame = (64, 36);
        let cases = [
            (VideoFit::Fit, (96, 64)),      // 1.5× Catmull-Rom, letterboxed
            (VideoFit::Crop, (100, 40)),    // Catmull-Rom with a fractional crop origin
            (VideoFit::Fit, (48, 27)),      // 0.75× Lanczos
            (VideoFit::Stretch, (128, 45)), // nearest x, Catmull-Rom y
            (VideoFit::Fit, (20, 12)),      // 0.31× Lanczos, 20-tap footprint
        ];
        let src = pattern(frame);
        let gpu = gpu::Gpu::new().expect("a Vulkan device");
        for (fit, view) in cases {
            let p = place(fit, view, frame);
            assert!(
                needs_filter(&p),
                "{fit:?} {view:?} must exercise the shader"
            );
            let got = (gpu.run(&src, frame, view, &p, Filter::Ladder)).expect("scale pass ran");
            let want = reference(&unorm(&src), frame, view, &p);
            for (i, (g, w)) in got.iter().zip(&want).enumerate() {
                for c in 0..3 {
                    let w8 = (w[c].clamp(0.0, 1.0) * 255.0).round() as i32;
                    assert!(
                        (i32::from(g[c]) - w8).abs() <= 1,
                        "{fit:?} {view:?} pixel {} channel {c}: gpu {} reference {w8}",
                        i,
                        g[c]
                    );
                }
            }
        }
    }

    /// The HDR rule on a real Vulkan device: the promises above, then [`hdr_reference`] to the
    /// code. Needs an ICD, as the test above.
    #[test]
    #[ignore = "needs a Vulkan device"]
    fn the_shader_scales_an_hdr_picture_as_the_reference_on_a_device() {
        let gpu = gpu::Gpu::new().expect("a Vulkan device");
        let run = |src: &[[u32; 3]], frame, view, p: &Placement| {
            let src: Vec<_> = src.iter().copied().map(pack10).collect();
            let out = gpu.run_hdr(&src, frame, view, p).expect("scale pass ran");
            out.into_iter().map(unpack10).collect()
        };
        an_hdr_upscale_overshoots_nothing(&run);
        an_hdr_downscale_keeps_the_light_of_thin_lines(&run);

        let frame = (64, 36);
        let cases = [
            (VideoFit::Fit, (96, 64)),      // Catmull-Rom, letterboxed
            (VideoFit::Fit, (48, 27)),      // Lanczos
            (VideoFit::Fit, (20, 12)),      // Lanczos, 20-tap footprint
            (VideoFit::Stretch, (96, 27)),  // Catmull-Rom x, Lanczos y
            (VideoFit::Stretch, (48, 54)),  // Lanczos x, Catmull-Rom y
            (VideoFit::Stretch, (48, 36)),  // Lanczos x, copied y
            (VideoFit::Stretch, (64, 27)),  // copied x, Lanczos y
            (VideoFit::Stretch, (128, 45)), // nearest x, Catmull-Rom y
        ];
        // 75 to 700 nits. In a wider range the float intermediate's step on a bright tap is more
        // than a code of a dark result.
        let src = hdr_pattern(frame, 500, 200);
        for (fit, view) in cases {
            let p = place(fit, view, frame);
            let got = run(&src, frame, view, &p);
            let want = hdr_reference(&src, frame, view, &p);
            for (i, (g, w)) in got.iter().zip(&want).enumerate() {
                let near = (0..3).all(|c| g[c].abs_diff(w[c]) <= 2);
                assert!(
                    near,
                    "{fit:?} {view:?} pixel {i}: gpu {g:?} reference {w:?}"
                );
            }
        }
    }

    /// A headless device, one frame at a time, for the tests of the passes that draw into the
    /// swapchain image. Test-only; nothing here is reused by the presenter.
    pub(crate) mod gpu {
        use super::super::{Filter, ScalePass};
        use crate::vk::gpu::{allocate, barrier};
        use anyhow::{Context as _, Result};
        use ash::vk;
        use punktfunk_core::video_fit::Placement;

        const FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;
        const HDR_FORMAT: vk::Format = vk::Format::A2B10G10R10_UNORM_PACK32;

        /// An image of 4-byte texels: what it holds, its size and its format.
        pub struct Texels<'a> {
            /// Empty: the image starts undefined.
            pub px: &'a [[u8; 4]],
            pub size: (u32, u32),
            pub format: vk::Format,
        }

        pub struct Gpu {
            _entry: ash::Entry,
            instance: ash::Instance,
            pub device: ash::Device,
            pub mem_props: vk::PhysicalDeviceMemoryProperties,
            queue: vk::Queue,
            pool: vk::CommandPool,
        }

        impl Gpu {
            pub fn new() -> Result<Gpu> {
                // SAFETY: test harness; every handle is owned by `Gpu` and destroyed in Drop.
                unsafe {
                    let entry = ash::Entry::load()?;
                    let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
                    // The overlay pass ends in PRESENT_SRC, a layout of the swapchain extension.
                    let surface = [ash::khr::surface::NAME.as_ptr()];
                    let swapchain = [ash::khr::swapchain::NAME.as_ptr()];
                    let instance = entry.create_instance(
                        &vk::InstanceCreateInfo::default()
                            .application_info(&app)
                            .enabled_extension_names(&surface),
                        None,
                    )?;
                    let (pdev, qfi) = instance
                        .enumerate_physical_devices()?
                        .into_iter()
                        .find_map(|pd| {
                            instance
                                .get_physical_device_queue_family_properties(pd)
                                .iter()
                                .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                                .map(|i| (pd, i as u32))
                        })
                        .context("no graphics device")?;
                    let priorities = [1.0];
                    let queues = [vk::DeviceQueueCreateInfo::default()
                        .queue_family_index(qfi)
                        .queue_priorities(&priorities)];
                    let device = instance.create_device(
                        pdev,
                        &vk::DeviceCreateInfo::default()
                            .queue_create_infos(&queues)
                            .enabled_extension_names(&swapchain),
                        None,
                    )?;
                    let pool = device.create_command_pool(
                        &vk::CommandPoolCreateInfo::default().queue_family_index(qfi),
                        None,
                    )?;
                    Ok(Gpu {
                        mem_props: instance.get_physical_device_memory_properties(pdev),
                        queue: device.get_device_queue(qfi, 0),
                        _entry: entry,
                        instance,
                        device,
                        pool,
                    })
                }
            }

            fn image(
                &self,
                format: vk::Format,
                (w, h): (u32, u32),
                usage: vk::ImageUsageFlags,
            ) -> Result<(vk::Image, vk::DeviceMemory, vk::ImageView)> {
                // SAFETY: test harness; the caller destroys all three.
                unsafe {
                    let image = self.device.create_image(
                        &vk::ImageCreateInfo::default()
                            .image_type(vk::ImageType::TYPE_2D)
                            .format(format)
                            .extent(vk::Extent3D {
                                width: w,
                                height: h,
                                depth: 1,
                            })
                            .mip_levels(1)
                            .array_layers(1)
                            .samples(vk::SampleCountFlags::TYPE_1)
                            .usage(usage),
                        None,
                    )?;
                    let memory = allocate(
                        &self.device,
                        &self.mem_props,
                        self.device.get_image_memory_requirements(image),
                        vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    )?;
                    self.device.bind_image_memory(image, memory, 0)?;
                    let view = self.device.create_image_view(
                        &vk::ImageViewCreateInfo::default()
                            .image(image)
                            .view_type(vk::ImageViewType::TYPE_2D)
                            .format(format)
                            .subresource_range(range()),
                        None,
                    )?;
                    Ok((image, memory, view))
                }
            }

            fn buffer(
                &self,
                bytes: usize,
                usage: vk::BufferUsageFlags,
            ) -> Result<(vk::Buffer, vk::DeviceMemory)> {
                // SAFETY: test harness; the caller destroys both.
                unsafe {
                    let buffer = self.device.create_buffer(
                        &vk::BufferCreateInfo::default()
                            .size(bytes as u64)
                            .usage(usage),
                        None,
                    )?;
                    let memory = allocate(
                        &self.device,
                        &self.mem_props,
                        self.device.get_buffer_memory_requirements(buffer),
                        vk::MemoryPropertyFlags::HOST_VISIBLE
                            | vk::MemoryPropertyFlags::HOST_COHERENT,
                    )?;
                    self.device.bind_buffer_memory(buffer, memory, 0)?;
                    Ok((buffer, memory))
                }
            }

            /// `pass` over the whole of `view`, for as long as the caller's draw needs it.
            pub fn framebuffer(
                &self,
                pass: vk::RenderPass,
                view: vk::ImageView,
                (w, h): (u32, u32),
            ) -> Result<vk::Framebuffer> {
                // SAFETY: test harness; the caller destroys it.
                Ok(unsafe {
                    self.device.create_framebuffer(
                        &vk::FramebufferCreateInfo::default()
                            .render_pass(pass)
                            .attachments(&[view])
                            .width(w)
                            .height(h)
                            .layers(1),
                        None,
                    )
                }?)
            }

            /// Upload `src`, run [`ScalePass`] with `filter` into a `view`-sized RGBA8 target,
            /// read it back.
            pub fn run(
                &self,
                src: &[[u8; 4]],
                frame: (u32, u32),
                view: (u32, u32),
                p: &Placement,
                filter: Filter,
            ) -> Result<Vec<[u8; 4]>> {
                self.run_in(FORMAT, src, frame, view, p, filter)
            }

            /// [`Gpu::run`] of the ladder on a PQ picture, in the formats of an HDR10 session.
            pub fn run_hdr(
                &self,
                src: &[[u8; 4]],
                frame: (u32, u32),
                view: (u32, u32),
                p: &Placement,
            ) -> Result<Vec<[u8; 4]>> {
                self.run_in(HDR_FORMAT, src, frame, view, p, Filter::Ladder)
            }

            fn run_in(
                &self,
                format: vk::Format,
                src: &[[u8; 4]],
                frame: (u32, u32),
                view: (u32, u32),
                p: &Placement,
                filter: Filter,
            ) -> Result<Vec<[u8; 4]>> {
                let d = &self.device;
                let mut scale = ScalePass::new(d, format)?;
                let mut fb = vk::Framebuffer::null();
                let src = Texels {
                    px: src,
                    size: frame,
                    format,
                };
                let target = Texels {
                    px: &[],
                    size: view,
                    format,
                };
                let end = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
                let out = self.draw(&src, &target, end, |cmd, src_view, (_, dst_view)| {
                    scale.prepare(d, &self.mem_props, frame.1, p, src_view, filter)?;
                    fb = self.framebuffer(scale.pass.render_pass, dst_view, view)?;
                    let extent = vk::Extent2D {
                        width: view.0,
                        height: view.1,
                    };
                    let pq = format == HDR_FORMAT;
                    // SAFETY: test harness; `cmd` is recording and `fb` lives past the wait.
                    unsafe { scale.record(d, cmd, frame, p, fb, extent, filter, pq) };
                    Ok(())
                })?;
                // SAFETY: test harness; `draw` waited the queue idle.
                unsafe { d.destroy_framebuffer(fb, None) };
                scale.destroy(d);
                Ok(out)
            }

            /// Upload `src` and what `target` holds, let `record` draw from the one view into
            /// the other image, and read that back from the `end` layout the draw leaves it in.
            pub fn draw(
                &self,
                src: &Texels<'_>,
                target: &Texels<'_>,
                end: vk::ImageLayout,
                record: impl FnOnce(
                    vk::CommandBuffer,
                    vk::ImageView,
                    (vk::Image, vk::ImageView),
                ) -> Result<()>,
            ) -> Result<Vec<[u8; 4]>> {
                let d = &self.device;
                let sampled = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
                let drawn = vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST;
                let (src_img, src_mem, src_view) = self.image(src.format, src.size, sampled)?;
                let (dst_img, dst_mem, dst_view) = self.image(target.format, target.size, drawn)?;
                let texels = (target.size.0 * target.size.1) as usize;
                let (down, down_mem) =
                    self.buffer(texels * 4, vk::BufferUsageFlags::TRANSFER_DST)?;
                let copy = |(width, height)| {
                    vk::BufferImageCopy::default()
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
                };
                let mut uploads = Vec::new();
                // SAFETY: test harness; one command buffer, waited to completion before any
                // destroy below.
                unsafe {
                    let cmd = d.allocate_command_buffers(
                        &vk::CommandBufferAllocateInfo::default()
                            .command_pool(self.pool)
                            .command_buffer_count(1),
                    )?[0];
                    d.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
                    let reads = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
                    let draws = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
                    for (texels, image, ready) in [(src, src_img, reads), (target, dst_img, draws)]
                    {
                        if texels.px.is_empty() {
                            continue;
                        }
                        let bytes = texels.px.as_flattened();
                        let (up, up_mem) =
                            self.buffer(bytes.len(), vk::BufferUsageFlags::TRANSFER_SRC)?;
                        uploads.push((up, up_mem));
                        let ptr =
                            d.map_memory(up_mem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())?;
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast(), bytes.len());
                        d.unmap_memory(up_mem);
                        let filled = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
                        barrier(d, cmd, image, vk::ImageLayout::UNDEFINED, filled);
                        d.cmd_copy_buffer_to_image(cmd, up, image, filled, &[copy(texels.size)]);
                        barrier(d, cmd, image, filled, ready);
                    }
                    record(cmd, src_view, (dst_img, dst_view))?;
                    let read = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
                    barrier(d, cmd, dst_img, end, read);
                    d.cmd_copy_image_to_buffer(cmd, dst_img, read, down, &[copy(target.size)]);
                    d.end_command_buffer(cmd)?;
                    d.queue_submit(
                        self.queue,
                        &[vk::SubmitInfo::default().command_buffers(&[cmd])],
                        vk::Fence::null(),
                    )?;
                    d.queue_wait_idle(self.queue)?;
                    let ptr =
                        d.map_memory(down_mem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())?;
                    let mut out = vec![[0u8; 4]; texels];
                    std::ptr::copy_nonoverlapping(
                        ptr.cast::<u8>(),
                        out.as_mut_ptr().cast(),
                        out.len() * 4,
                    );
                    d.unmap_memory(down_mem);
                    d.free_command_buffers(self.pool, &[cmd]);
                    uploads.push((down, down_mem));
                    for (b, m) in uploads {
                        d.destroy_buffer(b, None);
                        d.free_memory(m, None);
                    }
                    for (i, m, v) in [(src_img, src_mem, src_view), (dst_img, dst_mem, dst_view)] {
                        d.destroy_image_view(v, None);
                        d.destroy_image(i, None);
                        d.free_memory(m, None);
                    }
                    Ok(out)
                }
            }
        }

        impl Drop for Gpu {
            fn drop(&mut self) {
                // SAFETY: test harness; `run` waited the queue idle before returning.
                unsafe {
                    self.device.destroy_command_pool(self.pool, None);
                    self.device.destroy_device(None);
                    self.instance.destroy_instance(None);
                }
            }
        }

        fn range() -> vk::ImageSubresourceRange {
            vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1)
        }
    }
}
