//! Direct mode: SteamVR's compositor hands each finished frame to the driver as layers in shared
//! textures, and the driver blends them, both eyes side by side, into a buffer the host lent. It
//! squeezes them on the way there, with the shape that `squeeze.rs` picks.
//!
//! `Present` has 5 ms before the compositor gives up on it, so it only records the copy. A
//! submit thread waits, bounded, for SteamVR's per-texture semaphores, then submits the copy with
//! no GPU wait: nothing unbounded is ever queued. `PostPresent` holds until the copy's fence,
//! bounded, because SteamVR may write the next frame once it returns; then it sleeps to the next
//! vsync of the driver's own timer and reports it. The end of that hold wakes the completion
//! thread, which tells the host the buffer is ready, unless a texture got a new write submitted
//! meanwhile. When the compositor's `Present` was already waiting three times in a row, it skips
//! that sleep once, so the compositor falls back into step. Every Vulkan object a submitted copy
//! reads is held by its job until the fence signals, so a destroyed texture set or a replaced pool
//! goes away only after the GPU is done with it. A copy whose fence never signals keeps them, and
//! its slot, for good.

use crate::ffi::{self, LayerEye, SwapDesc, SwapSet};
use crate::fov;
use crate::gpu::{Gpu, FORMATS};
use crate::link::{Events, Shared};
use crate::squeeze::{Scene, Shapes, Squeeze, View};
use crate::sync::State;
use ash::vk;
use pf_vr_proto::msg::{range, semaphore, FormatModifier, FrameReady, Pool, SessionStart};
use pf_vr_proto::pose::Pose;
use pf_vr_proto::shape::Shape;
use std::collections::{HashMap, HashSet};
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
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
/// The longest the submit thread waits for SteamVR's writes, as ALVR does: eight frames at 90 Hz.
const WRITE_WAIT: Duration = Duration::from_millis(90);
/// The longest the completion thread waits for a copy before it counts the copy stuck.
const COPY_WAIT: Duration = Duration::from_secs(1);
/// How often the completion thread looks at stuck copies again, and how long `Cleanup` gives them.
const STUCK_POLL: Duration = Duration::from_millis(100);
/// Layers per frame: the scene and six overlays fill the shader's 128 bytes of push constants.
pub const MAX_LAYERS: usize = 7;
/// A semaphore value this far past the semaphore's counter is not a write SteamVR submitted; the
/// copy does not wait for it, which would stall the queue.
const MAX_AHEAD: u64 = 16;
/// How often the completion thread logs the frame counts.
const REPORT_EVERY: Duration = Duration::from_secs(10);
/// Times kept per interval of the log: ten seconds at 144 Hz, with room.
const TIMES: usize = 2048;
/// The refresh before a session names one.
const FALLBACK_HZ: f64 = 90.0;
/// A `Present` this soon after `PostPresent` returned was waiting behind its sleep: normal gaps
/// on the box are 200 µs and up, queued ones under 60 µs.
const QUEUED: Duration = Duration::from_micros(100);
/// At most one skipped sleep per second, so a compositor that always presents at once stays paced.
const RESYNC_EVERY: Duration = Duration::from_secs(1);
/// Queued presents in a row before a skip: one alone is a late frame, not a compositor ahead.
const RESYNC_RUN: u32 = 3;
/// Looks for a texture's semaphore before it goes without one: a second of frames at 90 Hz.
/// SteamVR associates one with the game's first write into the texture.
const RESOLVE_TRIES: u32 = 90;

/// How a swap texture may be used: what the driver asks vrserver for is what it imports with, as
/// an opaque descriptor's import must match the image it came from.
const TEXTURE_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::SAMPLED.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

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
    size: [f32; 2],
    format: vk::Format,
    srgb_codes: bool,
    /// Its process is SteamVR's own ([`steamvrs_own`]), and no VR game.
    steamvrs: bool,
    wait: Mutex<Wait>,
}

/// One layer of a frame: for each eye its texture and the region of it (uMin, vMin, uMax, vMax)
/// that fills the eye's window.
type Eyes = [(Arc<Texture>, [f32; 4]); 2];

/// What ends SteamVR's writes into a texture, as far as the resolver thread got.
#[derive(Debug, PartialEq)]
enum Wait<S = Arc<Semaphore>> {
    /// Not found yet: frames reading the texture are dropped meanwhile.
    Unknown {
        asked: bool,
        tries: u32,
    },
    Found(S),
    /// None after [`RESOLVE_TRIES`], or not importable: frames go unsynchronised.
    Missing,
}

impl<S> Default for Wait<S> {
    fn default() -> Self {
        Wait::Unknown {
            asked: false,
            tries: 0,
        }
    }
}

impl<S: Clone> Wait<S> {
    /// What one frame sees. `Pending(true)`: the first sight, which asks the resolver thread.
    fn sight(&mut self) -> Status<S> {
        match self {
            Wait::Found(s) => Status::Wait(s.clone()),
            Wait::Missing => Status::NoWait,
            Wait::Unknown { asked, .. } => Status::Pending(!std::mem::replace(asked, true)),
        }
    }

    /// The next state after a lookup found nothing.
    fn not_found(&self) -> Self {
        match self {
            Wait::Unknown { tries, .. } if tries + 1 < RESOLVE_TRIES => Wait::Unknown {
                asked: false,
                tries: tries + 1,
            },
            _ => Wait::Missing,
        }
    }
}

/// A texture's semaphore, for one frame.
#[derive(Debug, PartialEq)]
enum Status<S> {
    Wait(S),
    NoWait,
    /// A semaphore whose value runs past its counter: not waited for, as a missing one.
    Ahead,
    /// Not looked up yet; `true` when this frame asked for the lookup.
    Pending(bool),
}

/// The waits of a frame's textures; `None` while one is not looked up yet, and the frame drops.
fn gather<S>(statuses: impl IntoIterator<Item = Status<S>>) -> Option<Vec<S>> {
    let mut waits = Vec::new();
    for status in statuses {
        match status {
            Status::Wait(w) => waits.push(w),
            Status::NoWait | Status::Ahead => {}
            Status::Pending(_) => return None,
        }
    }
    Some(waits)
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
    /// The view of the session that lent the pool. A frame takes its windows and its strongest
    /// shape from here, so they belong to the session that its buffer belongs to.
    view: View,
    generation: u32,
    fourcc: u32,
    width: u32,
    height: u32,
    buffers: Vec<(vk::Image, vk::DeviceMemory, vk::ImageView)>,
}

/// A copy's objects. Only the thread that owns the slot touches its command pool: `render` while
/// the slot is idle, `free` before it marks the slot idle again.
struct Slot {
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    set: vk::DescriptorSet,
    /// A recorded copy owns the slot, until its fence signals or it never reaches the GPU.
    busy: AtomicBool,
    /// `PostPresent` gave up on this copy before its fence: SteamVR may have started the next
    /// write into its textures while the copy read them.
    suspect: AtomicBool,
}

/// The first idle slot from `next` on, in ring order.
fn pick(busy: &[bool], next: usize) -> Option<usize> {
    (0..busy.len())
        .map(|k| (next + k) % busy.len())
        .find(|&i| !busy[i])
}

/// `PostPresent`'s hold on the copy in `slot`: `wait` waits for its fence up to the time it is
/// given. `true`: the hold timed out, and the slot's copy is suspect.
fn hold(slot: &Slot, wait: impl FnOnce(Duration) -> bool) -> bool {
    let done = wait(HOLD);
    if !done {
        slot.suspect.store(true, Ordering::Relaxed);
    }
    !done
}

/// The copy `PostPresent` holds for.
struct Held {
    slot: Arc<Slot>,
    /// When `Present` had recorded it.
    recorded: Instant,
    /// Dropping it lets the completion thread go on ([`follow`]).
    holds: Sender<()>,
}

/// The completion thread's `wait` for a copy's fence, once `PostPresent`'s hold on the copy is over
/// (the sender of `hold_over` is gone) or `limit` has passed. A hold that ends late loses a refresh,
/// which the count of presents shows. On the RTX box no hold is late, while a completion thread
/// beside it sees the same copy end up to 10 ms later.
fn follow<T>(hold_over: &Receiver<()>, limit: Duration, wait: impl FnOnce() -> T) -> T {
    let _ = hold_over.recv_timeout(limit);
    wait()
}

/// One recorded copy, through the submit and completion threads.
struct Job {
    slot: Arc<Slot>,
    /// What the host gets once the copy ends well; it names the copy's buffer.
    ready: FrameReady,
    /// Each semaphore and the value that ends SteamVR's write, for the submit thread's wait.
    waits: Vec<(vk::Semaphore, u64)>,
    /// The same, held, to see a newer write when the copy ends.
    waited: Vec<(Arc<Semaphore>, u64)>,
    /// A texture had no semaphore: nothing orders the copy after its write.
    missing: bool,
    /// When the frame's `Present` began.
    began: Instant,
    /// When the submit thread called the copy's submit and when that call returned: the fence will
    /// signal.
    submitted: Option<[Instant; 2]>,
    /// Its sender goes when `PostPresent`'s hold on the copy ends.
    hold_over: Receiver<()>,
    _held: (Arc<Targets>, Vec<Arc<Texture>>),
}

impl Job {
    fn clean(&self) -> bool {
        let now = self.waited.iter().map(|(s, v)| (s.state.value(), *v));
        clean(now, self.missing, self.slot.suspect.load(Ordering::Relaxed))
    }
}

/// Whether a finished copy read whole frames. `waited`: per texture with a semaphore, its value
/// now beside the value the copy waited for; a write submitted since may have run during the copy.
/// `missing`: a texture had none, so nothing orders the copy after its write, and a copy
/// `PostPresent` gave up on (`suspect`) is known to be bad.
fn clean(mut waited: impl Iterator<Item = (u64, u64)>, missing: bool, suspect: bool) -> bool {
    waited.all(|(now, v)| now == v) && !(missing && suspect)
}

