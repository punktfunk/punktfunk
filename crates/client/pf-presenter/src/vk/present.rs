//! Per-frame present, per side: `FrameInput` → CSC into the side's video image → placed scale
//! or blit → present. A lone side's CSC draws straight into the swapchain image instead where
//! [`super::sides::route`] allows. A D3D11 RGB slot arrives converted: it is the blit source
//! and the `Redraw` picture, with no video image. A D3D11 planar slot goes through CSC like
//! the native lane.
//!
//! [`Presenter::present`] runs these phases in order: glass gate, HDR follow, import, fence
//! wait, acquire, retire, bind, plan, record (lanes, composite, overlay), submit, park, queue
//! present. Each per-frame phase runs for every side before the next phase starts. The order
//! is the contract: import before acquire, so a failed import does not consume the acquire
//! semaphore; the fence wait before any reuse, since one submit is in flight and its fence
//! covers the command buffer, the staging buffers and the parked hardware frames; acquire
//! before retiring the pictures on screen, so an out-of-date swapchain still leaves the next
//! `Redraw` its frames.
//!
//! HDR follows the frames' PQ flags. No HDR10 surface → CSC shader mode 1
//! tonemaps onto SDR at the `tonemap_peak` knob. Windows: a fenced D3D11 slot waits the
//! ring's `written` fence and signals its `read` fence instead of the keyed mutex;
//! `d3d11_no_mutex` skips the mutex.
//!
//! Evidence: `csc_depth_packing` table tests; `design/pyrowave-444-hdr.md`.

use super::gpu::*;
use super::present_timing::{Turn, SLICE_NS};
use super::reconfig::{Applied, Input};
use super::sides::{self, Route, RouteFacts, SidePicture};
use super::{BusyOn, DirectLast, DirectSrc, FrameInput, Held, Presented, Presenter, Retired};
use crate::csc::{csc_rows, ycbcr_descriptors, CscPass, CscPipe};
#[cfg(target_os = "linux")]
use crate::dmabuf::{self, HwFrame};
use crate::overlay::OverlayFrame;
use anyhow::{Context as _, Result};
use ash::vk;
use ash::vk::Handle as _;
use pf_client_core::sides::{Rect, SideId};
#[cfg(windows)]
use pf_client_core::video::SlotFormat;
use pf_client_core::video::{CpuPlanarFrame, NativeVkFrame, NativeVkLayout, RawVkFormat};
use punktfunk_core::video_fit::{Placement, VideoFit};
use std::ops::ControlFlow;

/// Where a CSC pass draws.
#[derive(Clone, Copy)]
enum CscTarget {
    /// The video image, blitted or filtered into the swapchain afterwards.
    Video {
        framebuffer: vk::Framebuffer,
        extent: vk::Extent2D,
    },
    /// A swapchain image through the overlay's framebuffer: `rect` is the picture's place,
    /// `surface` the whole image, which `clear` paints black first (the letterbox).
    Direct {
        framebuffer: vk::Framebuffer,
        surface: vk::Extent2D,
        rect: vk::Rect2D,
        clear: bool,
    },
}

/// A side's frame after import: what every later phase matches on. One lane per side.
enum Lane<'a> {
    /// No new frame: show the side's retained picture again.
    Redraw,
    Cpu(&'a CpuPlanarFrame),
    #[cfg(target_os = "linux")]
    Dmabuf(HwFrame),
    #[cfg(windows)]
    D3d11(pf_client_core::video::SharedSlot, crate::d3d11::Imported),
    Native(NativeVkFrame),
    #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
    Pyro(pf_client_core::video_pyrowave::PyroWavePlanarFrame),
}

impl Lane<'_> {
    /// A real frame that samples on the GPU, not from the software plane images.
    fn is_hw(&self) -> bool {
        !matches!(self, Lane::Redraw | Lane::Cpu(_))
    }

    /// The size the video image must have before the CSC pass writes it. `None`: no
    /// new picture, or a D3D11 RGB slot the composite reads itself.
    fn video_size(&self) -> Option<(u32, u32)> {
        match self {
            Lane::Redraw => None,
            Lane::Cpu(f) => Some((f.width, f.height)),
            #[cfg(target_os = "linux")]
            Lane::Dmabuf(f) => Some((f.width, f.height)),
            #[cfg(windows)]
            Lane::D3d11(f, imported) => imported.planes.map(|_| (f.width, f.height)),
            Lane::Native(f) => Some((f.width, f.height)),
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            Lane::Pyro(f) => Some((f.width, f.height)),
        }
    }
}

/// The class of a present error, a context marker in its `anyhow` chain. `Window`: the
/// surface, the swapchain or the compositor failed, not the frame; it says nothing about
/// the decoder. `Side`: that side's frame failed, and the other sides' frames only dropped.
/// Untagged errors are every lane's in the present.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresentError {
    Window,
    Side(SideId),
}

impl std::fmt::Display for PresentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PresentError::Window => f.write_str("present to the window"),
            PresentError::Side(side) => write!(f, "draw {side:?}"),
        }
    }
}

impl PresentError {
    /// `e` carries the `Window` marker anywhere in its chain.
    pub(crate) fn is_window(e: &anyhow::Error) -> bool {
        e.downcast_ref::<PresentError>() == Some(&PresentError::Window)
    }

    /// The side whose frame failed, when `e` names one.
    pub(crate) fn side(e: &anyhow::Error) -> Option<SideId> {
        match e.downcast_ref::<PresentError>() {
            Some(PresentError::Side(side)) => Some(*side),
            _ => None,
        }
    }
}

/// What one side of a present draws, decided after acquire and before recording.
struct FramePlan {
    /// The side's index in `Presenter::sides`.
    at: usize,
    /// The composite's source and its picture size: the side's video image, or on Windows a
    /// D3D11 RGB slot.
    source: Option<(vk::Image, u32, u32)>,
    /// Where `source` lands on the swapchain image; `None` when nothing would show.
    placement: Option<Placement>,
    /// A placement the scale pass (`scale.rs`) draws, and how: the filter ladder for a
    /// fractional scale, or the upscaler.
    filtered: Option<(Placement, crate::scale::Filter)>,
    /// The planes this frame's CSC samples and how; a `Redraw` replays them.
    last: Option<DirectLast>,
    /// The CSC pass draws straight into the swapchain image here.
    direct: Option<CscTarget>,
    /// The RGB slot the composite reads: this frame's, or the retained one on `Redraw`.
    #[cfg(windows)]
    slot: Option<(crate::d3d11::Imported, u32, u32)>,
}

impl FramePlan {
    /// The direct target, or the video image the composite places afterwards.
    fn csc_target(&self, v: &super::VideoImage) -> CscTarget {
        self.direct.unwrap_or_else(|| video_target(v))
    }
}

/// The CSC pass into the whole video image.
fn video_target(v: &super::VideoImage) -> CscTarget {
    CscTarget::Video {
        framebuffer: v.framebuffer,
        extent: vk::Extent2D {
            width: v.width,
            height: v.height,
        },
    }
}

impl DirectSrc {
    /// The CSC pipe these planes need.
    fn pipe(self) -> CscPipe {
        match self {
            DirectSrc::Native => CscPipe::Nv12,
            DirectSrc::NativeYcbcr => CscPipe::Ycbcr,
            #[cfg(target_os = "linux")]
            DirectSrc::Dmabuf => CscPipe::Nv12,
            DirectSrc::Cpu => CscPipe::Planar,
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            DirectSrc::Pyro => CscPipe::Planar,
        }
    }
}

impl Presenter {
    /// Upscale a growing picture or not, as the player's setting says. `PUNKTFUNK_UPSCALE`
    /// stands in for the setting where it is set. On is the GPU driver's video upscaler
    /// where the next launch finds it running, and FSR 1 elsewhere.
    pub fn set_upscale(&mut self, on: bool) {
        let setting = (on.then_some(crate::scale::Upscale { sharpen: true }), on);
        let (upscale, driver) = self.upscale_knob.unwrap_or(setting);
        self.upscale = upscale;
        #[cfg(windows)]
        self.upscale_link.arm(driver);
        #[cfg(not(windows))]
        let _ = driver;
    }

    /// How a frame of another aspect fills `side`'s part of the window. Opens the side;
    /// takes effect on its next present.
    pub fn set_video_fit(&mut self, side: SideId, fit: VideoFit) {
        if let Some(at) = sides::open(&mut self.sides, side) {
            self.sides[at].fit = fit;
            self.sides[at].placement_logged = None;
        }
    }

    /// Log where side `at`'s `width`×`height` frame lands in its `view`-sized part of the
    /// window and how it is drawn (`path`). A new frame size, fit or path logs at info; a
    /// resize alone logs at debug, so a drag does not flood the log.
    fn log_placement(
        &mut self,
        at: usize,
        view: vk::Extent2D,
        (width, height): (u32, u32),
        p: &Placement,
        path: &'static str,
    ) {
        let side = &mut self.sides[at];
        let key = (view, width, height, path);
        if side.placement_logged == Some(key) {
            return;
        }
        let new_frame = (side.placement_logged)
            .is_none_or(|(_, w, h, was)| (w, h, was) != (width, height, path));
        side.placement_logged = Some(key);
        let fit = side.fit.name();
        macro_rules! log_placement {
            ($level:ident) => {
                tracing::$level!(
                    fit,
                    path,
                    view = ?(view.width, view.height),
                    frame = ?(width, height),
                    dst = ?(p.dst_x, p.dst_y, p.dst_w, p.dst_h),
                    src = ?(p.src_x, p.src_y, p.src_w, p.src_h),
                    scale = ?(p.scale_x, p.scale_y),
                    kernel = ?(p.kernel_x().name(), p.kernel_y().name()),
                    "video placement"
                )
            };
        }
        if new_frame {
            log_placement!(info);
        } else {
            log_placement!(debug);
        }
    }

