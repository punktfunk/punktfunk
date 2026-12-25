//! PyroWave host encoder: intra-only CDF 9/7 wavelet over a private Vulkan 1.3
//! compute device (`pyrowave-sys`). Every frame is a keyframe, so IDR/RFI recovery
//! is unused. Opened only for a session that negotiated `CODEC_PYROWAVE`;
//! `PUNKTFUNK_ENCODER=pyrowave` pins that codec for a client with no preference
//! (`Resolved::pinned_codec`).
//!
//! `pyrowave_create_device` retains the original instance/device create-infos for
//! the device's lifetime — [`DeviceHold`] pins them. Frames enter as capture dmabufs
//! (DRM modifiers, cached per buffer) or CPU RGB; a CSC shader writes luma + interleaved
//! chroma planes that pyrowave samples via R/G view swizzles — `rgb2yuv*.comp`, picked by
//! chroma (4:2:0 / 4:4:4), depth (R8/RG8 or R16/RG16 `code << 6`), and colour (BT.709
//! or BT.2020/PQ, full range). The host's crop and scale (`vk_reframe`) runs ahead of the CSC
//! on either input. Ingest, CSC and encode record into one command buffer
//! (`pyrowave_device_set_command_buffer`).
//!
//! The AU is one pyrowave packet (boundary = buffer size), or under wire chunking one packet
//! per block in shard-sized windows; `keyframe = true`, through the normal FEC/packetizer path.
//! Evidence: `design/pyrowave-codec-plan.md`.
// `unsafe_op_in_unsafe_fn` off: this file is pyrowave-sys + ash calls. Clearing it
// means deleting markers with no caller contract, not wrapping each call.
#![allow(unsafe_op_in_unsafe_fn)]

// Every unsafe block in this module carries a `// SAFETY:` proof (the workspace denies
// `clippy::undocumented_unsafe_blocks`).

use super::vk_csc::{bind_rgb, csc_layout, csc_push, CursorPlane, WordsCache};
use super::vk_reframe::Reframe;
use super::vk_util::{
    color_range, import_failure_feeds_latch, import_rgb_dmabuf, imported_acquire_barrier,
    imported_release_barrier, make_host_buffer, make_plain_image, pixel_to_vk, reject_dmabuf,
    select_physical_device, ImportCache, ImportRejected, PickedDevice,
};
use crate::cpu_ingest::{CpuIngest, Target};
use crate::env_knobs::Knobs;
use crate::pyrowave_ffi::{forward_log, packetize_to, pw_check, Packets};
use crate::pyrowave_open::{
    converts_to, missing, plan_open, DeviceFacts, DeviceStep, Features, OpenStep, Plane,
    PlaneFormat, Priority, Shader, EXT_FOREIGN, PROBED, REQUIRED, SLOTS,
};
use crate::pyrowave_wire::{AuLayout, AuStream, FrameBudget};
use crate::vk_util::ext_advertised;
use crate::{EncodedFrame, Encoder, EncoderCaps};
use anyhow::{bail, Context, Result};
use ash::vk;
use ash::vk::Handle as _;
use pf_frame::{CapturedFrame, FramePayload};
use pf_zerocopy::vkdev::{MappedMemory, VkBufferAlloc, VkImageAlloc};
use pyrowave_sys as pw;
use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::os::fd::{AsFd, AsRawFd};
use std::os::raw::c_char;

/// Shared RGB→(Y, interleaved-UV) BT.709 CSC, 4:2:0 8-bit, at full range: PyroWave leaves its
/// `FULL_RANGE` constant at its default. `stamp_color_bits` marks the stream full range and left-sited.
const CSC_SPV: &[u8] = include_bytes!("rgb2yuv.spv");
/// Per-pixel 4:4:4 twin of `CSC_SPV`; same BT.709 full-range coefficients.
const CSC444_SPV: &[u8] = include_bytes!("rgb2yuv444.spv");
/// 10-bit 4:2:0 twins of `CSC_SPV`: R16/RG16 planes, `code10 << 6` in the high bits.
/// `CSC10_SPV` is BT.2020 NCL over PQ-coded input (HDR); `CSC10_709_SPV` is BT.709
/// over sRGB input (10-bit SDR — the shader widens 8→10 itself).
const CSC10_SPV: &[u8] = include_bytes!("rgb2yuv10.spv");
const CSC10_709_SPV: &[u8] = include_bytes!("rgb2yuv10_709.spv");
/// Full-res-chroma twins of the 10-bit pair.
const CSC444_10_SPV: &[u8] = include_bytes!("rgb2yuv444_10.spv");
const CSC444_10_709_SPV: &[u8] = include_bytes!("rgb2yuv444_10_709.spv");
/// Headroom over the per-frame rate budget for block headers + meta; the rate
/// controller itself never exceeds the budget.
const BS_SLACK: usize = 256 * 1024;
/// How long one frame may take on the GPU. An encode is 2–5 ms and a busy game stretches it to
/// tens, so this is a hung GPU. The wait holds the stream's thread, hence under the 2 s after which
/// the host resets an encoder that returns nothing.
pub(crate) const ENCODE_WAIT: std::time::Duration = std::time::Duration::from_millis(1500);

/// DRM modifiers the device on `node` can import as a SAMPLED packed-RGB image. Advertised
/// to capture instead of VAAPI's LINEAR-only policy — tiled dmabufs import via
/// `VK_EXT_image_drm_format_modifier`. Probed per session (instance + PD only).
pub(crate) fn capture_modifiers(node: &std::path::Path, fourcc: u32) -> Vec<u64> {
    // Same device as `open_inner`: these modifiers are what capture allocates against.
    super::vk_util::node_capture_modifiers(fourcc, node).unwrap_or_default()
}

/// The features of `pd` the open plan reads.
///
/// # Safety
/// `instance` must be live; issues only physical-device feature queries.
unsafe fn read_features(instance: &ash::Instance, pd: vk::PhysicalDevice) -> Features {
    let mut have11 = vk::PhysicalDeviceVulkan11Features::default();
    let mut have12 = vk::PhysicalDeviceVulkan12Features::default();
    let mut have13 = vk::PhysicalDeviceVulkan13Features::default();
    let mut have2 = vk::PhysicalDeviceFeatures2::default()
        .push_next(&mut have11)
        .push_next(&mut have12)
        .push_next(&mut have13);
    instance.get_physical_device_features2(pd, &mut have2);
    Features {
        shader_int16: have2.features.shader_int16 == vk::TRUE,
        storage_buffer16: have11.storage_buffer16_bit_access == vk::TRUE,
        storage_buffer8: have12.storage_buffer8_bit_access == vk::TRUE,
        timeline_semaphore: have12.timeline_semaphore == vk::TRUE,
        subgroup_size_control: have13.subgroup_size_control == vk::TRUE,
        compute_full_subgroups: have13.compute_full_subgroups == vk::TRUE,
        synchronization2: have13.synchronization2 == vk::TRUE,
        shader_float16: have12.shader_float16 == vk::TRUE,
        memory_model: have12.vulkan_memory_model == vk::TRUE,
        memory_model_device_scope: have12.vulkan_memory_model_device_scope == vk::TRUE,
        maintenance4: have13.maintenance4 == vk::TRUE,
    }
}

/// The extensions the open plan reads that `pd` advertises.
///
/// # Safety
/// `instance` must be live; issues only a physical-device query.
unsafe fn read_extensions(
    instance: &ash::Instance,
    pd: vk::PhysicalDevice,
) -> ash::prelude::VkResult<Vec<CString>> {
    let exts = instance.enumerate_device_extension_properties(pd)?;
    Ok(REQUIRED
        .into_iter()
        .chain(PROBED)
        .filter(|n| ext_advertised(&exts, n))
        .map(CStr::to_owned)
        .collect())
}

/// What an open on `node` requires and its Vulkan device lacks, read by the open's own pick and
/// check; empty where PyroWave opens. `Err` when no loader, instance or device answers for the
/// node, which is also what a driver still starting looks like.
pub(crate) fn probe(node: &std::path::Path) -> Result<Vec<&'static str>> {
    // SAFETY: a fresh instance and physical-device queries on it, destroyed before returning;
    // the result borrows nothing of it.
    unsafe {
        let entry = ash::Entry::load().context("load vulkan loader")?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let ci = vk::InstanceCreateInfo::default().application_info(&app);
        let instance = entry
            .create_instance(&ci, None)
            .context("create instance")?;
        let lacks = select_physical_device(&instance, node).and_then(|picked| {
            let extensions =
                read_extensions(&instance, picked.pd).context("list device extensions")?;
            Ok(missing(&read_features(&instance, picked.pd), &extensions))
        });
        instance.destroy_instance(None);
        lacks
    }
}

/// Log the picked device and the node it was picked for.
fn log_pick(picked: &PickedDevice, node: &std::path::Path) {
    tracing::info!(
        vendor_id = format_args!("{:04x}", picked.vendor_id),
        device_id = format_args!("{:04x}", picked.device_id),
        node = %node.display(),
        "pyrowave: encoding on the session GPU"
    );
}

