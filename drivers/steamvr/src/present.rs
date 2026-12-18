//! Direct mode: SteamVR's compositor hands each finished frame to the driver as layers in shared
//! textures, and the driver blends them, both eyes side by side, into a buffer the host lent.
//!
//! `Present` has 5 ms before the compositor gives up on it, so it only records the copy. A
//! submit thread submits it; it waits for SteamVR's per-texture semaphores on the GPU queue. A
//! completion thread waits for the copy's fence, then tells the host the buffer is ready, unless
//! a texture got a new write submitted meanwhile. `PostPresent` holds until that fence too,
//! bounded, because SteamVR may write the next frame once it returns; then it sleeps to the next
//! virtual vsync. Every Vulkan object a submitted copy reads is held by its job until the fence
//! signals, so a destroyed texture set or a replaced pool goes away only after the GPU is done
//! with it.

use crate::ffi::{self, LayerEye, SwapDesc, SwapSet};
use crate::gpu::{Gpu, FORMATS};
use crate::link::{Events, Shared};
use crate::sync::State;
use ash::vk;
use pf_vr_proto::msg::{range, semaphore, Pool};
use pf_vr_proto::pose::Pose;
use std::collections::HashMap;
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The compositor's limit for `Present`: past it, it logs `WaitForAcquire timed out` and its frame
/// rate falls.
pub const PRESENT_BUDGET: Duration = Duration::from_millis(5);
/// The longest `PostPresent` holds for the copy, two frames at 120 Hz less a margin.
const HOLD: Duration = Duration::from_millis(15);
/// Copies in flight. `PostPresent` holds for each, so a second is busy only after a hold timed out.
const SLOTS: usize = 3;
/// Layers per frame: the scene and six overlays fill the shader's 128 bytes of push constants.
pub const MAX_LAYERS: usize = 7;
/// A semaphore value this far past the semaphore's counter is not a write SteamVR submitted; the
/// copy does not wait for it, which would stall the queue.
const MAX_AHEAD: u64 = 16;
/// How often the completion thread logs the frame counts.
const REPORT_EVERY: Duration = Duration::from_secs(10);
/// The refresh before a session names one.
const FALLBACK_HZ: f64 = 90.0;
/// Looks for a texture's semaphore before it goes without one: a second of frames at 90 Hz.
/// SteamVR associates one with the game's first write into the texture.
const RESOLVE_TRIES: u32 = 90;

/// The swap texture formats the compositor and games use, and whether a format's bytes are sRGB
/// codes the sampler does not decode. A format outside this list gets no texture set.
const TEXTURE_FORMATS: [(vk::Format, bool); 6] = [
    (vk::Format::R8G8B8A8_UNORM, true),
    (vk::Format::B8G8R8A8_UNORM, true),
    (vk::Format::R8G8B8A8_SRGB, false),
    (vk::Format::B8G8R8A8_SRGB, false),
    (vk::Format::R16G16B16A16_SFLOAT, false),
    (vk::Format::A2B10G10R10_UNORM_PACK32, false),
];

/// One shared texture of a swap set, imported.
struct Texture {
    gpu: Arc<Gpu>,
    handle: u64,
    pid: u32,
    /// The handles of its set, in order.
    set: [u64; 3],
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    srgb_codes: bool,
    wait: Mutex<Wait>,
}

/// What ends SteamVR's writes into a texture, as far as the resolver thread got.
enum Wait {
    /// Not found yet: frames reading the texture are dropped meanwhile.
    Unknown {
        asked: bool,
        tries: u32,
    },
    Found(Arc<Semaphore>),
    /// None after [`RESOLVE_TRIES`], or not importable: frames do without it.
    Missing,
}

impl Default for Wait {
    fn default() -> Wait {
        Wait::Unknown {
            asked: false,
            tries: 0,
        }
    }
}

/// A texture's semaphore, for one frame.
enum Status {
    Wait(vk::Semaphore, u64, Arc<Semaphore>),
    NoWait,
    Pending,
}

struct Semaphore {
    gpu: Arc<Gpu>,
    raw: vk::Semaphore,
    handle: u64,
    state: State,
}

/// The lent pool, imported as colour attachments.
struct Targets {
    gpu: Arc<Gpu>,
    generation: u32,
    fourcc: u32,
    width: u32,
    height: u32,
    buffers: Vec<(vk::Image, vk::DeviceMemory, vk::ImageView)>,
}

struct Slot {
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    set: vk::DescriptorSet,
    busy: AtomicBool,
    /// `PostPresent` gave up on this copy: SteamVR may have written into its textures since. Only
    /// read for a copy with a texture that has no semaphore.
    suspect: AtomicBool,
}

/// One recorded copy, through the submit and completion threads.
struct Job {
    slot: Arc<Slot>,
    generation: u32,
    index: u32,
    frame: u64,
    pose: Pose,
    target_ns: u64,
    range: u32,
    /// Each semaphore and the value the copy waits for, for the submit.
    waits: Vec<(vk::Semaphore, u64)>,
    /// The same, held, when every texture had one; `None` when a texture had none.
    waited: Option<Vec<(Arc<Semaphore>, u64)>>,
    /// The submit thread submitted the copy: its fence will signal.
    submitted: bool,
    _held: (Arc<Targets>, Vec<Arc<Texture>>),
}

impl Job {
    /// The copy read only what it waited for: no texture had a write submitted since. A write
    /// submitted later runs after the copy, which had finished.
    fn clean(&self) -> bool {
        match &self.waited {
            Some(w) => w.iter().all(|(s, v)| s.state.value() == *v),
            None => !self.slot.suspect.load(Ordering::Relaxed),
        }
    }
}

#[derive(Default)]
struct Submitted {
    layers: Vec<[LayerEye; 2]>,
    target_ns: u64,
    pose: Pose,
}

struct Ring {
    pool: vk::CommandPool,
    descriptors: vk::DescriptorPool,
    slots: Vec<Arc<Slot>>,
    next: usize,
}

/// Counts for the log, beside the health the host gets.
#[derive(Default)]
struct Counts {
    presents: AtomicU64,
    worst_ns: AtomicU64,
    waited: AtomicU64,
    unwaited: AtomicU64,
    held_out: AtomicU64,
    overwritten: AtomicU64,
}

/// The blend's fixed objects.
struct Blend {
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    sampler: vk::Sampler,
    /// Per pool fourcc, the pipeline that writes it.
    pipelines: [(u32, vk::Pipeline); 2],
}