    /// Present one picture per side, each in its part of the window; a side the window shows
    /// is named once, and a side left out is not drawn. `Stale` means the swapchain is out of
    /// date — the caller recreates it (current window state) and may retry. `Busy` leaves
    /// every input in `pics`: the swapchain has no image yet (FIFO with no glass stamps to
    /// gate on), so the caller keeps the frames and tries again shortly instead of blocking on
    /// the queue. Any other outcome, or an error past the glass gate, takes every input and
    /// leaves `Redraw` in its place. The phases run in the module doc's order, which is the
    /// contract.
    pub fn present<'a>(
        &mut self,
        window: &sdl3::video::Window,
        pics: &mut [SidePicture<'a>],
        overlay: Option<&OverlayFrame>,
    ) -> Result<Presented> {
        let redraw = pics.iter().all(|p| matches!(p.input, FrameInput::Redraw));
        // A redraw carrying an overlay the lane cannot show needs the swapchain, or the
        // console never appears after a stream that ended on the lane.
        let entry = if redraw {
            Input::Redraw {
                overlay_blocked: overlay.is_some() && self.overlay_blocks_native,
            }
        } else {
            Input::RealFrame
        };
        #[cfg(windows)]
        self.replace_lost_hold(window)
            .context(PresentError::Window)?;
        // Minimized, or a redraw the lane shows: not Stale (Stale recreates).
        let entered = self.reconfigure(entry, window);
        if entered.context(PresentError::Window)? == Applied::Dropped {
            drop(take_inputs(pics));
            return Ok(Presented::Shown);
        }
        match self.glass_gate(window, redraw)? {
            ControlFlow::Continue(()) => {}
            ControlFlow::Break(busy @ Presented::Busy(_)) => return Ok(busy),
            ControlFlow::Break(done) => {
                drop(take_inputs(pics));
                return Ok(done);
            }
        }
        let inputs = take_inputs(pics);
        let mut at = Vec::with_capacity(inputs.len());
        for pic in pics.iter() {
            let side = sides::open(&mut self.sides, pic.side)
                .with_context(|| format!("open: all {} sides are taken", sides::MAX_SIDES))
                .context(PresentError::Side(pic.side))?;
            anyhow::ensure!(
                !at.contains(&side),
                "{:?} is named twice in one present",
                pic.side
            );
            at.push(side);
        }
        let inputs: Vec<_> = at.iter().copied().zip(inputs).collect();
        self.follow_hdr(window, &inputs)?;
        // Import before acquire: a rejected import must not consume the acquire semaphore.
        // An error before `park` drops the lanes unsubmitted, which releases their decoder
        // slots.
        let mut lanes = Vec::with_capacity(inputs.len());
        for (at, input) in inputs {
            let side = PresentError::Side(self.sides[at].id);
            lanes.push((at, self.import(at, input).context(side)?));
        }
        // Taken before the fence wait: the waiter's slice in flight ends while the GPU does.
        let _turn = self.glass.turn();
        self.wait_fence()?;
        // Acquire before `retire`: an out-of-date swapchain drops these frames, and the next
        // `Redraw` must still replay the last ones.
        let Some(index) = self.acquire()? else {
            // The GPU never saw the imports: their VAAPI surfaces go back before the recreate.
            #[cfg(target_os = "linux")]
            lanes.retain(|(_, lane)| !matches!(lane, Lane::Dmabuf(_)));
            self.reconfigure(Input::OutOfDate, window)
                .context(PresentError::Window)?;
            return Ok(Presented::Stale);
        };
        for (at, lane) in &lanes {
            self.retire(*at, lane);
        }
        let mut cpu_offsets = Vec::with_capacity(lanes.len());
        for (at, lane) in &lanes {
            let side = PresentError::Side(self.sides[*at].id);
            cpu_offsets.push(self.bind(*at, lane).context(side)?);
        }
        if let Some(o) = overlay {
            self.bind_overlay(o);
        }
        let mut plans = Vec::with_capacity(lanes.len());
        for ((at, lane), pic) in lanes.iter().zip(pics.iter()) {
            let plan = self.plan(*at, pic.rect, lane, index, lanes.len());
            plans.push(plan.context(PresentError::Side(pic.side))?);
        }

        // SAFETY: `cmd_buf` is owned and idle (fence wait above) and records from `begin` to
        // `end` here, which is every record fn's precondition. Recording names images, views
        // and sets this presenter owns (or a live overlay/native frame parked until the next
        // fence); `bind` and `bind_overlay` pointed each side's sets at its frame.
        let native_waits = unsafe {
            self.device.begin_command_buffer(
                self.cmd_buf,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            let mut native_waits = Vec::with_capacity(lanes.len());
            for (((_, lane), plan), offsets) in lanes.iter().zip(&plans).zip(&cpu_offsets) {
                native_waits.push(self.record_lane(lane, plan, *offsets));
            }
            let swap_layout = self.record_composite(index, &plans);
            self.record_overlay(overlay, index, swap_layout);
            self.device.end_command_buffer(self.cmd_buf)?;
            native_waits
        };
        // Next CPU upload must transition from SHADER_READ_ONLY_OPTIMAL. Set here after
        // record, before submit: a submit failure tears the presenter down rather than
        // re-recording.
        for (at, _) in &lanes {
            if let Some(p) = self.sides[*at].cpu_planes.as_mut() {
                p.initialized = true;
            }
        }
        let ring_fences: Vec<_> = (lanes.iter().zip(&plans))
            .map(|((at, lane), plan)| self.ring_fence(*at, lane, plan))
            .collect();
        // SAFETY: `cmd_buf` holds the recording ended above, `fence` was reset by
        // `wait_fence`, and `acquire` took image `index` on `acquire_sem`.
        unsafe { self.submit(index, &lanes, &plans, &native_waits, &ring_fences)? };
        for (((at, lane), plan), ring) in lanes.into_iter().zip(&plans).zip(&ring_fences) {
            let read = ring.map(|[_, (_, read)]| read);
            if plan.last.is_some() {
                self.sides[at].converted(plan.direct.is_some());
            }
            self.park(at, lane, plan.last, read);
        }
        // SAFETY: the submit above signals `render_sems[index]`.
        unsafe { self.queue_present(window, index, redraw) }
    }

    /// FIFO without present-wait: the queue is policed here rather than by blocking.
    /// Give the previous submit's fence up to 1 ms (it is the frame's real gate, and a
    /// sleep-and-retry either spins or wakes late), then take the image ahead of time;
    /// either one not ready means a refresh has not passed yet, and the present breaks out
    /// as `Busy`. `Stale` breaks out after a recreate. A present of only `Redraw`s passes.
    fn glass_gate(
        &mut self,
        window: &sdl3::video::Window,
        redraw: bool,
    ) -> Result<ControlFlow<Presented>> {
        let nonblocking = self.needs_glass_gate() && !self.glass.has_waiter() && !redraw;
        if !nonblocking {
            return Ok(ControlFlow::Continue(()));
        }
        if self.state.submitted {
            // SAFETY: `fence` is owned here; a bounded wait is always legal.
            match unsafe { self.device.wait_for_fences(&[self.fence], true, 1_000_000) } {
                Ok(()) => {}
                Err(vk::Result::TIMEOUT) => {
                    return Ok(ControlFlow::Break(Presented::Busy(BusyOn::Fence)));
                }
                Err(e) => return Err(e).context("vkWaitForFences"),
            }
        }
        if self.state.acquired.is_none() {
            // The non-blocking probe runs only without a present waiter: no swapchain lock.
            // SAFETY: `swapchain`/`acquire_sem` are owned. No image is held, so every wait
            // on `acquire_sem` is complete: a present's by its fence (checked above), a
            // discarded image's by the rebuild's queue drain.
            match unsafe {
                self.swap_d.acquire_next_image(
                    self.targets.swapchain,
                    0,
                    self.acquire_sem,
                    vk::Fence::null(),
                )
            } {
                Ok((index, _)) => self.state.acquired = Some(index),
                Err(vk::Result::NOT_READY) | Err(vk::Result::TIMEOUT) => {
                    return Ok(ControlFlow::Break(Presented::Busy(BusyOn::Acquire)));
                }
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR)
                | Err(vk::Result::ERROR_FULL_SCREEN_EXCLUSIVE_MODE_LOST_EXT) => {
                    self.reconfigure(Input::OutOfDate, window)
                        .context(PresentError::Window)?;
                    return Ok(ControlFlow::Break(Presented::Stale));
                }
                Err(e) => {
                    return Err(e)
                        .context("vkAcquireNextImageKHR")
                        .context(PresentError::Window)
                }
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// HDR follows the sides' PQ flags before any work (the model's `Follow`): the window is
    /// HDR while the newest picture of every side in the present that has one is PQ
    /// ([`sides::window_pq`]), so a lone side's frame decides alone and a side showing the
    /// console has no say. A `Redraw` keeps its side's flag. No HDR10 surface → PQ stays on the
    /// SDR swapchain; CSC shader mode 1 tonemaps. A present of only `Redraw`s changes nothing.
    /// A failed flip is the window's error, not the frame's.
    fn follow_hdr(
        &mut self,
        window: &sdl3::video::Window,
        inputs: &[(usize, FrameInput)],
    ) -> Result<()> {
        let mut real = false;
        for (at, input) in inputs {
            let pq = match input {
                FrameInput::Redraw => continue,
                FrameInput::Cpu(f) => f.color.is_pq(),
                #[cfg(target_os = "linux")]
                FrameInput::Dmabuf(d) => d.color.is_pq(),
                #[cfg(windows)]
                FrameInput::D3d11(d) => d.color().is_pq(),
                #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
                FrameInput::PyroWave(f) => f.color.is_pq(),
                FrameInput::NativeVk(f) => f.color.is_pq(),
            };
            self.sides[*at].pq = Some(pq);
            real = true;
            // Once: missing HDR is the surface/compositor, not a host that omitted PQ.
            if pq && self.hdr10_format.is_none() && !self.hdr_downgrade_warned {
                self.hdr_downgrade_warned = true;
                tracing::warn!(
                    "PQ (HDR10) stream tone-mapped to SDR — the surface offers no HDR10 \
                     colorspace, so no HDR is committed to the compositor. Under gamescope this \
                     usually means the gamescope Vulkan WSI layer is not visible in the sandbox."
                );
            }
        }
        if !real {
            return Ok(());
        }
        let pq = sides::window_pq(inputs.iter().map(|(at, _)| self.sides[*at].pq));
        self.reconfigure(Input::Follow { pq }, window)
            .context(PresentError::Window)
            .map(drop)
    }

    /// One frame in flight: wait the last submit's fence, which covers the command buffer,
    /// the staging buffer and the parked hardware frame, then reset it for this submit.
    fn wait_fence(&mut self) -> Result<()> {
        let started = std::time::Instant::now();
        // SAFETY: `fence` is owned here. `submitted` means the last `queue_submit`
        // named it; wait idles that submit, then reset is legal.
        unsafe {
            if self.state.submitted {
                self.device.wait_for_fences(&[self.fence], true, u64::MAX)?;
                self.state.submitted = false;
            }
            self.device.reset_fences(&[self.fence])?;
        }
        self.last_fence_us = started.elapsed().as_micros() as u32;
        Ok(())
    }

    /// Wait until the GPU has drawn the last present, for a caller that picks its frame after
    /// that wait. The claim keeps the present waiter off the swapchain: held to the present,
    /// its acquire finds the lock free. The present meets a failed wait again and reports it.
    pub(crate) fn wait_drawn(&mut self) -> Option<Turn> {
        let turn = self.glass.turn();
        self.quiesce_own().ok();
        turn
    }

    /// The swapchain image this present draws into: the one the glass gate took, or the
    /// next one. `None`: the swapchain is out of date and the frame drops. The image stays
    /// in `acquired` until the submit waits `acquire_sem`, so an error before then leaves
    /// it for the next present, or for `recreate_swapchain` to retire.
    fn acquire(&mut self) -> Result<Option<u32>> {
        let started = std::time::Instant::now();
        let acquired = match self.state.acquired {
            Some(index) => Ok((index, false)),
            None => {
                // With a present waiter, each call holds the swapchain for one bounded slice.
                let timeout = if self.glass.has_waiter() {
                    SLICE_NS
                } else {
                    u64::MAX
                };
                loop {
                    let _swapchain = self.glass.swapchain_guard();
                    // SAFETY: `swapchain` and `acquire_sem` are owned here; the guard above is
                    // the swapchain's host sync. No image is held, so every wait on
                    // `acquire_sem` is complete: a present's by the fence wait before this
                    // call, a discarded image's by `recreate_swapchain`'s queue drain.
                    let r = unsafe {
                        self.swap_d.acquire_next_image(
                            self.targets.swapchain,
                            timeout,
                            self.acquire_sem,
                            vk::Fence::null(),
                        )
                    };
                    if r != Err(vk::Result::TIMEOUT) {
                        break r;
                    }
                    // No image within a slice: the waiter's waits run between the next ones.
                    self.glass.yield_turn();
                }
            }
        };
        let (index, _suboptimal) = match acquired {
            Ok(r) => r,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR)
            | Err(vk::Result::ERROR_FULL_SCREEN_EXCLUSIVE_MODE_LOST_EXT) => return Ok(None),
            Err(e) => {
                return Err(e)
                    .context("vkAcquireNextImageKHR")
                    .context(PresentError::Window)
            }
        };
        self.state.acquired = Some(index);
        self.last_acquire_us = started.elapsed().as_micros() as u32;
        Ok(Some(index))
    }

    /// Free what the fence wait left idle and side `at`'s frame supersedes. A `Redraw`
    /// samples the retired frame again through the direct pass, so it goes with the side's
    /// next real frame, whose fence covers the redraw's reads too.
    fn retire(&mut self, at: usize, lane: &Lane) {
        let side = &mut self.sides[at];
        if !matches!(lane, Lane::Redraw) {
            side.supersede();
        }
        // Nothing is in flight past the fence wait: imports of a superseded ring
        // generation can go now.
        #[cfg(windows)]
        if let Lane::D3d11(d, _) = lane {
            // The retained slot may name a retired import; a `Redraw` must not sample it.
            if side.imports.retire_stale(&self.device, d.generation) {
                side.retained_slot = None;
            }
        }
        // Same for a rebuilt VAAPI pool; another lane's frame means that decoder is
        // gone, and its cached imports pin the pool's memory until they go too.
        #[cfg(target_os = "linux")]
        match lane {
            Lane::Dmabuf(f) => side.imports.retire_stale(&self.device, f.generation()),
            l if l.is_hw() && !side.imports.is_empty() => side.imports.destroy_all(&self.device),
            _ => {}
        }
        // First fence wait is the first moment the software plane images are
        // unreferenced. Hardware lane will not sample them again.
        if lane.is_hw() {
            if let Some(p) = side.cpu_planes.take() {
                tracing::debug!("freeing the software rung's plane images (hardware lane)");
                p.destroy(&self.device);
            }
        }
    }

    /// Point the overlay pass at `o`. Only after the fence wait, which leaves the
    /// descriptor set idle.
    fn bind_overlay(&self, o: &OverlayFrame) {
        let under = self.targets.overlay.under_view();
        self.overlay_pipe.bind(&self.device, o.view, under);
    }

    /// Where side `at`'s picture lands in its `rect` of swapchain image `index`, and which
    /// path draws it ([`sides::route`] over `sides` sides in this present). The scale pass
    /// (`scale.rs`) takes a fractional scale through the filter ladder and, with the upscaler
    /// on, any growth through it; other whole-number scales blit exactly. Both
    /// shader paths draw through the overlay's framebuffers, so those must exist. Direct CSC
    /// into the swapchain image takes the whole picture at an exact scale, from a lane that
    /// samples on this device; everything else takes the video image. A real frame from the
    /// CPU planes records what it drew direct for the next `Redraw`; a hardware frame carries
    /// that into `park`.
    fn plan(
        &mut self,
        at: usize,
        rect: Rect,
        lane: &Lane,
        index: u32,
        sides: usize,
    ) -> Result<FramePlan> {
        let redraw = matches!(lane, Lane::Redraw);
        let side = &self.sides[at];
        #[cfg(windows)]
        let slot = match lane {
            Lane::D3d11(d, f) if f.planes.is_none() => Some((*f, d.extent.0, d.extent.1)),
            _ => side.retained_slot.filter(|_| redraw),
        };
        #[cfg(windows)]
        let from_slot = slot.is_some();
        #[cfg(not(windows))]
        let from_slot = false;
        let source = (side.video.as_ref()).map(|v| (v.image, v.width, v.height));
        #[cfg(windows)]
        let source = slot.map(|(f, w, h)| (f.image, w, h)).or(source);
        let area = sides::area(self.targets.extent, rect);
        // The size the picture is drawn at, for a D3D11VA hand-off that scales to it.
        #[cfg(windows)]
        if let Lane::D3d11(d, _) = lane {
            let sent = (d.width, d.height);
            let p = punktfunk_core::video_fit::place(side.fit, (area.w, area.h), sent);
            let whole = (p.src_x, p.src_y, p.src_w, p.src_h)
                == (0.0, 0.0, f64::from(sent.0), f64::from(sent.1));
            let grows = sides == 1 && whole && crate::scale::upscales((p.scale_x, p.scale_y));
            let drawn = (grows && !p.is_empty()).then_some((p.dst_w, p.dst_h));
            self.upscale_link.set_drawn(drawn);
        }
        let placement = source
            .map(|(_, w, h)| punktfunk_core::video_fit::place(side.fit, (area.w, area.h), (w, h)))
            .filter(|p| !p.is_empty())
            .map(|p| Placement {
                dst_x: area.x + p.dst_x,
                dst_y: area.y + p.dst_y,
                ..p
            });
        let targets_ready = self.targets.overlay.framebuffers.len() == self.targets.images.len();
        let last = self.sampled_planes(at, lane);
        let filter = placement.and_then(|p| crate::scale::filter_for(self.upscale, &p));
        let route = match (source, placement) {
            (Some((_, w, h)), Some(p)) => sides::route(RouteFacts {
                sides,
                direct_knob: self.knobs.direct_present,
                src: last.map(|l| l.src),
                from_slot,
                targets_ready,
                filtered: filter.is_some(),
                whole: p.src_x == 0.0
                    && p.src_y == 0.0
                    && p.src_w == f64::from(w)
                    && p.src_h == f64::from(h),
            }),
            _ => Route::Blit,
        };
        let filtered = match (route, placement, filter, &self.sides[at].video) {
            (Route::Filtered, Some(p), Some(filter), Some(v)) => {
                let mem = &self.mem_props;
                (self.scale).prepare(&self.device, mem, v.height, &p, v.view, filter)?;
                Some((p, filter))
            }
            _ => None,
        };
        let direct = match (route, placement) {
            (Route::Direct, Some(p)) => {
                let covered = p.dst_x == 0
                    && p.dst_y == 0
                    && p.dst_w == self.targets.extent.width
                    && p.dst_h == self.targets.extent.height;
                Some(CscTarget::Direct {
                    framebuffer: self.targets.overlay.framebuffers[index as usize],
                    surface: self.targets.extent,
                    rect: vk::Rect2D {
                        offset: vk::Offset2D {
                            x: p.dst_x as i32,
                            y: p.dst_y as i32,
                        },
                        extent: vk::Extent2D {
                            width: p.dst_w,
                            height: p.dst_h,
                        },
                    },
                    clear: !covered,
                })
            }
            _ => None,
        };
        if !redraw {
            self.sides[at].cpu_last = last.filter(|l| l.src == DirectSrc::Cpu);
        }
        if let (Some((_, w, h)), Some(p)) = (source, placement) {
            // A D3D11 RGB ring slot is imported TRANSFER_SRC only, so a fractional scale of it
            // stays a bilinear blit until the import also asks for SAMPLED.
            let path = if direct.is_some() {
                "direct"
            } else if let Some((_, filter)) = filtered {
                match filter {
                    crate::scale::Filter::Ladder => "filtered",
                    crate::scale::Filter::Upscale(_) => "upscaled",
                }
            } else if crate::scale::needs_filter(&p) {
                "bilinear blit"
            } else {
                "exact blit"
            };
            let view = vk::Extent2D {
                width: area.w,
                height: area.h,
            };
            self.log_placement(at, view, (w, h), &p, path);
        }
        Ok(FramePlan {
            at,
            source,
            placement,
            filtered,
            last,
            direct,
            #[cfg(windows)]
            slot,
        })
    }

    /// The planes side `at`'s CSC samples for this frame, and how. A `Redraw` converts the
    /// last real frame's planes again while the side's video image lacks its picture
    /// ([`sides::SideState::replay`]). `None`: a D3D11 slot, or nothing to convert.
    fn sampled_planes(&self, at: usize, lane: &Lane) -> Option<DirectLast> {
        let side = &self.sides[at];
        match lane {
            Lane::Redraw => side.replay(),
            // Depth/packing from the picture format (can change mid-stream): 8-bit math
            // over P010 decodes and displays the wrong range. `uv_scale` is picture/coded
            // so a taller decode pool does not show.
            Lane::Native(f) => {
                let (depth, msb_packed) = csc_depth_packing_or_8bit(f.vk_format);
                let ycbcr = f.ycbcr_view != 0;
                Some(DirectLast {
                    src: if ycbcr {
                        DirectSrc::NativeYcbcr
                    } else {
                        DirectSrc::Native
                    },
                    uv_scale: [
                        f.width as f32 / f.coded_width as f32,
                        f.height as f32 / f.coded_height as f32,
                    ],
                    color: f.color,
                    depth,
                    // A conversion reads a 10-bit code as code/1023, a plane view as UNORM16.
                    msb_packed: msb_packed && !ycbcr,
                })
            }
            // Always 8-bit, no MSB packing — R8 planes, whatever the stream signals. PQ
            // tone-maps through shader mode 1, not 10-bit.
            Lane::Cpu(f) => Some(DirectLast {
                src: DirectSrc::Cpu,
                uv_scale: [1.0, 1.0],
                color: f.color,
                depth: 8,
                msb_packed: false,
            }),
            // Imported images span the full exported (coded) extent; `uv_scale` crops them
            // to the visible picture.
            #[cfg(target_os = "linux")]
            Lane::Dmabuf(f) => Some(DirectLast {
                src: DirectSrc::Dmabuf,
                uv_scale: f.uv_scale(),
                color: f.color,
                depth: if f.is_p010() { 10 } else { 8 },
                msb_packed: f.is_p010(),
            }),
            #[cfg(windows)]
            Lane::D3d11(..) => None,
            // 10-bit planes hold MSB-packed codes, PQ or SDR.
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            Lane::Pyro(f) => Some(DirectLast {
                src: DirectSrc::Pyro,
                uv_scale: [1.0, 1.0],
                color: f.color,
                depth: if f.ten_bit { 10 } else { 8 },
                msb_packed: f.ten_bit,
            }),
        }
    }

    /// Record a side's CSC pass, into `plan.direct` or the side's video image. Returns the
    /// native lane's decode-complete timeline wait for the submit.
    ///
    /// # Safety
    /// `self.cmd_buf` is recording, and `bind` pointed the side's CSC sets at `lane`'s planes.
    unsafe fn record_lane(
        &self,
        lane: &Lane,
        plan: &FramePlan,
        cpu_offsets: Option<[usize; 3]>,
    ) -> Option<(vk::Semaphore, u64)> {
        // The VideoProcessor already delivered RGB matching the HDR mode: the
        // composite reads an RGB slot itself (this frame's, or the retained one on
        // `Redraw`). Cross-API sync is the keyed mutex or the fences on submit.
        #[cfg(windows)]
        if let Some((f, _, _)) = plan.slot {
            self.slot_acquire_barrier(
                &f,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_READ,
            );
        }
        let mut native_wait = None;
        // SAFETY: `cmd_buf` is recording and the sets point at `lane` (`# Safety` above).
        unsafe {
            match lane {
                #[cfg(target_os = "linux")]
                Lane::Dmabuf(f) => self.record_dmabuf(f, plan),
                #[cfg(windows)]
                Lane::D3d11(d, f) => self.record_d3d11(d, f, plan),
                Lane::Native(f) => native_wait = self.record_native(f, plan),
                #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
                Lane::Pyro(_) => self.record_pyro(plan),
                Lane::Cpu(f) => self.record_cpu(f, cpu_offsets, plan),
                Lane::Redraw => self.record_redraw(plan),
            }
        }
        native_wait
    }

    /// VAAPI planes: acquired from the foreign queue family, then CSC. The pass leaves the
    /// video image in TRANSFER_SRC for the blit.
    ///
    /// # Safety
    /// `self.cmd_buf` is recording, and the NV12 CSC set points at `f`'s planes.
    #[cfg(target_os = "linux")]
    unsafe fn record_dmabuf(&self, f: &HwFrame, plan: &FramePlan) {
        let (Some(v), Some(l)) = (&self.sides[plan.at].video, plan.last) else {
            return;
        };
        for view_image in [f.luma_image(), f.chroma_image()] {
            foreign_acquire_barrier(&self.device, self.cmd_buf, view_image, self.qfi);
        }
        // SAFETY: `cmd_buf` is recording and the set points at `f` (`# Safety` above).
        unsafe { self.record_planes(plan, plan.csc_target(v), l) };
    }

    /// A planar D3D11 slot goes through the CSC pass into the video image; the composite
    /// then reads that, as on the native lane. An RGB slot records nothing here.
    ///
    /// # Safety
    /// `self.cmd_buf` is recording, and the NV12 CSC set points at `f`'s planes.
    #[cfg(windows)]
    unsafe fn record_d3d11(
        &self,
        d: &pf_client_core::video::SharedSlot,
        f: &crate::d3d11::Imported,
        plan: &FramePlan,
    ) {
        let side = &self.sides[plan.at];
        let (Some(v), true) = (&side.video, f.planes.is_some()) else {
            return;
        };
        self.slot_acquire_barrier(
            f,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::AccessFlags::SHADER_READ,
        );
        let (depth, msb_packed) = match d.format {
            SlotFormat::P010 => (10, true),
            _ => (8, false),
        };
        // SAFETY: `cmd_buf` is recording and the set points at `f` (`# Safety` above).
        unsafe {
            self.record_csc(
                CscPipe::Nv12,
                video_target(v),
                plan.at,
                [1.0, 1.0],
                d.color,
                depth,
                msb_packed,
            )
        };
    }

    /// [`external_acquire_barrier`] for a ring slot. A fenced slot's hop starts at `stage`,
    /// inside the submit's `written` wait; a TOP_OF_PIPE hop would not wait for it.
    #[cfg(windows)]
    fn slot_acquire_barrier(
        &self,
        f: &crate::d3d11::Imported,
        layout: vk::ImageLayout,
        stage: vk::PipelineStageFlags,
        access: vk::AccessFlags,
    ) {
        if f.fences.is_none() {
            external_acquire_barrier(
                &self.device,
                self.cmd_buf,
                f.image,
                self.qfi,
                layout,
                stage,
                access,
            );
            return;
        }
        Barrier {
            image: f.image,
            range: subresource_range(),
            layouts: (vk::ImageLayout::UNDEFINED, layout),
            stages: (stage, stage),
            access: (vk::AccessFlags::empty(), access),
            queues: (vk::QUEUE_FAMILY_EXTERNAL, self.qfi),
        }
        .record(&self.device, self.cmd_buf);
    }

    /// A Vulkan Video picture, already on this device: its layer goes to
    /// SHADER_READ_ONLY_OPTIMAL for the CSC pass and back to its decode layout after. Pool
    /// images are CONCURRENT across graphics+decode, so these are layout transitions, not
    /// queue-family ownership transfers. Returns the decode-complete timeline value the
    /// submit waits; a `Redraw` of `f` drops it, since the last real submit spent it.
    ///
    /// # Safety
    /// `self.cmd_buf` is recording, and the set of `plan.last`'s pipe points at `f`'s views.
    unsafe fn record_native(
        &self,
        f: &NativeVkFrame,
        plan: &FramePlan,
    ) -> Option<(vk::Semaphore, u64)> {
        let (Some(v), Some(l)) = (&self.sides[plan.at].video, plan.last) else {
            return None;
        };
        let image = vk::Image::from_raw(f.image);
        let decode_layout = match f.layout {
            NativeVkLayout::DecodeDst => vk::ImageLayout::VIDEO_DECODE_DST_KHR,
            NativeVkLayout::DecodeDpb => vk::ImageLayout::VIDEO_DECODE_DPB_KHR,
        };
        native_layer_barrier(
            &self.device,
            self.cmd_buf,
            image,
            f.layer,
            decode_layout,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        );
        // SAFETY: `cmd_buf` is recording and the set points at `f` (`# Safety` above).
        unsafe { self.record_planes(plan, plan.csc_target(v), l) };
        native_layer_barrier(
            &self.device,
            self.cmd_buf,
            image,
            f.layer,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            decode_layout,
        );
        Some((vk::Semaphore::from_raw(f.semaphore), f.semaphore_value))
    }

    /// PyroWave planes: already on this device and in GENERAL for fragment sampling.
    ///
    /// # Safety
    /// `self.cmd_buf` is recording, and the planar CSC set points at the frame's planes.
    #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
    unsafe fn record_pyro(&self, plan: &FramePlan) {
        let (Some(v), Some(l)) = (&self.sides[plan.at].video, plan.last) else {
            return;
        };
        // SAFETY: `cmd_buf` is recording and the set points at the frame (`# Safety` above).
        unsafe { self.record_planes(plan, plan.csc_target(v), l) };
    }

    /// Software planes: upload the staged copy into the three R8 images, then CSC. The
    /// copy is tightly packed (`CpuPlanarFrame`), so `buffer_row_length` stays zero — a
    /// stride here would be a second place for the layout to be wrong.
    ///
    /// # Safety
    /// `self.cmd_buf` is recording, `offsets` are this frame's staged planes, and the
    /// planar CSC set points at the plane images.
    unsafe fn record_cpu(&self, f: &CpuPlanarFrame, offsets: Option<[usize; 3]>, plan: &FramePlan) {
        let side = &self.sides[plan.at];
        let (Some(offsets), Some(v), Some(s), Some(p), Some(l)) = (
            offsets,
            &side.video,
            &side.staging,
            &side.cpu_planes,
            plan.last,
        ) else {
            return;
        };
        // Fresh images start UNDEFINED; later uploads start where the previous CSC pass
        // left them (SHADER_READ_ONLY_OPTIMAL).
        let from = if p.initialized {
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
        } else {
            vk::ImageLayout::UNDEFINED
        };
        for (i, offset) in offsets.iter().enumerate() {
            let (w, h) = f.plane_dims(i);
            barrier(
                &self.device,
                self.cmd_buf,
                p.images[i],
                from,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            );
            let region = vk::BufferImageCopy::default()
                .buffer_offset(*offset as u64)
                .image_subresource(subresource_layers())
                .image_extent(vk::Extent3D {
                    width: w,
                    height: h,
                    depth: 1,
                });
            // SAFETY: `cmd_buf` is recording (`# Safety` above); the staging buffer and
            // plane images are owned here and idle past the fence wait.
            unsafe {
                self.device.cmd_copy_buffer_to_image(
                    self.cmd_buf,
                    s.buffer,
                    p.images[i],
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[region],
                )
            };
            barrier(
                &self.device,
                self.cmd_buf,
                p.images[i],
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
        }
        // SAFETY: `cmd_buf` is recording and the set points at the planes (`# Safety` above).
        unsafe { self.record_planes(plan, plan.csc_target(v), l) };
    }

    /// `Redraw` of the last real frame: the same planes and push constants, no new decode
    /// wait (the last real submit waited it) and no timeline signal (that value is spent).
    /// The native frame returns to its decode layout as on a real frame. Off the direct
    /// path (a new size, a fit or a second side) the planes go to the video image, which
    /// then holds the picture for later replays.
    ///
    /// # Safety
    /// `self.cmd_buf` is recording, and the CSC sets still point at the last real frame's
    /// planes.
    unsafe fn record_redraw(&self, plan: &FramePlan) {
        let side = &self.sides[plan.at];
        let (Some(v), Some(l)) = (&side.video, plan.last) else {
            return;
        };
        let target = plan.csc_target(v);
        // SAFETY: `cmd_buf` is recording and the sets point at the held planes (`# Safety`
        // above); `side.held` keeps the frame behind them alive.
        unsafe {
            match l.src {
                DirectSrc::Native | DirectSrc::NativeYcbcr => {
                    if let Some(Held {
                        frame: Retired::NativeVk(f),
                        ..
                    }) = &side.held
                    {
                        self.record_native(f, plan);
                    }
                }
                // Planes stay where the first pass left them, owned by this queue.
                #[cfg(target_os = "linux")]
                DirectSrc::Dmabuf => self.record_planes(plan, target, l),
                DirectSrc::Cpu => self.record_planes(plan, target, l),
                // Planes stay in GENERAL; the held frame keeps them.
                #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
                DirectSrc::Pyro => self.record_planes(plan, target, l),
            }
        }
    }

    /// CSC of `l`'s planes into `target`, through the pipe their layout needs and the set of
    /// `plan`'s side.
    ///
    /// # Safety
    /// `self.cmd_buf` is recording, and the side's set of that pipe points at `l`'s planes.
    unsafe fn record_planes(&self, plan: &FramePlan, target: CscTarget, l: DirectLast) {
        // SAFETY: the caller's contract is `record_csc`'s.
        unsafe {
            self.record_csc(
                l.src.pipe(),
                target,
                plan.at,
                l.uv_scale,
                l.color,
                l.depth,
                l.msb_packed,
            )
        };
    }

    /// Put the sides' pictures on swapchain image `index` where the direct pass did not: a lone
    /// side's scale pass where its plan filters, else a clear around the pictures and a
    /// blit of each. Returns the layout the image is left in.
    ///
    /// # Safety
    /// `self.cmd_buf` is recording, after every side's CSC pass.
    unsafe fn record_composite(&self, index: u32, plans: &[FramePlan]) -> vk::ImageLayout {
        // Only a lone side goes direct or filtered (`sides::route`).
        let lone = match plans {
            [plan] => Some(plan),
            _ => None,
        };
        if lone.is_some_and(|plan| plan.direct.is_some()) {
            // The direct pass drew the picture, and the letterbox when there is one.
            return vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
        }
        let filtered =
            lone.and_then(|plan| Some((plan.filtered?, self.sides[plan.at].video.as_ref()?)));
        if let Some(((p, filter), v)) = filtered {
            // The CSC pass leaves the video image in TRANSFER_SRC; the blit path and the
            // next `Redraw` expect it back there.
            barrier(
                &self.device,
                self.cmd_buf,
                v.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            );
            // The video image holds PQ codes only for an HDR10 swapchain: without one the CSC
            // pass tone-maps PQ to SDR.
            let pq = self.hdr_active;
            // SAFETY: `cmd_buf` is recording (`# Safety` above); `plan` prepared the pass.
            unsafe {
                self.scale.record(
                    &self.device,
                    self.cmd_buf,
                    (v.width, v.height),
                    &p,
                    self.targets.overlay.framebuffers[index as usize],
                    self.targets.extent,
                    filter,
                    pq,
                )
            };
            barrier(
                &self.device,
                self.cmd_buf,
                v.image,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            );
            return vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
        }
        let swap_image = self.targets.images[index as usize];
        barrier(
            &self.device,
            self.cmd_buf,
            swap_image,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        );
        // A lone picture that covers the swapchain needs no clear under it: skipping the
        // full-screen fill and its barrier is a whole pass saved on an iGPU.
        let covered = lone.is_some_and(|plan| {
            matches!(
                (plan.source, &plan.placement),
                (Some(_), Some(p))
                    if p.dst_x == 0
                        && p.dst_y == 0
                        && p.dst_w == self.targets.extent.width
                        && p.dst_h == self.targets.extent.height
            )
        });
        if !covered {
            // SAFETY: `cmd_buf` is recording (`# Safety` above); the swapchain image was
            // acquired for this present and is in TRANSFER_DST.
            unsafe {
                self.device.cmd_clear_color_image(
                    self.cmd_buf,
                    swap_image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &vk::ClearColorValue {
                        float32: [0.0, 0.0, 0.0, 1.0],
                    },
                    &[subresource_range()],
                )
            };
            // Clear and blit both write the swapchain image; transfer commands carry no
            // implicit order. RADV's clear can be a DCC metadata fast clear; where it
            // lands after the blit, that tile shows black.
            barrier(
                &self.device,
                self.cmd_buf,
                swap_image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            );
        }
        for (image, p) in plans
            .iter()
            .filter_map(|plan| Some((plan.source?.0, plan.placement?)))
        {
            let corner = |x: f64, y: f64, z: i32| vk::Offset3D {
                x: x.round() as i32,
                y: y.round() as i32,
                z,
            };
            let blit = vk::ImageBlit::default()
                .src_subresource(subresource_layers())
                .src_offsets([
                    corner(p.src_x, p.src_y, 0),
                    corner(p.src_x + p.src_w, p.src_y + p.src_h, 1),
                ])
                .dst_subresource(subresource_layers())
                .dst_offsets([
                    corner(f64::from(p.dst_x), f64::from(p.dst_y), 0),
                    corner(
                        f64::from(p.dst_x + p.dst_w),
                        f64::from(p.dst_y + p.dst_h),
                        1,
                    ),
                ]);
            // NEAREST is exact at 1:1 and whole-number scales; LINEAR is the fallback
            // for a fractional scale the shader cannot take.
            let filter = if crate::scale::needs_filter(&p) {
                vk::Filter::LINEAR
            } else {
                vk::Filter::NEAREST
            };
            // SAFETY: `cmd_buf` is recording (`# Safety` above); the source is in
            // TRANSFER_SRC and lives until the fence, the swapchain image in TRANSFER_DST.
            unsafe {
                self.device.cmd_blit_image(
                    self.cmd_buf,
                    image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    swap_image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[blit],
                    filter,
                )
            };
        }
        vk::ImageLayout::TRANSFER_DST_OPTIMAL
    }

    /// Draw `overlay` over swapchain image `index`, which the overlay pass leaves ready to
    /// present; without one, or with nothing drawn, move the image from `swap_layout` to
    /// PRESENT_SRC. The pass loads and stores the bounds of the overlay's drawn rects and draws
    /// each rect alone; outside them the overlay is transparent. On an HDR10 swapchain the
    /// video under those rects is copied out first, for the pass to mix with. An HDR switch
    /// swaps in a fresh overlay pipe and leaves the swapchain to `recreate_swapchain`, which
    /// keeps the old one while the window has no extent (a display-topology flip). Until that
    /// recreate lands the pipe has no framebuffers: the video presents alone rather than
    /// index past them.
    ///
    /// # Safety
    /// `self.cmd_buf` is recording, after the composite, and `bind_overlay` pointed the
    /// overlay set at `overlay`.
    unsafe fn record_overlay(
        &self,
        overlay: Option<&OverlayFrame>,
        index: u32,
        swap_layout: vk::ImageLayout,
    ) {
        let index = index as usize;
        let swap_image = self.targets.images[index];
        let drawn = overlay
            .filter(|_| index < self.targets.overlay.framebuffers.len())
            .and_then(|o| Some((o, o.scissors(self.targets.extent)?)));
        let Some((o, (area, scissors))) = drawn else {
            barrier(
                &self.device,
                self.cmd_buf,
                swap_image,
                swap_layout,
                vk::ImageLayout::PRESENT_SRC_KHR,
            );
            return;
        };
        // Skia flushed on this queue: same-layout barrier is execution
        // + memory only (cross-submit visibility).
        barrier(
            &self.device,
            self.cmd_buf,
            o.image,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        );
        let targets = &self.targets.overlay;
        // SAFETY: `cmd_buf` is recording (`# Safety` above); the composite left the image in
        // `swap_layout`, and each scissor lies inside the extent.
        let swap_layout = unsafe {
            targets.copy_under(
                &self.device,
                self.cmd_buf,
                swap_image,
                swap_layout,
                &scissors,
            )
        };
        barrier(
            &self.device,
            self.cmd_buf,
            swap_image,
            swap_layout,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        );
        // SAFETY: `cmd_buf` is recording (`# Safety` above); the pipe, its framebuffer for
        // `index` and its set are owned here, and the set points at `overlay`. `area` and
        // each scissor lie inside the extent, and `area` holds every scissor.
        unsafe {
            self.overlay_pipe.record(
                &self.device,
                self.cmd_buf,
                targets.framebuffers[index],
                self.targets.extent,
                area,
                &scissors,
            )
        };
    }

    /// Submit the recording: wait the acquire, each native lane's decode timeline and each
    /// VAAPI decode's fences; signal image `index`'s render semaphore, each native timeline's
    /// next value and, with present timing, `done_sem`. On Windows a D3D11 slot read is
    /// ordered by its ring's fences (`ring_fences`, one per side), or else by its keyed mutex.
    ///
    /// # Safety
    /// `self.cmd_buf` holds this present's ended recording, `self.fence` is unsignaled,
    /// and `index` was acquired on `acquire_sem`.
    unsafe fn submit(
        &mut self,
        index: u32,
        lanes: &[(usize, Lane)],
        plans: &[FramePlan],
        native_waits: &[Option<(vk::Semaphore, u64)>],
        ring_fences: &[Option<[(vk::Semaphore, u64); 2]>],
    ) -> Result<()> {
        let render_sem = self.targets.render_sems[index as usize];
        let cmd_bufs = [self.cmd_buf];
        let mut wait_sems = vec![self.acquire_sem];
        // The swapchain image is written by the blit (transfer) or by the direct,
        // scale and overlay passes (colour attachment): both wait the acquire.
        let mut wait_stages = vec![
            vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        ];
        let mut signal_sems = vec![render_sem];
        let mut wait_values = vec![0u64];
        let mut signal_values = vec![0u64];
        // Wait decode-complete at FRAGMENT_SHADER (`native_layer_barrier`
        // chain). Signal `value + 1` when reads and layout restore finish
        // (`mark_presented`). Per-image timelines keep value spaces private.
        for (sem, value) in native_waits.iter().flatten() {
            wait_sems.push(*sem);
            wait_stages.push(vk::PipelineStageFlags::FRAGMENT_SHADER);
            wait_values.push(*value);
            signal_sems.push(*sem);
            signal_values.push(*value + 1);
        }
        // The VAAPI decode's fence, sampled at FRAGMENT_SHADER like the native lane.
        #[cfg(target_os = "linux")]
        for (_, lane) in lanes {
            if let Lane::Dmabuf(f) = lane {
                for sem in &f.sync_sems {
                    wait_sems.push(*sem);
                    wait_stages.push(vk::PipelineStageFlags::FRAGMENT_SHADER);
                    wait_values.push(0);
                }
            }
        }
        // A fenced D3D11 slot, waited at the stages its `slot_acquire_barrier` starts in.
        for [(written, value), (read, next)] in ring_fences.iter().flatten() {
            wait_sems.push(*written);
            wait_stages
                .push(vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::FRAGMENT_SHADER);
            wait_values.push(*value);
            signal_sems.push(*read);
            signal_values.push(*next);
        }
        // With present timing the submit also signals `done_sem` with the id the
        // present below will carry: the waiter splits our GPU time from the compositor's.
        let timed = self.glass.follows() && self.done_sem != vk::Semaphore::null();
        if timed {
            signal_sems.push(self.done_sem);
            signal_values.push(self.glass.next_id());
        }
        let mut timeline = vk::TimelineSemaphoreSubmitInfo::default()
            .wait_semaphore_values(&wait_values)
            .signal_semaphore_values(&signal_values);
        let mut submit = vk::SubmitInfo::default()
            .wait_semaphores(&wait_sems)
            .wait_dst_stage_mask(&wait_stages)
            .command_buffers(&cmd_bufs)
            .signal_semaphores(&signal_sems);
        let fenced = ring_fences.iter().any(Option::is_some);
        if native_waits.iter().any(Option::is_some) || timed || fenced {
            submit = submit.push_next(&mut timeline);
        }
        // Keyed mutex, key 0 both ways (decode writes under acquire(0)/release(0)
        // too), on every submit that reads an unfenced slot, `Redraw` included. Acquire
        // orders the read after the decoder's Blt or copy; release unblocks the ring slot.
        #[cfg(windows)]
        let keyed_mem: Vec<vk::DeviceMemory> = (lanes.iter().zip(plans))
            .filter_map(|((_, lane), plan)| {
                let import = match lane {
                    Lane::D3d11(_, f) => Some(*f),
                    _ => None,
                };
                (import.or(plan.slot.map(|(f, _, _)| f)))
                    .filter(|f| f.fences.is_none())
                    .map(|f| f.memory)
            })
            .collect();
        #[cfg(windows)]
        let keyed_keys = vec![0u64; keyed_mem.len()];
        #[cfg(windows)]
        let keyed_timeouts = vec![2000u32; keyed_mem.len()];
        #[cfg(windows)]
        let mut keyed_info;
        #[cfg(windows)]
        if !keyed_mem.is_empty() && !self.knobs.d3d11_no_mutex {
            keyed_info = vk::Win32KeyedMutexAcquireReleaseInfoKHR::default()
                .acquire_syncs(&keyed_mem)
                .acquire_keys(&keyed_keys)
                .acquire_timeouts(&keyed_timeouts)
                .release_syncs(&keyed_mem)
                .release_keys(&keyed_keys);
            submit = submit.push_next(&mut keyed_info);
        }
        let submit_started = std::time::Instant::now();
        let submitted = {
            // Queue external sync vs the pump's decode submits (`queue_lock`).
            let _q = self.queue_lock.guard();
            // SAFETY: the caller's contract covers the command buffer, fence and image; the
            // arrays and chained structs above are locals that outlive the call, and
            // `queue` is held under `queue_lock`.
            unsafe { self.device.queue_submit(self.queue, &[submit], self.fence) }
        };
        self.last_submit_us = submit_started.elapsed().as_micros() as u32;
        submitted?;
        // In the queue: each stream's next decode submit may follow.
        #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
        for (_, lane) in lanes {
            if let Lane::Pyro(f) = lane {
                f.present.end(f.turn);
            }
        }
        self.state.on_submit();
        // A real frame from any other lane ends a side's D3D11 picture; `Redraw` keeps it.
        #[cfg(windows)]
        for plan in plans {
            self.sides[plan.at].retained_slot = plan.slot;
        }
        #[cfg(not(windows))]
        let _ = plans;
        Ok(())
    }

    /// A fenced D3D11 slot's `written` wait and `read` signal, as (semaphore, value), for side
    /// `at`'s new frame or a `Redraw` of its parked one ([`crate::d3d11::next_read`]). `None`
    /// for any other frame.
    fn ring_fence(
        &mut self,
        at: usize,
        lane: &Lane,
        plan: &FramePlan,
    ) -> Option<[(vk::Semaphore, u64); 2]> {
        #[cfg(windows)]
        if let Some(hw) = self.hw_win.as_mut() {
            let mut fresh;
            let (pair, slot) = match (lane, plan.slot) {
                (Lane::D3d11(d, f), _) => {
                    let (Some(fence), Some(pair)) = (&d.fence, f.fences) else {
                        return None;
                    };
                    fresh = crate::d3d11::SlotReads {
                        written: fence.written,
                        read: 0,
                    };
                    (pair, &mut fresh)
                }
                (Lane::Redraw, Some((f, _, _))) => {
                    let (Some(pair), Some(parked)) = (f.fences, self.sides[at].parked.as_mut())
                    else {
                        return None;
                    };
                    (pair, &mut parked.reads)
                }
                _ => return None,
            };
            let (written, read) = crate::d3d11::next_read(&mut hw.reads, slot);
            return Some([(pair.written, written), (pair.read, read)]);
        }
        let _ = (at, lane, plan);
        None
    }

    /// Park side `at`'s submitted hardware frame, with the `planes` its CSC pass sampled,
    /// until the fence proves its reads done (next present's wait, or Drop). A D3D11 slot
    /// stays in the import cache; a fenced one stays parked in the side for `Redraw` until a
    /// later frame's submit, and goes back at `read`, the value this submit signals for it. A
    /// `Redraw` keeps the parked frame: it read it again. Only after a submit that succeeded.
    fn park(&mut self, at: usize, lane: Lane, planes: Option<DirectLast>, read: Option<u64>) {
        if matches!(lane, Lane::Redraw) {
            return;
        }
        let side = &mut self.sides[at];
        // This submit waited the last one's fence before recording and does not read the
        // parked slot (the ring never hands out a held one): it goes back now.
        #[cfg(windows)]
        if let Some(parked) = side.parked.take() {
            parked.release();
        }
        let frame = match lane {
            #[cfg(target_os = "linux")]
            Lane::Dmabuf(f) => Some(Retired::Dmabuf(f)),
            // Submit enqueued `value + 1` — `mark_presented` so the decoder waits
            // that write-back. Failed submit never reaches here (no phantom signal).
            // Park until the fence; Drop sends the release token.
            Lane::Native(mut f) => {
                f.guard.mark_presented();
                Some(Retired::NativeVk(f))
            }
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            Lane::Pyro(f) => Some(Retired::Pyro(f)),
            #[cfg(windows)]
            Lane::D3d11(d, _) => {
                if let (Some(fence), Some(hw)) = (d.fence, self.hw_win.as_ref()) {
                    side.parked = Some(crate::d3d11::Parked {
                        guard: fence.guard,
                        reads: crate::d3d11::SlotReads {
                            written: fence.written,
                            read: read.unwrap_or(hw.reads),
                        },
                    });
                }
                None
            }
            _ => None,
        };
        #[cfg(not(windows))]
        let _ = read;
        side.park(frame, planes);
    }

    /// Present image `index` under the next present id, asking for a timing stamp while the
    /// swapchain's result queue has room. `Stale`: the swapchain was out of date, or its
    /// stamp queue full, and is recreated.
    ///
    /// # Safety
    /// This present's submit signals `render_sems[index]`.
    unsafe fn queue_present(
        &mut self,
        window: &sdl3::video::Window,
        index: u32,
        redraw: bool,
    ) -> Result<Presented> {
        let swapchains = [self.targets.swapchain];
        let indices = [index];
        let present_sems = [self.targets.render_sems[index as usize]];
        // Monotonic present id for `PresentTimer`'s `vkWaitForPresentKHR`.
        let ids = [self.glass.next_id()];
        let mut pid_info = vk::PresentIdKHR::default().present_ids(&ids);
        let mut pid2_info = super::setup::present_wait2::PresentId2::new(&ids);
        let ask = self.glass.ask();
        let asked = ask.is_some();
        let timing_info = ask.unwrap_or_else(|| super::timing_ext::TimingInfo::stamps(0, 0));
        let timings_info = super::timing_ext::TimingsInfo::new(&timing_info);
        let mut present_info = vk::PresentInfoKHR::default()
            .wait_semaphores(&present_sems)
            .swapchains(&swapchains)
            .image_indices(&indices);
        // The id names the `done_sem` value either way; only present-wait carries it
        // to the driver, in the struct of the generation the waiter runs on.
        self.glass.take_id(redraw);
        if self.glass.id2() {
            // Hand-rolled structs: the chain is empty here, so they are the whole chain.
            if asked {
                pid2_info.p_next = (&timings_info) as *const _ as *const std::ffi::c_void;
            }
            present_info.p_next = (&pid2_info) as *const _ as *const std::ffi::c_void;
        } else if self.glass.has_waiter() {
            present_info = present_info.push_next(&mut pid_info);
        }
        let present_started = std::time::Instant::now();
        // Same queue external-sync as the submit. Scoped tightly: OUT_OF_DATE
        // re-enters the lock via the rebuild's queue drain. The swapchain
        // guard comes first, so a waiter slice never holds off decode submits.
        let present_res = {
            let _swapchain = self.glass.swapchain_guard();
            let _q = self.queue_lock.guard();
            // SAFETY: the caller's contract has the submit signal the waited semaphore; the
            // chained structs are locals that outlive the call, and `queue` is held under
            // `queue_lock`.
            unsafe { self.swap_d.queue_present(self.queue, &present_info) }
        };
        self.last_present_us = present_started.elapsed().as_micros() as u32;
        match present_res {
            Ok(_) => {
                self.glass.sent(self.targets.swapchain, asked);
                Ok(Presented::Shown)
            }
            // The driver counted its result queue differently: stop asking, and take
            // a swapchain whose queue is empty.
            Err(super::timing_ext::QUEUE_FULL) => {
                tracing::warn!("present stamp queue full; presenting without stamps");
                // The waiter polls while stamps are outstanding: forget them, or it asks a
                // swapchain made without the timing flag.
                self.glass.queue_full();
                self.reconfigure(Input::QueueFull, window)
                    .context(PresentError::Window)?;
                Ok(Presented::Stale)
            }
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR)
            | Err(vk::Result::ERROR_FULL_SCREEN_EXCLUSIVE_MODE_LOST_EXT) => {
                self.reconfigure(Input::OutOfDate, window)
                    .context(PresentError::Window)?;
                Ok(Presented::Stale)
            }
            Err(e) => Err(e)
                .context("vkQueuePresentKHR")
                .context(PresentError::Window),
        }
    }

    /// Import or view the planes of side `at`'s frame. Runs before acquire, so a rejected
    /// import fails before this present consumes the acquire semaphore.
    fn import<'a>(&mut self, at: usize, input: FrameInput<'a>) -> Result<Lane<'a>> {
        Ok(match input {
            FrameInput::Redraw => Lane::Redraw,
            FrameInput::Cpu(f) => Lane::Cpu(f),
            #[cfg(target_os = "linux")]
            FrameInput::Dmabuf(d) => {
                let hw = self
                    .hw
                    .as_mut()
                    .context("hardware frame without dmabuf support")?;
                Lane::Dmabuf(dmabuf::get_or_import(
                    &self.instance,
                    self.pdev,
                    &self.device,
                    &hw.ext_mem_fd,
                    &mut hw.modifier_cache,
                    &mut self.sides[at].imports,
                    hw.sync.as_mut(),
                    d,
                    self.knobs.hw_fault,
                )?)
            }
            #[cfg(windows)]
            FrameInput::D3d11(d) => {
                let hw = self
                    .hw_win
                    .as_ref()
                    .context("D3D11 frame without win32 import support")?;
                let d = crate::d3d11::shared_slot(d)?;
                let started = std::time::Instant::now();
                let imported = self.sides[at].imports.get_or_import(
                    &self.device,
                    &hw.ext_mem_win32,
                    hw.ext_sem_win32.as_ref(),
                    &d,
                    self.knobs.hw_fault,
                )?;
                self.sides[at].import_us = started.elapsed().as_micros() as u32;
                Lane::D3d11(d, imported)
            }
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            FrameInput::PyroWave(f) => Lane::Pyro(f),
            // Same device; the decoder already made the views, so no import and no view
            // create. Only the conversion pipe can fail here, and here is before acquire.
            FrameInput::NativeVk(f) => {
                if f.ycbcr_view != 0 {
                    self.ensure_csc_ycbcr(vk::Format::from_raw(f.vk_format.0))?;
                }
                Lane::Native(f)
            }
        })
    }