/// Create-infos `pyrowave_create_device` requires to outlive the `pyrowave_device`.
/// Boxes pin heap locations; moving `DeviceHold` moves only the box pointers.
struct DeviceHold {
    _app_info: Box<vk::ApplicationInfo<'static>>,
    instance_ci: Box<vk::InstanceCreateInfo<'static>>,
    _queue_prio: Box<[f32; 1]>,
    _queue_ci: Box<[vk::DeviceQueueCreateInfo<'static>; 1]>,
    /// Global-priority request chained into `_queue_ci[0].p_next`. Boxed because
    /// `pyrowave_create_device` retains `device_ci` and Granite re-reads the chain;
    /// the ladder must write its final state back here (null `p_next` if the
    /// no-priority attempt won). A chain the device was not created with is a lie.
    _queue_gp: Box<[vk::DeviceQueueGlobalPriorityCreateInfoKHR<'static>; 1]>,
    // Vec, not `Box<[_; N]>`: the plan decides the count. `as_ptr()` is move-stable like
    // the Boxes, and every name it points at is `'static`.
    _dev_exts: Vec<*const c_char>,
    _feat2: Box<vk::PhysicalDeviceFeatures2<'static>>,
    _v11: Box<vk::PhysicalDeviceVulkan11Features<'static>>,
    _v12: Box<vk::PhysicalDeviceVulkan12Features<'static>>,
    _v13: Box<vk::PhysicalDeviceVulkan13Features<'static>>,
    device_ci: Box<vk::DeviceCreateInfo<'static>>,
}

impl DeviceHold {
    /// Vulkan 1.3; the create-infos stay empty until the open fills them.
    fn new() -> Self {
        DeviceHold {
            _app_info: Box::new(vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3)),
            instance_ci: Box::new(vk::InstanceCreateInfo::default()),
            _queue_prio: Box::new([1.0f32]),
            _queue_ci: Box::new([vk::DeviceQueueCreateInfo::default()]),
            _queue_gp: Box::new([vk::DeviceQueueGlobalPriorityCreateInfoKHR::default()]),
            _dev_exts: Vec::new(),
            _feat2: Box::new(vk::PhysicalDeviceFeatures2::default()),
            _v11: Box::new(vk::PhysicalDeviceVulkan11Features::default()),
            _v12: Box::new(vk::PhysicalDeviceVulkan12Features::default()),
            _v13: Box::new(vk::PhysicalDeviceVulkan13Features::default()),
            device_ci: Box::new(vk::DeviceCreateInfo::default()),
        }
    }

    /// Turn on `f` and chain the 1.1–1.3 structs behind `_feat2`.
    fn enable(&mut self, f: &Features) {
        self._feat2.features.shader_int16 = f.shader_int16.into();
        self._v11.storage_buffer16_bit_access = f.storage_buffer16.into();
        self._v12.storage_buffer8_bit_access = f.storage_buffer8.into();
        self._v12.timeline_semaphore = f.timeline_semaphore.into();
        self._v12.shader_float16 = f.shader_float16.into();
        self._v12.vulkan_memory_model = f.memory_model.into();
        self._v12.vulkan_memory_model_device_scope = f.memory_model_device_scope.into();
        self._v13.subgroup_size_control = f.subgroup_size_control.into();
        self._v13.compute_full_subgroups = f.compute_full_subgroups.into();
        self._v13.synchronization2 = f.synchronization2.into();
        self._v13.maintenance4 = f.maintenance4.into();
        self._feat2.p_next = &mut *self._v11 as *mut _ as *mut std::ffi::c_void;
        self._v11.p_next = &mut *self._v12 as *mut _ as *mut std::ffi::c_void;
        self._v12.p_next = &mut *self._v13 as *mut _ as *mut std::ffi::c_void;
    }
}

/// Create the device `step` describes, walking its ladder: encode shares shader cores with the
/// game, and process priority only orders submission. Each class in turn, stepping down only on
/// a refusal, and no request once every class is refused. A refused class must not fail the
/// open: this is a negotiated PyroWave session, so a hard error is a dead stream. `warn_inert`
/// is whether this process logs the every-class-refused warning.
///
/// # Safety
/// `instance` is live and `pd` its device. The create-infos land in `hold`, whose Boxes must
/// outlive the device: pyrowave retains `device_ci`. Retries change only `global_priority` and,
/// at the end, `_queue_ci[0].p_next`; a failed `create_device` does not consume its create-info.
unsafe fn create_device(
    instance: &ash::Instance,
    pd: vk::PhysicalDevice,
    hold: &mut DeviceHold,
    step: &DeviceStep,
    warn_inert: bool,
) -> Result<(ash::Device, super::worker::PriorityOutcome)> {
    hold.enable(&step.features);
    if !step.extensions.contains(&EXT_FOREIGN) {
        tracing::warn!(
            "pyrowave: VK_EXT_queue_family_foreign not advertised — dmabuf acquires \
             use the core QUEUE_FAMILY_EXTERNAL substitute (no fleet hardware takes \
             this arm; report it)"
        );
    }
    hold._dev_exts = step.extensions.iter().map(|e| e.as_ptr()).collect();
    hold._queue_ci[0] = vk::DeviceQueueCreateInfo::default().queue_family_index(step.family);
    hold._queue_ci[0].queue_count = 1;
    hold._queue_ci[0].p_queue_priorities = hold._queue_prio.as_ptr();
    if !step.ladder.is_empty() {
        hold._queue_ci[0].p_next = &*hold._queue_gp as *const _ as *const std::ffi::c_void;
    }
    hold.device_ci.p_next = &*hold._feat2 as *const _ as *const std::ffi::c_void;
    hold.device_ci.queue_create_info_count = 1;
    hold.device_ci.p_queue_create_infos = hold._queue_ci.as_ptr();
    hold.device_ci.enabled_extension_count = hold._dev_exts.len() as u32;
    hold.device_ci.pp_enabled_extension_names = hold._dev_exts.as_ptr();

    let ladder: Vec<_> = step
        .ladder
        .iter()
        .map(|p| match p {
            Priority::Realtime => vk::QueueGlobalPriorityKHR::REALTIME,
            Priority::High => vk::QueueGlobalPriorityKHR::HIGH,
        })
        .collect();
    let mut chosen = None;
    let mut device = None;
    for want in &ladder {
        hold._queue_gp[0].global_priority = *want;
        match instance.create_device(pd, &hold.device_ci, None) {
            Ok(d) => {
                chosen = Some(*want);
                device = Some(d);
                break;
            }
            Err(e) if pf_zerocopy::vkdev::priority_refused(e) => {
                tracing::debug!(
                    priority = ?want,
                    error = ?e,
                    "pyrowave: global queue priority not permitted — downgrading"
                );
            }
            Err(e) => return Err(e).context("create device"),
        }
    }
    let device = match device {
        Some(d) => {
            tracing::info!(
                priority = ?chosen,
                ext = ?step.priority_ext,
                "pyrowave: elevated global queue priority (the encode dispatch preempts a \
                 GPU-bound game where the driver honors it)"
            );
            d
        }
        None => {
            // Nothing requested, or every class refused. The retained create-info must
            // describe a device created without a priority chain: Granite re-reads it via
            // `get_existing_create_info()`. The extension stays enabled; only the request goes.
            hold._queue_ci[0].p_next = std::ptr::null();
            if !ladder.is_empty() && warn_inert {
                // Unprivileged hosts are refused every class; `cap_sys_nice+ep` is granted
                // REALTIME. The worker reports the outcome to its parent, which logs naming
                // the worker binary — do not `setcap` the host.
                tracing::warn!(
                    "pyrowave: every global queue priority class was refused — encoding \
                     at default priority; only the encode worker should carry CAP_SYS_NICE, \
                     never punktfunk-host; PYROWAVE_QUEUE_PRIORITY=off silences this"
                );
            }
            instance
                .create_device(pd, &hold.device_ci, None)
                .context("create device")?
        }
    };
    // The ladder holds only REALTIME and HIGH (ash models the class as a newtype, not an enum).
    let priority = match chosen {
        Some(c) if c == vk::QueueGlobalPriorityKHR::REALTIME => {
            super::worker::PriorityOutcome::Granted(super::worker::GrantedClass::Realtime)
        }
        Some(_) => super::worker::PriorityOutcome::Granted(super::worker::GrantedClass::High),
        None if !ladder.is_empty() => super::worker::PriorityOutcome::Refused,
        None => super::worker::PriorityOutcome::NotRequested,
    };
    Ok((device, priority))
}

/// `CLOCK_MONOTONIC` in ns — the domain the GPU split calibrates its timestamps into.
fn mono_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a live, writable timespec; CLOCK_MONOTONIC always exists on Linux.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// `PUNKTFUNK_PERF` GPU split of one encode: three timestamps per slot (start, after
/// CSC, end) mapped onto `CLOCK_MONOTONIC`, so a slow submit→AU reads as a late GPU
/// start, GPU work, or a late CPU wake. Without calibration only the GPU spans are real.
struct GpuTimer {
    pool: vk::QueryPool,
    period_ns: f64,
    mask: u64,
    calibrate: Option<vk::PFN_vkGetCalibratedTimestampsKHR>,
    /// `cpu_ns − gpu_ns`, refreshed every 2 s (the clocks drift apart slowly).
    offset_ns: Option<i128>,
    calibrated_at: Option<std::time::Instant>,
    /// Per frame (µs): our record, pyrowave record, submit call, GPU start lag, CSC,
    /// wavelet GPU, wake, packetize. Lag and wake are signed (negative = overlap).
    samples: Vec<[i64; 8]>,
}

impl GpuTimer {
    /// # Safety
    /// `instance`/`device` live; `family` is the queue family `device` was created with.
    unsafe fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        pd: vk::PhysicalDevice,
        family: u32,
        calib_ext: Option<&std::ffi::CStr>,
    ) -> Option<Self> {
        let bits = instance
            .get_physical_device_queue_family_properties(pd)
            .get(family as usize)?
            .timestamp_valid_bits;
        if bits == 0 {
            return None;
        }
        let pool = device
            .create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(3 * SLOTS as u32),
                None,
            )
            .ok()?;
        let calibrate = calib_ext.and_then(|ext| {
            let name = if ext == ash::khr::calibrated_timestamps::NAME {
                c"vkGetCalibratedTimestampsKHR"
            } else {
                c"vkGetCalibratedTimestampsEXT"
            };
            // Both entry points share `PFN_vkGetCalibratedTimestampsKHR`'s signature.
            instance
                .get_device_proc_addr(device.handle(), name.as_ptr())
                .map(|f| std::mem::transmute::<_, vk::PFN_vkGetCalibratedTimestampsKHR>(f))
        });
        Some(Self {
            pool,
            period_ns: f64::from(
                instance
                    .get_physical_device_properties(pd)
                    .limits
                    .timestamp_period,
            ),
            mask: if bits >= 64 {
                u64::MAX
            } else {
                (1u64 << bits) - 1
            },
            calibrate,
            offset_ns: None,
            calibrated_at: None,
            samples: Vec::new(),
        })
    }

    /// # Safety
    /// `device` is the device the calibrate entry point was loaded from.
    unsafe fn recalibrate(&mut self, device: &ash::Device) {
        let Some(f) = self.calibrate else { return };
        if self
            .calibrated_at
            .is_some_and(|t| t.elapsed().as_secs() < 2)
        {
            return;
        }
        let infos = [
            vk::CalibratedTimestampInfoKHR::default().time_domain(vk::TimeDomainKHR::DEVICE),
            vk::CalibratedTimestampInfoKHR::default()
                .time_domain(vk::TimeDomainKHR::CLOCK_MONOTONIC),
        ];
        let mut out = [0u64; 2];
        let mut dev = 0u64;
        if f(
            device.handle(),
            2,
            infos.as_ptr(),
            out.as_mut_ptr(),
            &mut dev,
        ) == vk::Result::SUCCESS
        {
            let gpu_ns = ((out[0] & self.mask) as f64 * self.period_ns) as i128;
            self.offset_ns = Some(out[1] as i128 - gpu_ns);
        }
        self.calibrated_at = Some(std::time::Instant::now());
    }

    /// GPU tick → `CLOCK_MONOTONIC` ns, once calibrated.
    fn to_cpu_ns(&self, ticks: u64) -> Option<i128> {
        let gpu_ns = ((ticks & self.mask) as f64 * self.period_ns) as i128;
        self.offset_ns.map(|o| gpu_ns + o)
    }
}

/// Nearest-rank percentile of a sorted sample. The encode spike is a tail event
/// (mean barely moves); a mean-only readout would report "fine".
fn pct(sorted: &[u32], q: f64) -> u32 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((sorted.len() as f64) * q).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

/// Log once per process when the AU's wire sequence is not `seq`. Without patch 0007 the two
/// encoder handles count independently and clients swallow repeats; a re-vendor that loses the
/// patch still builds.
fn check_wire_sequence(bitstream: &[u8], offset: usize, seq: u8) {
    let got = crate::pyrowave_wire::wire_sequence(bitstream, offset);
    if got == Some(seq) {
        return;
    }
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::error!(
            expected = seq,
            got = ?got,
            "pyrowave: the wire sequence counter isn't what we stamped — \
             patches/0007-encoder-sequence-override.patch is missing or ineffective. \
             With two alternating encoder handles this silently halves the frame rate \
             on every client"
        );
    }
}