pub struct Frames {
    gpu: Arc<Gpu>,
    shared: Arc<Shared>,
    blend: Blend,
    textures: Mutex<HashMap<u64, Arc<Texture>>>,
    targets: Mutex<Option<Arc<Targets>>>,
    submitted: Mutex<Submitted>,
    ring: Mutex<Ring>,
    held: Mutex<Option<Arc<Slot>>>,
    vsync: Mutex<Option<Instant>>,
    frame: AtomicU64,
    counts: Arc<Counts>,
    missing_logged: AtomicBool,
    /// Recorded copies, to the submit thread, which hands each on to the completion thread.
    jobs: Mutex<Option<SyncSender<Job>>>,
    asks: Mutex<Option<Sender<Arc<Texture>>>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Frames {
    pub fn new(gpu: Arc<Gpu>, shared: Arc<Shared>) -> Result<Arc<Frames>, String> {
        // SAFETY: every object is made on the live device and destroyed in `Drop`, after the
        // completion thread ends and the device is idle.
        let (blend, ring) = unsafe { build(&gpu)? };
        let counts = Arc::new(Counts::default());
        let (tx, submits) = sync_channel(SLOTS);
        let (submitted, rx) = sync_channel(SLOTS);
        let (ask, asked) = channel();
        let threads = {
            let resolver_gpu = gpu.clone();
            let submit_gpu = gpu.clone();
            let submitter = std::thread::Builder::new()
                .name("pf-vr-submit".into())
                .spawn(move || submit(&submit_gpu, submits, submitted))
                .map_err(|e| format!("start the submit thread: {e}"))?;
            let (gpu, shared, counts) = (gpu.clone(), shared.clone(), counts.clone());
            let completion = std::thread::Builder::new()
                .name("pf-vr-complete".into())
                .spawn(move || complete(&gpu, &shared, &counts, rx))
                .map_err(|e| format!("start the completion thread: {e}"))?;
            let resolver = std::thread::Builder::new()
                .name("pf-vr-resolve".into())
                .spawn(move || resolve(&resolver_gpu, asked))
                .map_err(|e| format!("start the semaphore thread: {e}"))?;
            vec![submitter, completion, resolver]
        };
        Ok(Arc::new(Frames {
            gpu,
            shared,
            blend,
            textures: Mutex::default(),
            targets: Mutex::default(),
            submitted: Mutex::default(),
            ring: Mutex::new(ring),
            held: Mutex::default(),
            vsync: Mutex::default(),
            frame: AtomicU64::new(0),
            counts,
            missing_logged: AtomicBool::new(false),
            jobs: Mutex::new(Some(tx)),
            asks: Mutex::new(Some(ask)),
            threads: Mutex::new(threads),
        }))
    }

    pub fn create_set(&self, pid: u32, desc: &SwapDesc) -> SwapSet {
        let format = vk::Format::from_raw(desc.format as i32);
        let Some(&(_, srgb_codes)) = TEXTURE_FORMATS.iter().find(|(f, _)| *f == format) else {
            ffi::log(&format!("swap texture format {} refused", desc.format));
            return SwapSet::default();
        };
        let mut made = Vec::new();
        for _ in 0..3 {
            let usage = vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST;
            let Some(handle) = ffi::new_image(desc.format, desc.width, desc.height, usage.as_raw())
            else {
                break;
            };
            let fd = ffi::pf_shim_fd(handle);
            if fd < 0 {
                ffi::pf_shim_unref(handle);
                break;
            }
            // SAFETY: `pf_shim_fd` hands a fresh descriptor the caller owns.
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            // SAFETY: a fresh import on the live device; the result owns what it makes.
            match unsafe { import_texture(&self.gpu, fd, format, desc.width, desc.height) } {
                Ok((image, memory, view)) => made.push((handle, image, memory, view)),
                Err(e) => {
                    ffi::log(&format!("swap texture import: {e}"));
                    ffi::pf_shim_unref(handle);
                    ffi::pf_shim_unref(handle);
                    break;
                }
            }
        }
        let set = [0, 1, 2].map(|i| made.get(i).map_or(0, |m| m.0));
        let textures: Vec<_> = made
            .into_iter()
            .map(|(handle, image, memory, view)| {
                Arc::new(Texture {
                    gpu: self.gpu.clone(),
                    handle,
                    pid,
                    set,
                    image,
                    memory,
                    view,
                    srgb_codes,
                    wait: Mutex::default(),
                })
            })
            .collect();
        if textures.len() < 3 {
            return SwapSet::default();
        }
        let mut map = lock(&self.textures);
        for t in textures {
            map.insert(t.handle, t);
        }
        SwapSet {
            handles: set,
            flags: 0,
        }
    }

    /// Takes the set out of the map; its textures go when the last copy reading them ends, never
    /// under the map's lock: their release calls into vrserver.
    pub fn destroy_set(&self, handle: u64) {
        let mut map = lock(&self.textures);
        let set = map.get(&handle).map_or([0; 3], |t| t.set);
        let gone: Vec<_> = set.iter().filter_map(|h| map.remove(h)).collect();
        drop(map);
        drop(gone);
    }

    pub fn destroy_sets(&self, pid: u32) {
        let mut map = lock(&self.textures);
        let mut gone = Vec::new();
        map.retain(|_, t| {
            let keep = t.pid != pid;
            if !keep {
                gone.push(t.clone());
            }
            keep
        });
        drop(map);
        drop(gone);
    }

    pub fn next_index(&self, handle: u64) -> u32 {
        let map = lock(&self.textures);
        let at = map
            .get(&handle)
            .and_then(|t| t.set.iter().position(|&h| h == handle));
        at.map_or(0, |i| (i as u32 + 1) % 3)
    }

    pub fn submit_layer(&self, eyes: &[LayerEye; 2]) {
        let mut s = lock(&self.submitted);
        if s.layers.is_empty() {
            let ahead = (f64::from(eyes[0].prediction_s) * 1e9).clamp(0.0, 1e9) as u64;
            s.target_ns = pf_vr_proto::monotonic_ns() + ahead;
            s.pose = pose_of(&eyes[0].pose);
        }
        if s.layers.len() < MAX_LAYERS {
            s.layers.push(*eyes);
        }
    }

    pub fn present(&self) {
        let start = Instant::now();
        let frame = std::mem::take(&mut *lock(&self.submitted));
        let mut marks = [start; 3];
        self.render(frame, &mut marks);
        let took = start.elapsed();
        self.counts.presents.fetch_add(1, Ordering::Relaxed);
        self.counts
            .worst_ns
            .fetch_max(took.as_nanos() as u64, Ordering::Relaxed);
        if took > PRESENT_BUDGET {
            self.shared
                .stats
                .presents_late
                .fetch_add(1, Ordering::Relaxed);
            let us = |a: Instant, b: Instant| b.saturating_duration_since(a).as_micros();
            ffi::log(&format!(
                "present took {} us: {} us to a buffer, {} us for semaphores, {} us to record",
                took.as_micros(),
                us(start, marks[0]),
                us(marks[0], marks[1]),
                us(marks[1], marks[2]),
            ));
        }
    }

    pub fn post_present(&self) {
        if let Some(slot) = lock(&self.held).take() {
            // SAFETY: a fence of the live device; waiting needs no exclusion.
            let done = unsafe {
                self.gpu
                    .dev
                    .wait_for_fences(&[slot.fence], true, HOLD.as_nanos() as u64)
            };
            if done.is_err() {
                slot.suspect.store(true, Ordering::Relaxed);
                self.counts.held_out.fetch_add(1, Ordering::Relaxed);
            }
        }
        let hz = self
            .shared
            .state()
            .session
            .map_or(FALLBACK_HZ, |s| f64::from(s.refresh_mhz) / 1000.0);
        let interval = Duration::from_secs_f64(1.0 / hz);
        let now = Instant::now();
        let mut vsync = lock(&self.vsync);
        let mut next = vsync.map_or(now, |v| v + interval);
        if next < now {
            let behind = (now - next).as_nanos() / interval.as_nanos() + 1;
            next += interval * behind as u32;
        }
        *vsync = Some(next);
        drop(vsync);
        std::thread::sleep(next - now);
    }

    fn drop_frame(&self) {
        self.shared
            .stats
            .frames_dropped
            .fetch_add(1, Ordering::Relaxed);
    }

    /// `marks`: when the buffer was taken, the waits found, the copy recorded.
    fn render(&self, frame: Submitted, marks: &mut [Instant; 3]) {
        if frame.layers.is_empty() || self.shared.state().session.is_none() {
            return;
        }
        let Some(targets) = lock(&self.targets).clone() else {
            return;
        };
        let layers = self.layers(&frame.layers);
        if layers.is_empty() {
            return;
        }
        let textures = unique(&layers);
        let mut waits = Vec::new();
        let mut pending = false;
        for t in &textures {
            match self.wait_of(t) {
                Status::Wait(sem, value, s) => waits.push((sem, value, s)),
                Status::NoWait => {}
                Status::Pending => pending = true,
            }
        }
        if pending {
            self.drop_frame();
            return;
        }
        let mut ring = lock(&self.ring);
        let slot = ring.slots[ring.next].clone();
        if slot.busy.load(Ordering::Acquire) {
            self.drop_frame();
            return;
        }
        let Some((generation, index)) = self.take(&targets) else {
            self.drop_frame();
            return;
        };
        ring.next = (ring.next + 1) % SLOTS;
        marks[0] = Instant::now();
        let found = waits.len() == textures.len();
        self.counts
            .waited
            .fetch_add(waits.len() as u64, Ordering::Relaxed);
        self.counts
            .unwaited
            .fetch_add((textures.len() - waits.len()) as u64, Ordering::Relaxed);
        let code = if found {
            semaphore::FOUND
        } else {
            semaphore::MISSING
        };
        self.shared.stats.semaphore.store(code, Ordering::Relaxed);
        if !found && !self.missing_logged.swap(true, Ordering::Relaxed) {
            ffi::log("a swap texture has no semaphore: its frames wait for the copy's own fence");
        }
        let pq = targets.fourcc == pf_vr_proto::XB30;
        marks[1] = Instant::now();
        // SAFETY: the slot is idle (its job finished), and every handle below is live and held
        // by the job until the fence signals.
        let recorded = unsafe { self.record(&slot, &targets, index, &layers, pq) };
        if let Err(e) = recorded {
            ffi::log(&format!("frame copy: {e}"));
            if let Some(link) = self.shared.link().as_mut() {
                link.untake(generation, index);
            }
            return;
        }
        marks[2] = Instant::now();
        slot.suspect.store(false, Ordering::Relaxed);
        slot.busy.store(true, Ordering::Release);
        *lock(&self.held) = Some(slot.clone());
        let job = Job {
            slot,
            generation,
            index,
            frame: self.frame.fetch_add(1, Ordering::Relaxed),
            pose: frame.pose,
            target_ns: frame.target_ns,
            range: if pq { range::PQ } else { range::SDR },
            waits: waits.iter().map(|w| (w.0, w.1)).collect(),
            submitted: false,
            waited: found.then(|| waits.into_iter().map(|w| (w.2, w.1)).collect()),
            _held: (targets, textures),
        };
        if let Some(tx) = lock(&self.jobs).as_ref() {
            let _ = tx.send(job);
        }
    }

    /// The layers whose textures are known and whose bounds are sane; none without the scene.
    fn layers(&self, submitted: &[[LayerEye; 2]]) -> Vec<[(Arc<Texture>, [f32; 4]); 2]> {
        let map = lock(&self.textures);
        let mut out = Vec::new();
        for (n, layer) in submitted.iter().enumerate() {
            let eye = |e: &LayerEye| {
                let b = e.bounds;
                let sane =
                    b.iter().all(|v| (0.0..=1.0).contains(v)) && b[0] != b[2] && b[1] != b[3];
                Some((map.get(&e.texture)?.clone(), b)).filter(|_| sane)
            };
            match (eye(&layer[0]), eye(&layer[1])) {
                (Some(l), Some(r)) => out.push([l, r]),
                _ if n == 0 => return Vec::new(),
                _ => {}
            }
        }
        out
    }

    /// A free buffer of the imported pool. A buffer of another generation goes back.
    fn take(&self, targets: &Targets) -> Option<(u32, u32)> {
        let mut guard = self.shared.link();
        let link = guard.as_mut()?;
        let (generation, index) = link.take()?;
        if generation != targets.generation || index as usize >= targets.buffers.len() {
            link.untake(generation, index);
            return None;
        }
        Some((generation, index))
    }

    /// The semaphore and value that end SteamVR's last write into `t`. A texture not looked up
    /// yet goes to the resolver thread: the lookup calls into vrserver, too slow for `Present`.
    fn wait_of(&self, t: &Arc<Texture>) -> Status {
        let mut w = lock(&t.wait);
        let s = match &mut *w {
            Wait::Found(s) => s.clone(),
            Wait::Missing => return Status::NoWait,
            Wait::Unknown { asked, .. } => {
                if !*asked {
                    *asked = true;
                    if let Some(tx) = lock(&self.asks).as_ref() {
                        let _ = tx.send(t.clone());
                    }
                }
                return Status::Pending;
            }
        };
        drop(w);
        let value = s.state.value();
        // SAFETY: a semaphore of the live device, held by `s`.
        let reached = unsafe { self.gpu.dev.get_semaphore_counter_value(s.raw) };
        match reached {
            Ok(r) if value <= r.saturating_add(MAX_AHEAD) => Status::Wait(s.raw, value, s),
            _ => Status::NoWait,
        }
    }

    /// Records the copy into the slot; the submit thread submits it.
    ///
    /// # Safety
    /// As at the call in `render`.
    unsafe fn record(
        &self,
        slot: &Slot,
        targets: &Targets,
        index: u32,
        layers: &[[(Arc<Texture>, [f32; 4]); 2]],
        pq: bool,
    ) -> Result<(), vk::Result> {
        let dev = &self.gpu.dev;
        let (family, foreign) = (self.gpu.family, self.gpu.foreign);
        let (image, _, view) = targets.buffers[index as usize];
        let textures = unique(layers);
        let colour = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let barrier = |image, from, to, (src_family, dst_family), (src, dst)| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .old_layout(from)
                .new_layout(to)
                .src_queue_family_index(src_family)
                .dst_queue_family_index(dst_family)
                .src_access_mask(src)
                .dst_access_mask(dst)
                .subresource_range(colour)
        };
        let read = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        let attach = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
        let general = vk::ImageLayout::GENERAL;
        let mut acquire: Vec<_> = textures
            .iter()
            .map(|t| {
                let access = (vk::AccessFlags::empty(), vk::AccessFlags::SHADER_READ);
                barrier(t.image, general, read, (foreign, family), access)
            })
            .collect();
        let write = (
            vk::AccessFlags::empty(),
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
        );
        acquire.push(barrier(
            image,
            vk::ImageLayout::UNDEFINED,
            attach,
            (foreign, family),
            write,
        ));
        let mut release: Vec<_> = textures
            .iter()
            .map(|t| {
                let access = (vk::AccessFlags::SHADER_READ, vk::AccessFlags::empty());
                barrier(t.image, read, general, (family, foreign), access)
            })
            .collect();
        let written = (
            vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
            vk::AccessFlags::empty(),
        );
        release.push(barrier(image, attach, general, (family, foreign), written));

        let infos: Vec<_> = (0..MAX_LAYERS * 2)
            .map(|i| {
                let (t, _) = layers.get(i / 2).map_or(&layers[0][i % 2], |l| &l[i % 2]);
                vk::DescriptorImageInfo::default()
                    .sampler(self.blend.sampler)
                    .image_view(t.view)
                    .image_layout(read)
            })
            .collect();
        let writes = [vk::WriteDescriptorSet::default()
            .dst_set(slot.set)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(&infos)];
        let srgb_mask = layers
            .iter()
            .enumerate()
            .fold(0u32, |m, (n, l)| m | (u32::from(l[0].0.srgb_codes) << n));
        let pipelines = &self.blend.pipelines;
        let pipeline = pipelines
            .iter()
            .find(|(f, _)| *f == targets.fourcc)
            .map_or(pipelines[0].1, |p| p.1);
        let eye_width = targets.width / 2;

        // SAFETY: per the contract; the slot's command buffer and set are idle.
        unsafe {
            dev.update_descriptor_sets(&writes, &[]);
            dev.reset_command_buffer(slot.cmd, vk::CommandBufferResetFlags::empty())?;
            let begin = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            dev.begin_command_buffer(slot.cmd, &begin)?;
            dev.cmd_pipeline_barrier(
                slot.cmd,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &acquire,
            );
            let attachments = [vk::RenderingAttachmentInfo::default()
                .image_view(view)
                .image_layout(attach)
                .load_op(vk::AttachmentLoadOp::DONT_CARE)
                .store_op(vk::AttachmentStoreOp::STORE)];
            let area = vk::Rect2D::default().extent(vk::Extent2D {
                width: targets.width,
                height: targets.height,
            });
            let rendering = vk::RenderingInfo::default()
                .render_area(area)
                .layer_count(1)
                .color_attachments(&attachments);
            dev.cmd_begin_rendering(slot.cmd, &rendering);
            dev.cmd_bind_pipeline(slot.cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            dev.cmd_bind_descriptor_sets(
                slot.cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.blend.layout,
                0,
                &[slot.set],
                &[],
            );
            for eye in 0..2u32 {
                let x = eye * eye_width;
                let viewport = vk::Viewport {
                    x: x as f32,
                    y: 0.0,
                    width: eye_width as f32,
                    height: targets.height as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                };
                dev.cmd_set_viewport(slot.cmd, 0, &[viewport]);
                let scissor = vk::Rect2D {
                    offset: vk::Offset2D { x: x as i32, y: 0 },
                    extent: vk::Extent2D {
                        width: eye_width,
                        height: targets.height,
                    },
                };
                dev.cmd_set_scissor(slot.cmd, 0, &[scissor]);
                let mut push = [0u32; 32];
                for (n, l) in layers.iter().enumerate() {
                    for (k, v) in l[eye as usize].1.iter().enumerate() {
                        push[n * 4 + k] = v.to_bits();
                    }
                }
                push[28..32].copy_from_slice(&[layers.len() as u32, u32::from(pq), srgb_mask, eye]);
                let bytes: Vec<u8> = push.iter().flat_map(|w| w.to_ne_bytes()).collect();
                dev.cmd_push_constants(
                    slot.cmd,
                    self.blend.layout,
                    vk::ShaderStageFlags::FRAGMENT,
                    0,
                    &bytes,
                );
                dev.cmd_draw(slot.cmd, 3, 1, 0, 0);
            }
            dev.cmd_end_rendering(slot.cmd);
            dev.cmd_pipeline_barrier(
                slot.cmd,
                vk::PipelineStageFlags::FRAGMENT_SHADER
                    | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &release,
            );
            dev.end_command_buffer(slot.cmd)?;
            dev.reset_fences(&[slot.fence])
        }
    }
}

/// The new pool replaces the imported one at once; copies in flight keep the old one alive.
pub struct FrameEvents(pub Arc<Frames>);

impl Events for FrameEvents {
    fn pool(&mut self, pool: Pool, fds: Vec<OwnedFd>) {
        // SAFETY: a fresh import on the live device; the result owns what it makes.
        let targets = unsafe { import_pool(&self.0.gpu, &pool, fds) };
        match targets {
            Ok(t) => *lock(&self.0.targets) = Some(Arc::new(t)),
            Err(e) => {
                ffi::log(&format!("lent pool import: {e}"));
                *lock(&self.0.targets) = None;
            }
        }
    }