    /// Size side `at`'s video image for this frame and point the side's CSC sets at its
    /// planes. Only after the fence wait, which leaves the descriptor sets idle. Returns the
    /// staged software planes' buffer offsets.
    fn bind(&mut self, at: usize, lane: &Lane) -> Result<Option<[usize; 3]>> {
        if let Some((width, height)) = lane.video_size() {
            self.ensure_video_image(at, width, height)?;
        }
        let set = self.sides[at].set;
        match lane {
            Lane::Redraw => {}
            Lane::Cpu(f) => {
                let offsets = self.stage_frame(at, f)?;
                let views = (self.sides[at].cpu_planes.as_ref())
                    .context("software frame without plane images")?
                    .views;
                self.csc_planar.bind_planes_planar(
                    &self.device,
                    set,
                    views,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                );
                return Ok(Some(offsets));
            }
            #[cfg(target_os = "linux")]
            Lane::Dmabuf(f) => self
                .csc
                .bind_planes(&self.device, set, f.luma_view, f.chroma_view),
            // A planar D3D11 slot goes through the CSC pass into the video image, like the
            // native lane; an RGB slot needs no video image.
            #[cfg(windows)]
            Lane::D3d11(_, imported) => {
                if let Some(planes) = imported.planes {
                    self.csc
                        .bind_planes(&self.device, set, planes[0], planes[1]);
                }
            }
            Lane::Native(f) => {
                // UV-scale crop is origin-only; a nonzero origin would show the wrong window.
                if f.crop_x != 0 || f.crop_y != 0 {
                    use std::sync::atomic::{AtomicBool, Ordering};
                    static WARNED: AtomicBool = AtomicBool::new(false);
                    if !WARNED.swap(true, Ordering::Relaxed) {
                        tracing::warn!(
                            crop_x = f.crop_x,
                            crop_y = f.crop_y,
                            "native frame carries a non-origin conformance crop — the UV \
                             scale only handles origin crops; picture offset expected"
                        );
                    }
                }
                // Decoder-owned views.
                if f.ycbcr_view != 0 {
                    let format = vk::Format::from_raw(f.vk_format.0);
                    let view = vk::ImageView::from_raw(f.ycbcr_view);
                    let pass = self.ycbcr_pass(format).context("find the Y'CbCr pass")?;
                    pass.bind_ycbcr(&self.device, set, view);
                    self.sides[at].ycbcr_format = format;
                } else {
                    self.csc.bind_planes(
                        &self.device,
                        set,
                        vk::ImageView::from_raw(f.plane_views[0]),
                        vk::ImageView::from_raw(f.plane_views[1]),
                    );
                }
            }
            // Decode leaves planes in GENERAL; CPU uploads arrive in SHADER_READ_ONLY_OPTIMAL.
            #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
            Lane::Pyro(f) => self.csc_planar.bind_planes_planar(
                &self.device,
                set,
                f.views.map(vk::ImageView::from_raw),
                vk::ImageLayout::GENERAL,
            ),
        }
        Ok(None)
    }