/// What a copy's end does with its buffer.
#[derive(Debug, PartialEq)]
enum End {
    /// To the host.
    Ready,
    /// Back to the free buffers, unshown.
    Back,
    /// The copy may still run: it keeps its buffer, its slot and what it reads.
    Stuck,
}

/// `done`: the copy's fence signalled. `pose_ok`: the frame's pose is finite.
fn end(submitted: bool, done: bool, clean: bool, pose_ok: bool) -> End {
    match (submitted, done) {
        (false, _) => End::Back,
        (true, false) => End::Stuck,
        (true, true) if clean && pose_ok => End::Ready,
        (true, true) => End::Back,
    }
}

#[derive(Default)]
struct Submitted {
    layers: Vec<[LayerEye; 2]>,
    target_ns: u64,
    pose: Pose,
}

struct Ring {
    descriptors: vk::DescriptorPool,
    slots: Vec<Arc<Slot>>,
    next: usize,
}

/// The last [`TIMES`] times one thread measured, in microseconds. That thread writes with no lock;
/// the completion thread reads what is new at each log line.
pub struct Times {
    us: [AtomicU32; TIMES],
    written: AtomicUsize,
    /// How many of `written` a log line has shown.
    read: AtomicUsize,
}

impl Default for Times {
    fn default() -> Self {
        Times {
            us: [const { AtomicU32::new(0) }; TIMES],
            written: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
        }
    }
}

impl Times {
    pub fn add(&self, took: Duration) {
        let us = took.as_micros().min(u32::MAX.into()) as u32;
        let at = self.written.load(Ordering::Relaxed);
        self.us[at % TIMES].store(us, Ordering::Relaxed);
        self.written.store(at + 1, Ordering::Release);
    }

    /// The times since the last call, the newest [`TIMES`] of them, smallest first.
    pub fn take(&self) -> Vec<u32> {
        let end = self.written.load(Ordering::Acquire);
        let from = self.read.swap(end, Ordering::Relaxed);
        let mut us: Vec<u32> = (from.max(end.saturating_sub(TIMES))..end)
            .map(|i| self.us[i % TIMES].load(Ordering::Relaxed))
            .collect();
        us.sort_unstable();
        us
    }
}

/// p50, p99 and the largest of sorted times; zeros for none.
fn marks(us: &[u32]) -> [u32; 3] {
    [50, 99, 100].map(|p| match (us.len() * p).div_ceil(100) {
        0 => 0,
        rank => us[rank - 1],
    })
}

/// [`marks`] as the log has them.
fn spread(us: &[u32]) -> String {
    let [p50, p99, max] = marks(us);
    format!("p50 {p50} p99 {p99} max {max} us")
}

/// How many of the times are over half a refresh.
fn long(us: &[u32], refresh: Duration) -> usize {
    let half = refresh / 2;
    us.iter()
        .filter(|&&t| Duration::from_micros(t.into()) > half)
        .count()
}

/// What the log's `run frame:` line shows. vrserver calls `RunFrame` from one thread, the only
/// writer of all but `ahead`.
#[derive(Default)]
pub struct Runs {
    pub calls: AtomicU64,
    /// From one call to the next.
    pub gaps: Times,
    /// The longest a controller's new report can have waited in the pose plane, which does not say
    /// when it was written: from the read before, which did not find it, to the
    /// `TrackedDevicePoseUpdated` that follows it.
    pub hands: Times,
    /// How far ahead of `SubmitLayer` SteamVR predicted the head pose its scene was drawn from.
    /// Only the compositor's thread writes it.
    ahead: Times,
}

impl Runs {
    /// The log's line of the calls since the last one. Past [`TIMES`] calls, the gaps are those of
    /// the newest.
    fn line(&self) -> String {
        format!(
            "run frame: {} calls, gaps {}, new hand reports told within {}, \
             scene pose predicted ahead {}",
            self.calls.swap(0, Ordering::Relaxed),
            spread(&self.gaps.take()),
            spread(&self.hands.take()),
            spread(&self.ahead.take()),
        )
    }
}

/// Counts for the log, beside the health the host gets.
#[derive(Default)]
struct Counts {
    runs: Runs,
    presents: AtomicU64,
    worst_ns: AtomicU64,
    /// From `PostPresent`'s return to the next `Present`: SteamVR's part of a frame.
    steamvr: Times,
    /// From `Present` to its copy's submit: the wait for SteamVR's writes, with the hand-over to
    /// the submit thread in it.
    writes: Times,
    /// From that submit until the completion thread saw the copy's fence: the driver's part.
    /// `writes` and `copy` count the same frames, whole copies only: one that is given back does
    /// not count.
    copy: Times,
    /// The submit call itself: `copy` starts with it, for the same frames.
    submit: Times,
    /// From that call's return until the completion thread began to wait for the copy. The rest of
    /// `copy` is that wait.
    handover: Times,
    /// From a recorded copy in `Present` to the call of `PostPresent`, which holds for it.
    post: Times,
    waited: AtomicU64,
    unwaited: AtomicU64,
    held_out: AtomicU64,
    overwritten: AtomicU64,
    /// SteamVR's writes did not end within [`WRITE_WAIT`].
    unreached: AtomicU64,
    stuck: AtomicU64,
    /// `PostPresent` skipped its sleep because the compositor ran a frame ahead.
    resynced: AtomicU64,
    /// The left eye's pixels of the last scene, and the shape that frame got.
    scene: Mutex<([f32; 2], Shape)>,
}

/// `PostPresent`'s pacing: the virtual vsync, when it last returned, how many presents in a row
/// were already waiting, and the last skipped sleep.
#[derive(Default)]
struct Pace {
    vsync: Option<Instant>,
    posted: Option<Instant>,
    run: u32,
    resynced: Option<Instant>,
    /// The last `PostPresent` skipped its sleep.
    skipped: bool,
    stays_logged: bool,
    /// The thread of the first `Present`, until `PostPresent` logs both.
    present_thread: Option<std::thread::ThreadId>,
    threads_logged: bool,
}

/// The session's refresh interval.
fn refresh(shared: &Shared) -> Duration {
    let hz = shared
        .state()
        .session
        .map_or(FALLBACK_HZ, |s| f64::from(s.refresh_mhz) / 1000.0);
    Duration::from_secs_f64(1.0 / hz)
}

