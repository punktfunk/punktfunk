//! The Vulkan handoff types a decode lane shares with whatever owns the device: the
//! `VkDevice` as plain integers, the locks that serialize the queues both sides submit to,
//! and a stream's present turn.
//!
//! Split out of [`crate::video`] — which re-exports them, so desktop call sites are
//! unchanged — because Android reaches the PyroWave decoder without the `desktop` half of
//! this crate: there the device belongs to the JNI client's own present path, not to a
//! session presenter. std only; ash stays on the callers' side of the seam.

/// Mutex serializing `vkQueueSubmit` / `vkQueuePresentKHR` / `vkQueueWaitIdle`
/// on one `VkQueue` that several threads submit to.
///
/// The presenter has one graphics-family queue; the pump submits decode/CSC
/// to it from another thread. `vkQueueSubmit` needs the queue externally synchronized; a
/// race is undefined and can lose the device. Lock/unlock stay for callbacks;
/// [`QueueLock::guard`] is RAII.
pub struct QueueLock {
    locked: std::sync::Mutex<bool>,
    cv: std::sync::Condvar,
    /// A presenter on another thread ends turns ([`QueueLock::take_turns`]).
    takes_turns: std::sync::atomic::AtomicBool,
}

/// How long a decode submit holds back for a present under way. A present is one short
/// pass and its record, behind at most the pass before it; past this the presenter is
/// stuck, not slow.
const PRESENT_TURN: std::time::Duration = std::time::Duration::from_millis(4);

/// One stream's present turn: its decode lane's next submit waits for the present of the
/// frame before. Each decoder owns one, so two streams on one device never share a turn.
#[derive(Default)]
pub struct PresentTurn {
    /// The open turn: the frame it is for, when it lapses, and whether the presenter has
    /// taken it up.
    open: std::sync::Mutex<Option<(u64, std::time::Instant, bool)>>,
    cv: std::sync::Condvar,
}

impl PresentTurn {
    /// Presenter: it has frame `frame` in hand and is deciding what to do with it.
    pub fn begin(&self, frame: u64) {
        if let Some((open, _, begun)) = self.open.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
        {
            *begun |= *open <= frame;
        }
    }