    /// Build the conversion pass for `format` on the first picture that needs it. It stays
    /// for the presenter's life, so sides of two formats each keep theirs; a decoder emits a
    /// handful of formats. `import` calls this: a failure there spends no acquire.
    fn ensure_csc_ycbcr(&mut self, format: vk::Format) -> Result<()> {
        if self.ycbcr_pass(format).is_some() {
            return Ok(());
        }
        // SAFETY: `pdev` is one of `instance`'s physical devices.
        let conversion = unsafe {
            pf_vkdecode::caps::device_ycbcr_conversion(&self.instance, self.pdev, format)
        }
        .with_context(|| format!("find a Y'CbCr conversion for {format:?}"))?;
        let descriptors = ycbcr_descriptors(&self.instance, self.pdev, format)?;
        let pass = CscPass::new_ycbcr(&self.device, super::VIDEO_FORMAT, &conversion, descriptors)?;
        self.csc_ycbcr.push((format, pass));
        Ok(())
    }

    /// The conversion pass built for `format`.
    fn ycbcr_pass(&self, format: vk::Format) -> Option<&CscPass> {
        let mut passes = self.csc_ycbcr.iter();
        passes.find(|(f, _)| *f == format).map(|(_, pass)| pass)
    }

    /// YCbCr→RGBA CSC: a fullscreen triangle with the CICP push-constant rows, drawn where
    /// `target` says. `pipe` is the pass that matches the bound views, and side `at` binds its
    /// descriptor set of it; a Y'CbCr picture takes the pass of the side's last bound format.
    /// `uv_scale` is picture/surface per axis: `[1.0, 1.0]` unless the bound planes are a
    /// decode pool larger than the picture (see the shader's `params.zw`).
    ///
    /// # Safety
    /// `self.cmd_buf` must be recording; side `at`'s descriptor set of the pass must point at
    /// live plane views.
    #[allow(clippy::too_many_arguments)]
    unsafe fn record_csc(
        &self,
        pipe: CscPipe,
        target: CscTarget,
        at: usize,
        uv_scale: [f32; 2],
        color: pf_client_core::video::ColorDesc,
        depth: u8,
        msb_packed: bool,
    ) {
        let csc = match pipe {
            CscPipe::Nv12 => &self.csc,
            CscPipe::Planar => &self.csc_planar,
            CscPipe::Ycbcr => match self.ycbcr_pass(self.sides[at].ycbcr_format) {
                Some(pass) => pass,
                None => return,
            },
        };
        let set = self.sides[at].set;
        let full = |extent: vk::Extent2D| vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent,
        };
        let (render_pass, pipeline, framebuffer, area, rect) = match target {
            CscTarget::Video {
                framebuffer,
                extent,
            } => (
                csc.pass.render_pass,
                csc.pass.pipeline,
                framebuffer,
                full(extent),
                full(extent),
            ),
            CscTarget::Direct {
                framebuffer,
                surface,
                rect,
                clear,
            } => (
                if clear {
                    self.direct.clear
                } else {
                    self.direct.keep
                },
                if pipe == CscPipe::Planar {
                    self.direct.planar
                } else {
                    self.direct.nv12
                },
                framebuffer,
                if clear { full(surface) } else { rect },
                rect,
            ),
        };
        let clear_values = [vk::ClearValue {
            color: vk::ClearColorValue {
                float32: [0.0, 0.0, 0.0, 1.0],
            },
        }];
        // SAFETY: `cmd_buf` is recording (`# Safety` on this fn). Pipelines, layouts, and
        // desc_sets are owned here; plane views were bound this present or the last real one.
        unsafe {
            self.device.cmd_begin_render_pass(
                self.cmd_buf,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(render_pass)
                    .framebuffer(framebuffer)
                    .render_area(area)
                    .clear_values(&clear_values),
                vk::SubpassContents::INLINE,
            );
            self.device
                .cmd_bind_pipeline(self.cmd_buf, vk::PipelineBindPoint::GRAPHICS, pipeline);
            self.device.cmd_set_viewport(
                self.cmd_buf,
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
            self.device.cmd_set_scissor(self.cmd_buf, 0, &[rect]);
            self.device.cmd_bind_descriptor_sets(
                self.cmd_buf,
                vk::PipelineBindPoint::GRAPHICS,
                csc.pass.pipeline_layout,
                0,
                &[csc.sets[set]],
                &[],
            );
            let rows = csc_rows(color, depth, msb_packed);
            // Mode 1 = PQ→SDR tonemap (PQ stream, no HDR10 surface); mode 0
            // passes the transfer through (SDR, or PQ onto the HDR10 swapchain).
            let mode = if color.is_pq() && !self.hdr_active {
                1.0f32
            } else {
                0.0
            };
            let mut pc = [0f32; 16];
            pc[..12].copy_from_slice(rows.as_flattened());
            pc[12] = mode;
            pc[13] = self.knobs.tonemap_peak.unwrap_or(4.9);
            pc[14] = uv_scale[0];
            pc[15] = uv_scale[1];
            let words = pc.map(f32::to_ne_bytes);
            let bytes = words.as_flattened();
            self.device.cmd_push_constants(
                self.cmd_buf,
                csc.pass.pipeline_layout,
                vk::ShaderStageFlags::FRAGMENT,
                0,
                bytes,
            );
            self.device.cmd_draw(self.cmd_buf, 3, 1, 0, 0);
            self.device.cmd_end_render_pass(self.cmd_buf);
        }
    }
}

