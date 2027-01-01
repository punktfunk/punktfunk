//! The premultiplied overlay over the swapchain image, after the video is on it.
//!
//! SDR blends in the attachment. An HDR10 attachment holds PQ codes, which no blend mixes as the
//! SDR overlay looks, so its pass reads a copy of the video under the overlay's rects
//! ([`OverlayTargets::under`]) and writes the mix. Views, framebuffers and that copy belong to
//! the swapchain's `Targets`, built and destroyed with it.

use super::gpu::{
    barrier, destroy_image_with_memory, image_with_memory, subresource_layers, subresource_range,
};
use super::OverlayPipe;
use crate::csc::{build_fullscreen_pipeline, color_pass, fill_or_destroy};
use anyhow::{Context as _, Result};
use ash::vk;

impl OverlayPipe {
    /// `pq`: the target is an HDR10 swapchain, so the pass mixes the UI with a copy of the
    /// video and writes PQ. A failed step destroys what was made.
    pub(super) fn new(device: &ash::Device, format: vk::Format, pq: bool) -> Result<OverlayPipe> {
        let fill = |p: &mut OverlayPipe| p.fill(device, format, pq);
        fill_or_destroy(device, fill, Self::destroy)
    }

    fn fill(&mut self, device: &ash::Device, format: vk::Format, pq: bool) -> Result<()> {
        // This pass owns the last layout transition on overlay frames (LOAD, end PRESENT-ready).
        self.pass.render_pass = color_pass(
            device,
            format,
            vk::AttachmentLoadOp::LOAD,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::ImageLayout::PRESENT_SRC_KHR,
        )
        .context("overlay render pass")?;

        // SAFETY: `device` is live; CreateInfo is a local that outlives the call.
        self.pass.sampler = unsafe {
            device.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )
        }?;
        self.pq = pq;
        // The overlay, then the video under it, which only the PQ pass reads.
        let samplers = [self.pass.sampler];
        let bindings = [0, 1].map(|binding| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(binding)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)
                .immutable_samplers(&samplers)
        });
        let bindings = &bindings[..1 + usize::from(pq)];
        // SAFETY: `device` is live; `bindings` and `samplers` outlive the call.
        self.pass.set_layout = unsafe {
            device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(bindings),
                None,
            )
        }?;
        let set_layouts = [self.pass.set_layout];
        // SAFETY: `device` is live; `set_layouts` outlives the call.
        self.pass.pipeline_layout = unsafe {
            device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts),
                None,
            )
        }?;
        let pool_sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(bindings.len() as u32)];
        // SAFETY: `device` is live; `pool_sizes` outlives the call.
        self.pass.desc_pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&pool_sizes),
                None,
            )
        }?;
        // SAFETY: `device` and `desc_pool` are live; `set_layouts` outlives the call.
        self.desc_set = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.pass.desc_pool)
                    .set_layouts(&set_layouts),
            )
        }?[0];
        self.pass.pipeline = build_fullscreen_pipeline(
            device,
            self.pass.render_pass,
            self.pass.pipeline_layout,
            if pq {
                pf_client_core::video_csc_spv::OVERLAY_PQ_FRAG
            } else {
                pf_client_core::video_csc_spv::OVERLAY_FRAG
            },
            !pq, // the PQ shader has mixed the video in already
            None,
        )?;
        Ok(())
    }

    /// Point the set at the `overlay` image and, for the PQ pass, at the copy of the video
    /// under it. Only while no command buffer in flight reads the set.
    pub(super) fn bind(
        &self,
        device: &ash::Device,
        overlay: vk::ImageView,
        under: Option<vk::ImageView>,
    ) {
        let info = |view| {
            [vk::DescriptorImageInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)]
        };
        let infos: Vec<_> = [overlay].into_iter().chain(under).map(info).collect();
        let writes: Vec<_> = (infos.iter().zip(0..))
            .map(|(info, binding)| {
                vk::WriteDescriptorSet::default()
                    .dst_set(self.desc_set)
                    .dst_binding(binding)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .image_info(info)
            })
            .collect();
        // SAFETY: `desc_set` is owned here and idle (the caller's word); `writes` and `infos`
        // outlive the call.
        unsafe { device.update_descriptor_sets(&writes, &[]) };
    }

    /// Draw the overlay into `framebuffer`, in COLOR_ATTACHMENT_OPTIMAL and `extent` in size,
    /// and leave it ready to present. The pass loads and stores `area` and draws each of
    /// `scissors` alone, as [`OverlayFrame::scissors`](crate::overlay::OverlayFrame::scissors)
    /// gives them.
    ///
    /// # Safety
    /// `cmd` is recording, `framebuffer` was made for this pass, and [`Self::bind`] pointed the
    /// set at images that are shader-readable here and live until the submit's fence. `area`
    /// lies inside `extent` and holds every scissor.
    pub(super) unsafe fn record(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        framebuffer: vk::Framebuffer,
        extent: vk::Extent2D,
        area: vk::Rect2D,
        scissors: &[vk::Rect2D],
    ) {
        // SAFETY: the pass's handles are owned here; the rest is this fn's contract.
        unsafe {
            device.cmd_begin_render_pass(
                cmd,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(self.pass.render_pass)
                    .framebuffer(framebuffer)
                    .render_area(area),
                vk::SubpassContents::INLINE,
            );
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pass.pipeline);
            device.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: extent.width as f32,
                    height: extent.height as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.pass.pipeline_layout,
                0,
                &[self.desc_set],
                &[],
            );
            // The full-extent triangle under each rect's scissor keeps the image's UVs.
            for scissor in scissors {
                device.cmd_set_scissor(cmd, 0, std::slice::from_ref(scissor));
                device.cmd_draw(cmd, 3, 1, 0, 0);
            }
            device.cmd_end_render_pass(cmd);
        }
    }

    /// [`Pass::destroy`](super::gpu::Pass::destroy): the set goes with the pool.
    pub(super) fn destroy(&mut self, device: &ash::Device) {
        self.pass.destroy(device);
    }
}