/// A depth and colour this encoder took before: its CSC pipeline, and the planes that pipeline
/// writes, two a slot. Kept until `Drop`, so the next switch to it builds nothing, and no later
/// image takes the handle of one whose view pyrowave still caches.
struct Parked {
    ten_bit: bool,
    pq: bool,
    pipe: vk::Pipeline,
    planes: Vec<[VkImageAlloc; 2]>,
}

/// Exclusive resources for one in-flight frame. Overlap on a shared copy is a
/// correctness bug: `csc_set` rewritten while still PENDING
/// (VUID-vkUpdateDescriptorSets-None-03047), CSC of N+1 writing images N is sampling,
/// cursor host-write racing N's sampled read, recording into a PENDING `cmd`, CPU
/// staging written while N's copy is pending. `bitstream` stays shared (packetize is
/// poll-side, one frame at a time). `import_cache` retains `VkImage`/`VkDeviceMemory`
/// per dmabuf inode so dropping a `CapturedFrame` is not a use-after-free.
struct Slot {
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    csc_set: vk::DescriptorSet,
    y: VkImageAlloc,
    uv: VkImageAlloc,
    cursor: CursorPlane,
    /// CPU-input staging at the capture's size, lazily (re)created on a format or size change.
    cpu_img: Option<(VkImageAlloc, vk::Format, (u32, u32))>,
    cpu_stage: Option<(VkBufferAlloc, u64)>,
}

impl Parked {
    /// The device must be idle.
    unsafe fn destroy(self, dev: &ash::Device) {
        dev.destroy_pipeline(self.pipe, None);
        for image in self.planes.into_iter().flatten() {
            image.destroy(dev);
        }
    }
}

impl Slot {
    /// All-null so `Drop` on a partially-built slot is sound: `vkDestroy*` of
    /// `VK_NULL_HANDLE` is the spec no-op.
    fn null() -> Self {
        Self {
            cmd: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
            csc_set: vk::DescriptorSet::null(),
            y: VkImageAlloc::default(),
            uv: VkImageAlloc::default(),
            cursor: CursorPlane::default(),
            cpu_img: None,
            cpu_stage: None,
        }
    }
}

/// Submitted frame state kept until its fence is waited and packetized.
#[derive(Clone)]
struct InFlight {
    /// Slot whose fence and bitstream belong to this frame.
    slot: usize,
    pts_ns: u64,
    /// Submit-time cap; a later bitrate update cannot change this frame's boundary.
    cap: usize,
    seq: u8,
    /// Submit-time chunking; a later update cannot relabel this frame's AU.
    wire_chunk: Option<usize>,
    t0: std::time::Instant,
    /// `CLOCK_MONOTONIC` at record start, around the pyrowave record, and after
    /// `vkQueueSubmit` returned. Read only by the `PUNKTFUNK_PERF` GPU split.
    cpu_ns: [u64; 4],
    /// Keeps a raw producer buffer stable through the GPU read.
    _src_hold: Option<pf_frame::FrameHold>,
    /// The dmabuf this frame reads, by `import_cache` key.
    src_key: Option<(u64, u64)>,
}

pub struct PyroWaveEncoder {
    _entry: ash::Entry,
    instance: ash::Instance,
    /// The physical device `device` was created on.
    pd: vk::PhysicalDevice,
    device: ash::Device,
    ext_fd: ash::khr::external_memory_fd::Device,
    queue: vk::Queue,
    family: u32,
    /// `src` family for the fresh-dmabuf acquire barrier: FOREIGN when the extension
    /// is enabled, else the core EXTERNAL substitute.
    foreign_qfi: u32,
    mem_props: vk::PhysicalDeviceMemoryProperties,
    _hold: DeviceHold,

    // Destroyed before the VkDevice they borrow.
    pw_dev: pw::pyrowave_device,
    /// One `pyrowave_encoder` per [`Slot`]. `Encoder::Impl` owns one wavelet/scratch
    /// set and `Impl::encode` opens by discarding it (`UNDEFINED` old layout + buffer
    /// fills). Two encodes on one handle have no Vulkan execution dependency, so N+1
    /// would overwrite bands N is still packing. Overlap is two handles; within a
    /// handle, encodes stay serialized so its pooled scratch buffers stay intact.
    pw_encs: Vec<pw::pyrowave_encoder>,
    /// Wire sequence, kept here not in the encoder objects. Each handle has its own
    /// `sequence_count`, so alternating them emits 1,1,2,2… The decoder restarts a
    /// frame only when the value changes, so a repeat is swallowed as more blocks of
    /// the same frame. `patches/0007-encoder-sequence-override.patch` stamps this
    /// counter regardless of which handle encodes.
    wire_seq: u32,

    // Shared CSC pipeline + sampler, read-only while recording. [`Self::recolour`] swaps the
    // pipeline and the slots' planes with those of another depth and colour.
    csc_pipe: vk::Pipeline,
    parked: Vec<Parked>,
    csc_layout: vk::PipelineLayout,
    csc_dsl: vk::DescriptorSetLayout,
    csc_pool: vk::DescriptorPool,
    sampler: vk::Sampler,
    /// The host's crop and scale ahead of the CSC ([`Encoder::set_input_crop`]).
    reframe: Option<Reframe>,

    // Per-buffer, not per-slot: it retains the VkImage/VkDeviceMemory per inode, which is
    // what makes two slots sampling the same imported buffer safe.
    import_cache: ImportCache,
    /// LINEAR sources this device reads as words, beside `import_cache`'s images.
    words: WordsCache,
    /// Lays out CPU payloads for the staging buffer. Consumed inside `submit_frame` before
    /// return, so no GPU work reads its scratch.
    cpu_ingest: CpuIngest,

    cmd_pool: vk::CommandPool,
    slots: Vec<Slot>,
    next_slot: usize,
    /// Submitted frames whose fence has not been waited. `reset()` keys its bounded
    /// wait on this being non-empty: a never-submitted fence starts unsignaled and
    /// would read as wedged.
    inflight: VecDeque<InFlight>,
    /// Submitted-but-not-polled cap. Never exceeds `SLOTS`.
    max_inflight: usize,

    width: u32,
    height: u32,
    /// Session chroma: 4:4:4 = full-res chroma + per-pixel CSC + `Chroma444` objects.
    chroma444: bool,
    /// 10-bit session: R16/RG16 planes holding `code10 << 6` (P010-style), matching the
    /// Windows `hdr16` layout — the wavelet reads the high bits either way.
    ten_bit: bool,
    /// BT.2020 PQ session: CSC matrix, the `stamp_color_bits` bits, and a PQ-encoded
    /// cursor upload all follow it. `pq` implies `ten_bit` on every negotiated session.
    pq: bool,
    /// Ladder outcome, reported to the host (the process that owns the log pipeline).
    priority: super::worker::PriorityOutcome,
    /// Opened `deviceName`. On a multi-GPU host the worker's GPU is otherwise invisible.
    device_name: String,
    budget: FrameBudget,
    /// `PUNKTFUNK_PERF` reservoir of submit→AU durations. Other backends already log
    /// a submit split; this is the number the priority lever exists to protect.
    perf_us: Vec<u32>,
    perf_logged_at: Option<std::time::Instant>,
    /// `PUNKTFUNK_PERF` only; `None` when the queue family has no timestamps.
    gpu_timer: Option<GpuTimer>,
    /// Boundary and streamed-AU cursor. Packets pad to the boundary so each shard carries
    /// whole self-delimiting packets, and an AU is complete before its first chunk leaves.
    stream: AuStream,
    bitstream: Vec<u8>,
    /// The last frame's packets and wire layout, kept so the next frame reuses their memory.
    packets: Packets,
    layout: AuLayout,
    pending: VecDeque<EncodedFrame>,
    /// The worker's mapped return buffer: `build_au` writes windows straight into it.
    au_arena: Option<AuArena>,
    /// Bytes the last AU put in `au_arena`, until the worker reports them.
    arena_len: Option<usize>,
    frame_count: u64,
}

/// The worker's AU return buffer, mapped, so the wire windows are laid out once in the
/// memfd the host reads instead of in a `Vec` that is copied there. Grows in 1 MiB steps
/// when a frame's bound outgrows it.
pub(crate) struct AuArena {
    file: std::fs::File,
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the mapping is process memory with no thread affinity; the encoder that owns it
// moves between threads as a whole.
unsafe impl Send for AuArena {}

impl AuArena {
    pub(crate) fn new(file: std::fs::File) -> Self {
        AuArena {
            file,
            ptr: std::ptr::null_mut(),
            len: 0,
        }
    }

    fn unmap(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `ptr`/`len` are exactly what `mmap` returned below.
            unsafe { libc::munmap(self.ptr as *mut libc::c_void, self.len) };
            self.ptr = std::ptr::null_mut();
            self.len = 0;
        }
    }

    fn ensure(&mut self, need: usize) -> std::io::Result<()> {
        if need <= self.len {
            return Ok(());
        }
        let len = need.next_multiple_of(1 << 20);
        self.file.set_len(len as u64)?;
        self.unmap();
        // SAFETY: a fresh shared mapping of the first `len` bytes of our own memfd, which
        // `set_len` just made at least that long; checked against `MAP_FAILED` before use.
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                self.file.as_raw_fd(),
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        self.ptr = p as *mut u8;
        self.len = len;
        Ok(())
    }

    /// The mapping, grown to at least `need` bytes.
    fn window(&mut self, need: usize) -> Result<&mut [u8]> {
        self.ensure(need).context("grow the AU return buffer")?;
        // SAFETY: `ptr` maps `len ≥ need` writable bytes that only this thread touches until
        // the host is told the length, and the host reads the memfd with `pread`, not a mapping
        // of ours.
        Ok(unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) })
    }

    /// Lay `packets` out as the wire AU in the mapping, planned in `layout`'s reused
    /// allocations; its length.
    pub(crate) fn build(
        &mut self,
        layout: &mut AuLayout,
        packets: &[(usize, usize)],
        bitstream: &[u8],
        wire_chunk: Option<usize>,
        head: usize,
    ) -> Result<usize> {
        layout.plan(packets, wire_chunk, head);
        layout
            .write(packets, bitstream, self.window(layout.len())?)
            .ok_or_else(|| anyhow::anyhow!("AU larger than its mapping"))
    }
}

impl Drop for AuArena {
    fn drop(&mut self) {
        self.unmap();
    }
}

// SAFETY: encode thread only; Vulkan handles are owned and never shared. Pyrowave
// handles are touched from that thread, and it only submits GPU work inside our API calls.
unsafe impl Send for PyroWaveEncoder {}