/// Every side's input out of `pics`, with `Redraw` left in its place.
fn take_inputs<'a>(pics: &mut [SidePicture<'a>]) -> Vec<FrameInput<'a>> {
    (pics.iter_mut())
        .map(|p| std::mem::replace(&mut p.input, FrameInput::Redraw))
        .collect()
}

/// CSC `(bit depth, MSB-packed)` for a decoded picture's `VkFormat`, or `None`.
///
/// Stream property, not codec: the frame carries [`NativeVkFrame::vk_format`].
/// 8-bit two-plane → depth 8, unpacked. 10-bit two-plane `3PACK16` → depth 10,
/// MSB-packed (10 bits in the MSBs of 16): a UNORM16 sample reads
/// `code·64/65535`; `csc_rows` applies `65535/65472`. 8-bit math on those
/// expands range and the PQ curve wrong.
///
/// Chroma subsampling is not here. The shader samples both planes in
/// normalized coordinates and disables quarter-texel 4:2:0 siting when chroma
/// is full width. Pinned by the table test below.
fn csc_depth_packing(raw: RawVkFormat) -> Option<(u8, bool)> {
    [
        (vk::Format::G8_B8R8_2PLANE_420_UNORM, (8, false)),
        (vk::Format::G8_B8R8_2PLANE_444_UNORM, (8, false)),
        (
            vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16,
            (10, true),
        ),
        (
            vk::Format::G10X6_B10X6R10X6_2PLANE_444_UNORM_3PACK16,
            (10, true),
        ),
    ]
    .into_iter()
    .find_map(|(f, dp)| (f.as_raw() == raw.0).then_some(dp))
}

