//! Session lifecycle and media-plane JNI wiring.
//!
//! Kotlin receives an opaque integer key, never a Rust pointer. A process-local table stores
//! `Arc<SessionHandle>` values so close-vs-call races retain the session until each active JNI call
//! finishes; duplicate or stale closes become no-ops.
//!
//! [`connect`] owns identity, trust, connect, and close. [`planes`] owns video/audio/mic lifecycles,
//! [`input`] forwards control events, and [`probe`] runs bandwidth measurements. Decode and audio
//! workers share the `Sync` connector while the table controls the outer session lifetime.

mod access;
mod clipboard;
mod connect;
mod cursor;
// It adopts file descriptors.
#[cfg(unix)]
mod files;
mod input;
mod launch;
mod planes;
mod probe;
mod slot;
mod start;

use punktfunk_core::client::NativeClient;
use punktfunk_core::fp::{hex, parse_hex32};
use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use slot::PlaneSlot;

/// Run a JNI body, catching any panic at the FFI boundary and returning `default` instead.
///
/// A panic unwinding out of an `extern "system"` function aborts the whole process on Rust ≥ 1.81 —
/// a hard crash of the embedding Android app that only the panic hook's `pf.crash` line names. A
/// `NativeBridge` entry point that does more than read a constant or an atomic outside
/// `EnvUnowned::with_env` (which carries its own catch) wraps its body in this; the workspace
/// `Cargo.toml` leaves `panic = "abort"` off so it works.
pub(crate) fn jni_guard<T>(default: T, f: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        log::error!("punktfunk JNI: caught a panic at the FFI boundary (returning default)");
        default
    })
}