impl PyroWaveEncoder {
    /// `PUNKTFUNK_PERF`: record one encode duration and summarise on a slow cadence.
    /// Sample is stamped when `submit` starts and taken when the AU is readable
    /// (CSC + encode + fence wait + packetize). At depth > 1 this grows by about one
    /// loop period: N's AU is not retrieved until after N+1 has been submitted.
    fn note_encode_us(&mut self, us: u32) {
        if !pf_host_config::config().perf {
            return;
        }
        self.perf_us.push(us);
        let now = std::time::Instant::now();
        let since = self.perf_logged_at.map(|t| now.duration_since(t));
        // 2 s matches the other backends' submit-split cadence; 30 samples so p99 means something.
        if self.perf_us.len() < 30 || since.is_some_and(|d| d.as_secs() < 2) {
            if self.perf_logged_at.is_none() {
                self.perf_logged_at = Some(now);
            }
            return;
        }
        self.perf_logged_at = Some(now);
        let mut s = std::mem::take(&mut self.perf_us);
        s.sort_unstable();
        let n = s.len() as u64;
        let mean = s.iter().map(|&v| u64::from(v)).sum::<u64>() / n.max(1);
        tracing::info!(
            frames = n,
            mean_us = mean,
            p50_us = pct(&s, 0.50),
            p99_us = pct(&s, 0.99),
            max_us = *s.last().unwrap_or(&0),
            depth = self.max_inflight,
            "pyrowave encode, submit->AU (CSC + encode + fence wait + packetize). Under a \
             GPU-bound game this is the number the global-priority queue exists to protect — \
             watch p99, not the mean. At depth > 1 it includes one loop period of pipelining"
        );
        let Some(t) = self.gpu_timer.as_mut() else {
            return;
        };
        let rows = std::mem::take(&mut t.samples);
        let col = |i: usize| {
            let mut v: Vec<i64> = rows.iter().map(|r| r[i]).collect();
            v.sort_unstable();
            let at = |q: f64| v[((v.len() as f64 * q).ceil() as usize).clamp(1, v.len()) - 1];
            (at(0.50), at(0.99))
        };
        let [rec, pwrec, sub, lag, csc, pw, wake, pack] = [0, 1, 2, 3, 4, 5, 6, 7].map(col);
        tracing::info!(
            frames = rows.len(),
            calibrated = t.offset_ns.is_some(),
            rec_us_p50 = rec.0,
            rec_us_p99 = rec.1,
            pwrec_us_p50 = pwrec.0,
            pwrec_us_p99 = pwrec.1,
            sub_us_p50 = sub.0,
            sub_us_p99 = sub.1,
            lag_us_p50 = lag.0,
            lag_us_p99 = lag.1,
            csc_us_p50 = csc.0,
            csc_us_p99 = csc.1,
            gpu_us_p50 = pw.0,
            gpu_us_p99 = pw.1,
            wake_us_p50 = wake.0,
            wake_us_p99 = wake.1,
            pack_us_p50 = pack.0,
            pack_us_p99 = pack.1,
            "pyrowave encode split: rec=our record (CPU) pwrec=pyrowave record (CPU) \
             sub=vkQueueSubmit call lag=submit returned→GPU start csc=CSC (GPU) \
             gpu=wavelet encode+readback copy (GPU) wake=GPU done→fence returned \
             pack=packetize (CPU)"
        );
    }

    /// Ladder outcome the worker reports so the host can log the grant (or refusal)
    /// once, naming the right binary.
    pub(crate) fn priority_outcome(&self) -> super::worker::PriorityOutcome {
        self.priority
    }

    /// Worker only: lay every AU out in `file` (the return buffer the host reads) instead of
    /// a `Vec`. From then on [`Encoder::poll`] hands out empty frames and
    /// [`take_arena_len`](Self::take_arena_len) says how many bytes the buffer holds.
    pub(crate) fn set_au_arena(&mut self, file: std::fs::File) {
        self.au_arena = Some(AuArena::new(file));
    }

    /// Bytes the last polled AU put in the arena; `None` off the arena.
    pub(crate) fn take_arena_len(&mut self) -> Option<usize> {
        self.arena_len.take()
    }

    /// Number the next frame `seq` on the wire. A decoder that got frames from an encoder before
    /// this one drops a frame numbered at or behind its last.
    pub(crate) fn set_wire_seq(&mut self, seq: u8) {
        self.wire_seq = u32::from(seq);
    }

    pub(crate) fn device_name(&self) -> &str {
        &self.device_name
    }