/// [`csc_depth_packing`] plus 8-bit fallback. pf-vkdecode refuses an unmapped
/// picture format before a session exists; unreachable is not impossible, so
/// warn once per format.
///
/// Per format, not once per process: a session can renegotiate mid-stream, and
/// a single latch would silence a later different unmapped format.
fn csc_depth_packing_or_8bit(raw: RawVkFormat) -> (u8, bool) {
    csc_depth_packing(raw).unwrap_or_else(|| {
        use std::sync::Mutex;
        static WARNED: Mutex<Vec<RawVkFormat>> = Mutex::new(Vec::new());
        let mut seen = WARNED.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.contains(&raw) {
            seen.push(raw);
            tracing::warn!(
                vk_format = raw.0,
                "decoded picture in a format the CSC pass has no depth mapping for — \
                 rendering it as 8-bit, which is wrong if it is not"
            );
        }
        (8, false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The loop reads the marker under whatever context is added on the way up.
    #[test]
    fn a_window_error_keeps_its_class_through_the_chain() {
        let tagged = Err::<(), _>(vk::Result::ERROR_SURFACE_LOST_KHR)
            .context("vkAcquireNextImageKHR")
            .context(PresentError::Window)
            .context("hardware present");
        assert!(PresentError::is_window(&tagged.unwrap_err()));
        let lane = Err::<(), _>(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY).context("import");
        assert!(!PresentError::is_window(&lane.unwrap_err()));
    }

    /// 8-bit math on a 10-bit `3PACK16` picture expands range and the PQ curve wrong.
    #[test]
    fn csc_depth_and_packing_follow_the_pictures_format() {
        let d = |fmt: vk::Format| csc_depth_packing(RawVkFormat(fmt.as_raw()));
        assert_eq!(d(vk::Format::G8_B8R8_2PLANE_420_UNORM), Some((8, false)));
        assert_eq!(d(vk::Format::G8_B8R8_2PLANE_444_UNORM), Some((8, false)));
        // 10-bit, MSB-packed into 16. The packing flag recovers `code/1023` from
        // a UNORM16 sample.
        assert_eq!(
            d(vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16),
            Some((10, true))
        );
        assert_eq!(
            d(vk::Format::G10X6_B10X6R10X6_2PLANE_444_UNORM_3PACK16),
            Some((10, true))
        );
        // Formats the two-binding CSC pass cannot sample (3-plane 4:4:4, 16-bit)
        // have no mapping, not a plausible default.
        assert_eq!(d(vk::Format::G8_B8_R8_3PLANE_444_UNORM), None);
        assert_eq!(d(vk::Format::G16_B16R16_2PLANE_444_UNORM), None);
        assert_eq!(csc_depth_packing(RawVkFormat(0)), None);
        assert_eq!(csc_depth_packing(RawVkFormat(-1)), None);
        // Fallback is 8-bit, not a panic: a wrong picture beats a dead session.
        assert_eq!(csc_depth_packing_or_8bit(RawVkFormat(0)), (8, false));
    }

    /// Pins this table against [`pf_client_core::video::native_picture_formats`]
    /// (forwards `pf_vkdecode::OUTPUT_FORMATS`). A new decoder format would
    /// otherwise hit the 8-bit fallback while the table test above stayed green.
    /// No converse: pf-vkdecode need not produce every format CSC can sample.
    #[test]
    fn every_format_the_native_decoder_can_deliver_has_colour_math_here() {
        let produced = pf_client_core::video::native_picture_formats();
        assert!(!produced.is_empty(), "the vocabulary must not be empty");
        for raw in produced {
            assert!(
                csc_depth_packing(raw).is_some(),
                "pf-vkdecode delivers vk_format {} and the CSC pass has no depth \
                 mapping for it — it would render as 8-bit",
                raw.0
            );
        }
    }

    /// What a present records that touches an image, in order, through a device whose commands
    /// note themselves here first.
    #[cfg(target_os = "linux")]
    mod recorded {
        use super::*;
        use std::sync::{Mutex, OnceLock};

        static REAL: OnceLock<ash::DeviceFnV1_0> = OnceLock::new();
        static SEEN: Mutex<Vec<&str>> = Mutex::new(Vec::new());

        /// `$field`, noted as `$name` and passed on.
        macro_rules! noted {
            ($fns:ident.$field:ident as $name:literal, $($arg:ident: $ty:ty),+ => $ret:ty) => {{
                // panic-in-extern-ok: a test shim; an abort here fails the test.
                unsafe extern "system" fn note($($arg: $ty),+) -> $ret {
                    SEEN.lock().unwrap().push($name);
                    // SAFETY: the caller's own arguments, to the entry point it named.
                    unsafe { (REAL.get().unwrap().$field)($($arg),+) }
                }
                $fns.$field = note;
            }};
        }

        /// `device` with the commands that write an image noted.
        pub fn noting(device: &ash::Device) -> ash::Device {
            let mut fns = REAL.get_or_init(|| device.fp_v1_0().clone()).clone();
            type Layout = vk::ImageLayout;
            noted!(fns.cmd_begin_render_pass as "pass", cmd: vk::CommandBuffer,
                info: *const vk::RenderPassBeginInfo<'_>, contents: vk::SubpassContents => ());
            noted!(fns.cmd_copy_image as "copy", cmd: vk::CommandBuffer, src: vk::Image,
                from: Layout, dst: vk::Image, to: Layout, n: u32, r: *const vk::ImageCopy => ());
            noted!(fns.cmd_blit_image as "blit", cmd: vk::CommandBuffer, src: vk::Image,
                from: Layout, dst: vk::Image, to: Layout, n: u32, r: *const vk::ImageBlit,
                filter: vk::Filter => ());
            noted!(fns.cmd_clear_color_image as "clear", cmd: vk::CommandBuffer, image: vk::Image,
                layout: Layout, value: *const vk::ClearColorValue, n: u32,
                r: *const vk::ImageSubresourceRange => ());
            noted!(fns.create_image as "allocate", device: vk::Device,
                info: *const vk::ImageCreateInfo<'_>,
                alloc: *const vk::AllocationCallbacks<'_>, image: *mut vk::Image
                => vk::Result);
            ash::Device::from_parts_1_3(
                device.handle(),
                fns,
                device.fp_v1_1().clone(),
                device.fp_v1_2().clone(),
                device.fp_v1_3().clone(),
            )
        }

        pub fn take() -> Vec<&'static str> {
            std::mem::take(&mut SEEN.lock().unwrap())
        }
    }

    /// Each window size, SDR, HDR and SDR again: a present without the overlay records the same
    /// on both, the overlay adds its pass, and only HDR adds a copy of the video under it. No
    /// present makes an image. Needs an ICD with headless surfaces; lavapipe does.
    /// `cargo test -p pf-presenter --lib overlay_adds -- --ignored`.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs a Vulkan device with headless surfaces"]
    fn the_overlay_adds_one_pass_and_on_hdr_one_copy() {
        use pf_client_core::video::ColorDesc;
        use punktfunk_core::reanchor::LocalRecovery;

        sdl3::hint::set("SDL_VIDEO_DRIVER", "offscreen");
        let sdl = sdl3::init().expect("SDL");
        let video = sdl.video().expect("SDL's offscreen driver");
        let mut window = (video.window("overlay", 640, 360).vulkan().resizable())
            .build()
            .expect("window");
        let exts = window.vulkan_instance_extensions().expect("extensions");
        let knobs = crate::knobs::read();
        let pref = super::super::PresentPref::default();
        let mut p = Presenter::new(&window, &exts, pref, &knobs, false).expect("presenter");
        // A headless surface offers no HDR10 colour space. The presenter's HDR mode takes its
        // formats from here, so it runs whole on the surface's own.
        p.hdr10_format = Some(p.targets.format);
        p.device = recorded::noting(&p.device);

        // A console image the size of the first window, idle in SHADER_READ_ONLY_OPTIMAL.
        let size = vk::Extent2D {
            width: 640,
            height: 360,
        };
        let format = vk::Format::R8G8B8A8_UNORM;
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(size.into())
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .usage(vk::ImageUsageFlags::SAMPLED);
        let local = vk::MemoryPropertyFlags::DEVICE_LOCAL;
        let console = image_with_memory(&p.device, &p.mem_props, &info, local).expect("console");
        p.wait_fence().expect("idle");
        // SAFETY: test harness; the fence wait left `cmd_buf` idle, and the queue is drained
        // before the presenter records it again.
        unsafe {
            let begin = vk::CommandBufferBeginInfo::default();
            p.device.begin_command_buffer(p.cmd_buf, &begin).unwrap();
            let read = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
            let undefined = vk::ImageLayout::UNDEFINED;
            barrier(&p.device, p.cmd_buf, console.0, undefined, read);
            p.device.end_command_buffer(p.cmd_buf).unwrap();
            let cmds = [p.cmd_buf];
            let submit = vk::SubmitInfo::default().command_buffers(&cmds);
            (p.device.queue_submit(p.queue, &[submit], vk::Fence::null())).unwrap();
            p.device.queue_wait_idle(p.queue).unwrap();
        }
        let rect = |x, y, width, height| vk::Rect2D {
            offset: vk::Offset2D { x, y },
            extent: vk::Extent2D { width, height },
        };
        let overlay = OverlayFrame {
            image: console.0,
            view: console.2,
            format,
            width: size.width,
            height: size.height,
            rects: Some([rect(8, 8, 90, 30), rect(500, 300, 100, 40)].into()),
        };

        let grey = vec![120u8; 640 * 360];
        let frame = |transfer, primaries, matrix| {
            let color = ColorDesc {
                primaries,
                transfer,
                matrix,
                full_range: false,
            };
            let planes = [&grey[..], &grey[..], &grey[..]];
            let recovery = LocalRecovery::NONE;
            CpuPlanarFrame::from_i420(640, 360, planes, [640, 320, 320], color, true, recovery)
                .expect("frame")
        };
        let (sdr, hdr) = (frame(1, 1, 1), frame(16, 9, 9));

        let show = |p: &mut Presenter, window: &sdl3::video::Window, frame, overlay| {
            recorded::take();
            for _ in 0..200 {
                let mut pics = [SidePicture::whole(FrameInput::Cpu(frame))];
                match p.present(window, &mut pics, overlay).expect("present") {
                    Presented::Shown => return recorded::take(),
                    _ => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            }
            panic!("no present in 200 tries");
        };
        for (w, h) in [(640, 360), (960, 540), (900, 700), (640, 360)] {
            window.set_size(w, h).expect("resize");
            p.recreate_swapchain(&window).expect("recreate");
            let extent = p.targets.extent;
            assert_eq!((extent.width, extent.height), (w, h));
            let mut without = Vec::new();
            for (frame, on) in [(&sdr, false), (&hdr, true), (&sdr, false)] {
                // The mode follows the frame, and each path's images are made with it.
                show(&mut p, &window, frame, None);
                assert_eq!(p.hdr_active, on);
                let hidden = show(&mut p, &window, frame, None);
                let shown = show(&mut p, &window, frame, Some(&overlay));
                println!("{w}x{h}, HDR {on}: hidden {hidden:?}, shown {shown:?}");
                let added: &[&str] = if on { &["copy", "pass"] } else { &["pass"] };
                assert_eq!(shown, [&hidden[..], added].concat());
                assert_eq!(show(&mut p, &window, frame, None), hidden);
                without.push(hidden);
            }
            assert_eq!(
                without[1], without[0],
                "HDR costs a frame without the overlay nothing"
            );
            assert_eq!(without[2], without[0]);
        }
        // SAFETY: test harness; the presents above are done with the console image.
        unsafe { p.device.device_wait_idle().unwrap() };
        destroy_image_with_memory(&p.device, console);
    }
}