/// Whether a `Present` arriving at `now` was queued behind the `PostPresent` that returned at
/// `posted`.
fn queued(posted: Option<Instant>, now: Instant) -> bool {
    posted.is_some_and(|p| now.saturating_duration_since(p) < QUEUED)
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
    held: Mutex<Option<Held>>,
    shapes: Mutex<Shapes>,
    pace: Mutex<Pace>,
    frame: AtomicU64,
    counts: Arc<Counts>,
    missing_logged: AtomicBool,
    ahead_logged: AtomicBool,
    /// The scene layer's format in the last frame: a change is logged.
    scene_logged: AtomicI32,
    /// The last process that drew the scene in float ([`float_scene`]); 0 before the first.
    float_pid: AtomicU32,
    /// Whether an HDR game ran in the last frame: a change is logged.
    hdr_logged: AtomicBool,
    /// The last VR game that drew the scene ([`game_scene`]); 0 before the first.
    game_pid: AtomicU32,
    /// Whether a VR game drew in the last frame: a change is logged.
    game_logged: AtomicBool,
    /// Whether each process that asked for textures is SteamVR's own, as last logged.
    judged: Mutex<HashMap<u32, bool>>,
    /// Each process, the kind of its layer, and what its field of view was found to be, once
    /// logged.
    placed_logged: Mutex<HashSet<(u32, &'static str, &'static str)>>,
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
        // SAFETY: every object is made on the live device. `Drop` destroys them after the
        // threads end, unless a copy still runs: then they stay for good.
        let (blend, ring) = unsafe { build(&gpu)? };
        let counts = Arc::new(Counts::default());
        let (tx, submits) = sync_channel(SLOTS);
        let (submitted, rx) = sync_channel(SLOTS);
        let (ask, asked) = channel();
        let threads = {
            let resolver_gpu = gpu.clone();
            let (submit_gpu, submit_counts) = (gpu.clone(), counts.clone());
            let submitter = std::thread::Builder::new()
                .name("pf-vr-submit".into())
                .spawn(move || submit(&submit_gpu, &submit_counts, submits, submitted))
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
            shapes: Mutex::default(),
            pace: Mutex::default(),
            frame: AtomicU64::new(0),
            counts,
            missing_logged: AtomicBool::new(false),
            ahead_logged: AtomicBool::new(false),
            scene_logged: AtomicI32::new(0),
            float_pid: AtomicU32::new(0),
            hdr_logged: AtomicBool::new(false),
            game_pid: AtomicU32::new(0),
            game_logged: AtomicBool::new(false),
            judged: Mutex::default(),
            placed_logged: Mutex::default(),
            jobs: Mutex::new(Some(tx)),
            asks: Mutex::new(Some(ask)),
            threads: Mutex::new(threads),
        }))
    }

    /// Where `RunFrame` puts its times.
    pub fn runs(&self) -> &Runs {
        &self.counts.runs
    }

    pub fn create_set(&self, pid: u32, desc: &SwapDesc) -> SwapSet {
        let format = vk::Format::from_raw(desc.format as i32);
        let Some(&(_, srgb_codes)) = TEXTURE_FORMATS.iter().find(|(f, _)| *f == format) else {
            ffi::log(&format!("swap texture format {} refused", desc.format));
            return SwapSet::default();
        };
        let mut made = Vec::new();
        for _ in 0..3 {
            let Some(handle) =
                ffi::new_image(desc.format, desc.width, desc.height, TEXTURE_USAGE.as_raw())
            else {
                break;
            };
            // SAFETY: a descriptor that comes back carries a reference, which the `Texture` or
            // the error path below drops.
            let fd = unsafe { ffi::pf_shim_fd(handle) };
            if fd < 0 {
                // SAFETY: the reference the image's creation holds; nothing else knows `handle`.
                unsafe { ffi::pf_shim_unref(handle) };
                break;
            }
            // SAFETY: `pf_shim_fd` hands a fresh descriptor the caller owns.
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            // SAFETY: a fresh import on the live device; the result owns what it makes.
            match unsafe { import_texture(&self.gpu, fd, format, desc.width, desc.height) } {
                Ok((image, memory, view)) => made.push((handle, image, memory, view)),
                Err(e) => {
                    ffi::log(&format!("swap texture import: {e}"));
                    // SAFETY: the creation's reference and `pf_shim_fd`'s; the failed import
                    // left nothing that reads the image.
                    unsafe {
                        ffi::pf_shim_unref(handle);
                        ffi::pf_shim_unref(handle);
                    }
                    break;
                }
            }
        }
        let set = [0, 1, 2].map(|i| made.get(i).map_or(0, |m| m.0));
        let (program, steamvrs) = steamvrs_own(Path::new("/proc"), pid);
        if lock(&self.judged).insert(pid, steamvrs) != Some(steamvrs) {
            let whose = if steamvrs {
                "steamvr's own"
            } else {
                "a game's"
            };
            let program = program.unwrap_or_else(|| "can't be read".into());
            ffi::log(&format!(
                "process {pid} is {whose}, program {}",
                program.display()
            ));
        }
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
                    size: [desc.width as f32, desc.height as f32],
                    format,
                    srgb_codes,
                    steamvrs,
                    wait: Mutex::default(),
                })
            })
            .collect();
        if textures.len() < 3 {
            for t in &textures {
                // SAFETY: the creation's reference, never handed to SteamVR: no set came back.
                unsafe { ffi::pf_shim_unref(t.handle) };
            }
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
        if !gone.is_empty() {
            ffi::log(&format!(
                "process {pid} released its {} swap textures",
                gone.len()
            ));
        }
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
            self.counts.runs.ahead.add(Duration::from_nanos(ahead));
            s.pose = pose_of(&eyes[0].pose);
        }
        if s.layers.len() < MAX_LAYERS {
            s.layers.push(*eyes);
        }
    }

    pub fn present(&self) {
        let start = Instant::now();
        {
            let mut pace = lock(&self.pace);
            let posted = pace.posted.take();
            if let Some(p) = posted {
                self.counts.steamvr.add(start.saturating_duration_since(p));
            }
            let q = queued(posted, start);
            pace.run = if q { pace.run + 1 } else { 0 };
            if std::mem::take(&mut pace.skipped) && q && !pace.stays_logged {
                pace.stays_logged = true;
                ffi::log("the compositor stays a frame ahead after a skipped vsync sleep");
            }
            pace.present_thread
                .get_or_insert_with(|| std::thread::current().id());
        }
        let frame = std::mem::take(&mut *lock(&self.submitted));
        let mut marks = [start; 3];
        self.render(frame, start, &mut marks);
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
        let held = lock(&self.held).take();
        if let Some(held) = held {
            self.counts.post.add(held.recorded.elapsed());
            let wait = |limit: Duration| {
                // SAFETY: a fence of the live device; waiting needs no exclusion.
                let done = unsafe {
                    self.gpu
                        .dev
                        .wait_for_fences(&[held.slot.fence], true, limit.as_nanos() as u64)
                };
                done.is_ok()
            };
            if hold(&held.slot, wait) {
                self.counts.held_out.fetch_add(1, Ordering::Relaxed);
            }
            // Before the sleep below: the completion thread hands the frame on from here.
            drop(held.holds);
        }
        let interval = refresh(&self.shared);
        let now = Instant::now();
        let mut pace = lock(&self.pace);
        if let Some(present) = pace.present_thread.filter(|_| !pace.threads_logged) {
            pace.threads_logged = true;
            let post = std::thread::current().id();
            ffi::log(&format!(
                "present on thread {present:?}, post-present on {post:?}"
            ));
        }
        // The compositor's next frames were already under way: waiting for the vsync would keep
        // it a frame ahead, writing into textures a copy still reads. No vsync happens now, so
        // none is reported.
        let spaced = pace.resynced.is_none_or(|t| now - t >= RESYNC_EVERY);
        if pace.run >= RESYNC_RUN && spaced {
            self.counts.resynced.fetch_add(1, Ordering::Relaxed);
            (pace.resynced, pace.posted) = (Some(now), Some(now));
            (pace.run, pace.skipped) = (0, true);
            return;
        }
        let mut next = pace.vsync.map_or(now, |v| v + interval);
        if next < now {
            let behind = (now - next).as_nanos() / interval.as_nanos() + 1;
            next += interval * behind as u32;
        }
        pace.vsync = Some(next);
        drop(pace);
        std::thread::sleep(next - now);
        ffi::pf_shim_vsync();
        lock(&self.pace).posted = Some(Instant::now());
    }

    fn drop_frame(&self) {
        self.shared
            .stats
            .frames_dropped
            .fetch_add(1, Ordering::Relaxed);
    }

    /// `began`: when `Present` did. `marks`: when the buffer was taken, the waits found, the copy
    /// recorded.
    fn render(&self, frame: Submitted, began: Instant, marks: &mut [Instant; 3]) {
        let Some(targets) = lock(&self.targets).clone() else {
            return;
        };
        let layers = self.layers(&frame.layers, &targets.view.eyes);
        let Some(scene) = layers.first().map(|eyes| eyes[0].0.format) else {
            return;
        };
        if self.scene_logged.swap(scene.as_raw(), Ordering::Relaxed) != scene.as_raw() {
            ffi::log(&format!("scene layer format {scene:?}"));
        }
        let drawn = float_scene(&layers, |(t, _)| (t.pid, t.format));
        let game = game_scene(&layers, |(t, _)| (t.pid, t.steamvrs));
        let (hdr, vr_pid) = {
            let map = lock(&self.textures);
            let float = map.values().filter(|t| t.format == FLOAT).map(|t| t.pid);
            (
                still_holds(&self.float_pid, drawn, float),
                drawing_pid(&self.game_pid, game, map.values().map(|t| t.pid)),
            )
        };
        let vr_game = vr_pid != 0;
        if self.hdr_logged.swap(hdr, Ordering::Relaxed) != hdr {
            let pid = self.float_pid.load(Ordering::Relaxed);
            let state = if hdr { "holds" } else { "let go of its" };
            ffi::log(&format!("process {pid} {state} float textures"));
        }
        if self.game_logged.swap(vr_game, Ordering::Relaxed) != vr_game {
            let pid = self.game_pid.load(Ordering::Relaxed);
            let state = if vr_game { "draws" } else { "stopped drawing" };
            ffi::log(&format!("process {pid} {state} in vr"));
        }
        let textures = unique(&layers);
        // Every texture is looked at, so each one not looked up yet is asked for this frame.
        let statuses: Vec<_> = textures.iter().map(|t| self.wait_of(t)).collect();
        let none = statuses.iter().any(|s| matches!(s, Status::NoWait));
        let Some(waits) = gather(statuses) else {
            self.drop_frame();
            return;
        };
        let mut ring = lock(&self.ring);
        let busy: Vec<bool> = ring
            .slots
            .iter()
            .map(|s| s.busy.load(Ordering::Acquire))
            .collect();
        let Some(at) = pick(&busy, ring.next) else {
            self.drop_frame();
            return;
        };
        let slot = ring.slots[at].clone();
        let Some((generation, index)) = self.take(&targets) else {
            self.drop_frame();
            return;
        };
        ring.next = (at + 1) % SLOTS;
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
        if none && !self.missing_logged.swap(true, Ordering::Relaxed) {
            ffi::log("a swap texture has no semaphore: its frames are copied unsynchronised");
        }
        let pq = targets.fourcc == pf_vr_proto::XB30;
        marks[1] = Instant::now();
        let (shape, squeeze) = self.squeeze(&targets.view, &layers, began);
        // SAFETY: the slot is idle, so this thread alone uses its command pool, which `free`
        // reset; every handle below is live and held by the job until the fence signals.
        let recorded = unsafe { self.record(&slot, &targets, index, &layers, pq, &squeeze) };
        if let Err(e) = recorded {
            ffi::log(&format!("frame copy: {e}"));
            self.abandon(&slot, generation, index);
            return;
        }
        marks[2] = Instant::now();
        slot.suspect.store(false, Ordering::Relaxed);
        slot.busy.store(true, Ordering::Release);
        let (holds, hold_over) = channel();
        *lock(&self.held) = Some(Held {
            slot: slot.clone(),
            recorded: marks[2],
            holds,
        });
        let job = Job {
            slot,
            ready: FrameReady {
                frame: self.frame.fetch_add(1, Ordering::Relaxed),
                target_ns: frame.target_ns,
                generation,
                index,
                range: if pq { range::PQ } else { range::SDR },
                hdr_game: hdr.into(),
                dashboard: self.shared.dashboard(),
                vr_pid,
                pose: frame.pose,
                shape,
            },
            waits: waits.iter().map(|w| (w.0, w.1)).collect(),
            submitted: None,
            hold_over,
            waited: waits.into_iter().map(|w| (w.2, w.1)).collect(),
            missing: !found,
            began,
            _held: (targets, textures),
        };
        let sent = match lock(&self.jobs).as_ref() {
            Some(tx) => tx.send(job).map_err(|e| e.0),
            None => Err(job),
        };
        if let Err(job) = sent {
            lock(&self.held).take();
            self.abandon(&job.slot, job.ready.generation, job.ready.index);
        }
    }

    /// The frame's shape, by the pixels its scene has in the headset's window, and what the shader
    /// needs to draw it. `layers` is not empty.
    fn squeeze(&self, view: &View, layers: &[Eyes], now: Instant) -> (Shape, Squeeze) {
        let eyes = &layers[0];
        let pid = eyes[0].0.pid;
        let scene = Scene::of([0, 1].map(|e| (eyes[e].0.size, eyes[e].1)));
        let (shape, moved) = lock(&self.shapes).of(*view, pid, scene, now);
        let [[width, height], _] = scene.pixels;
        if moved {
            ffi::log(&format!(
                "process {pid} draws {width:.0}x{height:.0} for the left eye: shape {:.3} {:.3}",
                shape[0], shape[1]
            ));
        }
        *lock(&self.counts.scene) = ([width, height], shape);
        (shape, view.squeeze(shape))
    }

    /// Undoes a copy that never reached the submit thread: its buffer goes back and its slot is
    /// reset and freed.
    fn abandon(&self, slot: &Slot, generation: u32, index: u32) {
        if let Some(link) = self.shared.link().as_mut() {
            link.untake(generation, index);
        }
        free(&self.gpu, slot);
    }

    /// The layers whose textures are known and whose bounds are sane, each with the region to
    /// show; none without the scene. A game's scene is placed by its own field of view. SteamVR's
    /// own scene and every overlay are not: no public text says what their matrices describe.
    fn layers(&self, submitted: &[[LayerEye; 2]], headset: &[[f32; 4]; 2]) -> Vec<Eyes> {
        let map = lock(&self.textures);
        let mut out = Vec::new();
        let mut lines = Vec::new();
        for (n, layer) in submitted.iter().enumerate() {
            let eye = |e: &LayerEye| {
                let b = e.bounds;
                let sane =
                    b.iter().all(|v| (0.0..=1.0).contains(v)) && b[0] != b[2] && b[1] != b[3];
                Some((map.get(&e.texture)?.clone(), b)).filter(|_| sane)
            };
            let mut pair = match (eye(&layer[0]), eye(&layer[1])) {
                (Some(l), Some(r)) => [l, r],
                _ if n == 0 => return Vec::new(),
                _ => continue,
            };
            let steamvrs = pair.iter().any(|(t, _)| t.steamvrs);
            let own = [0, 1].map(|i| fov::place(&layer[i].projection, headset[i], pair[i].1));
            let (regions, how) = fov::pair(own, [pair[0].1, pair[1].1]);
            let what = match (n, steamvrs) {
                (0, false) => {
                    (pair[0].1, pair[1].1) = (regions[0], regions[1]);
                    "scene"
                }
                (0, true) => "steamvr's own scene, left as it is",
                _ => "overlay, left as it is",
            };
            let pid = pair[0].0.pid;
            if lock(&self.placed_logged).insert((pid, what, how)) {
                let [l, r] = [0, 1].map(|i| sight(&layer[i]));
                lines.push(format!(
                    "process {pid} {what}: its field of view {how}; left {l}; right {r}"
                ));
            }
            out.push(pair);
        }
        drop(map);
        lines.iter().for_each(|l| ffi::log(l));
        out
    }

    /// A free buffer of the imported pool. A buffer of another pool goes back.
    fn take(&self, targets: &Targets) -> Option<(u32, u32)> {
        let mut guard = self.shared.link();
        let link = guard.as_mut()?;
        let (generation, index) = link.take()?;
        if !ours(
            (generation, index),
            targets.generation,
            targets.buffers.len(),
        ) {
            link.untake(generation, index);
            return None;
        }
        Some((generation, index))
    }

    /// The semaphore and value that end SteamVR's last write into `t`. A texture not looked up
    /// yet goes to the resolver thread: the lookup calls into vrserver, too slow for `Present`.
    fn wait_of(&self, t: &Arc<Texture>) -> Status<(vk::Semaphore, u64, Arc<Semaphore>)> {
        let sight = lock(&t.wait).sight();
        let s = match sight {
            Status::Wait(s) => s,
            Status::NoWait => return Status::NoWait,
            Status::Ahead => return Status::Ahead,
            Status::Pending(ask) => {
                if let Some(tx) = lock(&self.asks).as_ref().filter(|_| ask) {
                    let _ = tx.send(t.clone());
                }
                return Status::Pending(ask);
            }
        };
        let value = s.state.value();
        // SAFETY: a semaphore of the live device, held by `s`.
        let reached = unsafe { self.gpu.dev.get_semaphore_counter_value(s.raw) };
        match reached {
            Ok(r) if value <= r.saturating_add(MAX_AHEAD) => Status::Wait((s.raw, value, s)),
            _ => {
                if !self.ahead_logged.swap(true, Ordering::Relaxed) {
                    ffi::log(&format!(
                        "a swap texture's semaphore value {value} runs past its counter \
                         {reached:?}: the frame is copied unsynchronised"
                    ));
                }
                Status::Ahead
            }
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
        layers: &[Eyes],
        pq: bool,
        squeeze: &Squeeze,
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
        let block = squeeze.bytes();
        let mut inline = vk::WriteDescriptorSetInlineUniformBlock::default().data(&block);
        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(slot.set)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .image_info(&infos),
            vk::WriteDescriptorSet::default()
                .dst_set(slot.set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::INLINE_UNIFORM_BLOCK)
                .descriptor_count(block.len() as u32)
                .push_next(&mut inline),
        ];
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

        // SAFETY: per the contract: the slot is idle and this thread owns its pool and set.
        unsafe {
            dev.update_descriptor_sets(&writes, &[]);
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

/// Whether a taken buffer, `(generation, index)`, is one of the imported pool's `count`.
fn ours((generation, index): (u32, u32), pool_generation: u32, count: usize) -> bool {
    generation == pool_generation && (index as usize) < count
}

/// The new pool replaces the imported one at once; copies in flight keep the old one alive.
pub struct FrameEvents(pub Arc<Frames>);

impl FrameEvents {
    /// Swaps in `targets`; the old pool goes outside the lock, as its release waits on the driver.
    fn set(&self, targets: Option<Arc<Targets>>) {
        let old = std::mem::replace(&mut *lock(&self.0.targets), targets);
        drop(old);
    }
}

impl Events for FrameEvents {
    fn pool(&mut self, pool: Pool, fds: Vec<OwnedFd>) {
        // The thread that calls this set the session, before its pool.
        let session = self.0.shared.state().session;
        let targets = session.ok_or("no session".into()).and_then(|s| {
            // SAFETY: a fresh import on the live device; the result owns what it makes.
            unsafe { import_pool(&self.0.gpu, &s, &pool, fds) }
        });
        match targets {
            Ok(t) => {
                ffi::log(&format!(
                    "lent pool {}: {}x{} {:#x} on GPU {:016x}",
                    pool.generation,
                    pool.width,
                    pool.height,
                    pool.fourcc,
                    self.0.gpu.adapter_id()
                ));
                self.set(Some(Arc::new(t)));
            }
            Err(e) => {
                ffi::log(&format!("lent pool import: {e}"));
                self.set(None);
            }
        }
    }

    fn gone(&mut self) {
        self.set(None);
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        // The completion thread does not wait for a `PostPresent` that will not come.
        lock(&self.held).take();
        lock(&self.jobs).take();
        lock(&self.asks).take();
        for t in lock(&self.threads).drain(..) {
            let _ = t.join();
        }
        let ring = lock(&self.ring);
        if ring.slots.iter().any(|s| s.busy.load(Ordering::Acquire)) {
            // A copy may still run on them: the device and the objects stay, never destroyed.
            ffi::log("frame copies still run at unload: their Vulkan objects stay");
            std::mem::forget(self.gpu.clone());
            return;
        }
        // SAFETY: the completion thread ended and no slot is busy, so every submitted copy's
        // fence signalled and nothing on the GPU uses these objects.
        unsafe {
            let dev = &self.gpu.dev;
            for s in &ring.slots {
                dev.destroy_fence(s.fence, None);
                dev.destroy_command_pool(s.pool, None);
            }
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
        // SAFETY: the reference `pf_shim_fd` took, this texture's; its image is gone. The
        // creation's reference went to SteamVR with the set, and SteamVR drops it.
        unsafe { ffi::pf_shim_unref(self.handle) };
    }
}

impl Drop for Semaphore {
    fn drop(&mut self) {
        // SAFETY: no copy waits on this semaphore any more; it is this value's own.
        unsafe { self.gpu.dev.destroy_semaphore(self.raw, None) };
        // SAFETY: the reference `pf_shim_fd` took for this semaphore; its import is gone.
        unsafe { ffi::pf_shim_unref(self.handle) };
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
            None => lock(&t.wait).not_found(),
        };
        *lock(&t.wait) = next;
    }
}

/// Waits, bounded, for SteamVR's writes into each copy's textures, then submits the copy with no
/// GPU wait, off `Present`: the driver's submit can stall for milliseconds. A copy whose writes
/// did not end in time, or that fails to submit, goes back to the host untouched.
fn submit(gpu: &Gpu, counts: &Counts, jobs: Receiver<Job>, completion: SyncSender<Job>) {
    for mut job in jobs {
        let semaphores: Vec<_> = job.waits.iter().map(|w| w.0).collect();
        let values: Vec<_> = job.waits.iter().map(|w| w.1).collect();
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        // SAFETY: the job holds every semaphore it waits for.
        let reached = semaphores.is_empty()
            || unsafe { gpu.dev.wait_semaphores(&info, WRITE_WAIT.as_nanos() as u64) }.is_ok();
        if reached {
            let cmds = [job.slot.cmd];
            let info = vk::SubmitInfo::default().command_buffers(&cmds);
            let called = Instant::now();
            // SAFETY: the job holds the recorded buffer, its slot and everything the copy reads;
            // the queue lock serialises the submit.
            let sent = unsafe {
                gpu.dev
                    .queue_submit(*lock(&gpu.queue), &[info], job.slot.fence)
            };
            let returned = Instant::now();
            if let Err(e) = sent {
                ffi::log(&format!("frame copy submit: {e}"));
            }
            job.submitted = sent.is_ok().then_some([called, returned]);
        } else {
            counts.unreached.fetch_add(1, Ordering::Relaxed);
        }
        if let Err(e) = completion.send(job) {
            // Unload ended the completion thread: a running copy keeps what it reads.
            if e.0.submitted.is_some() {
                std::mem::forget(e.0);
            }
        }
    }
}

/// Each copy's end: `PostPresent`'s hold over ([`follow`]), the fence, then the host told. A copy
/// that never reached the GPU, that `PostPresent` gave up on or that carries a broken pose hands
/// its buffer back unwritten. A copy whose fence does not signal within [`COPY_WAIT`] is stuck: it
/// keeps its buffer and slot until the fence signals, and at unload whatever it holds is left
/// undestroyed.
fn complete(gpu: &Gpu, shared: &Shared, counts: &Counts, jobs: Receiver<Job>) {
    use std::sync::mpsc::RecvTimeoutError;
    let mut report_at = Instant::now() + REPORT_EVERY;
    let mut stuck: Vec<Job> = Vec::new();
    let (mut fence_logged, mut all_logged) = (false, false);
    let mut fence_error = |e: vk::Result| {
        if !std::mem::replace(&mut fence_logged, true) {
            ffi::log(&format!(
                "frame copy fence: {e}: its slot and buffer stay out"
            ));
        }
    };
    loop {
        let next = jobs.recv_timeout(STUCK_POLL);
        for job in std::mem::take(&mut stuck) {
            // SAFETY: a fence of the live device; the job holds its slot.
            match unsafe { gpu.dev.get_fence_status(job.slot.fence) } {
                Ok(true) => give_back(gpu, shared, job),
                Ok(false) => stuck.push(job),
                Err(e) => {
                    fence_error(e);
                    stuck.push(job);
                }
            }
        }
        if stuck.len() == SLOTS && !std::mem::replace(&mut all_logged, true) {
            ffi::log("every frame copy is stuck: no frame reaches the host");
        }
        if Instant::now() >= report_at {
            report_at = Instant::now() + REPORT_EVERY;
            report(shared, counts).iter().for_each(|l| ffi::log(l));
        }
        let job = match next {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let submitted = job.submitted.is_some();
        let begun = Instant::now();
        let done = submitted && {
            let waited = follow(&job.hold_over, HOLD, || {
                // SAFETY: a fence of the live device; the job holds its slot.
                unsafe {
                    gpu.dev
                        .wait_for_fences(&[job.slot.fence], true, COPY_WAIT.as_nanos() as u64)
                }
            });
            match waited {
                Err(vk::Result::TIMEOUT) | Ok(()) => {}
                Err(e) => fence_error(e),
            }
            waited.is_ok()
        };
        let ended = Instant::now();
        let clean = done && job.clean();
        if done && !clean {
            counts.overwritten.fetch_add(1, Ordering::Relaxed);
        }
        match end(submitted, done, clean, job.ready.pose.is_finite()) {
            End::Ready => {
                if let Some([called, returned]) = job.submitted {
                    let add = |t: &Times, from, to: Instant| {
                        t.add(to.saturating_duration_since(from));
                    };
                    add(&counts.writes, job.began, called);
                    add(&counts.copy, called, ended);
                    add(&counts.submit, called, returned);
                    add(&counts.handover, returned, begun);
                }
                ready(gpu, shared, job);
            }
            End::Back => give_back(gpu, shared, job),
            End::Stuck => {
                if counts.stuck.fetch_add(1, Ordering::Relaxed) == 0 {
                    ffi::log("a frame copy did not finish: its slot and buffer stay out");
                }
                stuck.push(job);
            }
        }
    }
    // Unload: one bounded wait. A copy still running then keeps everything it holds, for good.
    let fences: Vec<_> = stuck.iter().map(|j| j.slot.fence).collect();
    if !fences.is_empty() {
        // SAFETY: fences of the live device; the jobs hold their slots.
        let _ = unsafe {
            gpu.dev
                .wait_for_fences(&fences, true, STUCK_POLL.as_nanos() as u64)
        };
    }
    for job in stuck {
        // SAFETY: as above.
        if unsafe { gpu.dev.get_fence_status(job.slot.fence) }.unwrap_or(false) {
            give_back(gpu, shared, job);
        } else {
            std::mem::forget(job);
        }
    }
}

/// What the log gets every [`REPORT_EVERY`]: the frame counts, the times of the frame path's own
/// calls, and [`Runs::line`]. The presents, the scene, the worst and every time are since the last
/// lines; the other counts are since the driver started. The scene is the last frame's, by its
/// left eye, and 0x0 when none came. Each line stays under 500 characters, the longest that is
/// known to reach SteamVR's log whole.
fn report(shared: &Shared, counts: &Counts) -> [String; 3] {
    let times = |t: &Times| spread(&t.take());
    let copy = counts.copy.take();
    let ([width, height], [across, down]) = std::mem::take(&mut *lock(&counts.scene));
    let frames = format!(
        "frames: {} presents, scene {width:.0}x{height:.0} shape {across:.3} {down:.3}, \
         worst {} us, {} over 5 ms, {} dropped, {} held out, \
         {} overwritten, {} unreached, {} stuck, {} resynced, semaphore waits {} of {}, \
         steamvr {}, writes {}, copy {}, {} of {} copies over half a refresh",
        counts.presents.swap(0, Ordering::Relaxed),
        counts.worst_ns.swap(0, Ordering::Relaxed) / 1000,
        shared.stats.presents_late.load(Ordering::Relaxed),
        shared.stats.frames_dropped.load(Ordering::Relaxed),
        counts.held_out.load(Ordering::Relaxed),
        counts.overwritten.load(Ordering::Relaxed),
        counts.unreached.load(Ordering::Relaxed),
        counts.stuck.load(Ordering::Relaxed),
        counts.resynced.load(Ordering::Relaxed),
        counts.waited.load(Ordering::Relaxed),
        counts.waited.load(Ordering::Relaxed) + counts.unwaited.load(Ordering::Relaxed),
        times(&counts.steamvr),
        times(&counts.writes),
        spread(&copy),
        long(&copy, refresh(shared)),
        copy.len(),
    );
    let calls = format!(
        "frame calls: submit {}, handover {}, postpresent {}",
        times(&counts.submit),
        times(&counts.handover),
        times(&counts.post),
    );
    [frames, calls, counts.runs.line()]
}

/// Hands a finished copy's buffer to the host and frees its slot.
fn ready(gpu: &Gpu, shared: &Shared, job: Job) {
    let sent = shared
        .link()
        .as_mut()
        .is_some_and(|link| matches!(link.ready(job.ready), Ok(true)));
    if !sent {
        shared.stats.frames_dropped.fetch_add(1, Ordering::Relaxed);
    }
    free(gpu, &job.slot);
}

/// Gives a copy's buffer back unshown and frees its slot; the copy is not on the GPU any more.
fn give_back(gpu: &Gpu, shared: &Shared, job: Job) {
    if let Some(link) = shared.link().as_mut() {
        link.untake(job.ready.generation, job.ready.index);
    }
    shared.stats.frames_dropped.fetch_add(1, Ordering::Relaxed);
    free(gpu, &job.slot);
}

/// Resets the slot's command pool, then frees the slot. A reset can take 3 ms on NVIDIA, so it
/// runs off `Present` where it can.
fn free(gpu: &Gpu, slot: &Slot) {
    // SAFETY: the copy's fence signalled or the copy was never submitted, so the buffer is not
    // pending; the caller owns the slot, so no other thread uses its pool until `busy` clears.
    let _ = unsafe { gpu.dev.reset_command_pool(slot.pool, Default::default()) };
    slot.busy.store(false, Ordering::Release);
}

/// The one format that holds light above SDR white: `A2B10G10R10` is linear but ends at 1.0.
const FLOAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;

/// The process that drew the scene in float. The scene is the first layer; the others are
/// overlays and do not count. `of`: a texture's process and format.
fn float_scene<T>(layers: &[[T; 2]], of: impl Fn(&T) -> (u32, vk::Format)) -> Option<u32> {
    let (pid, _) = layers.first()?.iter().map(of).find(|(_, f)| *f == FLOAT)?;
    Some(pid)
}

/// The VR game that drew the scene, the first layer. `of`: a texture's process, and whether that
/// process is SteamVR's own.
fn game_scene<T>(layers: &[[T; 2]], of: impl Fn(&T) -> (u32, bool)) -> Option<u32> {
    let (pid, _) = layers.first()?.iter().map(of).find(|(_, own)| !own)?;
    Some(pid)
}

/// Whether the last process that `drawn` named still holds a texture of the kind it was named
/// for. The layer drawn now can't tell: while the dashboard is open, SteamVR hands over one 8-bit
/// layer of its own in place of the game's. `held`: the process of each texture of that kind.
fn still_holds(last: &AtomicU32, drawn: Option<u32>, mut held: impl Iterator<Item = u32>) -> bool {
    if let Some(pid) = drawn {
        last.store(pid, Ordering::Relaxed);
    }
    let game = last.load(Ordering::Relaxed);
    held.any(|pid| pid == game)
}

/// The process of the VR game that draws, or 0 once the last one that `drawn` named holds no
/// texture ([`still_holds`]). `last` keeps naming a game that left.
fn drawing_pid(last: &AtomicU32, drawn: Option<u32>, held: impl Iterator<Item = u32>) -> u32 {
    if still_holds(last, drawn, held) {
        last.load(Ordering::Relaxed)
    } else {
        0
    }
}

/// The program of process `pid`, and whether it is one in SteamVR's own folder, as its compositor
/// and SteamVR Home are. The folder is three above this process's own program,
/// `bin/linux64/vrserver`. The compositor holds a file capability, so its `exe` link reads for
/// nobody and its command line answers. That names the path as it was typed, `/home/…` where the
/// kernel says `/var/home/…`, so links are resolved on both sides. A process that can't be read is
/// a game's.
fn steamvrs_own(proc: &Path, pid: u32) -> (Option<PathBuf>, bool) {
    let link = |pid: &str| std::fs::read_link(proc.join(pid).join("exe")).ok();
    let resolved = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let folder = link("self").and_then(|exe| Some(resolved(exe.ancestors().nth(3)?)));
    let pid = pid.to_string();
    let first = || {
        use std::os::unix::ffi::OsStrExt;
        let argv = std::fs::read(proc.join(&pid).join("cmdline")).ok()?;
        let arg = argv.split(|b| *b == 0).next()?;
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(arg)))
    };
    let program = link(&pid).or_else(first).map(|exe| resolved(&exe));
    let own = matches!((&program, &folder), (Some(p), Some(f)) if p.starts_with(f));
    (program, own)
}

/// Each texture once, in layer order.
fn unique(layers: &[Eyes]) -> Vec<Arc<Texture>> {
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
        .usage(TEXTURE_USAGE)
        .push_next(&mut external);
    // SAFETY: per the contract.
    unsafe { bind_import(gpu, &info, fd, opaque, format, None) }
}

/// The buffers of `session`'s lent pool as colour attachments, each from its dmabuf.
///
/// # Safety
/// The device is live; the caller owns what comes back.
unsafe fn import_pool(
    gpu: &Arc<Gpu>,
    session: &SessionStart,
    pool: &Pool,
    fds: Vec<OwnedFd>,
) -> Result<Targets, String> {
    let sizes: Vec<u64> = fds
        .iter()
        .map(|fd| rustix::fs::seek(fd, rustix::fs::SeekFrom::End(0)).unwrap_or(0))
        .collect();
    // SAFETY: a plain query on the live instance.
    let limits = unsafe { gpu.instance.get_physical_device_properties(gpu.pdev) }.limits;
    let format = pool_format(pool, &gpu.caps, &sizes, limits.max_image_dimension2_d)?;
    let mut targets = Targets {
        gpu: gpu.clone(),
        view: View::of(session, [pool.width / 2, pool.height]),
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
        let lent = Some((&gpu.memory_fd, sizes[i]));
        // SAFETY: per the contract.
        let made = unsafe { bind_import(gpu, &info, fd, dmabuf, format, lent) };
        targets
            .buffers
            .push(made.map_err(|e| format!("buffer {i}: {e}"))?);
    }
    Ok(targets)
}

/// The Vulkan format of a pool the host lent: one this device listed in its caps, two eyes wide,
/// no side over `max_dim`, with a buffer per descriptor whose rows hold a row of pixels and fit
/// in it. `sizes`: each buffer's length in bytes. The host is a peer here, so nothing of the pool
/// is trusted; `bind_import` also checks the size the device needs, which a tiled layout sets.
fn pool_format(
    pool: &Pool,
    caps: &[FormatModifier],
    sizes: &[u64],
    max_dim: u32,
) -> Result<vk::Format, String> {
    let listed = caps
        .iter()
        .any(|c| c.fourcc == pool.fourcc && c.modifier == pool.modifier);
    let format = FORMATS
        .iter()
        .find(|(f, _)| *f == pool.fourcc && listed)
        .map(|f| f.1)
        .ok_or_else(|| {
            format!(
                "pool format {:#x} modifier {:#x}",
                pool.fourcc, pool.modifier
            )
        })?;
    if pool.width < 2
        || pool.width % 2 != 0
        || pool.height == 0
        || pool.width > max_dim
        || pool.height > max_dim
        || sizes.len() != pool.count as usize
    {
        return Err(format!(
            "pool {}x{} of {}",
            pool.width, pool.height, pool.count
        ));
    }
    for (i, &size) in sizes.iter().enumerate() {
        let (stride, offset) = (pool.strides.get(i), pool.offsets.get(i));
        // Both pool formats take four bytes a pixel.
        let need = stride
            .zip(offset)
            .filter(|(s, _)| u64::from(**s) >= u64::from(pool.width) * 4)
            .map(|(&s, &o)| u64::from(o) + u64::from(s) * u64::from(pool.height));
        if need.is_none_or(|n| n > size) {
            return Err(format!("pool buffer {i} holds {size} bytes"));
        }
    }
    Ok(format)
}

/// Creates the image, imports `fd` as its dedicated memory, binds it and makes a view. `dmabuf`:
/// for a lent buffer, the extension and the buffer's length, which must hold what the image
/// needs. On an error nothing is left behind; `fd` is consumed either way.
///
/// # Safety
/// The device is live; the caller owns what comes back.
unsafe fn bind_import(
    gpu: &Gpu,
    info: &vk::ImageCreateInfo<'_>,
    fd: OwnedFd,
    handle_type: vk::ExternalMemoryHandleTypeFlags,
    format: vk::Format,
    dmabuf: Option<(&ash::khr::external_memory_fd::Device, u64)>,
) -> Result<(vk::Image, vk::DeviceMemory, vk::ImageView), vk::Result> {
    use std::os::fd::AsRawFd;
    let dev = &gpu.dev;
    // SAFETY: per the contract; each object made is destroyed on the error paths below.
    unsafe {
        let image = dev.create_image(info, None)?;
        let needs = dev.get_image_memory_requirements(image);
        let (mut bits, size) = (needs.memory_type_bits, needs.size);
        if let Some((m, length)) = dmabuf {
            if size > length {
                dev.destroy_image(image, None);
                return Err(vk::Result::ERROR_INVALID_EXTERNAL_HANDLE);
            }
            let mut props = vk::MemoryFdPropertiesKHR::default();
            if m.get_memory_fd_properties(handle_type, fd.as_raw_fd(), &mut props)
                .is_ok()
            {
                bits &= props.memory_type_bits;
            }
        }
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
    // SAFETY: the reference a descriptor carries goes with the `Semaphore`, or on an error below.
    let fd = unsafe { ffi::pf_shim_fd(handle) };
    if fd < 0 {
        return Err("no descriptor".into());
    }
    // SAFETY: `pf_shim_fd` hands a fresh descriptor the caller owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut ty = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
    let info = vk::SemaphoreCreateInfo::default().push_next(&mut ty);
    // SAFETY: per the contract; on an error the semaphore is destroyed and the reference dropped.
    unsafe {
        let raw = match gpu.dev.create_semaphore(&info, None) {
            Ok(raw) => raw,
            Err(e) => {
                ffi::pf_shim_unref(handle);
                return Err(e.to_string());
            }
        };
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

/// What a layer says of its field of view, for the log.
fn sight(e: &LayerEye) -> String {
    let [x, y, _, w] = &e.projection;
    let depth = if e.depth == 0 { "no" } else { "yes" };
    format!(
        "rows {x:?} {y:?} last {w:?} bounds {:?} depth {depth}",
        e.bounds
    )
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
        // An inline block's count is its bytes. It lives in the set, so the frame that writes the
        // set writes it too, and there is no buffer to keep in step.
        let block = Squeeze::SIZE as u32;
        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(count)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::INLINE_UNIFORM_BLOCK)
                .descriptor_count(block)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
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
        let sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(count * SLOTS as u32),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::INLINE_UNIFORM_BLOCK)
                .descriptor_count(block * SLOTS as u32),
        ];
        let mut inline = vk::DescriptorPoolInlineUniformBlockCreateInfo::default()
            .max_inline_uniform_block_bindings(SLOTS as u32);
        let descriptors = dev
            .create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(SLOTS as u32)
                    .pool_sizes(&sizes)
                    .push_next(&mut inline),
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
        for set in sets {
            let pool = dev
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default().queue_family_index(gpu.family),
                    None,
                )
                .map_err(err("command pool"))?;
            let cmd = dev
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .map_err(err("command buffer"))?[0];
            let fence = dev
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .map_err(err("fence"))?;
            slots.push(Arc::new(Slot {
                pool,
                cmd,
                fence,
                set,
                busy: AtomicBool::new(false),
                suspect: AtomicBool::new(false),
            }));
        }
        let ring = Ring {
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
mod on_gpu;

#[cfg(test)]
mod tests {
    use super::*;
    use pf_vr_proto::shape::FLAT;

    fn close(a: [f32; 4], b: [f32; 4]) -> bool {
        // q and -q are one rotation.
        let d = |s: f32| a.iter().zip(b).all(|(x, y)| (x - s * y).abs() < 1e-5);
        d(1.0) || d(-1.0)
    }

    /// `PostPresent` paces at the session's rate to the millihertz, and at 90 Hz with no session.
    #[test]
    fn the_refresh_interval_is_the_sessions() {
        let shared = Shared::default();
        let at = |refresh_mhz| pf_vr_proto::msg::SessionStart {
            session: 1,
            eye_width: 64,
            eye_height: 32,
            refresh_mhz,
            flags: 0,
            vsync_to_photons_ns: 0,
            ipd_m: 0.063,
            projection: [[-1.0, 1.0, -1.0, 1.0]; 2],
            strongest_shape: FLAT,
        };
        assert_eq!(refresh(&shared), Duration::from_nanos(11_111_111));
        for (mhz, ns) in [
            (89_910, 11_122_233),
            (119_880, 8_341_675),
            (120_000, 8_333_333),
            (90_000, 11_111_111),
        ] {
            shared.state().session = Some(at(mhz));
            assert_eq!(refresh(&shared), Duration::from_nanos(ns), "{mhz} mHz");
        }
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

    fn slot() -> Slot {
        Slot {
            pool: vk::CommandPool::null(),
            cmd: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
            set: vk::DescriptorSet::null(),
            busy: AtomicBool::new(false),
            suspect: AtomicBool::new(false),
        }
    }

    /// A texture's semaphore is asked for once, looked up [`RESOLVE_TRIES`] times, then missing.
    #[test]
    fn a_semaphore_lookup_asks_once_then_gives_up() {
        let mut w = Wait::<u8>::default();
        assert_eq!(w.sight(), Status::Pending(true));
        assert_eq!(w.sight(), Status::Pending(false));
        for _ in 1..RESOLVE_TRIES {
            w = w.not_found();
            assert_eq!(w.sight(), Status::Pending(true));
        }
        w = w.not_found();
        assert_eq!(w, Wait::Missing);
        assert_eq!(w.sight(), Status::NoWait);
        assert_eq!(Wait::Found(7).sight(), Status::Wait(7));
    }

    /// One texture not looked up yet drops the whole frame; one with no semaphore does not.
    #[test]
    fn a_frame_waits_for_every_lookup() {
        assert_eq!(
            gather([Status::Wait(1), Status::NoWait, Status::Wait(2)]),
            Some(vec![1, 2])
        );
        assert_eq!(gather([Status::Wait(1), Status::Pending(false)]), None);
        assert_eq!(gather([Status::Pending(true), Status::Wait(1)]), None);
        assert_eq!(gather::<u8>([]), Some(vec![]));
    }

    /// A line has the calls, their gaps, the hands' waits and the scene's prediction since the
    /// last one.
    #[test]
    fn the_run_frame_line_starts_anew_each_time() {
        let runs = Runs::default();
        runs.calls.store(901, Ordering::Relaxed);
        for us in 1..=100 {
            runs.gaps.add(Duration::from_micros(11_000 + us));
            runs.hands.add(Duration::from_micros(11_100 + us));
            runs.ahead.add(Duration::from_micros(25_000 + us));
        }
        assert_eq!(
            runs.line(),
            "run frame: 901 calls, gaps p50 11050 p99 11099 max 11100 us, \
             new hand reports told within p50 11150 p99 11199 max 11200 us, \
             scene pose predicted ahead p50 25050 p99 25099 max 25100 us"
        );
        assert_eq!(
            runs.line(),
            "run frame: 0 calls, gaps p50 0 p99 0 max 0 us, \
             new hand reports told within p50 0 p99 0 max 0 us, \
             scene pose predicted ahead p50 0 p99 0 max 0 us"
        );
    }

    /// SteamVR's log takes each line whole, with times of 100 ms and more and the counts of weeks.
    /// The scene stands near the front, and is gone once no frame came since the last lines.
    #[test]
    fn the_log_takes_each_line_whole() {
        let (shared, counts) = (Shared::default(), Counts::default());
        for n in [
            &counts.waited,
            &counts.held_out,
            &counts.overwritten,
            &counts.unreached,
            &counts.stuck,
            &counts.resynced,
            &shared.stats.frames_dropped,
        ] {
            n.store(9_999_999, Ordering::Relaxed);
        }
        let late = &shared.stats.presents_late;
        late.store(9_999_999, Ordering::Relaxed);
        counts.presents.store(1440, Ordering::Relaxed);
        counts.runs.calls.store(1440, Ordering::Relaxed);
        counts.worst_ns.store(999_999_000, Ordering::Relaxed);
        *lock(&counts.scene) = ([4362.0, 4152.0], [0.9964, 1.0]);
        let Counts { runs, .. } = &counts;
        for t in [
            &counts.steamvr,
            &counts.writes,
            &counts.copy,
            &counts.submit,
            &counts.handover,
            &counts.post,
            &runs.gaps,
            &runs.hands,
            &runs.ahead,
        ] {
            (0..1440).for_each(|_| t.add(Duration::from_micros(999_999)));
        }
        let lines = report(&shared, &counts);
        for line in &lines {
            println!("{} characters: {line}", line.len());
            assert!(line.len() < 500, "{line}");
        }
        let front = "frames: 1440 presents, scene 4362x4152 shape 0.996 1.000, worst 999999 us, ";
        assert!(lines[0].starts_with(front), "{}", lines[0]);
        let [frames, calls, _] = report(&shared, &counts);
        assert!(frames.starts_with("frames: 0 presents, scene 0x0 shape 0.000 0.000, worst 0 us, "));
        assert_eq!(
            calls,
            "frame calls: submit p50 0 p99 0 max 0 us, handover p50 0 p99 0 max 0 us, \
             postpresent p50 0 p99 0 max 0 us"
        );
    }

    /// Each line's times are its own: an interval with no frame, with one, with a hundred, one
    /// that passes the end of the ring and one longer than it.
    #[test]
    fn a_log_line_gets_the_times_since_the_last_one() {
        let t = Times::default();
        let add = |us: std::ops::RangeInclusive<usize>| {
            us.for_each(|us| t.add(Duration::from_micros(us as u64)));
        };
        let take = || marks(&t.take());
        assert_eq!(take(), [0; 3], "no frame");
        add(1500..=1500);
        assert_eq!(take(), [1500; 3], "one frame");
        assert_eq!(take(), [0; 3], "none since");
        for us in (1..=100).rev() {
            add(us..=us);
        }
        assert_eq!(take(), [50, 99, 100]);
        add(1..=TIMES - 102);
        take();
        add(7..=9);
        assert_eq!(take(), [8, 9, 9], "past the ring's end");
        add(1..=TIMES + 100);
        let newest = [
            100 + TIMES / 2,
            100 + (TIMES * 99).div_ceil(100),
            TIMES + 100,
        ];
        assert_eq!(take().map(|us| us as usize), newest, "longer than the ring");
        t.add(Duration::from_secs(5_000));
        assert_eq!(
            take(),
            [u32::MAX; 3],
            "a pause longer than the number holds"
        );
    }

    #[test]
    fn a_copy_over_half_a_refresh_counts_as_long() {
        let refresh = Duration::from_millis(10);
        assert_eq!(long(&[200, 5_000, 5_001, 10_900], refresh), 2);
        assert_eq!(long(&[], refresh), 0);
    }

    #[test]
    fn only_a_present_right_after_post_present_was_queued() {
        let t = Instant::now();
        assert!(!queued(None, t));
        assert!(queued(Some(t), t + Duration::from_micros(20)));
        assert!(!queued(Some(t), t + Duration::from_micros(300)));
    }

    #[test]
    fn a_frame_takes_the_next_idle_slot() {
        assert_eq!(pick(&[false, false, false], 1), Some(1));
        assert_eq!(pick(&[false, true, false], 1), Some(2));
        assert_eq!(pick(&[false, true, true], 1), Some(0));
        assert_eq!(pick(&[true, true, true], 0), None);
    }

    #[test]
    fn a_buffer_of_another_pool_is_not_taken() {
        assert!(ours((4, 2), 4, 3));
        assert!(!ours((3, 2), 4, 3));
        assert!(!ours((4, 3), 4, 3));
    }

    /// Only a float texture of the game itself counts: not its 10-bit one, and no overlay's.
    #[test]
    fn only_the_games_own_float_picture_counts() {
        const GAME: u32 = 7;
        let [float, codes, ten] = [
            (GAME, FLOAT),
            (GAME, vk::Format::R8G8B8A8_SRGB),
            (GAME, vk::Format::A2B10G10R10_UNORM_PACK32),
        ];
        let drew = |layers: &[[(u32, vk::Format); 2]]| float_scene(layers, |t| *t);
        assert_eq!(drew(&[[float; 2]]), Some(GAME));
        assert_eq!(drew(&[[codes, float]]), Some(GAME), "one eye");
        assert_eq!(drew(&[[float; 2], [codes; 2]]), Some(GAME));
        assert_eq!(drew(&[[codes; 2], [float; 2]]), None);
        assert_eq!(drew(&[[ten; 2]]), None);
        assert_eq!(drew(&[]), None);
        let table = TEXTURE_FORMATS.map(|(f, _)| drew(&[[(GAME, f); 2]]).is_some());
        assert_eq!(table, [false, false, false, false, true, false]);
    }

    /// HDR lasts from a game's first float picture until it holds no float texture: the
    /// dashboard's layer, a menu in 8 bits and another process's textures change nothing.
    #[test]
    fn an_hdr_game_lasts_as_long_as_its_float_textures() {
        const CODES: vk::Format = vk::Format::R8G8B8A8_SRGB;
        let (steamvr, game, other) = ((1, CODES), (7, FLOAT), (8, FLOAT));
        let last = AtomicU32::new(0);
        let hdr = |drawn, held: &[(u32, vk::Format)]| {
            let float = held.iter().filter(|t| t.1 == FLOAT).map(|t| t.0);
            still_holds(&last, drawn, float)
        };
        assert!(!hdr(None, &[steamvr, game]), "nothing drawn in float yet");
        assert!(hdr(Some(7), &[steamvr, game]));
        assert!(hdr(None, &[steamvr, game]), "the dashboard is open");
        assert!(!hdr(None, &[steamvr, (7, CODES)]), "its float set is gone");
        assert!(hdr(None, &[steamvr, (7, CODES), game]), "it made another");
        assert!(!hdr(None, &[steamvr, other]), "it left");
        assert!(hdr(Some(8), &[steamvr, other]), "the next game");
    }

    /// A VR game draws from its first scene until it holds no texture: not while only SteamVR
    /// has drawn, and on under the dashboard, whose scene is SteamVR's.
    #[test]
    fn a_vr_game_draws_as_long_as_it_holds_textures() {
        const STEAMVR: (u32, bool) = (1, true);
        const GAME: (u32, bool) = (7, false);
        let scene = |layers: &[[(u32, bool); 2]]| game_scene(layers, |t| *t);
        assert_eq!(scene(&[]), None);
        assert_eq!(scene(&[[STEAMVR; 2]]), None);
        assert_eq!(scene(&[[GAME; 2], [STEAMVR; 2]]), Some(7));
        assert_eq!(scene(&[[STEAMVR, GAME]]), Some(7), "one eye");
        assert_eq!(scene(&[[STEAMVR; 2], [GAME; 2]]), None, "its overlay");
        let last = AtomicU32::new(0);
        let draws = |scene_of: (u32, bool), held: &[u32]| {
            drawing_pid(&last, scene(&[[scene_of; 2]]), held.iter().copied())
        };
        assert_eq!(draws(STEAMVR, &[1, 7]), 0, "it has drawn nothing yet");
        assert_eq!(draws(GAME, &[1, 7]), 7);
        assert_eq!(draws(STEAMVR, &[1, 7]), 7, "the dashboard is open");
        assert_eq!(draws(STEAMVR, &[1]), 0, "it left");
        assert_eq!(draws((8, false), &[1, 8]), 8, "the next game");
    }

    /// A process of a made-up `/proc`: its number, where its `exe` link leads if it reads, and its
    /// command line.
    fn add_process(proc: &Path, pid: &str, exe: Option<String>, argv: &str) {
        let dir = proc.join(pid);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cmdline"), argv).unwrap();
        if let Some(exe) = exe {
            std::os::unix::fs::symlink(exe, dir.join("exe")).unwrap();
        }
    }

    /// Bazzite's `/home` leads to `/var/home`. The compositor is SteamVR's own whichever of the
    /// two names it and this process, and a game beside SteamVR is a game's.
    #[test]
    fn steamvrs_own_programs_are_found_through_a_linked_home() {
        let root = std::env::temp_dir().join(format!("pf-vr-home-{}", std::process::id()));
        for program in ["SteamVR/bin/linux64/vrcompositor", "Game/bin/game"] {
            let program = root.join("var/home").join(program);
            std::fs::create_dir_all(program.parent().unwrap()).unwrap();
            std::fs::write(program, "").unwrap();
        }
        std::os::unix::fs::symlink("var/home", root.join("home")).unwrap();
        let own = [("var/home", "home"), ("home", "var/home")].map(|(this, typed)| {
            let at = |home: &str, program: &str| format!("{}/{home}/{program}", root.display());
            let proc = root.join(format!("proc-{}", typed.len()));
            let vrserver = at(this, "SteamVR/bin/linux64/vrserver");
            add_process(&proc, "self", Some(vrserver), "");
            let vrcompositor = at(typed, "SteamVR/bin/linux64/vrcompositor");
            add_process(&proc, "2", None, &format!("{vrcompositor}\0--x"));
            add_process(&proc, "3", None, &at(typed, "Game/bin/game"));
            [2, 3].map(|pid| steamvrs_own(&proc, pid).1)
        });
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(own, [[true, false]; 2]);
    }

    /// SteamVR's own are the programs in its folder: the compositor by its command line, as its
    /// link can't be read, and Home by its link. A game beside that folder and a process that
    /// can't be read are not.
    #[test]
    fn steamvrs_own_programs_are_the_ones_in_its_folder() {
        let proc = std::env::temp_dir().join(format!("pf-vr-own-{}", std::process::id()));
        let folder = "/lib/steamapps/common/SteamVR";
        let add = |pid: &str, exe, argv: &str| add_process(&proc, pid, exe, argv);
        add("self", Some(format!("{folder}/bin/linux64/vrserver")), "");
        add(
            "2",
            None,
            &format!("{folder}/bin/linux64/vrcompositor\0--x"),
        );
        add(
            "3",
            Some(format!("{folder}/tools/home/steamtours")),
            "home\0",
        );
        add("4", Some(format!("{folder} Game/game")), "game\0");
        add("5", None, "");
        let own = [2, 3, 4, 5, 6].map(|pid| steamvrs_own(&proc, pid));
        let _ = std::fs::remove_dir_all(&proc);
        assert_eq!(
            own.each_ref().map(|o| o.1),
            [true, true, false, false, false]
        );
        assert_eq!(own[4].0, None, "no such process");
    }

    /// A copy is clean while no texture got a newer write; without a semaphore, while
    /// `PostPresent` did not give up on it.
    #[test]
    fn a_newer_write_spoils_a_copy() {
        fn pairs(p: &[(u64, u64)]) -> impl Iterator<Item = (u64, u64)> + '_ {
            p.iter().copied()
        }
        assert!(clean(pairs(&[(5, 5), (9, 9)]), false, true));
        assert!(!clean(pairs(&[(5, 5), (10, 9)]), false, false));
        assert!(clean(pairs(&[]), true, false));
        assert!(!clean(pairs(&[]), true, true));
        // A texture without a semaphore leaves the others' guard in place.
        assert!(!clean(pairs(&[(10, 9)]), true, false));
        assert!(clean(pairs(&[(9, 9)]), true, false));
        assert!(!clean(pairs(&[(9, 9)]), true, true));
    }

    #[test]
    fn a_hold_that_times_out_marks_the_copy() {
        let s = slot();
        assert!(!hold(&s, |limit| limit == HOLD));
        assert!(!s.suspect.load(Ordering::Relaxed));
        assert!(hold(&s, |_| false));
        assert!(s.suspect.load(Ordering::Relaxed));
    }

    #[test]
    fn the_completion_thread_leaves_the_fence_to_a_running_hold() {
        let over = Arc::new(AtomicBool::new(false));
        // The wait's answer is whether the hold was over when it ran.
        let start = |limit| {
            let (holds, hold_over) = channel();
            let (tx, rx) = channel();
            let over = over.clone();
            std::thread::spawn(move || {
                tx.send(follow(&hold_over, limit, || over.load(Ordering::Relaxed)))
            });
            (holds, rx)
        };
        let soon = Duration::from_secs(10);

        let (_holds, rx) = start(Duration::ZERO);
        let waited = rx.recv_timeout(soon);
        assert_eq!(waited, Ok(false), "a hold that never ends keeps the frame");

        let (holds, rx) = start(Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(20));
        over.store(true, Ordering::Relaxed);
        drop(holds);
        assert_eq!(rx.recv_timeout(soon), Ok(true), "waited beside the hold");
    }

    #[test]
    fn only_a_whole_finished_copy_reaches_the_host() {
        assert_eq!(end(true, true, true, true), End::Ready);
        assert_eq!(end(false, false, true, true), End::Back, "never submitted");
        assert_eq!(end(true, true, false, true), End::Back, "overwritten");
        assert_eq!(end(true, true, true, false), End::Back, "broken pose");
        assert_eq!(end(true, false, true, true), End::Stuck);
    }

    /// The host's pool is a peer's: a format, modifier or size the driver did not offer fails.
    #[test]
    fn a_pool_the_driver_cannot_use_is_refused() {
        use pf_vr_proto::{XB24, XB30};
        let caps = [FormatModifier::new(XB24, 7)];
        let mut pool = Pool {
            modifier: 7,
            session: 1,
            generation: 1,
            count: 2,
            width: 128,
            height: 64,
            fourcc: XB24,
            strides: [512; pf_vr_proto::MAX_POOL],
            offsets: [0; pf_vr_proto::MAX_POOL],
        };
        let whole = 512 * 64;
        assert_eq!(
            pool_format(&pool, &caps, &[whole, whole], 4096),
            Ok(vk::Format::R8G8B8A8_UNORM)
        );
        assert!(pool_format(&pool, &caps, &[whole, whole - 1], 4096).is_err());
        assert!(pool_format(&pool, &caps, &[whole], 4096).is_err());
        pool.offsets[1] = 1;
        assert!(pool_format(&pool, &caps, &[whole, whole], 4096).is_err());
        pool.offsets[1] = 0;
        pool.modifier = 8;
        assert!(pool_format(&pool, &caps, &[whole, whole], 4096).is_err());
        pool.modifier = 7;
        assert!(
            pool_format(&pool, &caps, &[whole, whole], 127).is_err(),
            "too wide"
        );
        pool.strides[1] = 511;
        assert!(
            pool_format(&pool, &caps, &[whole, whole], 4096).is_err(),
            "short rows"
        );
        pool.strides[1] = 512;
        pool.fourcc = XB30;
        assert!(pool_format(&pool, &caps, &[whole, whole], 4096).is_err());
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
                    strongest_shape: FLAT,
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
                    steamvrs: false,
                    set: [handle; 3],
                    image,
                    memory,
                    view,
                    size: [64.0, 32.0],
                    format,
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
            if n > 0 {
                shared.set_dashboard(n == 2);
            }
            frames.submit_layer(&[eye, eye]);
            frames.present();
            frames.post_present();
            let frame = cap
                .next_frame(FirstFrame::Within(Duration::from_secs(5)))
                .unwrap();
            let FramePayload::Dmabuf(d) = &frame.payload else {
                panic!("case {n}: not a dmabuf frame");
            };
            let meta = cap.control().frame(frame.pts_ns).unwrap();
            let float = format == vk::Format::R16G16B16A16_SFLOAT;
            assert_eq!((meta.hdr_game, meta.vr_pid), (float, 1), "case {n}");
            assert_eq!(usize::from(meta.dashboard), n);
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
    pub unsafe fn run_once(gpu: &Gpu, record: impl FnOnce(vk::CommandBuffer)) {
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

    pub fn colour_range() -> vk::ImageSubresourceRange {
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
            let (image, memory, view) = bind_import(
                gpu,
                &info,
                fd,
                dmabuf,
                format,
                Some((&gpu.memory_fd, u64::MAX)),
            )
            .unwrap();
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