/// Poison-recovering lock for the JNI entry points that are NOT behind [`jni_guard`]: a
/// `.lock().unwrap()` there turns a poisoned mutex into a panic across the `extern "system"`
/// boundary — an abort of the whole app on Rust ≥ 1.81 (the panic-in-extern grep gate's class).
/// The slots behind these mutexes are plane-thread handles and last-value caches; whatever a
/// poisoned writer left is still valid to inspect or replace.
pub(crate) fn lock_recover<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One table-owned live session: its connector, media workers, and session-scoped state.
pub(crate) struct SessionHandle {
    // The connector: the JNI modules in this directory read it on every build.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub client: Arc<NativeClient>,
    /// The overlay's Android facts plus a handle on the connector's window, read ~1 Hz by
    /// `nativeVideoStatsLines`. Session-lifetime (not per `VideoThread`) so the decoder label
    /// survives surface teardown and recreate.
    pub stats: Arc<crate::stats::VideoStats>,
    video: PlaneSlot<VideoThread>,
    /// Set by the first `nativeStartVideo`. A later one (a recreated surface) builds a decoder
    /// mid-stream, which must wait for a keyframe and ask for one.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) video_started: std::sync::atomic::AtomicBool,
    /// The background keep-alive's AU drain: the decode thread is down (its Surface is gone) but
    /// something must still pop the frame queue, or the standing-queue detector jumps to live and
    /// asks the host for a keyframe every `FLUSH_COOLDOWN` for the whole background stay. Reuses
    /// [`VideoThread`] because it is the same contract — a flag and a join.
    drain: PlaneSlot<VideoThread>,
    #[cfg(target_os = "android")]
    audio: PlaneSlot<crate::audio::AudioPlayback>,
    #[cfg(target_os = "android")]
    mic: PlaneSlot<crate::mic::MicCapture>,
    /// Tier-A DualSense pad audio (the 0xD1 plane), one renderer per wire pad, started by
    /// `nativeStartPadAudio` once Kotlin has claimed the pad's audio interface and handed its
    /// descriptor over. All empty in a session with no DualSense, which is the common case.
    #[cfg(target_os = "android")]
    pub(crate) pad_audio: [PlaneSlot<crate::pad_audio::PadAudio>; punktfunk_core::input::MAX_PADS],
    /// In-stream mic mute, set via `nativeSetMicMuted` and read per 10 ms frame by the mic's
    /// encode loop ([`crate::mic`]). Session-lifetime rather than per-[`crate::mic::MicCapture`]
    /// for the same reason the stats gate is: the mic stops and restarts across a surface
    /// recreate, and a mute the user set must come back with it — with no window in which the
    /// fresh capture could send an unmuted frame. Starts unmuted; the app sets it at session
    /// start from the mute the player last left, before the capture opens.
    pub mic_muted: Arc<AtomicBool>,
    /// Count of `AccessUpdate`s drained from the connector's event plane, bumped by the
    /// `nativeAccessState` poll ([`access`]) — how the Kotlin poller tells a fresh update
    /// (the host's expiry warnings) arrived without holding a blocking event thread.
    pub(crate) access_seq: AtomicU32,
    /// The video `SurfaceView`'s LIVE on-screen pixel size ([`pack_surface_size`]), written by
    /// `nativeStartVideo` and by every `nativeVideoSurfaceSize` the `surfaceChanged` callback
    /// sends, read by the ASurfaceControl presenter before each present.
    ///
    /// Shared and live rather than a start-time parameter because the view RESIZES under a surface
    /// that is never recreated: hiding the system bars and switching the window to
    /// `LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS` both happen a frame or two AFTER `surfaceCreated`,
    /// and each one grows the video view. A destination rect captured once at creation then keeps
    /// compositing the picture at its old, smaller size anchored at the layer's origin. `0` =
    /// nothing reported yet, and the layer falls back to the window's buffer geometry.
    pub surface_size: Arc<AtomicU64>,
    /// The visible part of the frame ([`pack_src_crop`]), written by `nativeVideoSourceCrop`
    /// whenever Kotlin re-places the picture. Not the full frame only under Crop to fill (or a
    /// few-pixel snap); `0` = the full frame.
    pub src_crop: Arc<AtomicU64>,
    /// The decoder's picture size ([`pack_surface_size`]), written on each output-format change.
    /// A host that frames the picture for this device (a join, a mirrored head) can send a size
    /// other than the negotiated mode, and the UI places against what is decoded. `0` = none yet.
    pub decoded_size: Arc<AtomicU64>,
    /// A dual-screen handheld's second picture window and which layers show (design
    /// `android-dual-screen.md` §4), read by the ASurfaceControl presenter.
    pub layers: Arc<PictureLayers>,
}

/// The ASurfaceControl presenter's second layer: a `SurfaceView` on the lower screen that takes
/// the same decoded buffer with its own crop and size, and the mask of layers that show. Kotlin
/// writes it from the UI thread; the decode thread reads it before every present.
#[derive(Default)]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) struct PictureLayers {
    /// The second window, or `None`. `generation` steps on every change, so the decode thread
    /// rebuilds its layer on the new window.
    #[cfg(target_os = "android")]
    pub second_window: Mutex<Option<ndk::native_window::NativeWindow>>,
    pub generation: AtomicU64,
    /// The second `SurfaceView`'s live size and the part of the frame it shows, packed as the
    /// primary's (`pack_surface_size`, `pack_src_crop`).
    pub second_size: Arc<AtomicU64>,
    pub second_crop: Arc<AtomicU64>,
    /// Bit 0 the primary layer, bit 1 the second; a clear bit hides the layer. `0` reads as the
    /// primary alone.
    pub shown: AtomicU8,
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
impl PictureLayers {
    pub(crate) const PRIMARY: u8 = 1;
    pub(crate) const SECOND: u8 = 2;

    pub(crate) fn new() -> PictureLayers {
        let l = PictureLayers::default();
        l.shown.store(Self::PRIMARY, Ordering::Relaxed);
        l
    }
}