    /// `bit_depth` is the negotiated stream depth (8 or 10); `hdr` marks a BT.2020 PQ
    /// session (HDR colour volume + `stamp_color_bits`). 10-bit without `hdr` is
    /// 10-bit SDR — the CSC widens the 8-bit capture to BT.709 10-bit itself. In-process, the
    /// queue-priority intent is this process's own knob, and this process owns the inert warn.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        node: &std::path::Path,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        chroma: crate::ChromaFormat,
        bit_depth: u8,
        hdr: bool,
        knobs: &Knobs,
    ) -> Result<Self> {
        Self::open_checked(
            node,
            width,
            height,
            fps,
            bitrate_bps,
            chroma.is_444(),
            bit_depth,
            hdr,
            knobs.queue_priority.as_deref(),
            true,
        )
    }

    /// [`Self::open`] as `punktfunk-encode-worker` runs it. Same open path; two
    /// differences: `intent` comes from the host handshake (the worker strips
    /// `PYROWAVE_QUEUE_PRIORITY` at startup), and the inert warn is left to the host
    /// so it names the worker binary, not the host.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_in_worker(
        node: &std::path::Path,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        chroma444: bool,
        bit_depth: u8,
        hdr: bool,
        intent: Option<&str>,
    ) -> Result<Self> {
        Self::open_checked(
            node,
            width,
            height,
            fps,
            bitrate_bps,
            chroma444,
            bit_depth,
            hdr,
            intent,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_checked(
        node: &std::path::Path,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u64,
        chroma444: bool,
        bit_depth: u8,
        hdr: bool,
        intent: Option<&str>,
        warn_inert: bool,
    ) -> Result<Self> {
        if !chroma444 && (width % 2 != 0 || height % 2 != 0) {
            bail!("pyrowave 4:2:0 needs even dimensions (got {width}x{height})");
        }
        // Against the chroma actually being opened, not hardcoded 4:4:4. 4:2:0 block
        // count is still unbounded (8192×6144 4:2:0 = 73728 > u16::MAX), and a 4:4:4 →
        // 4:2:0 downgrade would skip a `chroma.is_444()`-gated check. Wrapping the index
        // lets resolve over-credit and `packetize` overshoot (Release strips the assert).
        if !crate::pyrowave_mode_fits_rdo(width, height, chroma444) {
            bail!(
                "pyrowave {} at {width}x{height} exceeds the rate controller's 16-bit block \
                 index — lower the resolution",
                if chroma444 { "4:4:4" } else { "4:2:0" }
            );
        }
        forward_log();
        // SAFETY: `open_inner` only issues Vulkan/pyrowave calls whose preconditions it
        // establishes (valid instance/device, create-infos `DeviceHold` keeps alive);
        // all handles are freshly created and owned by the result.
        unsafe {
            Self::open_inner(
                node,
                width,
                height,
                fps.max(1),
                bitrate_bps.max(1_000_000),
                chroma444,
                bit_depth,
                hdr,
                intent,
                warn_inert,
            )
        }
    }

    /// Create the instance, pick the device, read its facts, then run the open plan's steps in
    /// order. `intent` is the raw `PYROWAVE_QUEUE_PRIORITY` (`None` = the default class),
    /// resolved by the caller. `warn_inert` is whether this process emits the "every class
    /// refused" warning — see [`Self::open_in_worker`]. `bit_depth`/`hdr` are the negotiated
    /// stream depth and the BT.2020 PQ flag: they pick the CSC shader, the plane formats, and the
    /// colour bits stamped into every AU.
    #[allow(clippy::too_many_arguments)]
    unsafe fn open_inner(
        node: &std::path::Path,
        w: u32,
        h: u32,
        fps: u32,
        bitrate: u64,
        chroma444: bool,
        bit_depth: u8,
        hdr: bool,
        intent: Option<&str>,
        warn_inert: bool,
    ) -> Result<Self> {
        let entry = ash::Entry::load().context("load vulkan loader")?;
        let mut hold = DeviceHold::new();
        hold.instance_ci.p_application_info = &*hold._app_info;
        let instance = entry
            .create_instance(&hold.instance_ci, None)
            .context("create instance")?;

        // Until the device exists the instance is the only live resource: one fallible block,
        // one destroy on error. From the device on, `Drop` is the unwind path.
        // SAFETY: physical-device queries on the live instance; `create_device` pins its
        // create-infos in `hold`, which `Self` keeps for the device's lifetime.
        let opened = (|| unsafe {
            // The device `capture_modifiers` asks too, so the two never disagree.
            let picked = select_physical_device(&instance, node)?;
            log_pick(&picked, node);
            let facts = DeviceFacts {
                vendor_id: picked.vendor_id,
                family: picked.family,
                extensions: read_extensions(&instance, picked.pd)
                    .context("list device extensions")?,
                features: read_features(&instance, picked.pd),
                perf: pf_host_config::config().perf,
                intent,
                width: w,
                height: h,
                chroma444,
                bit_depth,
                hdr,
            };
            let plan = plan_open(&facts)?;
            let OpenStep::Device(step) = &plan[0] else {
                unreachable!("the plan opens with the device")
            };
            let (device, priority) =
                create_device(&instance, picked.pd, &mut hold, step, warn_inert)?;
            Ok((
                picked.pd,
                device,
                priority,
                facts.ten_bit(),
                facts.pq(),
                plan,
            ))
        })();
        let (pd, device, priority, ten_bit, pq, plan) = match opened {
            Ok(v) => v,
            Err(e) => {
                instance.destroy_instance(None);
                return Err(e);
            }
        };
        let device_name = instance
            .get_physical_device_properties(pd)
            .device_name_as_c_str()
            .ok()
            .and_then(|s| s.to_str().ok())
            .unwrap_or("unknown")
            .to_string();
        let ext_fd = ash::khr::external_memory_fd::Device::new(&instance, &device);
        let mem_props = instance.get_physical_device_memory_properties(pd);

        // `Self` starts with later resources null and each step fills its own. Any `?` drops
        // `me`; `Drop` tears down the prefix: idle first, null-guard `pw_encs`, and
        // `pyrowave_device_destroy(null)` and `vkDestroy*(VK_NULL_HANDLE)` are no-ops.
        let mut me = Self {
            _entry: entry,
            instance,
            pd,
            device,
            ext_fd,
            queue: vk::Queue::null(),
            family: vk::QUEUE_FAMILY_IGNORED,
            foreign_qfi: vk::QUEUE_FAMILY_IGNORED,
            mem_props,
            _hold: hold,
            pw_dev: std::ptr::null_mut(),
            pw_encs: Vec::new(),
            wire_seq: 0,
            csc_pipe: vk::Pipeline::null(),
            parked: Vec::new(),
            csc_layout: vk::PipelineLayout::null(),
            csc_dsl: vk::DescriptorSetLayout::null(),
            csc_pool: vk::DescriptorPool::null(),
            sampler: vk::Sampler::null(),
            reframe: None,
            import_cache: ImportCache::default(),
            words: WordsCache::default(),
            cpu_ingest: CpuIngest::default(),
            cmd_pool: vk::CommandPool::null(),
            slots: Vec::new(),
            next_slot: 0,
            inflight: VecDeque::new(),
            max_inflight: 1,
            width: w,
            height: h,
            chroma444,
            ten_bit,
            pq,
            priority,
            device_name,
            budget: FrameBudget::new(bitrate, fps),
            perf_us: Vec::new(),
            perf_logged_at: None,
            gpu_timer: None,
            stream: AuStream::default(),
            bitstream: Vec::new(),
            packets: Packets::default(),
            layout: AuLayout::default(),
            pending: VecDeque::new(),
            au_arena: None,
            arena_len: None,
            frame_count: 0,
        };
        for step in plan.into_iter().skip(1) {
            me.run(step)?;
        }
        me.log_open();
        Ok(me)
    }

    /// One step of the open plan, on the half-built encoder.
    unsafe fn run(&mut self, step: OpenStep) -> Result<()> {
        match step {
            OpenStep::Device(_) => unreachable!("the device exists before the encoder"),
            OpenStep::Queue { family, foreign } => {
                self.queue = self.device.get_device_queue(family, 0);
                self.family = family;
                self.foreign_qfi = if foreign {
                    vk::QUEUE_FAMILY_FOREIGN_EXT
                } else {
                    vk::QUEUE_FAMILY_EXTERNAL
                };
            }
            OpenStep::PyroWave {
                encoders,
                width,
                height,
                chroma444,
            } => self.open_pyrowave(encoders, width, height, chroma444)?,
            OpenStep::Csc {
                shader,
                sets,
                sampled,
                storage,
            } => self.build_csc(shader, sets, sampled, storage)?,
            OpenStep::Slots {
                count,
                luma,
                chroma,
            } => self.build_slots(count, luma, chroma)?,
            OpenStep::Timer { calibrate } => {
                self.gpu_timer = GpuTimer::new(
                    &self.instance,
                    &self.device,
                    self.pd,
                    self.family,
                    calibrate,
                );
            }
        }
        Ok(())
    }

    /// The pyrowave device on `self.queue`, then `encoders` encoders at `w`×`h`. Its
    /// create-infos stay pinned in `self._hold`: pyrowave retains the pointers for the device's
    /// lifetime, and the Boxes' heap data does not move when `Self` does.
    unsafe fn open_pyrowave(
        &mut self,
        encoders: usize,
        w: u32,
        h: u32,
        chroma444: bool,
    ) -> Result<()> {
        let mut queue_info = pw::pyrowave_device_create_queue_info {
            queue: self.queue.as_raw() as pw::VkQueue,
            familyIndex: self.family,
            index: 0,
        };
        let create = pw::pyrowave_device_create_info {
            // SAFETY: ash's loader entry and bindgen's PFN are the same C function pointer.
            GetInstanceProcAddr: Some(std::mem::transmute::<
                unsafe extern "system" fn(
                    ash::vk::Instance,
                    *const c_char,
                ) -> Option<unsafe extern "system" fn()>,
                unsafe extern "C" fn(pw::VkInstance, *const c_char) -> pw::PFN_vkVoidFunction,
            >(self._entry.static_fn().get_instance_proc_addr)),
            instance: self.instance.handle().as_raw() as usize as pw::VkInstance,
            physical_device: self.pd.as_raw() as usize as pw::VkPhysicalDevice,
            device: self.device.handle().as_raw() as usize as pw::VkDevice,
            instance_create_info: &*self._hold.instance_ci as *const vk::InstanceCreateInfo
                as *const pw::VkInstanceCreateInfo,
            device_create_info: &*self._hold.device_ci as *const vk::DeviceCreateInfo
                as *const pw::VkDeviceCreateInfo,
            queue_info: &mut queue_info,
            queue_info_count: 1,
            // Encode thread only; pyrowave submits only inside our API calls — no lock.
            queue_lock_callback: None,
            queue_unlock_callback: None,
            userdata: std::ptr::null_mut(),
        };
        pw_check(
            pw::pyrowave_create_device(&create, &mut self.pw_dev),
            "create_device",
        )?;
        let _ = pw::pyrowave_device_set_queue_type(
            self.pw_dev,
            pw::VkQueueFlagBits_VK_QUEUE_COMPUTE_BIT,
        );
        let einfo = pw::pyrowave_encoder_create_info {
            device: self.pw_dev,
            width: w as i32,
            height: h as i32,
            chroma: if chroma444 {
                pw::pyrowave_chroma_subsampling_PYROWAVE_CHROMA_SUBSAMPLING_444
            } else {
                pw::pyrowave_chroma_subsampling_PYROWAVE_CHROMA_SUBSAMPLING_420
            },
        };
        for _ in 0..encoders {
            let mut enc: pw::pyrowave_encoder = std::ptr::null_mut();
            pw_check(
                pw::pyrowave_encoder_create(&einfo, &mut enc),
                "encoder_create",
            )?;
            self.pw_encs.push(enc);
        }
        Ok(())
    }

    /// The sampler, the CSC layout, `shader`'s pipeline, and the pool the slots' descriptor
    /// sets come from.
    unsafe fn build_csc(
        &mut self,
        shader: Shader,
        sets: u32,
        sampled: u32,
        storage: u32,
    ) -> Result<()> {
        let dev = &self.device;
        self.sampler = dev.create_sampler(
            &vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::NEAREST)
                .min_filter(vk::Filter::NEAREST)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
            None,
        )?;
        (self.csc_dsl, self.csc_layout) = csc_layout(dev)?;
        self.words = WordsCache::new(
            dev,
            &self.mem_props,
            self.instance
                .get_physical_device_properties(self.pd)
                .vendor_id,
        )?;
        self.csc_pipe = self.csc_pipeline(shader)?;
        let dev = &self.device;
        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(sampled),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_IMAGE)
                .descriptor_count(storage),
            // Binding 4: a LINEAR source's words.
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(sets),
        ];
        self.csc_pool = dev.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(sets)
                .pool_sizes(&pool_sizes),
            None,
        )?;
        Ok(())
    }

    /// `shader`'s pipeline on the CSC layout.
    unsafe fn csc_pipeline(&self, shader: Shader) -> Result<vk::Pipeline> {
        let dev = &self.device;
        let spv = ash::util::read_spv(&mut std::io::Cursor::new(match shader {
            Shader::Sdr420 => CSC_SPV,
            Shader::Sdr444 => CSC444_SPV,
            Shader::Sdr420x10 => CSC10_709_SPV,
            Shader::Pq420 => CSC10_SPV,
            Shader::Sdr444x10 => CSC444_10_709_SPV,
            Shader::Pq444 => CSC444_10_SPV,
        }))?;
        let module =
            dev.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&spv), None)?;
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(module)
            .name(c"main");
        let pipe_res = dev.create_compute_pipelines(
            vk::PipelineCache::null(),
            &[vk::ComputePipelineCreateInfo::default()
                .layout(self.csc_layout)
                .stage(stage)],
            None,
        );
        // Destroy the module before `?`ing: it lives in no field. On failure the batch-of-1
        // out array is all VK_NULL_HANDLE; a multi-entry batch could not assume that.
        dev.destroy_shader_module(module, None);
        Ok(pipe_res.map_err(|(_, e)| e)?[0])
    }

    /// An image the CSC writes and the wavelet samples.
    unsafe fn plane(&self, p: Plane) -> Result<VkImageAlloc> {
        let format = match p.format {
            PlaneFormat::R8 => vk::Format::R8_UNORM,
            PlaneFormat::Rg8 => vk::Format::R8G8_UNORM,
            PlaneFormat::R16 => vk::Format::R16_UNORM,
            PlaneFormat::Rg16 => vk::Format::R16G16_UNORM,
        };
        let usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED;
        make_plain_image(
            &self.device,
            &self.mem_props,
            format,
            p.width,
            p.height,
            usage,
        )
    }

    /// Point `slot`'s descriptor set at its planes: bindings 1 and 2, luma and chroma.
    unsafe fn bind_planes(&self, slot: &Slot) {
        for (binding, plane) in [(1, &slot.y), (2, &slot.uv)] {
            let info = [vk::DescriptorImageInfo::default()
                .image_view(plane.view)
                .image_layout(vk::ImageLayout::GENERAL)];
            self.device.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(slot.csc_set)
                    .dst_binding(binding)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .image_info(&info)],
                &[],
            );
        }
    }

    /// The command pool, then `count` slots, one complete `Slot` per iteration: a failure leaves
    /// earlier slots formed and the last one partly null, which `Drop` handles.
    unsafe fn build_slots(&mut self, count: usize, luma: Plane, chroma: Plane) -> Result<()> {
        let dev = &self.device.clone();
        self.cmd_pool = dev.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(self.family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )?;
        for i in 0..count {
            self.slots.push(Slot::null());
            self.slots[i].y = self.plane(luma)?;
            self.slots[i].uv = self.plane(chroma)?;
            let slot = &mut self.slots[i];
            slot.cursor = CursorPlane::new(dev, &self.mem_props)?;
            slot.csc_set = dev.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.csc_pool)
                    .set_layouts(&[self.csc_dsl]),
            )?[0];
            // Binding 0 is rewritten per frame, so each slot needs its own set. 1 and 2 are
            // the planes ([`Self::bind_planes`]), 3 is fixed for the slot's life.
            let curi = [vk::DescriptorImageInfo::default()
                .sampler(self.sampler)
                .image_view(slot.cursor.img.view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            dev.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(slot.csc_set)
                    .dst_binding(3)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .image_info(&curi)],
                &[],
            );
            slot.cmd = dev.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(self.cmd_pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )?[0];
            slot.fence = dev.create_fence(&vk::FenceCreateInfo::default(), None)?;
            self.bind_planes(&self.slots[i]);
        }
        Ok(())
    }

    /// The pipeline and planes for another depth and colour. A failure destroys what it made.
    unsafe fn build_colour(&self, ten_bit: bool, pq: bool) -> Result<Parked> {
        let (shader, formats) = converts_to(self.chroma444, ten_bit, pq);
        let (w, h) = (self.width, self.height);
        let chroma = if self.chroma444 {
            (w, h)
        } else {
            (w / 2, h / 2)
        };
        let mut made = Parked {
            ten_bit,
            pq,
            pipe: self.csc_pipeline(shader)?,
            planes: Vec::new(),
        };
        for slot in 0..self.slots.len() {
            made.planes.push([VkImageAlloc::default(); 2]);
            for (i, (width, height)) in [(w, h), chroma].into_iter().enumerate() {
                let format = formats[i];
                match self.plane(Plane {
                    format,
                    width,
                    height,
                }) {
                    Ok(image) => made.planes[slot][i] = image,
                    Err(e) => {
                        made.destroy(&self.device);
                        return Err(e);
                    }
                }
            }
        }
        Ok(made)
    }

    /// Encode at another depth, colour and rate from the next frame on, with no crop, as after
    /// [`Self::open`]. The device, its queue priority, pyrowave's encoders and their compiled
    /// shaders stay. The last pool's imports go. An error leaves the encoder as it was. The wire
    /// sequence counts on.
    pub(crate) fn recolour(&mut self, bit_depth: u8, hdr: bool, bitrate_bps: u64) -> Result<()> {
        anyhow::ensure!(self.inflight.is_empty(), "a frame is in flight");
        let ten_bit = bit_depth >= 10;
        let pq = hdr && ten_bit;
        // SAFETY: nothing is in flight and the device is idle before a handle changes hands, so
        // no queued command reads the pipeline, the planes, the sets or the imports.
        unsafe {
            self.device.device_wait_idle()?;
            if (ten_bit, pq) != (self.ten_bit, self.pq) {
                let known = |c: &Parked| (c.ten_bit, c.pq) == (ten_bit, pq);
                let mut next = match self.parked.iter().position(known) {
                    Some(i) => self.parked.swap_remove(i),
                    None => self.build_colour(ten_bit, pq)?,
                };
                std::mem::swap(&mut self.csc_pipe, &mut next.pipe);
                (next.ten_bit, next.pq) = (self.ten_bit, self.pq);
                (self.ten_bit, self.pq) = (ten_bit, pq);
                for (slot, [y, uv]) in self.slots.iter_mut().zip(&mut next.planes) {
                    std::mem::swap(&mut slot.y, y);
                    std::mem::swap(&mut slot.uv, uv);
                }
                self.parked.push(next);
                for slot in &self.slots {
                    self.bind_planes(slot);
                }
            }
            self.import_cache.clear(&self.device);
            self.words.clear(&self.device);
            if let Some(mut r) = self.reframe.take() {
                r.destroy(&self.device);
            }
        }
        self.budget.retarget(bitrate_bps.max(1_000_000));
        self.stream = AuStream::default();
        self.pending.clear();
        self.log_open();
        Ok(())
    }

    /// The open log, with a slot's size as the driver reports it (not an estimate). CPU
    /// staging is excluded: lazy, software capture only.
    fn log_open(&self) {
        let s = &self.slots[0];
        // SAFETY: queries on this encoder's live device, its first slot's images and buffer.
        let (slot_bytes, props) = unsafe {
            let images = [s.y.image, s.uv.image, s.cursor.img.image]
                .iter()
                .map(|&i| self.device.get_image_memory_requirements(i).size)
                .sum::<u64>();
            let stage = self
                .device
                .get_buffer_memory_requirements(s.cursor.stage.buffer);
            let props = self.instance.get_physical_device_properties(self.pd);
            (images + stage.size, props)
        };
        tracing::info!(
            gpu = %props.device_name_as_c_str().unwrap_or(c"?").to_string_lossy(),
            mode = %format!("{}x{}@{}", self.width, self.height, self.budget.fps),
            budget_kib = self.budget.bytes / 1024,
            chroma = if self.chroma444 { "4:4:4" } else { "4:2:0" },
            bit_depth = if self.ten_bit { 10 } else { 8 },
            colour = if self.pq { "BT.2020 PQ" } else { "BT.709" },
            slots = self.slots.len(),
            slot_kib = slot_bytes / 1024,
            slots_kib = slot_bytes * self.slots.len() as u64 / 1024,
            "PyroWave encoder open (intra-only wavelet)"
        );
    }

    /// `d`'s [`ImportCache`] key: `(st_dev, st_ino)`, or a sentinel on the frame count when
    /// `fstat` fails. `submit_frame` stores the same key in flight, so the cache sees the import.
    fn import_key(&self, d: &pf_frame::DmabufFrame) -> (u64, u64) {
        pf_zerocopy::fd_identity(d.fd.as_fd()).unwrap_or((u64::MAX, self.frame_count))
    }

    /// Import a dmabuf through [`ImportCache`]. A deterministic refusal feeds this capture's
    /// latch and carries [`ImportRejected`], which the encode worker forwards as a rebuild.
    /// Transient OOM stays out of that sticky verdict.
    unsafe fn import_cached(
        &mut self,
        d: &pf_frame::DmabufFrame,
        cw: u32,
        ch: u32,
    ) -> Result<(vk::Image, vk::ImageView, bool)> {
        let key = self.import_key(d);
        self.import_cache.get_or_import(
            &self.device,
            key,
            (cw, ch),
            || match import_rgb_dmabuf(
                &self.instance,
                self.pd,
                &self.device,
                &self.ext_fd,
                &self.mem_props,
                d,
                cw,
                ch,
            ) {
                Ok(t) => {
                    d.health.note_raw_import_ok();
                    Ok(t)
                }
                Err(e) if import_failure_feeds_latch(&e) => {
                    reject_dmabuf(d, &format!("{e:#}"));
                    Err(e.context(ImportRejected))
                }
                Err(e) => Err(e),
            },
            |k| self.inflight.iter().any(|f| f.src_key == Some(k)),
            self.inflight.len(),
        )
    }

    /// Stage a CPU frame as 4-byte pixels ([`CpuIngest`]) in the slot's upload buffer, sized
    /// to the capture (a reframed session's is larger than the session). Per-slot: a host
    /// write while the previous frame's copy is still pending would race that copy.
    unsafe fn ensure_cpu_rgb(
        &mut self,
        slot: usize,
        frame: &CapturedFrame,
    ) -> Result<vk::ImageView> {
        let staged = self.cpu_ingest.stage(frame, Target::AsCaptured)?;
        let fmt = pixel_to_vk(staged.fmt).context("unsupported CPU pixel format")?;
        let bytes = staged.bytes;
        let dev = self.device.clone();
        let (w, h) = (frame.width, frame.height);
        // Widen before the multiply: `w * h * 4` wraps in u32 once `w * h > 2^30`.
        let need = w as u64 * h as u64 * 4;
        if self.slots[slot].cpu_img.map(|(_, f, size)| (f, size)) != Some((fmt, (w, h))) {
            if let Some((old, ..)) = self.slots[slot].cpu_img.take() {
                old.destroy(&dev);
            }
            let img = make_plain_image(
                &dev,
                &self.mem_props,
                fmt,
                w,
                h,
                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            )?;
            self.slots[slot].cpu_img = Some((img, fmt, (w, h)));
        }
        if self.slots[slot]
            .cpu_stage
            .map(|(_, s)| s < need)
            .unwrap_or(true)
        {
            if let Some((old, _)) = self.slots[slot].cpu_stage.take() {
                old.destroy(&dev);
            }
            let buf = make_host_buffer(
                &dev,
                &self.mem_props,
                need,
                vk::BufferUsageFlags::TRANSFER_SRC,
            )?;
            self.slots[slot].cpu_stage = Some((buf, need));
        }
        let (stage, _) = self.slots[slot].cpu_stage.unwrap();
        let n = bytes.len().min(need as usize);
        // The slot's staging memory: host-visible, at least `need` bytes, mapped only here.
        MappedMemory::map(&dev, stage.memory, n)?.copy_from_slice(&bytes[..n]);
        Ok(self.slots[slot].cpu_img.unwrap().0.view)
    }

    /// Record and submit ingest, the reframe when set, CSC and encode. The in-flight entry
    /// owns any raw source hold until [`wait_and_packetize`] retires its fence.
    unsafe fn submit_frame(&mut self, frame: &CapturedFrame, t0: std::time::Instant) -> Result<()> {
        // A failed `reset()` leaves the encoder destroyed and null. A null here is a
        // use-after-free inside pyrowave, so fail loudly.
        anyhow::ensure!(
            self.pw_encs.iter().all(|e| !e.is_null()),
            "pyrowave: encode after a failed reset (encoder was destroyed and not rebuilt)"
        );
        let dev = self.device.clone();
        let (w, h) = (self.width, self.height);
        // No alignment: a mismatch smears (`rgb2yuv.comp` clamps). A PipeWire size change is
        // not always transient (`reset()` reopens at the same dimensions). A reframed session
        // needs only a capture that holds its crop.
        let fits = match &self.reframe {
            Some(r) => r.covers(frame.width, frame.height),
            None => frame.width == w && frame.height == h,
        };
        if !fits {
            bail!(
                "pyrowave: frame {}x{} != session mode {w}x{h} — refusing a mismatched encode \
                 source",
                frame.width,
                frame.height
            );
        }
        // `begin` through `queue_submit` in one closure whose error arm resets `cmd`.
        // Never PENDING on those arms. Failures after must not reset: a fence timeout
        // leaves PENDING (VUID-vkResetCommandBuffer-commandBuffer-00045).
        // Before the closure, which mutably borrows `self`.
        let rate_budget = self.budget.rate_control(self.stream.wire_chunk.is_some());
        let slot = self.next_slot;
        let seq = self.wire_seq;
        let cmd = self.slots[slot].cmd;
        let fence = self.slots[slot].fence;
        let mut cpu_ns = [mono_ns(), 0, 0, 0];
        let ts_pool = self.gpu_timer.as_ref().map(|t| t.pool);
        let q0 = slot as u32 * 3;
        let record_and_submit = (|| -> Result<()> {
            dev.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            if let Some(pool) = ts_pool {
                dev.cmd_reset_query_pool(cmd, pool, q0, 3);
                dev.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::TOP_OF_PIPE, pool, q0);
            }

            let cursor_pc =
                self.slots[slot]
                    .cursor
                    .prep(&dev, cmd, frame.cursor.as_ref(), self.pq)?;

            let (rgb_view, imported, lin) = match &frame.payload {
                FramePayload::Dmabuf(d) => {
                    let (img, view, fresh) = self.import_cached(d, frame.width, frame.height)?;
                    let lin = self.words.source(
                        &dev,
                        &self.ext_fd,
                        &self.mem_props,
                        self.import_key(d),
                        d,
                        (frame.width, frame.height),
                    )?;
                    // Fresh or cached, acquire from the producer's family: it rewrote the
                    // buffer since. A cached one sits in GENERAL where the release left it.
                    let acq = imported_acquire_barrier(
                        img,
                        fresh,
                        self.foreign_qfi,
                        self.family,
                        vk::PipelineStageFlags2::COMPUTE_SHADER,
                        vk::AccessFlags2::SHADER_READ,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    );
                    dev.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default().image_memory_barriers(&[acq]),
                    );
                    (view, Some(img), lin)
                }
                FramePayload::Cpu(_) => {
                    let view = self.ensure_cpu_rgb(slot, frame)?;
                    let img = self.slots[slot].cpu_img.unwrap().0.image;
                    let stage = self.slots[slot].cpu_stage.unwrap().0.buffer;
                    let to_dst = vk::ImageMemoryBarrier2::default()
                        .src_stage_mask(vk::PipelineStageFlags2::NONE)
                        .src_access_mask(vk::AccessFlags2::NONE)
                        .dst_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
                        .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                        .old_layout(vk::ImageLayout::UNDEFINED)
                        .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                        .image(img)
                        .subresource_range(color_range(0));
                    dev.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default().image_memory_barriers(&[to_dst]),
                    );
                    dev.cmd_copy_buffer_to_image(
                        cmd,
                        stage,
                        img,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        &[vk::BufferImageCopy::default()
                            .image_subresource(
                                vk::ImageSubresourceLayers::default()
                                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                                    .layer_count(1),
                            )
                            .image_extent(vk::Extent3D {
                                width: frame.width,
                                height: frame.height,
                                depth: 1,
                            })],
                    );
                    let to_read = vk::ImageMemoryBarrier2::default()
                        .src_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
                        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                        .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                        .dst_access_mask(vk::AccessFlags2::SHADER_READ)
                        .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                        .image(img)
                        .subresource_range(color_range(0));
                    dev.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default().image_memory_barriers(&[to_read]),
                    );
                    (view, None, None)
                }
                _ => bail!("pyrowave: unsupported FramePayload (need Dmabuf or Cpu RGB)"),
            };
            // A reframed session converts the scaled crop; the cursor went in at source size, and
            // the reframe is what read a LINEAR source's words.
            let idle = self.words.idle();
            let (cursor_pc, rgb_view, lin) = match &self.reframe {
                Some(r) => (
                    [0; 4],
                    r.record(
                        &dev,
                        cmd,
                        slot,
                        self.sampler,
                        rgb_view,
                        self.slots[slot].cursor.img.view,
                        cursor_pc,
                        lin,
                        idle,
                    ),
                    None,
                ),
                None => (cursor_pc, rgb_view, lin),
            };
            // This slot's previous frame was retired before `submit` chose it.
            bind_rgb(
                &dev,
                self.sampler,
                self.slots[slot].csc_set,
                rgb_view,
                lin.map_or(self.words.idle(), |l| l.buffer),
            );

            // y/uv → GENERAL for CSC storage writes. This slot's previous frame was retired
            // before `submit` chose it (the execution barrier pyrowave asks for).
            let (y_img, uv_img) = (self.slots[slot].y.image, self.slots[slot].uv.image);
            let to_general = |img| {
                vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::NONE)
                    .src_access_mask(vk::AccessFlags2::NONE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                    .dst_access_mask(vk::AccessFlags2::SHADER_WRITE)
                    .old_layout(vk::ImageLayout::UNDEFINED)
                    .new_layout(vk::ImageLayout::GENERAL)
                    .image(img)
                    .subresource_range(color_range(0))
            };
            dev.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default()
                    .image_memory_barriers(&[to_general(y_img), to_general(uv_img)]),
            );
            dev.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.csc_pipe);
            dev.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                self.csc_layout,
                0,
                &[self.slots[slot].csc_set],
                &[],
            );
            dev.cmd_push_constants(
                cmd,
                self.csc_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &csc_push(cursor_pc, lin),
            );
            // 4:2:0: one invocation per 2×2 luma block; 4:4:4: per pixel.
            if self.chroma444 {
                dev.cmd_dispatch(cmd, w.div_ceil(8), h.div_ceil(8), 1);
            } else {
                dev.cmd_dispatch(cmd, (w / 2).div_ceil(8), (h / 2).div_ceil(8), 1);
            }
            // The CSC, or the reframe ahead of it, was the source's last read: hand it back to
            // the producer's family.
            if let Some(img) = imported {
                let rel = imported_release_barrier(
                    img,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    self.family,
                    self.foreign_qfi,
                    vk::PipelineStageFlags2::COMPUTE_SHADER,
                    vk::AccessFlags2::SHADER_READ,
                );
                dev.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&[rel]),
                );
            }
            if let Some(pool) = ts_pool {
                dev.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::ALL_COMMANDS, pool, q0 + 1);
            }

            // CSC writes → pyrowave sampled reads. Stay GENERAL (pyrowave's GPU-buffer layout).
            let to_sampled = |img| {
                vk::ImageMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                    .src_access_mask(vk::AccessFlags2::SHADER_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                    .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
                    .old_layout(vk::ImageLayout::GENERAL)
                    .new_layout(vk::ImageLayout::GENERAL)
                    .image(img)
                    .subresource_range(color_range(0))
            };
            dev.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default()
                    .image_memory_barriers(&[to_sampled(y_img), to_sampled(uv_img)]),
            );

            let plane = |image: vk::Image,
                         pw_w: u32,
                         pw_h: u32,
                         fmt: pw::VkFormat,
                         swizzle: pw::VkComponentSwizzle| {
                pw::pyrowave_image_view {
                    image: image.as_raw() as usize as pw::VkImage,
                    width: pw_w,
                    height: pw_h,
                    image_format: fmt,
                    view_format: fmt,
                    mip_level: 0,
                    layer: 0,
                    aspect: pw::VkImageAspectFlagBits_VK_IMAGE_ASPECT_COLOR_BIT,
                    swizzle,
                    layout: pw::VkImageLayout_VK_IMAGE_LAYOUT_GENERAL,
                }
            };
            let (yf, cf) = if self.ten_bit {
                (
                    pw::VkFormat_VK_FORMAT_R16_UNORM,
                    pw::VkFormat_VK_FORMAT_R16G16_UNORM,
                )
            } else {
                (
                    pw::VkFormat_VK_FORMAT_R8_UNORM,
                    pw::VkFormat_VK_FORMAT_R8G8_UNORM,
                )
            };
            let buffers = pw::pyrowave_gpu_buffers {
                planes: [
                    plane(
                        y_img,
                        w,
                        h,
                        yf,
                        pw::VkComponentSwizzle_VK_COMPONENT_SWIZZLE_IDENTITY,
                    ),
                    // RG chroma: R/G swizzles synthesize Cb/Cr. Extent is this image's mip0
                    // (separate image, not a planar aspect): half-res 4:2:0, full-res 4:4:4.
                    plane(
                        uv_img,
                        if self.chroma444 { w } else { w / 2 },
                        if self.chroma444 { h } else { h / 2 },
                        cf,
                        pw::VkComponentSwizzle_VK_COMPONENT_SWIZZLE_R,
                    ),
                    plane(
                        uv_img,
                        if self.chroma444 { w } else { w / 2 },
                        if self.chroma444 { h } else { h / 2 },
                        cf,
                        pw::VkComponentSwizzle_VK_COMPONENT_SWIZZLE_G,
                    ),
                ],
            };
            let rc = pw::pyrowave_rate_control {
                maximum_bitstream_size: rate_budget,
            };
            cpu_ns[1] = mono_ns();
            pw::pyrowave_device_set_command_buffer(
                self.pw_dev,
                cmd.as_raw() as usize as pw::VkCommandBuffer,
            );
            // Stamp our monotonic counter before encode, or alternating handles emit
            // 1,1,2,2… and the decoder swallows repeats as more blocks of the same frame.
            // Needs `patches/0007-encoder-sequence-override.patch`.
            pw_check(
                pw::pyrowave_encoder_set_next_sequence(
                    self.pw_encs[slot],
                    seq & pw::PYROWAVE_SEQUENCE_MASK,
                ),
                "set_next_sequence",
            )?;
            let enc_res = pw::pyrowave_encoder_encode_gpu(
                self.pw_encs[slot],
                std::ptr::null(),
                std::ptr::null(),
                &buffers,
                &rc,
            );
            pw::pyrowave_device_set_command_buffer(self.pw_dev, std::ptr::null_mut());
            pw_check(enc_res, "encode_gpu")?;

            if let Some(pool) = ts_pool {
                dev.cmd_write_timestamp2(cmd, vk::PipelineStageFlags2::ALL_COMMANDS, pool, q0 + 2);
            }
            dev.end_command_buffer(cmd)?;
            dev.reset_fences(&[fence])?;
            let cmds = [cmd];
            cpu_ns[2] = mono_ns();
            dev.queue_submit(
                self.queue,
                &[vk::SubmitInfo::default().command_buffers(&cmds)],
                fence,
            )?;
            cpu_ns[3] = mono_ns();
            Ok(())
        })();
        if let Err(e) = record_and_submit {
            // Every closure error arm is RECORDING/INVALID/EXECUTABLE — never PENDING
            // (nothing was enqueued) — and the pool allows the reset. The reset discards any
            // cursor upload recorded here, so the slot forgets it had one.
            let _ = dev.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty());
            self.slots[slot].cursor.forget();
            return Err(e);
        }
        // GPU may be executing: do not touch `cmd`, y/uv, or `csc_set` until retired.
        self.next_slot = (slot + 1) % SLOTS;
        // Advance only on success: a gap reads as a restart, which is right for a dropped
        // frame and wrong for one that was never emitted.
        self.wire_seq = self.wire_seq.wrapping_add(1);
        self.inflight.push_back(InFlight {
            slot,
            seq: (seq & pw::PYROWAVE_SEQUENCE_MASK) as u8,
            pts_ns: frame.pts_ns,
            cap: self.budget.bytes + BS_SLACK,
            wire_chunk: self.stream.wire_chunk,
            t0,
            cpu_ns,
            _src_hold: match &frame.payload {
                FramePayload::Dmabuf(d) => d.hold.clone(),
                _ => None,
            },
            src_key: match &frame.payload {
                FramePayload::Dmabuf(d) => Some(self.import_key(d)),
                _ => None,
            },
        });
        Ok(())
    }

    /// Wait the oldest in-flight fence, then packetize into `pending`. The packets, the
    /// layout and the AU buffer reuse the last frame's memory. Failure does not
    /// reset the command buffer (timeout leaves PENDING —
    /// VUID-vkResetCommandBuffer-commandBuffer-00045) and does not pop the entry: that is
    /// what tells `reset()` there is still live GPU work.
    unsafe fn wait_and_packetize(&mut self) -> Result<()> {
        let Some(fr) = self.inflight.front().cloned() else {
            return Ok(());
        };
        let dev = self.device.clone();
        dev.wait_for_fences(
            &[self.slots[fr.slot].fence],
            true,
            ENCODE_WAIT.as_nanos() as u64,
        )
        .context("pyrowave encode fence")?;
        let t_fence = mono_ns();
        // One-time submit: command buffer is INVALID; next `begin` may implicitly reset.
        self.inflight.pop_front();

        // Dense: one packet. Datagram-aligned: one packet per block, packed into shard-sized
        // windows so a lost shard costs only its blocks. Use `fr.cap` / `fr.wire_chunk`,
        // not the live fields: bitrate/chunking can land mid-flight. On the worker's return
        // buffer the frame carries the AU's length and no bytes.
        let enc = self.pw_encs[fr.slot];
        let (au, au_len) = match self.au_arena.as_mut() {
            // A dense AU is its one packet, so packetized into the buffer it is laid out.
            Some(arena) if fr.wire_chunk.is_none() => {
                let out = arena.window(fr.cap)?;
                packetize_to(enc, out, fr.cap, None, self.pq, &mut self.packets)?;
                let (offset, n) = self.packets.spans[0];
                check_wire_sequence(out, offset, fr.seq);
                if offset != 0 {
                    out.copy_within(offset..offset + n, 0);
                }
                self.arena_len = Some(n);
                (Vec::new(), n)
            }
            arena => {
                self.bitstream.resize(fr.cap, 0);
                packetize_to(
                    enc,
                    &mut self.bitstream,
                    fr.cap,
                    fr.wire_chunk,
                    self.pq,
                    &mut self.packets,
                )?;
                let (pkts, head) = (&self.packets.spans, self.packets.head);
                if let Some(&(offset, _)) = pkts.first() {
                    check_wire_sequence(&self.bitstream, offset, fr.seq);
                }
                match arena {
                    Some(arena) => {
                        let n = arena.build(
                            &mut self.layout,
                            pkts,
                            &self.bitstream,
                            fr.wire_chunk,
                            head,
                        )?;
                        self.arena_len = Some(n);
                        (Vec::new(), n)
                    }
                    None => {
                        let au = crate::pyrowave_wire::build_au_with(
                            &mut self.layout,
                            pkts,
                            &self.bitstream,
                            fr.wire_chunk,
                            head,
                        );
                        let n = au.len();
                        (au, n)
                    }
                }
            }
        };
        if fr.wire_chunk.is_some() {
            self.budget.observe(&self.packets.spans, au_len);
        }
        self.frame_count += 1;
        self.pending.push_back(EncodedFrame {
            data: au,
            pts_ns: fr.pts_ns,
            keyframe: true,
            recovery_anchor: false,
            recovery_point: false,
            recovery_close: false,
            chunk_aligned: fr.wire_chunk.is_some(),
        });
        if let Some(t) = self.gpu_timer.as_mut() {
            let t_pack = mono_ns();
            let mut ts = [0u64; 3];
            // The fence signaled, so all three queries are available; no WAIT flag needed.
            if dev
                .get_query_pool_results(
                    t.pool,
                    fr.slot as u32 * 3,
                    &mut ts,
                    vk::QueryResultFlags::TYPE_64,
                )
                .is_ok()
            {
                t.recalibrate(&dev);
                let span = |a: u64, b: u64| {
                    ((b.wrapping_sub(a) & t.mask) as f64 * t.period_ns / 1000.0) as u32
                };
                let us = |d: i128| (d / 1000) as i64;
                let [c0, c_pw, c_sub, c_subd] = fr.cpu_ns.map(i128::from);
                let (lag, wake) = match (t.to_cpu_ns(ts[0]), t.to_cpu_ns(ts[2])) {
                    (Some(g0), Some(g2)) => (us(g0 - c_subd), us(i128::from(t_fence) - g2)),
                    _ => (0, 0),
                };
                t.samples.push([
                    us(c_pw - c0),
                    us(c_sub - c_pw),
                    us(c_subd - c_sub),
                    lag,
                    i64::from(span(ts[0], ts[1])),
                    i64::from(span(ts[1], ts[2])),
                    wake,
                    us(i128::from(t_pack) - i128::from(t_fence)),
                ]);
            }
        }
        self.note_encode_us(fr.t0.elapsed().as_micros() as u32);
        Ok(())
    }

    unsafe fn drain_to(&mut self, keep: usize) -> Result<()> {
        while self.inflight.len() > keep {
            self.wait_and_packetize()?;
        }
        Ok(())
    }
}