    fn gone(&mut self) {
        *lock(&self.0.targets) = None;
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        lock(&self.jobs).take();
        lock(&self.asks).take();
        for t in lock(&self.threads).drain(..) {
            let _ = t.join();
        }
        let ring = lock(&self.ring);
        // SAFETY: the completion thread ended, so no job holds a slot; the wait ends every copy.
        unsafe {
            let dev = &self.gpu.dev;
            let _ = dev.device_wait_idle();
            for s in &ring.slots {
                dev.destroy_fence(s.fence, None);
            }
            dev.destroy_command_pool(ring.pool, None);
            dev.destroy_descriptor_pool(ring.descriptors, None);
            let b = &self.blend;
            for (_, p) in b.pipelines {
                dev.destroy_pipeline(p, None);
            }
            dev.destroy_pipeline_layout(b.layout, None);
            dev.destroy_descriptor_set_layout(b.set_layout, None);
            dev.destroy_sampler(b.sampler, None);
        }
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        // SAFETY: no copy holds this texture any more; the objects are this value's own.
        unsafe {
            self.gpu.dev.destroy_image_view(self.view, None);
            self.gpu.dev.destroy_image(self.image, None);
            self.gpu.dev.free_memory(self.memory, None);
        }
        // The reference `pf_shim_fd` took, and the one the image's creation holds.
        ffi::pf_shim_unref(self.handle);
        ffi::pf_shim_unref(self.handle);
    }
}

impl Drop for Semaphore {
    fn drop(&mut self) {
        // SAFETY: no copy waits on this semaphore any more; it is this value's own.
        unsafe { self.gpu.dev.destroy_semaphore(self.raw, None) };
        ffi::pf_shim_unref(self.handle);
    }
}

impl Drop for Targets {
    fn drop(&mut self) {
        for &(image, memory, view) in &self.buffers {
            // SAFETY: no copy holds this pool any more; the objects are this value's own.
            unsafe {
                self.gpu.dev.destroy_image_view(view, None);
                self.gpu.dev.destroy_image(image, None);
                self.gpu.dev.free_memory(memory, None);
            }
        }
    }
}

/// Looks up each texture's semaphore as `Present` asks. A texture with none yet goes back to
/// asking, until [`RESOLVE_TRIES`] lookups found nothing.
fn resolve(gpu: &Arc<Gpu>, asks: Receiver<Arc<Texture>>) {
    for t in asks {
        let found = State::open(t.handle)
            .map(|image| image.semaphore())
            .filter(|&h| h != 0)
            .and_then(|h| Some((h, State::open(h)?)));
        let next = match found {
            Some((handle, state)) => {
                // SAFETY: a fresh import on the live device; the `Semaphore` owns it.
                match unsafe { import_semaphore(gpu, handle) } {
                    Ok(raw) => Wait::Found(Arc::new(Semaphore {
                        gpu: gpu.clone(),
                        raw,
                        handle,
                        state,
                    })),
                    Err(e) => {
                        ffi::log(&format!("swap texture semaphore import: {e}"));
                        Wait::Missing
                    }
                }
            }
            None => match &*lock(&t.wait) {
                Wait::Unknown { tries, .. } if tries + 1 < RESOLVE_TRIES => Wait::Unknown {
                    asked: false,
                    tries: tries + 1,
                },
                _ => Wait::Missing,
            },
        };
        *lock(&t.wait) = next;
    }
}

/// Submits each recorded copy, off `Present`: the driver's submit can stall for milliseconds.
/// A copy that fails to submit goes back to the host untouched.
fn submit(gpu: &Gpu, jobs: Receiver<Job>, completion: SyncSender<Job>) {
    for mut job in jobs {
        let semaphores: Vec<_> = job.waits.iter().map(|w| w.0).collect();
        let values: Vec<_> = job.waits.iter().map(|w| w.1).collect();
        let stages = vec![vk::PipelineStageFlags::ALL_COMMANDS; job.waits.len()];
        let mut timeline =
            vk::TimelineSemaphoreSubmitInfo::default().wait_semaphore_values(&values);
        let cmds = [job.slot.cmd];
        let info = vk::SubmitInfo::default()
            .wait_semaphores(&semaphores)
            .wait_dst_stage_mask(&stages)
            .command_buffers(&cmds)
            .push_next(&mut timeline);
        // SAFETY: the job holds the recorded buffer, its slot and every waited semaphore; the
        // queue lock serialises the submit.
        let sent = unsafe {
            gpu.dev
                .queue_submit(*lock(&gpu.queue), &[info], job.slot.fence)
        };
        if let Err(e) = sent {
            ffi::log(&format!("frame copy submit: {e}"));
        }
        job.submitted = sent.is_ok();
        let _ = completion.send(job);
    }
}

/// Each copy's end: the fence, then the host told. A copy that `PostPresent` gave up on, or that
/// never finished, hands its buffer back unwritten.
fn complete(gpu: &Gpu, shared: &Shared, counts: &Counts, jobs: Receiver<Job>) {
    let mut report_at = Instant::now() + REPORT_EVERY;
    for job in jobs {
        let mut done = false;
        for _ in 0..if job.submitted { 10 } else { 0 } {
            // SAFETY: a fence of the live device; the job holds its slot.
            match unsafe {
                gpu.dev
                    .wait_for_fences(&[job.slot.fence], true, 100_000_000)
            } {
                Ok(()) => {
                    done = true;
                    break;
                }
                Err(vk::Result::TIMEOUT) => continue,
                Err(_) => break,
            }
        }
        if let Some(link) = shared.link().as_mut() {
            let clean = done && job.clean();
            if done && !clean {
                counts.overwritten.fetch_add(1, Ordering::Relaxed);
            }
            let sent = if clean {
                link.ready(
                    job.generation,
                    job.index,
                    job.frame,
                    job.pose,
                    job.target_ns,
                    job.range,
                )
                .is_ok()
            } else {
                link.untake(job.generation, job.index);
                true
            };
            if !sent {
                shared.stats.frames_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        let slot = job.slot.clone();
        let job_submitted = job.submitted;
        drop(job);
        if done || !job_submitted {
            slot.busy.store(false, Ordering::Release);
        }
        if Instant::now() >= report_at {
            report_at += REPORT_EVERY;
            ffi::log(&format!(
                "frames: {} presents, worst {} us, {} over 5 ms, {} dropped, {} held out, \
                 {} overwritten, semaphore waits {} of {}",
                counts.presents.swap(0, Ordering::Relaxed),
                counts.worst_ns.swap(0, Ordering::Relaxed) / 1000,
                shared.stats.presents_late.load(Ordering::Relaxed),
                shared.stats.frames_dropped.load(Ordering::Relaxed),
                counts.held_out.load(Ordering::Relaxed),
                counts.overwritten.load(Ordering::Relaxed),
                counts.waited.load(Ordering::Relaxed),
                counts.waited.load(Ordering::Relaxed) + counts.unwaited.load(Ordering::Relaxed),
            ));
        }
    }
}

/// Each texture once, in layer order.
fn unique(layers: &[[(Arc<Texture>, [f32; 4]); 2]]) -> Vec<Arc<Texture>> {
    let mut out: Vec<Arc<Texture>> = Vec::new();
    for t in layers.iter().flatten().map(|(t, _)| t) {
        if !out.iter().any(|o| o.handle == t.handle) {
            out.push(t.clone());
        }
    }
    out
}

/// The pose of a 3×4 row-major rigid transform.
pub fn pose_of(m: &[[f32; 4]; 3]) -> Pose {
    let r = |i: usize, j: usize| m[i][j];
    let trace = r(0, 0) + r(1, 1) + r(2, 2);
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            s / 4.0,
            (r(2, 1) - r(1, 2)) / s,
            (r(0, 2) - r(2, 0)) / s,
            (r(1, 0) - r(0, 1)) / s,
        ]
    } else if r(0, 0) > r(1, 1) && r(0, 0) > r(2, 2) {
        let s = (1.0 + r(0, 0) - r(1, 1) - r(2, 2)).sqrt() * 2.0;
        [
            (r(2, 1) - r(1, 2)) / s,
            s / 4.0,
            (r(0, 1) + r(1, 0)) / s,
            (r(0, 2) + r(2, 0)) / s,
        ]
    } else if r(1, 1) > r(2, 2) {
        let s = (1.0 + r(1, 1) - r(0, 0) - r(2, 2)).sqrt() * 2.0;
        [
            (r(0, 2) - r(2, 0)) / s,
            (r(0, 1) + r(1, 0)) / s,
            s / 4.0,
            (r(1, 2) + r(2, 1)) / s,
        ]
    } else {
        let s = (1.0 + r(2, 2) - r(0, 0) - r(1, 1)).sqrt() * 2.0;
        [
            (r(1, 0) - r(0, 1)) / s,
            (r(0, 2) + r(2, 0)) / s,
            (r(1, 2) + r(2, 1)) / s,
            s / 4.0,
        ]
    };
    Pose {
        position: [r(0, 3), r(1, 3), r(2, 3)],
        orientation: q,
    }
}

/// The first memory type in `bits`.
fn memory_type(bits: u32) -> Option<u32> {
    (bits != 0).then(|| bits.trailing_zeros())
}

/// A swap texture from its opaque descriptor, as SteamVR made it, with a view.
///
/// # Safety
/// The device is live; the caller owns what comes back.
unsafe fn import_texture(
    gpu: &Gpu,
    fd: OwnedFd,
    format: vk::Format,
    width: u32,
    height: u32,
) -> Result<(vk::Image, vk::DeviceMemory, vk::ImageView), vk::Result> {
    let opaque = vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD;
    let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(opaque);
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
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
        )
        .push_next(&mut external);
    // SAFETY: per the contract.
    unsafe { bind_import(gpu, &info, fd, opaque, format, None) }
}