/// A process-local table behind the opaque `jlong` keys Kotlin holds. A lookup hands out an
/// `Arc`, so a call racing a close keeps its value until it returns; a stale key finds nothing.
/// Each table seeds its own high prefix, so a key from one table never resolves in another.
/// `0` is never issued and never found.
pub(crate) struct HandleTable<T> {
    next: AtomicU64,
    map: OnceLock<Mutex<HashMap<i64, Arc<T>>>>,
}

impl<T> HandleTable<T> {
    pub(crate) const fn new(seed: u64) -> Self {
        HandleTable {
            next: AtomicU64::new(seed),
            map: OnceLock::new(),
        }
    }

    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Arc<T>>> {
        lock_recover(self.map.get_or_init(Default::default))
    }

    pub(crate) fn insert(&self, value: T) -> i64 {
        let value = Arc::new(value);
        let mut map = self.map();
        loop {
            let handle = self.next.fetch_add(1, Ordering::Relaxed) as i64;
            if handle != 0 && !map.contains_key(&handle) {
                map.insert(handle, value);
                return handle;
            }
        }
    }

    pub(crate) fn get(&self, handle: i64) -> Option<Arc<T>> {
        if handle == 0 {
            return None;
        }
        self.map().get(&handle).cloned()
    }

    pub(crate) fn remove(&self, handle: i64) -> Option<Arc<T>> {
        if handle == 0 {
            return None;
        }
        self.map().remove(&handle)
    }
}

pub(crate) static SESSIONS: HandleTable<SessionHandle> = HandleTable::new(0x1000_0000_0000_0001);

/// Pack a surface's pixel size into one `u64` — so the presenter reads width and height as a
/// single atomic load and can never see a torn pair (a new width against an old height).
/// Non-positive values pack as `0`, the "not reported yet" sentinel.
pub(crate) fn pack_surface_size(w: i32, h: i32) -> u64 {
    if w <= 0 || h <= 0 {
        return 0;
    }
    ((w as u64) << 32) | (h as u64 & 0xffff_ffff)
}

/// The inverse of [`pack_surface_size`]: `None` for the `0` sentinel.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn unpack_surface_size(packed: u64) -> Option<(i32, i32)> {
    if packed == 0 {
        return None;
    }
    Some((((packed >> 32) as u32) as i32, (packed as u32) as i32))
}

/// Pack a source crop (frame fractions, left/top/right/bottom) into one `u64`, 16 bits each, so
/// a presenter reads all four as one atomic load. An empty or out-of-range rect packs as `0`,
/// the full frame.
pub(crate) fn pack_src_crop(left: f32, top: f32, right: f32, bottom: f32) -> u64 {
    let ok = |v: f32| (0.0..=1.0).contains(&v);
    if !(ok(left) && ok(top) && ok(right) && ok(bottom)) {
        return 0;
    }
    let q = |v: f32| u64::from((v * 65535.0).round() as u16);
    let (l, t, r, b) = (q(left), q(top), q(right), q(bottom));
    // Judged as packed: a sliver narrower than one step would unpack as an empty rect.
    if r <= l || b <= t {
        return 0;
    }
    (l << 48) | (t << 32) | (r << 16) | b
}

/// The inverse of [`pack_src_crop`]: `[left, top, right, bottom]`, the full frame for `0`.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn unpack_src_crop(packed: u64) -> [f32; 4] {
    if packed == 0 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    let f = |shift: u32| f32::from((packed >> shift) as u16) / 65535.0;
    [f(48), f(32), f(16), f(0)]
}

/// How long a stop waits for a video thread. Stops run on the UI thread, and a vendor codec
/// call that hangs never returns; Android kills an app whose UI thread blocks for 5 s.
const VIDEO_STOP_WAIT: Duration = Duration::from_secs(2);

/// A video worker thread. Dropping it raises `shutdown` and joins the thread, or leaves it to
/// finish alone once [`VIDEO_STOP_WAIT`] has passed.
struct VideoThread {
    shutdown: Arc<AtomicBool>,
    /// Disconnects when the thread's body returns.
    done: mpsc::Receiver<()>,
    join: Option<JoinHandle<()>>,
}