impl Encoder for PyroWaveEncoder {
    fn submit(&mut self, frame: &CapturedFrame) -> Result<()> {
        // Kept above SAFETY so that comment stays attached to the block it proves.
        let t0 = std::time::Instant::now();
        // SAFETY: single-threaded encoder; both halves work on handles this struct owns.
        // `submit_frame` resets the buffer on every pre-submit failure. A fence-wait
        // failure (buffer possibly PENDING) must not reset
        // (VUID-vkResetCommandBuffer-commandBuffer-00045). Recovery idles the device first.
        unsafe {
            // At most `max_inflight - 1` still in flight, so `next_slot` is free.
            self.drain_to(self.max_inflight.saturating_sub(1))?;
            self.submit_frame(frame, t0)
        }
    }

    fn caps(&self) -> EncoderCaps {
        // Every frame is intra. Report the opened chroma: `default()` would mis-report
        // 4:4:4 as 4:2:0 and fire a spurious Welcome-chroma warn.
        EncoderCaps {
            blends_cursor: true,
            chroma_444: self.chroma444,
            // Both inputs, dmabuf and CPU upload, reach the CSC as RGB the reframe reads.
            downscales_input: true,
            crops_input: true,
            ..EncoderCaps::default()
        }
    }

    fn set_input_crop(&mut self, rect: [u32; 4]) -> Result<()> {
        let [_, _, w, h] = rect;
        anyhow::ensure!(
            w >= self.width && h >= self.height,
            "pyrowave: a {w}x{h} crop would upscale into the {}x{} session",
            self.width,
            self.height
        );
        // SAFETY: the new stage is fresh handles on this encoder's live device, released here or
        // in `Drop`; waiting out every submission before the old one goes means no queued
        // command reads it. A stage that fails to build leaves the old one in place.
        unsafe {
            let fresh = Reframe::new(
                &self.device,
                &self.mem_props,
                rect,
                (self.width, self.height),
                self.slots.len(),
            )?;
            if let Some(mut old) = self.reframe.replace(fresh) {
                self.device.device_wait_idle()?;
                old.destroy(&self.device);
            }
        }
        tracing::info!(
            crop = ?rect,
            out = ?(self.width, self.height),
            "pyrowave: cropping and scaling ahead of the CSC"
        );
        Ok(())
    }

    fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        // Before the fence wait: a cut still open is a caller bug, not a reason to block.
        self.stream.check_whole_poll()?;
        if self.pending.is_empty() && !self.inflight.is_empty() {
            // SAFETY: single-threaded encoder, waiting its own fence and reading its own
            // bitstream; failure leaves the entry in flight for `reset()` to re-wait.
            unsafe { self.wait_and_packetize()? };
        }
        Ok(self.pending.pop_front())
    }

    fn supports_chunked_poll(&self) -> bool {
        self.stream.supports_chunked_poll()
    }

    fn poll_chunk(&mut self) -> Result<Option<crate::AuChunk>> {
        if let Some(chunk) = self.stream.next_open() {
            return Ok(Some(chunk));
        }
        // `submit` only queues GPU work; mirror `poll`'s wait so the AU reaches `pending`.
        if self.pending.is_empty() && !self.inflight.is_empty() {
            // SAFETY: single-threaded encoder, waiting its own fence and reading its own
            // bitstream; failure leaves the entry in flight for `reset()` to re-wait.
            unsafe { self.wait_and_packetize()? };
        }
        Ok(self.pending.pop_front().and_then(|f| self.stream.cut(f)))
    }

    fn reset(&mut self) -> bool {
        // Rebuild forfeits in-flight frames, including a half-handed-out AU. Drop the
        // cursor first so the next `poll_chunk` cannot splice a dead tail onto a fresh AU.
        self.stream.reset();
        // Recreate the pyrowave encoder object only (no RC history). Bounded wait first:
        // an untimed `device_wait_idle` would park recovery on a wedged GPU. Destroying
        // the encoder under live GPU work is a use-after-free.
        if !self.inflight.is_empty() {
            // Every in-flight fence, not just the oldest: destroying under any live GPU
            // work is a use-after-free.
            let fences: Vec<vk::Fence> = self
                .inflight
                .iter()
                .map(|f| self.slots[f.slot].fence)
                .collect();
            // SAFETY: waiting this encoder's own fences under `&mut self`.
            if unsafe { self.device.wait_for_fences(&fences, true, 5_000_000_000) }.is_err() {
                tracing::error!(
                    "pyrowave: in-flight encode did not complete within the reset budget — GPU \
                     or driver wedged; in-place rebuild abandoned"
                );
                self.pending.clear();
                return false;
            }
            // Bitstream lives in the encoder about to be destroyed; GPU is done with them.
            self.inflight.clear();
        }
        // SAFETY: device idle for this encoder's work; pyrowave device outlives the encoder
        // being swapped.
        unsafe {
            // Encoders rebuilt on a lost device would each fail their first frame.
            if let Err(e) = self.device.device_wait_idle() {
                tracing::error!(error = %e, "pyrowave: Vulkan device lost, in-place rebuild abandoned");
                self.pending.clear();
                return false;
            }
            // A buffer whose first frame failed before its submit is imported and was never
            // acquired, and a replaced pool's buffers are of no more use.
            self.import_cache.clear(&self.device);
            self.words.clear(&self.device);
            let einfo = pw::pyrowave_encoder_create_info {
                device: self.pw_dev,
                width: self.width as i32,
                height: self.height as i32,
                chroma: if self.chroma444 {
                    pw::pyrowave_chroma_subsampling_PYROWAVE_CHROMA_SUBSAMPLING_444
                } else {
                    pw::pyrowave_chroma_subsampling_PYROWAVE_CHROMA_SUBSAMPLING_420
                },
            };
            for i in 0..SLOTS {
                // Null after an earlier rebuild failed on this slot. `pyrowave_encoder_destroy`
                // reads `encoder->device` with no null check.
                if !self.pw_encs[i].is_null() {
                    pw::pyrowave_encoder_destroy(self.pw_encs[i]);
                }
                // Null immediately: create below is fallible, and `Drop` on a stale handle
                // is a double free.
                self.pw_encs[i] = std::ptr::null_mut();
                let mut enc: pw::pyrowave_encoder = std::ptr::null_mut();
                let r = pw::pyrowave_encoder_create(&einfo, &mut enc);
                if r != pw::pyrowave_result_PYROWAVE_SUCCESS {
                    tracing::error!(result = ?r, slot = i, "pyrowave: encoder rebuild failed");
                    // Stays null — `Drop` and `submit_frame` both guard on it. Drop queued AUs
                    // rather than shipping output from a dead encoder.
                    self.pending.clear();
                    return false;
                }
                self.pw_encs[i] = enc;
            }
            // Fresh handles start at 0; the client's `last_seq` does not. Keep counting so
            // a gap tells the decoder to restart.
            self.next_slot = 0;
        }
        self.pending.clear();
        true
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
        // Retire submitted-but-unwaited frames so `poll`-until-`None` returns every AU.
        // SAFETY: single-threaded encoder, waiting its own fence.
        unsafe { self.drain_to(0) }
    }
}