/// The lent pool's buffers as colour attachments, each from its dmabuf.
///
/// # Safety
/// The device is live; the caller owns what comes back.
unsafe fn import_pool(gpu: &Arc<Gpu>, pool: &Pool, fds: Vec<OwnedFd>) -> Result<Targets, String> {
    let format = FORMATS
        .iter()
        .find(|(f, _)| *f == pool.fourcc)
        .map(|f| f.1)
        .ok_or_else(|| format!("pool fourcc {:#x}", pool.fourcc))?;
    if pool.width < 2 || pool.width % 2 != 0 || pool.height == 0 || fds.len() != pool.count as usize
    {
        return Err(format!(
            "pool {}x{} of {}",
            pool.width, pool.height, pool.count
        ));
    }
    let mut targets = Targets {
        gpu: gpu.clone(),
        generation: pool.generation,
        fourcc: pool.fourcc,
        width: pool.width,
        height: pool.height,
        buffers: Vec::new(),
    };
    let dmabuf = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
    for (i, fd) in fds.into_iter().enumerate() {
        let planes = [vk::SubresourceLayout {
            offset: u64::from(pool.offsets[i]),
            row_pitch: u64::from(pool.strides[i]),
            ..Default::default()
        }];
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(pool.modifier)
            .plane_layouts(&planes);
        let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(dmabuf);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width: pool.width,
                height: pool.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .push_next(&mut external)
            .push_next(&mut explicit);
        // SAFETY: per the contract.
        let made = unsafe { bind_import(gpu, &info, fd, dmabuf, format, Some(&gpu.memory_fd)) };
        targets
            .buffers
            .push(made.map_err(|e| format!("buffer {i}: {e}"))?);
    }
    Ok(targets)
}