impl VideoThread {
    /// Runs `body` on a thread named `name`, handing it the shutdown flag.
    fn spawn(
        name: &str,
        body: impl FnOnce(Arc<AtomicBool>) + Send + 'static,
    ) -> std::io::Result<VideoThread> {
        let shutdown = Arc::new(AtomicBool::new(false));
        let sd = shutdown.clone();
        let (done_tx, done) = mpsc::channel::<()>();
        let join = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let _done = done_tx;
                body(sd);
            })?;
        Ok(VideoThread {
            shutdown,
            done,
            join: Some(join),
        })
    }
}

impl Drop for VideoThread {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let Some(j) = self.join.take() else {
            return;
        };
        if self.done.recv_timeout(VIDEO_STOP_WAIT) == Err(mpsc::RecvTimeoutError::Timeout) {
            log::warn!(
                "video thread left running past the stop wait thread={} wait_ms={}",
                j.thread().name().unwrap_or("?"),
                VIDEO_STOP_WAIT.as_millis()
            );
            return;
        }
        let _ = j.join();
    }
}

/// Pops video AUs and drops them until `shutdown` is set or the session closes, so the queue
/// never stands: no jump-to-live, no keyframe cadence, and the host keeps pacing against a
/// client that is still reading. `pop` waits for its own timeout, which is the loop's only wait.
pub(crate) fn drain_frames<T>(
    shutdown: &AtomicBool,
    mut pop: impl FnMut() -> Result<T, punktfunk_core::PunktfunkError>,
) {
    while !shutdown.load(Ordering::Relaxed) {
        // `NoFrame` is the timeout: re-check the flag and poll again. Anything else is a closed
        // session, and there is nothing left to drain.
        match pop() {
            Ok(_) | Err(punktfunk_core::PunktfunkError::NoFrame) => {}
            Err(_) => break,
        }
    }
}

/// The decoder is ready for the host's video: end the pause [`SessionHandle::start_drain`] asked
/// for, if one runs. A video thread that `shutdown` ended says nothing. One that was stuck in a
/// codec call can outlive the next drain's start.
#[cfg(target_os = "android")]
pub(crate) fn resume_video(client: &punktfunk_core::client::NativeClient, shutdown: &AtomicBool) {
    if !shutdown.load(Ordering::SeqCst) {
        let _ = client.set_video_paused(false);
    }
}

impl SessionHandle {
    /// No decoder will show the video: ask the host to send none, and run the AU drain
    /// ([`drain_frames`]) for what still comes, replacing any already running. A host that can't
    /// pause sends on, so the drain is then what keeps the queue from standing. The next decoder
    /// ends the pause ([`resume_video`]).
    pub(crate) fn start_drain(&self) {
        let _ = self.client.set_video_paused(true);
        let client = self.client.clone();
        self.drain.replace(|| {
            let spawned = VideoThread::spawn("pf-video-drain", move |sd| {
                drain_frames(&sd, || client.next_frame(Duration::from_millis(5)));
            });
            match spawned {
                Ok(thread) => Some(thread),
                Err(e) => {
                    log::error!("video drain thread spawn failed: {e}");
                    None
                }
            }
        });
    }

    /// Wire pad `pad`'s place for a pad-audio renderer; `None` outside the wire's pad indices.
    #[cfg(target_os = "android")]
    pub(crate) fn pad_audio_slot(
        &self,
        pad: jni::sys::jint,
    ) -> Option<&PlaneSlot<crate::pad_audio::PadAudio>> {
        self.pad_audio.get(usize::try_from(pad).ok()?)
    }