impl Drop for PyroWaveEncoder {
    fn drop(&mut self) {
        // SAFETY: owned handles, destroyed once, GPU idled first; pyrowave objects go
        // before the VkDevice they borrow. Also `open_inner`'s unwind: a failed open runs
        // this against a partial prefix. `pyrowave_device_destroy(null)` is `delete nullptr`;
        // `vkDestroy*` of VK_NULL_HANDLE is a spec no-op; `pw_encs` are not null-safe.
        unsafe {
            self.device.device_wait_idle().ok();
            // Null when a failed `reset()` already destroyed it.
            for &e in &self.pw_encs {
                if !e.is_null() {
                    pw::pyrowave_encoder_destroy(e);
                }
            }
            pw::pyrowave_device_destroy(self.pw_dev);
            if let Some(mut r) = self.reframe.take() {
                r.destroy(&self.device);
            }
            self.import_cache.clear(&self.device);
            self.words.destroy(&self.device);
            // Failed open leaves a partial prefix; `vkDestroy*(VK_NULL_HANDLE)` is a no-op.
            for sl in std::mem::take(&mut self.slots) {
                if let Some((img, ..)) = sl.cpu_img {
                    img.destroy(&self.device);
                }
                if let Some((stage, _)) = sl.cpu_stage {
                    stage.destroy(&self.device);
                }
                self.device.destroy_fence(sl.fence, None);
                sl.y.destroy(&self.device);
                sl.uv.destroy(&self.device);
                sl.cursor.destroy(&self.device);
            }
            if let Some(t) = self.gpu_timer.take() {
                self.device.destroy_query_pool(t.pool, None);
            }
            // Command buffers and descriptor sets are freed with their pools.
            self.device.destroy_command_pool(self.cmd_pool, None);
            self.device.destroy_descriptor_pool(self.csc_pool, None);
            self.device.destroy_pipeline(self.csc_pipe, None);
            for c in std::mem::take(&mut self.parked) {
                c.destroy(&self.device);
            }
            self.device.destroy_pipeline_layout(self.csc_layout, None);
            self.device
                .destroy_descriptor_set_layout(self.csc_dsl, None);
            self.device.destroy_sampler(self.sampler, None);
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

#[cfg(test)]
#[path = "pyrowave_tests.rs"]
mod tests;