/// Creates the image, imports `fd` as its dedicated memory, binds it and makes a view. On an
/// error nothing is left behind; `fd` is consumed either way.
///
/// # Safety
/// The device is live; the caller owns what comes back.
unsafe fn bind_import(
    gpu: &Gpu,
    info: &vk::ImageCreateInfo<'_>,
    fd: OwnedFd,
    handle_type: vk::ExternalMemoryHandleTypeFlags,
    format: vk::Format,
    dmabuf: Option<&ash::khr::external_memory_fd::Device>,
) -> Result<(vk::Image, vk::DeviceMemory, vk::ImageView), vk::Result> {
    use std::os::fd::AsRawFd;
    let dev = &gpu.dev;
    // SAFETY: per the contract; each object made is destroyed on the error paths below.
    unsafe {
        let image = dev.create_image(info, None)?;
        let mut bits = dev.get_image_memory_requirements(image).memory_type_bits;
        if let Some(m) = dmabuf {
            let mut props = vk::MemoryFdPropertiesKHR::default();
            if m.get_memory_fd_properties(handle_type, fd.as_raw_fd(), &mut props)
                .is_ok()
            {
                bits &= props.memory_type_bits;
            }
        }
        let size = dev.get_image_memory_requirements(image).size;
        let Some(type_index) = memory_type(bits) else {
            dev.destroy_image(image, None);
            return Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
        };
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(handle_type)
            .fd(fd.as_raw_fd());
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(size)
            .memory_type_index(type_index)
            .push_next(&mut import)
            .push_next(&mut dedicated);
        let memory = match dev.allocate_memory(&alloc, None) {
            Ok(m) => {
                // The import owns the descriptor now.
                let _ = fd.into_raw_fd();
                m
            }
            Err(e) => {
                dev.destroy_image(image, None);
                return Err(e);
            }
        };
        let view_info = vk::ImageViewCreateInfo::default()
            .image(image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(format)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        let view = dev
            .bind_image_memory(image, memory, 0)
            .and_then(|()| dev.create_image_view(&view_info, None));
        match view {
            Ok(view) => Ok((image, memory, view)),
            Err(e) => {
                dev.destroy_image(image, None);
                dev.free_memory(memory, None);
                Err(e)
            }
        }
    }
}

/// A timeline semaphore from SteamVR's descriptor for `handle`.
///
/// # Safety
/// The device is live; the caller owns what comes back.
unsafe fn import_semaphore(gpu: &Gpu, handle: u64) -> Result<vk::Semaphore, String> {
    let fd = ffi::pf_shim_fd(handle);
    if fd < 0 {
        return Err("no descriptor".into());
    }
    // SAFETY: `pf_shim_fd` hands a fresh descriptor the caller owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut ty = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
    let info = vk::SemaphoreCreateInfo::default().push_next(&mut ty);
    // SAFETY: per the contract; the semaphore is destroyed if the import fails.
    unsafe {
        let raw = gpu
            .dev
            .create_semaphore(&info, None)
            .map_err(|e| e.to_string())?;
        use std::os::fd::AsRawFd;
        let import = vk::ImportSemaphoreFdInfoKHR::default()
            .semaphore(raw)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::OPAQUE_FD)
            .fd(fd.as_raw_fd());
        match gpu.semaphore_fd.import_semaphore_fd(&import) {
            Ok(()) => {
                // The import owns the descriptor now.
                let _ = fd.into_raw_fd();
                Ok(raw)
            }
            Err(e) => {
                gpu.dev.destroy_semaphore(raw, None);
                ffi::pf_shim_unref(handle);
                Err(e.to_string())
            }
        }
    }
}