    /// Drop every pad's audio and join the renderers before Kotlin closes the USB connections.
    #[cfg(target_os = "android")]
    pub(crate) fn stop_pad_audio(&self) {
        self.pad_audio.iter().for_each(PlaneSlot::stop);
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.video.stop();
        self.drain.stop();
        #[cfg(target_os = "android")]
        self.audio.stop();
        #[cfg(target_os = "android")]
        self.mic.stop();
        #[cfg(target_os = "android")]
        self.stop_pad_audio();
        // A video thread left stuck in a codec call still holds the client; close regardless.
        self.client.close();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        drain_frames, pack_src_crop, pack_surface_size, unpack_src_crop, unpack_surface_size,
        HandleTable,
    };
    use punktfunk_core::PunktfunkError;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// The drain takes frames and timeouts alike, ends on a closed session at once, and never
    /// pops once stopped.
    #[test]
    fn drain_pops_until_closed_or_stopped() {
        let stop = AtomicBool::new(false);
        let mut script = vec![
            Ok(1),
            Err(PunktfunkError::NoFrame),
            Ok(2),
            Err(PunktfunkError::Closed),
            Ok(3),
        ]
        .into_iter();
        let mut pops = 0;
        drain_frames(&stop, || {
            pops += 1;
            script.next().unwrap()
        });
        assert_eq!(pops, 4, "the pop after Closed is never made");

        let mut pops = 0;
        drain_frames(&stop, || {
            pops += 1;
            stop.store(true, Ordering::Relaxed);
            Ok(())
        });
        assert_eq!(pops, 1, "the flag ends the loop after the pop that saw it");
        drain_frames(&stop, || -> Result<(), PunktfunkError> {
            panic!("a stopped drain pops nothing")
        });
    }

    /// A key resolves in its own table only until removed, and `0` never resolves.
    #[test]
    fn handle_table_keys_stay_in_their_table() {
        static A: HandleTable<&str> = HandleTable::new(0x1000_0000_0000_0001);
        static B: HandleTable<&str> = HandleTable::new(0x2000_0000_0000_0001);
        let a = A.insert("a");
        assert_ne!(a, 0);
        assert_eq!(A.get(a).as_deref(), Some(&"a"));
        assert!(
            B.get(a).is_none(),
            "a key from one table never resolves in another"
        );
        assert!(A.get(0).is_none() && A.remove(0).is_none());
        assert_eq!(A.remove(a).as_deref(), Some(&"a"));
        assert!(A.get(a).is_none() && A.remove(a).is_none());
    }

    /// The pair the presenter reads as one atomic load must survive the round trip.
    #[test]
    fn surface_size_round_trips() {
        assert_eq!(
            unpack_surface_size(pack_surface_size(2800, 1260)),
            Some((2800, 1260))
        );
        assert_eq!(unpack_surface_size(pack_surface_size(1, 1)), Some((1, 1)));
    }

    /// "Not reported yet" — and anything nonsensical — is the one sentinel, so the layer falls back
    /// to the window's buffer geometry rather than composing into an empty rectangle.
    #[test]
    fn non_positive_sizes_are_the_sentinel() {
        assert_eq!(pack_surface_size(0, 0), 0);
        assert_eq!(pack_surface_size(1920, 0), 0);
        assert_eq!(pack_surface_size(-1, 1080), 0);
        assert_eq!(unpack_surface_size(0), None);
    }

    /// A crop survives the round trip to a sixty-thousandth of the frame; nonsense is the full
    /// frame, so a bad call can never blank the picture.
    #[test]
    fn src_crop_round_trips_and_rejects_nonsense() {
        let [l, t, r, b] = unpack_src_crop(pack_src_crop(0.0, 0.102, 1.0, 0.898));
        assert_eq!((l, r), (0.0, 1.0));
        assert!((t - 0.102).abs() < 1e-4 && (b - 0.898).abs() < 1e-4);
        assert_eq!(unpack_src_crop(0), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(pack_src_crop(0.5, 0.0, 0.5, 1.0), 0);
        assert_eq!(pack_src_crop(0.5, 0.0, 0.500_001, 1.0), 0);
        assert_eq!(pack_src_crop(-0.1, 0.0, 1.0, 1.0), 0);
        assert_eq!(pack_src_crop(0.0, 0.0, 1.0, f32::NAN), 0);
    }
}