/// One view and framebuffer per swapchain image, on the overlay's render pass. The scale and
/// direct passes draw through them too: `csc::color_pass` keeps those passes compatible.
#[derive(Default)]
pub(super) struct OverlayTargets {
    pub(super) views: Vec<vk::ImageView>,
    pub(super) framebuffers: Vec<vk::Framebuffer>,
    /// The video under the overlay, in the swapchain's format and size; the PQ pass alone has
    /// it. Made with the swapchain, so an overlay that appears allocates nothing.
    under: Option<(vk::Image, vk::DeviceMemory, vk::ImageView)>,
}

impl OverlayTargets {
    /// A view and a framebuffer on `pipe`'s render pass for each of `images`, and the image the
    /// PQ pass reads the video from. A failure leaves what was made here, for
    /// [`OverlayTargets::destroy`].
    pub(super) fn fill(
        &mut self,
        device: &ash::Device,
        mem_props: &vk::PhysicalDeviceMemoryProperties,
        pipe: &OverlayPipe,
        images: &[vk::Image],
        format: vk::Format,
        extent: vk::Extent2D,
    ) -> Result<()> {
        for &image in images {
            // SAFETY: `image` is a live swapchain image; CreateInfo outlives the call.
            let view = unsafe {
                device.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(format)
                        .subresource_range(subresource_range()),
                    None,
                )
            }?;
            self.views.push(view);
            let attachments = [view];
            // SAFETY: `view` and `pipe.pass.render_pass` are live; CreateInfo outlives the call.
            let fb = unsafe {
                device.create_framebuffer(
                    &vk::FramebufferCreateInfo::default()
                        .render_pass(pipe.pass.render_pass)
                        .attachments(&attachments)
                        .width(extent.width)
                        .height(extent.height)
                        .layers(1),
                    None,
                )
            }?;
            self.framebuffers.push(fb);
        }
        if pipe.pq {
            let info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(extent.into())
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED);
            let local = vk::MemoryPropertyFlags::DEVICE_LOCAL;
            let under = image_with_memory(device, mem_props, &info, local);
            self.under = Some(under.context("video under the overlay")?);
        }
        Ok(())
    }

    /// What the PQ pass samples as the video; `None` for a pass that blends.
    pub(super) fn under_view(&self) -> Option<vk::ImageView> {
        self.under.map(|(_, _, view)| view)
    }

    /// Copy `rects` of `swap_image` to where the PQ pass samples them, and return the layout
    /// `swap_image` is left in. A pass that blends records nothing.
    ///
    /// # Safety
    /// `cmd` is recording. `swap_image` is the swapchain image being drawn, in `layout`, and
    /// `rects` lie inside it.
    pub(super) unsafe fn copy_under(
        &self,
        device: &ash::Device,
        cmd: vk::CommandBuffer,
        swap_image: vk::Image,
        layout: vk::ImageLayout,
        rects: &[vk::Rect2D],
    ) -> vk::ImageLayout {
        let Some((under, ..)) = self.under else {
            return layout;
        };
        let (from, to) = (
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        );
        let regions: Vec<_> = (rects.iter())
            .map(|r| {
                let at = vk::Offset3D {
                    x: r.offset.x,
                    y: r.offset.y,
                    z: 0,
                };
                vk::ImageCopy::default()
                    .src_subresource(subresource_layers())
                    .src_offset(at)
                    .dst_subresource(subresource_layers())
                    .dst_offset(at)
                    .extent(r.extent.into())
            })
            .collect();
        barrier(device, cmd, swap_image, layout, from);
        barrier(device, cmd, under, vk::ImageLayout::UNDEFINED, to);
        // SAFETY: `cmd` is recording and `rects` lie inside both images, which are one size
        // (`# Safety` above); the barriers put each in its transfer layout.
        unsafe { device.cmd_copy_image(cmd, swap_image, from, under, to, &regions) };
        let read = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        barrier(device, cmd, under, to, read);
        from
    }

    /// Only once the GPU is done with every command buffer that drew through them.
    pub(super) fn destroy(&mut self, device: &ash::Device) {
        // SAFETY: these views and framebuffers are owned here; the GPU is idle for them
        // (the caller's fence or queue wait, or the swapchain already retired).
        unsafe {
            for fb in self.framebuffers.drain(..) {
                device.destroy_framebuffer(fb, None);
            }
            for v in self.views.drain(..) {
                device.destroy_image_view(v, None);
            }
        }
        if let Some(under) = self.under.take() {
            destroy_image_with_memory(device, under);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scale::tests::gpu::{Gpu, Texels};
    use crate::scale::tests::{nits_to_pq, pack10, pq_to_nits, unpack10};

    /// SDR white on an HDR10 swapchain, in nits.
    const WHITE: f64 = 203.0;

    /// BT.709 to BT.2020 primaries (BT.2087).
    const TO_2020: [[f64; 3]; 3] = [
        [0.627403896, 0.329283038, 0.043313066],
        [0.069097289, 0.919540395, 0.011362316],
        [0.016391439, 0.088013308, 0.895595253],
    ];

    fn times(m: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
        m.map(|row| row.iter().zip(v).map(|(m, v)| m * v).sum())
    }

    /// The inverse of [`TO_2020`], by cofactors.
    fn to_709() -> [[f64; 3]; 3] {
        let m = TO_2020;
        let cofactor = |r: usize, c: usize| {
            let (r1, r2, c1, c2) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
            m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
        };
        let det: f64 = (0..3).map(|c| m[0][c] * cofactor(0, c)).sum();
        [0, 1, 2].map(|r| [0, 1, 2].map(|c| cofactor(c, r) / det))
    }

    fn code10(nits: f64) -> f64 {
        nits_to_pq(nits.max(0.0)) * 1023.0
    }

    /// The 10-bit codes of `texel` mixed with `video` as the SDR overlay mixes them: sRGB codes,
    /// with white at [`WHITE`], odd around 0 and running on above 1.
    fn mixed(texel: [u8; 4], video: [u32; 3]) -> [f64; 3] {
        let code = |l: f64| match l.abs() {
            v if v <= 0.0031308 => l * 12.92,
            v => l.signum() * (1.055 * v.powf(1.0 / 2.4) - 0.055),
        };
        let light = |c: f64| match c.abs() {
            v if v <= 0.04045 => c / 12.92,
            v => c.signum() * ((v + 0.055) / 1.055).powf(2.4),
        };
        let video = video.map(|c| pq_to_nits(f64::from(c) / 1023.0) / WHITE);
        let under = times(to_709(), video).map(code);
        let [r, g, b, a] = texel.map(|c| f64::from(c) / 255.0);
        let mix = [(r, under[0]), (g, under[1]), (b, under[2])];
        let lit = mix.map(|(s, v)| light((1.0 - a) * v + s));
        times(TO_2020, lit).map(|l| code10(l * WHITE))
    }

    /// Six colours at six alphas over greys, colours and pure BT.2020 primaries, each within a
    /// code of the SDR overlay's mix, and random video codes under no overlay, which keep their
    /// bytes. Two rects, so the copy under each lands where the pass reads it. Needs an ICD;
    /// lavapipe does. `cargo test -p pf-presenter --lib overlay_pipe -- --ignored`.
    #[test]
    #[ignore = "needs a Vulkan device"]
    fn the_console_blends_over_hdr_video_as_over_sdr() {
        let colours: [[f64; 3]; 6] = [
            [0.0; 3],
            [1.0; 3],
            [0.4; 3],
            [1.0, 0.1, 0.1],
            [0.2, 0.45, 1.0],
            [0.2, 0.8, 0.3],
        ];
        // The first is a text edge's outer pixel.
        let alphas = [0.02, 0.1, 0.25, 0.5, 0.75, 0.9];
        let greys = [0.0, 1.0, 10.0, 50.0, 100.0, WHITE, 400.0, 1000.0].map(|n| [n; 3]);
        // A dark red, a sky brighter than SDR white, grass.
        let lit = [[0.49, 0.02, 0.02], [0.6, 1.1, 2.2], [0.1, 0.4, 0.05]]
            .map(|c| times(TO_2020, c).map(|l| l * WHITE));
        let videos: Vec<[u32; 3]> = (greys.iter().chain(&lit))
            .map(|v| v.map(|nits| code10(nits).round() as u32))
            .chain([[769, 0, 0], [0, 769, 0], [0, 0, 769]])
            .collect();

        // The bare rows first: the grid's rect is then the one with an offset.
        let bare = 11;
        let size = (
            (colours.len() * videos.len()) as u32,
            bare + alphas.len() as u32,
        );
        let grid = (size.0 * bare) as usize;
        let mut seed = 1u32;
        let mut video = vec![[0; 4]; grid];
        video.fill_with(|| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed ^ (seed >> 16)).to_ne_bytes()
        });
        let mut console = vec![[0; 4]; grid];
        for a in alphas {
            for c in colours {
                let [r, g, b] = c.map(|v| (v * a * 255.0).round() as u8);
                console.extend(videos.iter().map(|_| [r, g, b, (a * 255.0).round() as u8]));
                video.extend(videos.iter().map(|&v| pack10(v)));
            }
        }

        let gpu = Gpu::new().expect("a Vulkan device");
        let (d, mem) = (&gpu.device, &gpu.mem_props);
        let format = vk::Format::A2B10G10R10_UNORM_PACK32;
        let mut pipe = OverlayPipe::new(d, format, true).expect("overlay pipe");
        let mut targets = OverlayTargets::default();
        let src = Texels {
            px: &console,
            size,
            format: vk::Format::R8G8B8A8_UNORM,
        };
        let target = Texels {
            px: &video,
            size,
            format,
        };
        let extent = vk::Extent2D {
            width: size.0,
            height: size.1,
        };
        let rows = |y: u32, height: u32| vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: y as i32 },
            extent: vk::Extent2D { height, ..extent },
        };
        let rects = [rows(0, bare), rows(bare, size.1 - bare)];
        let out = gpu.draw(
            &src,
            &target,
            vk::ImageLayout::PRESENT_SRC_KHR,
            |cmd, overlay, (image, _)| {
                targets.fill(d, mem, &pipe, &[image], format, extent)?;
                pipe.bind(d, overlay, targets.under_view());
                let drawn = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
                // SAFETY: test harness; `cmd` is recording, `image` is in `drawn`, and every
                // handle lives past the wait in `draw`.
                unsafe {
                    let left = targets.copy_under(d, cmd, image, drawn, &rects);
                    barrier(d, cmd, image, left, drawn);
                    pipe.record(
                        d,
                        cmd,
                        targets.framebuffers[0],
                        extent,
                        rows(0, size.1),
                        &rects,
                    );
                }
                Ok(())
            },
        );
        targets.destroy(d);
        pipe.destroy(d);

        let out = out.expect("overlay drawn");
        let mut worst = 0f64;
        for i in grid..out.len() {
            let (texel, under, got) = (console[i], unpack10(video[i]), unpack10(out[i]));
            let want = mixed(texel, under);
            let off = [0, 1, 2].map(|c| (f64::from(got[c]) - want[c]).abs());
            let off = off.into_iter().fold(0.0, f64::max);
            assert!(
                off <= 1.0,
                "{texel:?} over {under:?}: {got:?}, want {want:.1?}"
            );
            worst = worst.max(off);
        }
        println!("{} mixes, {worst:.2} codes off at worst", out.len() - grid);
        assert_eq!(out[..grid], video[..grid], "no overlay, no change");
    }
}