/// The blend's objects and the ring of copy slots. A failure leaves what it made: the driver
/// then fails to load.
///
/// # Safety
/// The device is live; the caller destroys what comes back.
unsafe fn build(gpu: &Gpu) -> Result<(Blend, Ring), String> {
    let dev = &gpu.dev;
    let err = |what: &'static str| move |e: vk::Result| format!("{what}: {e}");
    let spv = |bytes: &[u8]| {
        ash::util::read_spv(&mut std::io::Cursor::new(bytes)).map_err(|e| e.to_string())
    };
    let (vert, frag) = (
        spv(include_bytes!("../shaders/blend.vert.spv"))?,
        spv(include_bytes!("../shaders/blend.frag.spv"))?,
    );
    let count = (MAX_LAYERS * 2) as u32;
    // SAFETY: per the contract.
    unsafe {
        let sampler = dev
            .create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )
            .map_err(err("sampler"))?;
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(count)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        let set_layout = dev
            .create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )
            .map_err(err("descriptor set layout"))?;
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)
            .size(128)];
        let set_layouts = [set_layout];
        let layout = dev
            .create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&set_layouts)
                    .push_constant_ranges(&ranges),
                None,
            )
            .map_err(err("pipeline layout"))?;
        let module = |code: &[u32]| {
            dev.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(code), None)
        };
        let vert = module(&vert).map_err(err("vertex shader"))?;
        let frag = module(&frag).map_err(err("fragment shader"))?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert)
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(frag)
                .name(c"main"),
        ];
        let input = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blend_attachments = [vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachments);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let mut pipelines = [(0, vk::Pipeline::null()); 2];
        let mut failed = None;
        for (i, (fourcc, format)) in FORMATS.iter().enumerate() {
            let formats = [*format];
            let mut rendering =
                vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
            let info = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&input)
                .input_assembly_state(&assembly)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&multisample)
                .color_blend_state(&blend)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut rendering);
            match dev.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None) {
                Ok(p) => pipelines[i] = (*fourcc, p[0]),
                Err((_, e)) => failed = Some(e),
            }
        }
        dev.destroy_shader_module(vert, None);
        dev.destroy_shader_module(frag, None);
        if let Some(e) = failed {
            return Err(format!("blend pipeline: {e}"));
        }
        let pool = dev
            .create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(gpu.family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
            .map_err(err("command pool"))?;
        let cmds = dev
            .allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(SLOTS as u32),
            )
            .map_err(err("command buffers"))?;
        let sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(count * SLOTS as u32)];
        let descriptors = dev
            .create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(SLOTS as u32)
                    .pool_sizes(&sizes),
                None,
            )
            .map_err(err("descriptor pool"))?;
        let layouts = [set_layout; SLOTS];
        let sets = dev
            .allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(descriptors)
                    .set_layouts(&layouts),
            )
            .map_err(err("descriptor sets"))?;
        let mut slots = Vec::new();
        for (cmd, set) in cmds.into_iter().zip(sets) {
            let fence = dev
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .map_err(err("fence"))?;
            slots.push(Arc::new(Slot {
                cmd,
                fence,
                set,
                busy: AtomicBool::new(false),
                suspect: AtomicBool::new(false),
            }));
        }
        let ring = Ring {
            pool,
            descriptors,
            slots,
            next: 0,
        };
        let blend = Blend {
            set_layout,
            layout,
            sampler,
            pipelines,
        };
        Ok((blend, ring))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 4], b: [f32; 4]) -> bool {
        // q and -q are one rotation.
        let d = |s: f32| a.iter().zip(b).all(|(x, y)| (x - s * y).abs() < 1e-5);
        d(1.0) || d(-1.0)
    }

    /// Each branch of the matrix-to-quaternion conversion, against the quaternions they came from.
    #[test]
    fn a_render_pose_turns_back_into_its_quaternion() {
        let matrix = |q: [f32; 4], t: [f32; 3]| {
            let [w, x, y, z] = q;
            [
                [
                    1.0 - 2.0 * (y * y + z * z),
                    2.0 * (x * y - w * z),
                    2.0 * (x * z + w * y),
                    t[0],
                ],
                [
                    2.0 * (x * y + w * z),
                    1.0 - 2.0 * (x * x + z * z),
                    2.0 * (y * z - w * x),
                    t[1],
                ],
                [
                    2.0 * (x * z - w * y),
                    2.0 * (y * z + w * x),
                    1.0 - 2.0 * (x * x + y * y),
                    t[2],
                ],
            ]
        };
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let cases = [
            [1.0, 0.0, 0.0, 0.0],
            [h, 0.0, h, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
            [0.5, 0.5, -0.5, 0.5],
        ];
        for q in cases {
            let p = pose_of(&matrix(q, [0.1, 1.6, -0.3]));
            assert!(
                close(p.orientation, q),
                "{q:?} came back as {:?}",
                p.orientation
            );
            assert_eq!(p.position, [0.1, 1.6, -0.3]);
        }
    }

    /// The frame path on a real GPU without SteamVR: the host lends GBM buffers on the render
    /// node, a layer the test fills goes through the driver's blend into one, and the test reads
    /// the buffer back through Vulkan and checks it against `colour.rs`. Run on a box with a GPU:
    /// `cargo test -p punktfunk-vr-driver --lib -- --ignored a_layer_reaches`.
    #[test]
    #[ignore = "needs a GPU and its render node"]
    fn a_layer_reaches_a_lent_gbm_buffer() {
        use crate::colour::{scrgb_to_pq, srgb_encode};
        use crate::link::{spawn, Shared};
        use pf_capture::{Capturer, FirstFrame};
        use pf_frame::FramePayload;
        use pf_vr::{PoolKind, SessionSpec, VrServer};
        use pf_vr_proto::msg::SessionStart;
        use pf_vr_proto::{XB24, XB30};

        let gpu = Arc::new(Gpu::new().unwrap());
        let shared = Arc::new(Shared::default());
        let frames = Frames::new(gpu.clone(), shared.clone()).unwrap();
        let dir = std::env::temp_dir().join(format!("pf-vr-handoff-{}", std::process::id()));
        let path = dir.join("vr.sock");
        let server = VrServer::bind(&path).unwrap();
        let events = FrameEvents(frames.clone());
        let link = spawn(shared.clone(), path, gpu.caps.clone(), events).unwrap();

        let unorm = |b: [u8; 3]| b.map(|v| f32::from(v) / 255.0);
        let to8 = |v: f32| (v * 255.0).round() as u32;
        let to10 = |v: f32| (v * 1023.0).round() as u32;
        let pq = scrgb_to_pq([0.5, 1.0, 2.0]);
        let cases = [
            (
                XB30,
                vk::Format::R16G16B16A16_SFLOAT,
                [0.5, 1.0, 2.0],
                pq.map(to10),
                2,
            ),
            (
                XB24,
                vk::Format::R16G16B16A16_SFLOAT,
                [0.5, 1.0, 2.0],
                [to8(srgb_encode(0.5)), 255, 255],
                1,
            ),
            (
                XB24,
                vk::Format::R8G8B8A8_UNORM,
                unorm([64, 128, 200]),
                [64, 128, 200],
                1,
            ),
        ];
        for (n, (fourcc, format, texel, want, slack)) in cases.into_iter().enumerate() {
            let spec = SessionSpec {
                headset: SessionStart {
                    session: 0,
                    eye_width: 64,
                    eye_height: 32,
                    refresh_mhz: 90_000,
                    flags: 0,
                    vsync_to_photons_ns: 10_000_000,
                    ipd_m: 0.063,
                    projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
                },
                fourcc,
                pool: PoolKind::Gbm {
                    node: "/dev/dri/renderD128".into(),
                },
                depth: 3,
                encoder_modifiers: None,
            };
            let mut cap = server.open(spec).unwrap();
            let end = Instant::now() + Duration::from_secs(10);
            while lock(&frames.targets)
                .as_ref()
                .is_none_or(|t| t.fourcc != fourcc)
            {
                assert!(Instant::now() < end, "case {n}: no pool");
                std::thread::sleep(Duration::from_millis(5));
            }
            let handle = 0x100 + n as u64;
            // SAFETY: the device is live; the texture owns what the helper makes.
            let (image, memory, view) = unsafe { filled(&gpu, format, texel) };
            let srgb_codes = TEXTURE_FORMATS.iter().any(|&(f, s)| f == format && s);
            lock(&frames.textures).insert(
                handle,
                Arc::new(Texture {
                    gpu: gpu.clone(),
                    handle,
                    pid: 1,
                    set: [handle; 3],
                    image,
                    memory,
                    view,
                    srgb_codes,
                    wait: Mutex::new(Wait::Missing),
                }),
            );
            let eye = LayerEye {
                texture: handle,
                depth: 0,
                bounds: [0.0, 0.0, 1.0, 1.0],
                projection: [[0.0; 4]; 4],
                pose: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                ],
                prediction_s: 0.01,
            };
            frames.submit_layer(&[eye, eye]);
            frames.present();
            frames.post_present();
            let frame = cap
                .next_frame(FirstFrame::Within(Duration::from_secs(5)))
                .unwrap();
            let FramePayload::Dmabuf(d) = &frame.payload else {
                panic!("case {n}: not a dmabuf frame");
            };
            // SAFETY: the device is live; the frame's hold keeps the buffer from the driver.
            let got = unsafe { read_back(&gpu, d, format_of(fourcc), frame.width, frame.height) };
            for (e, px) in got.into_iter().enumerate() {
                let channels = if fourcc == XB30 {
                    [px & 1023, px >> 10 & 1023, px >> 20 & 1023]
                } else {
                    [px & 255, px >> 8 & 255, px >> 16 & 255]
                };
                let near = channels
                    .iter()
                    .zip(want)
                    .all(|(&g, w)| g.abs_diff(w) <= slack);
                assert!(near, "case {n} eye {e}: {channels:?}, want {want:?}");
            }
            drop(frame);
            drop(cap);
            lock(&frames.textures).remove(&handle);
        }
        shared.stop();
        link.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    fn format_of(fourcc: u32) -> vk::Format {
        FORMATS.iter().find(|f| f.0 == fourcc).unwrap().1
    }

    /// A one-off command buffer on the driver's queue, run to its end.
    ///
    /// # Safety
    /// The device is live; `record` records only into the buffer it is given.
    unsafe fn run_once(gpu: &Gpu, record: impl FnOnce(vk::CommandBuffer)) {
        let dev = &gpu.dev;
        // SAFETY: per the contract; everything made here is destroyed before the return.
        unsafe {
            let info = vk::CommandPoolCreateInfo::default().queue_family_index(gpu.family);
            let pool = dev.create_command_pool(&info, None).unwrap();
            let alloc = vk::CommandBufferAllocateInfo::default()
                .command_pool(pool)
                .command_buffer_count(1);
            let cmd = dev.allocate_command_buffers(&alloc).unwrap()[0];
            dev.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())
                .unwrap();
            record(cmd);
            dev.end_command_buffer(cmd).unwrap();
            let fence = dev
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .unwrap();
            let cmds = [cmd];
            let submit = vk::SubmitInfo::default().command_buffers(&cmds);
            dev.queue_submit(*lock(&gpu.queue), &[submit], fence)
                .unwrap();
            dev.wait_for_fences(&[fence], true, u64::MAX).unwrap();
            dev.destroy_fence(fence, None);
            dev.destroy_command_pool(pool, None);
        }
    }

    fn colour_range() -> vk::ImageSubresourceRange {
        vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1)
    }

    /// A texture as SteamVR shares one: exported as an opaque descriptor, filled with `texel`,
    /// left in GENERAL, then imported back through `import_texture`.
    ///
    /// # Safety
    /// The device is live; the caller owns what comes back.
    unsafe fn filled(
        gpu: &Gpu,
        format: vk::Format,
        texel: [f32; 3],
    ) -> (vk::Image, vk::DeviceMemory, vk::ImageView) {
        let dev = &gpu.dev;
        let opaque = vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD;
        let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(opaque);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width: 64,
                height: 32,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(
                vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST,
            )
            .push_next(&mut external);
        // SAFETY: per the contract; the source image and memory go once the copy imported them.
        unsafe {
            let image = dev.create_image(&info, None).unwrap();
            let req = dev.get_image_memory_requirements(image);
            let mut export = vk::ExportMemoryAllocateInfo::default().handle_types(opaque);
            let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let alloc = vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(memory_type(req.memory_type_bits).unwrap())
                .push_next(&mut export)
                .push_next(&mut dedicated);
            let memory = dev.allocate_memory(&alloc, None).unwrap();
            dev.bind_image_memory(image, memory, 0).unwrap();
            run_once(gpu, |cmd| {
                let to = |from, to| {
                    vk::ImageMemoryBarrier::default()
                        .image(image)
                        .old_layout(from)
                        .new_layout(to)
                        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                        .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                        .subresource_range(colour_range())
                };
                let all = vk::PipelineStageFlags::ALL_COMMANDS;
                let dst = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
                let none = vk::DependencyFlags::empty();
                let barrier = [to(vk::ImageLayout::UNDEFINED, dst)];
                dev.cmd_pipeline_barrier(cmd, all, all, none, &[], &[], &barrier);
                let clear = vk::ClearColorValue {
                    float32: [texel[0], texel[1], texel[2], 1.0],
                };
                dev.cmd_clear_color_image(cmd, image, dst, &clear, &[colour_range()]);
                let barrier = [to(dst, vk::ImageLayout::GENERAL)];
                dev.cmd_pipeline_barrier(cmd, all, all, none, &[], &[], &barrier);
            });
            let get = vk::MemoryGetFdInfoKHR::default()
                .memory(memory)
                .handle_type(opaque);
            let fd = OwnedFd::from_raw_fd(gpu.memory_fd.get_memory_fd(&get).unwrap());
            let made = import_texture(gpu, fd, format, 64, 32).unwrap();
            dev.destroy_image(image, None);
            dev.free_memory(memory, None);
            made
        }
    }

    /// The middle pixel of each eye of a lent buffer.
    ///
    /// # Safety
    /// The device is live and nothing writes the buffer meanwhile.
    unsafe fn read_back(
        gpu: &Gpu,
        d: &pf_frame::DmabufFrame,
        format: vk::Format,
        width: u32,
        height: u32,
    ) -> [u32; 2] {
        let dev = &gpu.dev;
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
            .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC)
            .push_next(&mut external)
            .push_next(&mut explicit);
        // SAFETY: per the contract; everything made here is destroyed before the return.
        unsafe {
            let fd = d.fd.try_clone().unwrap();
            let (image, memory, view) =
                bind_import(gpu, &info, fd, dmabuf, format, Some(&gpu.memory_fd)).unwrap();
            let buffer_info = vk::BufferCreateInfo::default()
                .size(8)
                .usage(vk::BufferUsageFlags::TRANSFER_DST);
            let buffer = dev.create_buffer(&buffer_info, None).unwrap();
            let req = dev.get_buffer_memory_requirements(buffer);
            let props = gpu.instance.get_physical_device_memory_properties(gpu.pdev);
            let host =
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let ty = (0..props.memory_type_count)
                .find(|&i| {
                    req.memory_type_bits >> i & 1 == 1
                        && props.memory_types[i as usize].property_flags.contains(host)
                })
                .unwrap();
            let alloc = vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(ty);
            let buffer_memory = dev.allocate_memory(&alloc, None).unwrap();
            dev.bind_buffer_memory(buffer, buffer_memory, 0).unwrap();
            run_once(gpu, |cmd| {
                let src = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
                let barrier = [vk::ImageMemoryBarrier::default()
                    .image(image)
                    .old_layout(vk::ImageLayout::GENERAL)
                    .new_layout(src)
                    .src_queue_family_index(gpu.foreign)
                    .dst_queue_family_index(gpu.family)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                    .subresource_range(colour_range())];
                let all = vk::PipelineStageFlags::ALL_COMMANDS;
                dev.cmd_pipeline_barrier(
                    cmd,
                    all,
                    all,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &barrier,
                );
                let regions = [0, 1].map(|e| {
                    vk::BufferImageCopy::default()
                        .buffer_offset(e * 4)
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .layer_count(1),
                        )
                        .image_offset(vk::Offset3D {
                            x: (width / 4 + e as u32 * width / 2) as i32,
                            y: (height / 2) as i32,
                            z: 0,
                        })
                        .image_extent(vk::Extent3D {
                            width: 1,
                            height: 1,
                            depth: 1,
                        })
                });
                dev.cmd_copy_image_to_buffer(cmd, image, src, buffer, &regions);
            });
            let mapped = dev
                .map_memory(buffer_memory, 0, 8, vk::MemoryMapFlags::empty())
                .unwrap()
                .cast::<u32>();
            let got = [mapped.read(), mapped.add(1).read()];
            dev.unmap_memory(buffer_memory);
            dev.destroy_buffer(buffer, None);
            dev.free_memory(buffer_memory, None);
            dev.destroy_image_view(view, None);
            dev.destroy_image(image, None);
            dev.free_memory(memory, None);
            got
        }
    }
}