    /// Presenter: every frame up to `frame` is submitted, dropped, or held for later.
    pub fn end(&self, frame: u64) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if open.is_some_and(|(turn, ..)| turn <= frame) {
            *open = None;
            self.cv.notify_all();
        }
    }

    /// Decode lane, before its submit: wait out a present turn the presenter has taken
    /// up. One it has not reached yet is forfeit: a slow presenter must not stall decode.
    pub fn yield_to_present(&self) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        while let Some((_, until, begun)) = *open {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if !begun || left.is_zero() {
                *open = None;
                break;
            }
            open = self
                .cv
                .wait_timeout(open, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

impl QueueLock {
    #[allow(clippy::new_without_default)]
    pub fn new() -> QueueLock {
        QueueLock {
            locked: std::sync::Mutex::new(false),
            cv: std::sync::Condvar::new(),
            takes_turns: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// The presenter runs on its own thread and ends every turn it is offered. Without
    /// this no turn opens: a lane that presents on its decode thread has no one to wait for.
    pub fn take_turns(&self) {
        self.takes_turns
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Decode lane: frame `frame` is on its way to the presenter. Its present goes ahead
    /// of the stream's next decode on this queue, or it waits a whole decode behind it.
    pub fn offer_present_turn(&self, turn: &PresentTurn, frame: u64) {
        if self.takes_turns.load(std::sync::atomic::Ordering::Relaxed) {
            *turn.open.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((frame, std::time::Instant::now() + PRESENT_TURN, false));
        }
    }

    /// Block until the queue is free, then take it. Pair with [`QueueLock::unlock`], or use [`QueueLock::guard`].
    pub fn lock(&self) {
        let mut g = self
            .locked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *g {
            g = self
                .cv
                .wait(g)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *g = true;
    }

    pub fn unlock(&self) {
        let mut g = self
            .locked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *g = false;
        drop(g);
        self.cv.notify_one();
    }

    /// RAII form for Rust call sites (presenter submits/presents, Skia flushes).
    pub fn guard(&self) -> QueueLockGuard<'_> {
        self.lock();
        QueueLockGuard(self)
    }
}

/// Releases the [`QueueLock`] on drop.
pub struct QueueLockGuard<'a>(&'a QueueLock);

impl Drop for QueueLockGuard<'_> {
    fn drop(&mut self) {
        self.0.unlock();
    }
}

/// Selected presenter-device facts plus shared handles: the device the frame is
/// presented from, so decode runs where the pixels are sampled — the VkImage is
/// composited in place. Desktop fills this from the session presenter, Android
/// from the JNI client's own swapchain.
///
/// The bundle exists with or without Vulkan Video: `video_decode` gates that
/// rung while vendor and import facts keep answering either way. Plain integers:
/// this module names no ash type. Handles stay valid for the owner's lifetime, which
/// outlives every session pump.
#[derive(Clone)]
pub struct VulkanDecodeDevice {
    /// `PFN_vkGetInstanceProcAddr` from the loader. Decode lanes resolve everything else through it.
    pub get_instance_proc_addr: usize,
    pub instance: usize,
    pub physical_device: usize,
    pub device: usize,
    /// PCI vendor of the presenter's physical device (0x10DE NVIDIA, 0x1002 AMD,
    /// 0x8086 Intel) — drives [`Self::prefer_vulkan_first`].
    pub vendor_id: u32,
    /// Driver device-name string (logged when a `native-vulkan` pin is refused).
    pub device_name: String,
    /// The presenter's graphics+present family.
    pub graphics_qf: u32,
    /// Video-decode family. May equal `graphics_qf`; the native rung must detect that (`submit_queues_collide`).
    pub decode_qf: u32,
    /// Raw `VkVideoCodecOperationFlagsKHR` the decode family advertises and a decoder can
    /// open here (`pf_vkdecode::probe::openable_decode_ops`).
    pub decode_video_caps: u32,
    /// Extensions enabled at instance/device creation. Pyrowave replays these
    /// verbatim into pinned create-info, so they must match reality.
    pub instance_extensions: Vec<std::ffi::CString>,
    pub device_extensions: Vec<std::ffi::CString>,
    /// Features enabled at device creation.
    pub f_sampler_ycbcr: bool,
    pub f_timeline_semaphore: bool,
    pub f_synchronization2: bool,
    /// Vulkan Video decode is usable (queue + extensions + features). The bundle
    /// exists without it; gate the Vulkan rung on this, not on `Some`.
    pub video_decode: bool,
    /// PyroWave decode is usable: the owner checked the device against what its lane needs.
    /// Gates the `CODEC_PYROWAVE` advertisement.
    pub pyrowave_decode: bool,
    /// Feature facts the pyrowave pinned create-info reconstruction mirrors
    /// so it can share this `VkDevice`.
    pub f_shader_int16: bool,
    pub f_storage_buffer8: bool,
    pub f_storage_buffer16: bool,
    pub f_subgroup_size_control: bool,
    pub f_compute_full_subgroups: bool,
    pub f_shader_float16: bool,
    /// `VkPhysicalDeviceProperties::apiVersion` of the presenter's device, or the lower
    /// version its instance asked for.
    pub api_version: u32,
    /// Queue families the device was created with (one queue each, priority 1.0). Mirrored by reconstruction.
    pub queue_families: Vec<u32>,
    /// Presenter enabled win32 external-memory + keyed mutex. Always `false` off Windows.
    pub d3d11_import: bool,
    /// Presenter enabled Linux dma-buf import. Always `false` off Linux.
    pub dmabuf_import: bool,
    /// The presenter's VAAPI node decodes AV1 where its Vulkan does not
    /// (`video::vaapi_av1_decodable`). Always `false` off Linux.
    pub vaapi_av1_decode: bool,
    /// The presenter's VAAPI node decodes HEVC where its Vulkan does not
    /// (`video::vaapi_hevc_decodable`). Always `false` off Linux.
    pub vaapi_hevc_decode: bool,
    /// Presenter can import RGB10A2 and offers an HDR10 swapchain, so D3D11VA
    /// emits PQ pass-through instead of tonemapping to sRGB. Always `false` off Windows.
    pub d3d11_hdr10: bool,
    /// Presenter imports two-plane NV12 / P010 D3D11 textures for sampling and the vendor
    /// survives it, so D3D11VA copies into planar slots instead of running the video
    /// processor. Always `false` off Windows.
    pub d3d11_nv12: bool,
    pub d3d11_p010: bool,
    /// The presenter is the D3D11 backend: a DXVA picture is native there, sampled from the
    /// decoder's own pool. Always `false` off Windows.
    pub d3d11_present: bool,
    /// Presenter imports a shared D3D11 fence as a timeline semaphore, so the hand-off ring
    /// syncs by fence instead of the keyed mutex. Always `false` off Windows.
    pub d3d11_fence: bool,
    /// Where the presenter publishes the size it draws the picture at, set when this
    /// adapter's driver upscales video and the player wants upscaling. D3D11VA then leads
    /// for a stream the upscaler takes, and its hand-off scales to that size. `None` off Windows.
    pub d3d11_upscale: Option<crate::video_upscale::DrawnSize>,
    /// The D3D11 backend's device; the decoder decodes on it. `None` on the Vulkan backend.
    #[cfg(windows)]
    pub d3d11_device: Option<D3d11DeviceHandle>,
    /// Adapter LUID when the driver reports one. D3D11VA builds on the same
    /// adapter so shared textures never cross GPUs. `None` off Windows or when unreported.
    pub adapter_luid: Option<[u8; 8]>,
    /// Shared queue lock. Presenter and decode lanes both take it around their submits.
    pub queue_lock: std::sync::Arc<QueueLock>,
    /// Lock over the decode family's queue where that is not the graphics queue. Every
    /// native decoder on this device submits there, each from its own stream's thread.
    pub decode_queue_lock: std::sync::Arc<QueueLock>,
}

/// The D3D11 backend's device, handed to the decoder on the pump thread. A D3D11 device is
/// free-threaded by contract; only its immediate context is thread-bound, and the backend
/// serialises that through `ID3D11Multithread`.
#[cfg(windows)]
#[derive(Clone)]
pub struct D3d11DeviceHandle(windows::Win32::d3d11::ID3D11Device);

#[cfg(windows)]
impl D3d11DeviceHandle {
    pub fn new(device: windows::Win32::d3d11::ID3D11Device) -> Self {
        Self(device)
    }

    pub fn device(&self) -> &windows::Win32::d3d11::ID3D11Device {
        &self.0
    }
}

// SAFETY: `ID3D11Device` methods may be called from any thread (the D3D11 threading contract);
// its reference count is atomic. The thread-bound immediate context is never carried here.
#[cfg(windows)]
unsafe impl Send for D3d11DeviceHandle {}
// SAFETY: the same contract allows concurrent calls on one device from several threads.
#[cfg(windows)]
unsafe impl Sync for D3d11DeviceHandle {}

/// PCI vendor ids `vendor_id` reports.
pub(crate) const VENDOR_NVIDIA: u32 = 0x10DE;
pub(crate) const VENDOR_AMD: u32 = 0x1002;

impl VulkanDecodeDevice {
    /// Should `auto` try Vulkan Video before VAAPI / D3D11VA on this device?
    ///
    /// NVIDIA and AMD: yes. NVIDIA ships no VAAPI driver of its own; AMD decodes faster on
    /// Vulkan Video, and VanGogh's VAAPI import fringes chroma.
    /// Elsewhere the platform rung gets the first turn. D3D11VA keeps it. VAAPI is
    /// `verified: false`, so it never precedes a usable Vulkan rung, and on Linux this
    /// decides only whether that yield is logged.
    pub fn prefer_vulkan_first(&self) -> bool {
        self.vendor_id == VENDOR_NVIDIA || self.vendor_id == VENDOR_AMD
    }
}

#[cfg(test)]
mod tests {
    use super::{PresentTurn, QueueLock};
    use std::time::{Duration, Instant};

    /// A decode submit waits for a present the presenter has taken up, and only for
    /// that: an older frame's end does not release it, a frame the presenter has not
    /// reached is not waited for, and a stuck presenter costs one bounded turn.
    /// No sleeps under the turn: Windows rounds a 1 ms sleep past `PRESENT_TURN`.
    #[test]
    fn a_present_turn_holds_the_decode_submit_until_it_ends() {
        let lock = QueueLock::new();
        let turn = PresentTurn::default();
        lock.offer_present_turn(&turn, 1);
        turn.begin(1);
        let t = Instant::now();
        turn.yield_to_present();
        assert!(
            t.elapsed() < Duration::from_millis(2),
            "no presenter takes turns"
        );

        lock.take_turns();
        lock.offer_present_turn(&turn, 1);
        let t = Instant::now();
        turn.yield_to_present();
        assert!(
            t.elapsed() < Duration::from_millis(2),
            "the presenter never took it up"
        );

        lock.offer_present_turn(&turn, 2);
        turn.begin(2);
        turn.end(1);
        assert!(
            turn.open.lock().unwrap().is_some(),
            "frame 1's end released frame 2"
        );
        turn.end(2);
        assert!(
            turn.open.lock().unwrap().is_none(),
            "frame 2's end did not release it"
        );
        let t = Instant::now();
        turn.yield_to_present();
        assert!(
            t.elapsed() < Duration::from_millis(2),
            "nothing left to wait for"
        );

        lock.offer_present_turn(&turn, 3);
        turn.begin(3);
        let t = Instant::now();
        turn.yield_to_present();
        assert!(
            t.elapsed() >= super::PRESENT_TURN,
            "a stuck presenter costs one turn"
        );
        let t = Instant::now();
        turn.yield_to_present();
        assert!(t.elapsed() < Duration::from_millis(2), "and only one");
    }

    /// Two streams on one device keep their own turns: an offer does not overwrite the
    /// other stream's, and one stream's decode never waits for the other's present.
    #[test]
    fn two_streams_keep_their_own_present_turns() {
        let lock = QueueLock::new();
        lock.take_turns();
        let (a, b) = (PresentTurn::default(), PresentTurn::default());
        lock.offer_present_turn(&a, 7);
        a.begin(7);
        lock.offer_present_turn(&b, 1);
        assert!(
            a.open
                .lock()
                .unwrap()
                .is_some_and(|(f, _, begun)| f == 7 && begun),
            "stream b's offer overwrote stream a's turn"
        );
        b.begin(1);
        b.end(1);
        assert!(
            a.open.lock().unwrap().is_some(),
            "stream b's end ended a's turn"
        );
        let t = Instant::now();
        b.yield_to_present();
        assert!(
            t.elapsed() < Duration::from_millis(2),
            "stream b waited for stream a's present"
        );
        a.end(7);
        assert!(a.open.lock().unwrap().is_none());
    }
}
