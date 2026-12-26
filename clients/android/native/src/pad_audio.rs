//! Pad audio on Android (the 0xD1 plane) — tier A.
//!
//! The Android twin of [`pf_client_core::pad_audio`]: drain the host's per-pad DualSense streams,
//! Opus-decode haptics (kind 0) and speaker (kind 1), interleave them into the pad's own
//! 4-channel layout, and render them on the physical pad, over USB here or over Bluetooth in
//! [`bluetooth`].
//!
//! # Why USB needs a driver instead of an audio API
//! AOSP's `UsbAlsaManager` (Android 14+) denylists the DualSense by VID/PID (`054c:0ce6`), so
//! the framework discards the pad's playback node (`hasOutput: false`) and no `AudioDeviceInfo`
//! exists to target; `/dev/snd` is closed to apps by SELinux, and `UsbRequest` rejects any
//! endpoint that is not bulk or interrupt. So this path drives the pad's isochronous endpoint
//! directly, through `uac-host` on the file descriptor Java already owns. Claiming the interface
//! needs no privilege and leaves the gamepad and the pad's microphone working.
//!
//! # Who owns the coils
//! Every rumble write this tree emits (`DsDevice`, via [`crate::feedback`]) sets `valid_flag0`
//! bit 1 (`HAPTICS_SELECT`), which disables the audio-haptics path, so haptics and classic rumble
//! cannot both drive the coils **as coded**. Whether the firmware makes them exclusive is not
//! established. Haptics therefore own the coils only while haptics frames are actually arriving
//! ([`haptics_owns_coils`]): a rumble-only title sends no 0xD1 frames and keeps its rumble.

#[cfg(target_os = "android")]
pub(crate) mod bluetooth;

use punktfunk_core::audio::pad_mix::HapticsLiveness;
#[cfg(target_os = "android")]
use punktfunk_core::audio::pad_mix::{is_haptics_evidence, peak, PAD_CHANNELS};
#[cfg(target_os = "android")]
use punktfunk_core::audio::pad_playout::{Fill, PadPlayout, USB_TUNING};

#[cfg(target_os = "android")]
use crate::{feel::s16, session::lock_recover};
#[cfg(target_os = "android")]
use punktfunk_core::client::NativeClient;
#[cfg(target_os = "android")]
use punktfunk_core::quic::PadAudioFrame;
#[cfg(target_os = "android")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "android")]
use std::sync::{mpsc, Arc, Mutex};
#[cfg(target_os = "android")]
use std::thread::JoinHandle;
#[cfg(target_os = "android")]
use std::time::{Duration, Instant};

/// Both plane kinds decode as 48 kHz stereo.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const SAMPLE_RATE: u32 = 48_000;

/// Sample frames handed to the pad at once, 1 ms: how soon a newer cue cuts in, and the step in
/// which a stream's sound leaves its ring.
#[cfg(target_os = "android")]
const BLOCK_FRAMES: usize = SAMPLE_RATE as usize / 1000;

/// How long the pad plays one block.
#[cfg(target_os = "android")]
const BLOCK_TIME: Duration = Duration::from_millis(1);

/// How much audio to keep in flight on the USB endpoint.
///
/// The underrun-free floor measured on real hardware is **4 ms**, including under eight-core load
/// with the CPU thermally throttled; 3 ms was marginal and 2 ms never survived. 6 ms takes one
/// step of headroom above it, because isolated transient events, roughly one per three seconds,
/// are *not* depth-dependent — so the floor is a floor, not a target.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const IN_FLIGHT_MS: u32 = 6;

/// Silence written ahead of a sound. With the 2 ms the transport queues by itself on a restart
/// (`Underrun::FillSilence`) it fills the endpoint, so the ring drains at the pad's pace from
/// the first block on. An endpoint that swallowed 6 ms of the ring at once would look to the
/// jitter policy like a link running late.
#[cfg(target_os = "android")]
const LEAD_IN: [i16; BLOCK_FRAMES * PAD_CHANNELS * 4] = [0; BLOCK_FRAMES * PAD_CHANNELS * 4];

// ---- tier-A registry ---------------------------------------------------------------------------

/// Which wire pad indices are currently rendering tier-A audio, as a bitmask over the 16 wire
/// slots.
///
/// Read on the rumble poll thread and written on the renderer and JNI threads, so it is an atomic
/// rather than a lock: the reader is on a latency path and must never block behind a start/stop.
static TIER_A_PADS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Mark (or clear) a pad as rendering tier-A audio.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn set_tier_a(pad: u8, on: bool) {
    use std::sync::atomic::Ordering;
    let bit = 1u32 << (pad & 0x0f);
    if on {
        TIER_A_PADS.fetch_or(bit, Ordering::Relaxed);
    } else {
        TIER_A_PADS.fetch_and(!bit, Ordering::Relaxed);
    }
}

/// Is this pad's HAPTICS lane armed — i.e. did a renderer open a stream that wants the coils?
///
/// Armed is necessary but NOT sufficient to take the pad off wire rumble; see
/// [`haptics_owns_coils`]. Speaker-only rendering never arms this: the speaker pair is a
/// different pair of channels and cannot be disturbed by a rumble write.
pub(crate) fn haptics_armed(pad: u8) -> bool {
    TIER_A_PADS.load(std::sync::atomic::Ordering::Relaxed) & (1u32 << (pad & 0x0f)) != 0
}

/// Last real (non-concealed) haptics frame per pad. Written by the render thread, read by the
/// rumble poll thread.
static HAPTICS: HapticsLiveness = HapticsLiveness::new();

/// Clear a pad's liveness (slot teardown). Wire indices are recycled, so a stale stamp would let
/// a fresh pad inherit the previous one's ownership.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn clear_haptics_liveness(pad: u8) {
    HAPTICS.clear(pad);
}

/// Does this pad's haptics stream currently own the coils, so wire rumble must stand down?
///
/// Arbitrating on **evidence** rather than on a prediction about the hardware is deliberate. Every
/// rumble write this tree emits asserts `valid_flag0` bit 1 (`HAPTICS_SELECT`), which disables the
/// audio-haptics path, so the two cannot both drive the coils *as coded* — whatever the firmware
/// would allow. But a title that never renders haptics audio produces no 0xD1 frames at all, and
/// suppressing its rumble on the assumption that "the stream carries the feedback" silences it
/// outright. Frame arrival is the signal that tells the two cases apart, and it costs nothing.
pub(crate) fn haptics_owns_coils(pad: u8) -> bool {
    haptics_armed(pad) && HAPTICS.live(pad)
}

// ---- the USB sink ------------------------------------------------------------------------------

/// Everything that talks to the pad. Android only: `usbfs` is a Linux kernel ABI, and this crate
/// also builds as a host cdylib, where the registry above still compiles and runs its tests.
#[cfg(target_os = "android")]
mod sink {
    use super::{IN_FLIGHT_MS, PAD_CHANNELS, SAMPLE_RATE};

    /// Open the pad's 4-channel playback stream on a descriptor Java owns.
    ///
    /// # Safety
    ///
    /// `fd` must be a live usbfs descriptor from an open `UsbDeviceConnection` that outlives the
    /// returned device — this **borrows** it and never closes it, because closing is
    /// `UsbDeviceConnection.close()`'s job and a double close would strand an unrelated
    /// descriptor much later.
    pub(super) unsafe fn device(fd: i32) -> usbfs_iso::UsbFsDevice {
        // SAFETY: forwarded from this function's own contract, which the JNI entry point upholds
        // by keeping the Java connection open for the lifetime of the renderer thread.
        unsafe { usbfs_iso::UsbFsDevice::from_borrowed_fd(fd) }
    }

    /// Find the pad's 4-channel playback stream and open it.
    ///
    /// Four channels is a hard requirement, not a preference: the voice coils *are* channels 3
    /// and 4, so a 2-channel alternate setting would open successfully and then render haptics
    /// into nothing.
    pub(super) fn open<'d>(
        dev: &'d usbfs_iso::UsbFsDevice,
    ) -> Result<uac_host::Playback<'d>, uac_host::Error> {
        let blob = dev.raw_descriptors()?;
        let function = uac_host::parse(&blob)?;
        let stream = function
            .output_streams()
            .find(|s| usize::from(s.channels()) == PAD_CHANNELS)
            .ok_or(uac_host::Error::NoAudioFunction)?;

        let opts = uac_host::OpenOptions {
            depth: usbfs_iso::Depth::Millis(IN_FLIGHT_MS),
            // One packet per URB: the finest granularity the bus offers, and what the 4 ms floor
            // was measured with. Packing more multiplies one completion's latency.
            packets_per_urb: Some(1),
            // Keep the endpoint fed rather than gapping when the decoder is momentarily late.
            // A hole in an isochronous stream is silence forever; silence we chose is better.
            underrun: usbfs_iso::Underrun::FillSilence,
            ..Default::default()
        };
        stream.open_with(dev, uac_host::Format::S16Le, SAMPLE_RATE, opts)
    }
}

// ---- the self test ------------------------------------------------------------------------------

/// Drive the pad directly with a synthetic tone, through **the real client path**.
///
/// Two things cannot be unit-tested and are invisible without a host: whether the descriptor
/// Kotlin handed over is one this renderer may drive exclusively, and whether the interface
/// claim succeeds on this kernel. A standalone harness proves neither — it owns its descriptor
/// by construction, so it cannot show that another engine is already driving the one handed over.
///
/// Opens the sink the same way [`render_usb`] does and writes a sine into the voice-coil pair, which
/// is felt rather than heard. Returns sample frames written, or a negative [`SelfTest`] code.
///
/// # Safety
///
/// `fd` must be a live usbfs descriptor whose connection outlives the call, and which **nothing
/// else is driving transfers on**.
#[cfg(target_os = "android")]
pub(crate) unsafe fn self_test(fd: i32, seconds: i32, hz: i32) -> i32 {
    // SAFETY: the caller's contract.
    let dev = unsafe { sink::device(fd) };
    let mut playback = match sink::open(&dev) {
        Ok(p) => p,
        Err(e) => {
            log::warn!("pad audio self-test: open failed: {e}");
            return SelfTest::OPEN_FAILED;
        }
    };
    log::info!(
        "pad audio self-test: {} ch {} at {} Hz, {} us in flight",
        playback.channels(),
        playback.format(),
        playback.rate(),
        playback.schedule().in_flight_us()
    );

    let rate = playback.rate();
    let channels = playback.channels() as usize;
    let frames_per_chunk = (rate as usize / 1000).max(1);
    let mut chunk = vec![0i16; frames_per_chunk * channels];
    let mut phase = 0.0f32;
    let step = std::f32::consts::TAU * hz.clamp(20, 500) as f32 / rate as f32;
    let total = u64::from(rate) * seconds.clamp(1, 30) as u64;
    let mut written = 0u64;

    while written < total {
        for frame in chunk.chunks_mut(channels) {
            let sample = (phase.sin() * 16_384.0) as i16;
            phase += step;
            if phase >= std::f32::consts::TAU {
                phase -= std::f32::consts::TAU;
            }
            frame.fill(0);
            // Channels 2 and 3 are the voice coils; the speaker pair stays silent so a pass is
            // unambiguously FELT rather than merely audible.
            for slot in frame.iter_mut().take(channels).skip(2) {
                *slot = sample;
            }
        }
        if let Err(e) = playback.write_interleaved(&chunk) {
            log::warn!("pad audio self-test: write failed after {written} frames: {e}");
            return SelfTest::WRITE_FAILED;
        }
        written += frames_per_chunk as u64;
    }
    let _ = playback.drain(Duration::from_millis(500));

    let stats = playback.stats();
    log::info!(
        "pad audio self-test: {} frames, {} urbs, {} underruns, {} short bytes, {} urb errors",
        playback.frames_written(),
        stats.urbs_completed,
        stats.underruns,
        stats.short_bytes,
        stats.urb_errors
    );
    // Underruns are a producer-pacing property and deliberately NOT a failure here: the question
    // this answers is whether the client can drive the pad at all. Data reaching the bus is the
    // pass condition.
    if stats.urb_errors > 0 || playback.frames_written() == 0 {
        return SelfTest::NO_DATA;
    }
    playback.frames_written().min(i32::MAX as u64) as i32
}

/// Negative results from [`self_test`]. Positive values are sample frames written.
#[cfg(target_os = "android")]
pub(crate) struct SelfTest;

#[cfg(target_os = "android")]
impl SelfTest {
    /// The claim or stream open failed — the OEM-kernel case, or a descriptor another engine owns.
    pub(crate) const OPEN_FAILED: i32 = -1;
    /// The stream opened but a write failed part-way.
    pub(crate) const WRITE_FAILED: i32 = -2;
    /// It ran, but nothing reached the bus.
    pub(crate) const NO_DATA: i32 = -3;
}

// ---- menu cues ---------------------------------------------------------------------------------

/// The console's cues on a DualSense's four channels, outside a stream. The thread sleeps between
/// cues with the pad idle; dropping the lane joins it and gives the pad back.
#[cfg(target_os = "android")]
struct CueLane {
    cues: Option<mpsc::Sender<Vec<i16>>>,
    join: Option<JoinHandle<()>>,
}

#[cfg(target_os = "android")]
impl Drop for CueLane {
    fn drop(&mut self) {
        self.cues = None;
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// The one open lane: a person navigates with one pad at a time.
#[cfg(target_os = "android")]
static CUE_LANE: Mutex<Option<CueLane>> = Mutex::new(None);

/// Open the cue lane on a wired DualSense, closing one that is open. `false` when the pad's audio
/// stream does not open.
///
/// # Safety
/// `fd` is a live usbfs descriptor that nothing else drives transfers on, and its
/// `UsbDeviceConnection` stays open until [`close_cues`] returns.
#[cfg(target_os = "android")]
pub(crate) unsafe fn open_cues(fd: i32) -> bool {
    open_lane(move |opened, queued| {
        // SAFETY: forwarded from this function's contract; closing the lane joins the thread.
        let dev = unsafe { sink::device(fd) };
        let stream = sink::open(&dev);
        let _ = opened.send(stream.is_ok());
        match stream {
            Ok(mut playback) => play_cues(&mut playback, queued),
            Err(e) => log::warn!("pad cues: the audio stream did not open: {e}"),
        }
    })
}

/// Open the cue lane on a Bluetooth DualSense, closing one that is open. `pad` is a Kotlin
/// `DsBtPad`, which writes the reports.
#[cfg(target_os = "android")]
pub(crate) fn open_cues_bluetooth(pad: jni::refs::Global<jni::objects::JObject<'static>>) -> bool {
    open_lane(move |opened, queued| {
        let _ = opened.send(true);
        bluetooth::play_cues(&pad, queued);
    })
}

/// Run `play` on the lane's thread. It answers once whether its pad opened, then plays what is
/// queued until the queue closes.
#[cfg(target_os = "android")]
fn open_lane(
    play: impl FnOnce(&mpsc::Sender<bool>, &mpsc::Receiver<Vec<i16>>) + Send + 'static,
) -> bool {
    close_cues();
    let (cues, queued) = mpsc::channel();
    let (opened, ready) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("pf-pad-cues".into())
        .spawn(move || {
            let _ = crate::sys::set_thread_nice(None, -16);
            play(&opened, &queued);
        });
    let Ok(join) = spawned else {
        return false;
    };
    let lane = CueLane {
        cues: Some(cues),
        join: Some(join),
    };
    let open = ready.recv().unwrap_or(false);
    if open {
        *lock_recover(&CUE_LANE) = Some(lane);
    }
    open
}

/// Play `pcm`, four interleaved channels at 48 kHz, in place of the cue still playing. `false`
/// when no lane is open or its pad has gone.
#[cfg(target_os = "android")]
pub(crate) fn play_cue(pcm: Vec<i16>) -> bool {
    lock_recover(&CUE_LANE)
        .as_ref()
        .and_then(|lane| lane.cues.as_ref())
        .is_some_and(|cues| cues.send(pcm).is_ok())
}

/// Close the cue lane. Returns once its thread is joined, so the connection may be closed.
#[cfg(target_os = "android")]
pub(crate) fn close_cues() {
    let lane = lock_recover(&CUE_LANE).take();
    drop(lane);
}

/// Write each cue as it arrives, the newest one only, until the lane closes or a write fails.
#[cfg(target_os = "android")]
fn play_cues(playback: &mut uac_host::Playback<'_>, cues: &mpsc::Receiver<Vec<i16>>) {
    while let Ok(mut pcm) = cues.recv() {
        let mut at = 0;
        while at < pcm.len() {
            match cues.try_recv() {
                Ok(newer) => (pcm, at) = (newer, 0),
                Err(mpsc::TryRecvError::Disconnected) => return,
                Err(mpsc::TryRecvError::Empty) => {}
            }
            let end = (at + BLOCK_FRAMES * PAD_CHANNELS).min(pcm.len());
            if let Err(e) = playback.write_interleaved(&pcm[at..end]) {
                log::warn!("pad cues: the audio stream was lost: {e}");
                return;
            }
            at = end;
        }
        // A cue that ends inside a packet would leave its tail for the next cue.
        let _ = playback.flush();
    }
}

// ---- the renderer worker -----------------------------------------------------------------------

/// A running renderer: the stop flag and the thread, joined on drop.
///
/// Mirrors [`crate::mic::MicCapture`]'s discipline — dropping the handle is what stops the stream,
/// so a session teardown that forgets a step cannot leave a thread writing to a descriptor Java is
/// about to close.
#[cfg(target_os = "android")]
pub(crate) struct PadAudio {
    pub(crate) pad: u8,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

#[cfg(target_os = "android")]
impl Drop for PadAudio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        // Belt and braces: the thread clears these itself on the way out, but if it died in a way
        // that skipped that, leaving the pad off wire rumble would cost the user all feedback.
        set_tier_a(self.pad, false);
        clear_haptics_liveness(self.pad);
    }
}

/// Start the USB renderer for a pad whose descriptor Java has handed over.
///
/// Returns `None` when neither kind is enabled (nothing to render) or the thread will not start.
///
/// # Safety
/// `fd` is a live usbfs descriptor whose `UsbDeviceConnection` stays open until the returned
/// handle is dropped — the renderer borrows it and never closes it.
#[cfg(target_os = "android")]
pub(crate) unsafe fn start(
    client: Arc<NativeClient>,
    pad: u8,
    fd: i32,
    haptics: bool,
    speaker: bool,
) -> Option<PadAudio> {
    spawn(client, pad, haptics, speaker, move |r| {
        // SAFETY: forwarded from this function's contract; dropping the handle joins the thread.
        let dev = unsafe { sink::device(fd) };
        // Through a reference: `UsbFsDevice` has a `Drop`, and opening the stream in this same
        // scope would make the borrow outlive the value it borrows.
        render_usb(r, &dev);
    })
}

/// Start the Bluetooth renderer, which hands each output report to `link`, a Kotlin
/// `DsBluetooth.Link`. `None` as for [`start`].
#[cfg(target_os = "android")]
pub(crate) fn start_bluetooth(
    client: Arc<NativeClient>,
    pad: u8,
    link: jni::refs::Global<jni::objects::JObject<'static>>,
    haptics: bool,
    speaker: bool,
) -> Option<PadAudio> {
    spawn(client, pad, haptics, speaker, move |r| {
        bluetooth::render(r, &link)
    })
}

/// What a renderer thread serves. It is the 0xD1 plane's only consumer on Android.
#[cfg(target_os = "android")]
struct Render {
    client: Arc<NativeClient>,
    stop: Arc<AtomicBool>,
    pad: u8,
    haptics: bool,
    speaker: bool,
}

/// Run `render` on its own thread, for a session whose host can send 0xD1.
#[cfg(target_os = "android")]
fn spawn(
    client: Arc<NativeClient>,
    pad: u8,
    haptics: bool,
    speaker: bool,
    render: impl FnOnce(&Render) + Send + 'static,
) -> Option<PadAudio> {
    if !haptics && !speaker {
        return None;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let r = Render {
        client,
        stop: Arc::clone(&stop),
        pad,
        haptics,
        speaker,
    };
    let join = std::thread::Builder::new()
        .name("pf-pad-audio".into())
        .spawn(move || {
            // Android does not hand SCHED_FIFO to ordinary app threads, so -16
            // (ANDROID_PRIORITY_AUDIO) is the realistic knob. It holds the 4 ms USB floor
            // against eight busy cores.
            let _ = crate::sys::set_thread_nice(None, -16);
            // Without the cap there is nothing to render, so the sink stays unopened.
            if r.client.host_caps() & punktfunk_core::quic::HOST_CAP_PAD_AUDIO == 0 {
                log::warn!("pad audio: host cannot send it (no HOST_CAP_PAD_AUDIO) — pad {pad} stays on wire rumble");
                r.drain_until_stop();
                return;
            }
            render(&r);
        })
        .map_err(|e| log::warn!("pad-audio thread not started: {e}"))
        .ok()?;
    Some(PadAudio {
        pad,
        stop,
        join: Some(join),
    })
}

#[cfg(target_os = "android")]
impl Render {
    /// Declare the pad's render capability while `pump` runs. Called only once the sink is
    /// open: the declaration makes the host send 0xD1 and arms the coils for haptics, and a pad
    /// whose sink never opened must keep its rumble.
    fn declared<T>(&self, pump: impl FnOnce() -> T) -> T {
        let caps = (if self.haptics { 0x01 } else { 0 }) | (if self.speaker { 0x02 } else { 0 });
        self.client.set_pad_audio_caps(self.pad, caps);
        // The HAPTICS lane only: no rumble write disturbs the speaker pair, so a speaker-only
        // setup keeps its motors.
        set_tier_a(self.pad, self.haptics);
        let out = pump();
        self.client.set_pad_audio_caps(self.pad, 0);
        set_tier_a(self.pad, false);
        clear_haptics_liveness(self.pad);
        out
    }

    /// Keep the plane drained without rendering, so a host that is sending 0xD1 does not back up
    /// against a consumer that never reads.
    fn drain_until_stop(&self) {
        while !self.stop.load(Ordering::Relaxed) {
            if self
                .client
                .next_pad_audio(Duration::from_millis(20))
                .is_none()
                && (self.stop.load(Ordering::Relaxed) || self.client.is_session_ended())
            {
                return;
            }
        }
    }

    /// Pass `frame` and everything queued behind it to `decode`, which drops a kind the settings
    /// turn off.
    fn absorb(&self, frame: PadAudioFrame, mut decode: impl FnMut(&PadAudioFrame)) {
        let mut next = Some(frame);
        while let Some(frame) = next.take() {
            next = self.client.next_pad_audio(Duration::ZERO);

            // The renderer serves exactly one wire pad. Another pad's frame (a queue still
            // holding the slot's previous occupant) would seed the gap tracker from a foreign
            // sequence space and show up as phantom concealment.
            if frame.pad != self.pad {
                log::debug!(
                    "pad audio: dropping frame for pad {} on pad {}",
                    frame.pad,
                    self.pad
                );
                continue;
            }

            // Stamped on arrival, so a decoder hiccup cannot hand the coils back mid-effect. The
            // sink is open for the whole pump.
            if is_haptics_evidence(&frame, true) {
                HAPTICS.note(self.pad);
            }

            decode(&frame);
        }
    }
}

/// Open the pad's USB stream and render on it until the session stops or the device goes away.
#[cfg(target_os = "android")]
fn render_usb(r: &Render, dev: &usbfs_iso::UsbFsDevice) {
    match sink::open(dev) {
        Ok(mut playback) => {
            log::info!(
                "pad audio: pad={} {} ch {} at {} Hz, {} us in flight",
                r.pad,
                playback.channels(),
                playback.format(),
                playback.rate(),
                playback.schedule().in_flight_us()
            );
            r.declared(|| pump(r, &mut playback));
        }
        Err(e) => {
            // Some OEM kernels refuse the claim, and there is no app-side fix. Nothing was
            // declared, so the session carries on with ordinary rumble.
            log::warn!(
                "pad audio unavailable on pad {}, staying on rumble: {e}",
                r.pad
            );
            r.drain_until_stop();
        }
    }
}

/// The USB steady state: packets into the pad's [`PadPlayout`], and a block of it to the endpoint
/// each millisecond while a sound plays. The endpoint is the clock, since a write waits for room.
#[cfg(target_os = "android")]
fn pump(r: &Render, playback: &mut uac_host::Playback<'_>) {
    let mut playout = PadPlayout::new(USB_TUNING, r.haptics, r.speaker);
    let mut tally = Tally::new();
    let mut block = [0f32; BLOCK_FRAMES * PAD_CHANNELS];
    let mut playing = false;

    while !r.stop.load(Ordering::Relaxed) {
        // Reported whether or not packets arrive: a silent plane means the host's capture hears
        // nothing, which must not look like a dead renderer.
        tally.report(|short| {
            let st = playback.stats();
            let (depth, concealed) = playout.depth_and_concealed_ms();
            format!(
                "{} written, {} underruns, {} short, {short} dropped to back-pressure, \
                 target_ms={depth} plc_ms={concealed}",
                playback.frames_written(),
                st.underruns,
                st.short_bytes,
            )
        });

        // Mid-sound the write below does the waiting.
        let wait = if playing {
            Duration::ZERO
        } else {
            Duration::from_millis(10)
        };
        match r.client.next_pad_audio(wait) {
            Some(frame) => r.absorb(frame, |frame| {
                tally.frames_in += 1;
                if let Some(stereo) = playout.push(frame, Instant::now()) {
                    tally.decoded(stereo);
                }
            }),
            // `None` is a timeout or a closed session. Without the question a closed session
            // would spin this loop at nice -16 until the owner's stop flag lands.
            None if r.client.is_session_ended() => {
                log::debug!("pad audio: session ended, leaving the render loop");
                break;
            }
            None => {}
        }

        // Judged at the block's end, so a drought is bridged before the block runs short of it.
        let fill = playout.fill(&mut block, Instant::now() + BLOCK_TIME);
        if fill != Fill::Filling {
            if !playing && !write_out(playback, &LEAD_IN, &mut tally) {
                return;
            }
            if !write_out(playback, &block.map(s16), &mut tally) {
                return;
            }
        }
        playing = fill == Fill::Playing;
    }

    let _ = playback.drain(Duration::from_millis(100));
    let stats = playback.stats();
    log::info!(
        "pad audio stopped: {} frames, {} underruns, {} short bytes",
        playback.frames_written(),
        stats.underruns,
        stats.short_bytes,
    );
}

/// One write to the endpoint. `false` = the stream is gone. A SHORT write is back-pressure, not
/// success: the tail cannot be retried without falling behind the ring, so it is dropped but
/// COUNTED — the difference between a diagnosable stall and a mystery.
#[cfg(target_os = "android")]
fn write_out(playback: &mut uac_host::Playback<'_>, out: &[i16], tally: &mut Tally) -> bool {
    match playback.write_interleaved(out) {
        Ok(n) if n < out.len() => tally.short_write(n, out.len()),
        Ok(_) => {}
        Err(e) => {
            if is_fatal(&e) {
                log::warn!("pad audio: stream lost: {e}");
                return false;
            }
            log::debug!("pad audio: write hiccup: {e}");
            // A refused write returns at once. Its time still passes, or the loop would empty
            // the ring and the policy would answer with a deeper one.
            std::thread::sleep(BLOCK_TIME);
        }
    }
    true
}

/// Periodic accounting. Without it the only way to tell "the host is sending nothing" from
/// "frames arrive but render silently" is to guess, and those two have completely different
/// causes — one is host-side routing, the other is here.
#[cfg(target_os = "android")]
struct Tally {
    frames_in: u64,
    samples_in: u64,
    /// Full scale 1.0.
    peak: f32,
    last_report: std::time::Instant,
    /// Caller-side short-write accounting (distinct from `st.short_bytes`, a URB-level
    /// statistic from inside the transport).
    st_short: u64,
    st_short_logged: std::time::Instant,
}

#[cfg(target_os = "android")]
impl Tally {
    fn new() -> Tally {
        let now = std::time::Instant::now();
        Tally {
            frames_in: 0,
            samples_in: 0,
            peak: 0.0,
            last_report: now,
            st_short: 0,
            st_short_logged: now,
        }
    }

    /// The 1 s line, ending in what `sink` says of itself given the short-write total.
    fn report(&mut self, sink: impl FnOnce(u64) -> String) {
        if self.last_report.elapsed() < Duration::from_secs(1) {
            return;
        }
        log::info!(
            "pad audio: {} frames in, {} samples, peak={:.3}, {}",
            self.frames_in,
            self.samples_in,
            self.peak,
            sink(self.st_short),
        );
        self.last_report = std::time::Instant::now();
        self.peak = 0.0;
    }

    /// Count one decoded frame and its peak. The peak tells "frames arriving but silent" (host
    /// routing) from "signal that does not reach the actuators" (here).
    fn decoded(&mut self, stereo: &[f32]) {
        self.samples_in += (stereo.len() / 2) as u64;
        self.peak = self.peak.max(peak(stereo));
    }

    fn short_write(&mut self, wrote: usize, len: usize) {
        self.st_short += (len - wrote) as u64;
        if self.st_short_logged.elapsed() >= Duration::from_secs(5) {
            log::warn!(
                "pad audio: endpoint short-wrote {wrote} of {len} samples ({} total) — the device \
                 is not keeping up",
                self.st_short
            );
            self.st_short_logged = std::time::Instant::now();
        }
    }
}

/// Is this the end of the stream, or just a bad moment?
///
/// A vanished device is unrecoverable here — the descriptor belongs to a `UsbDeviceConnection`
/// that Java must re-open — so the thread exits and the session continues without tier A. Anything
/// else is treated as transient.
#[cfg(target_os = "android")]
fn is_fatal(e: &uac_host::Error) -> bool {
    matches!(e, uac_host::Error::Transport(t) if t.is_disconnected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_a_registry_tracks_pads_independently() {
        // A rumble command reaching a tier-A pad mutes its coils for the session, so this gate
        // has to be exact rather than approximately right.
        set_tier_a(3, true);
        assert!(haptics_armed(3));
        assert!(!haptics_armed(4));
        set_tier_a(4, true);
        assert!(haptics_armed(3) && haptics_armed(4));
        set_tier_a(3, false);
        assert!(!haptics_armed(3), "clearing one pad must not clear another");
        assert!(haptics_armed(4));
        set_tier_a(4, false);
        assert!(!haptics_armed(4));
    }

    #[test]
    fn tier_a_registry_wraps_the_pad_index_into_the_wire_slot_space() {
        // The wire pad space is 4 bits; an out-of-range index must not shift the mask into
        // undefined territory (a shift >= 32 is a panic in debug and garbage in release).
        set_tier_a(0x1f, true);
        assert!(haptics_armed(0x0f), "0x1f and 0x0f are the same wire slot");
        set_tier_a(0x0f, false);
        assert!(!haptics_armed(0x1f));
    }

    /// Armed alone is not ownership, and teardown drops the stamp: wire indices are recycled,
    /// and a fresh pad must not inherit the previous occupant's coils.
    #[test]
    fn haptics_own_the_coils_only_while_armed_and_live() {
        HAPTICS.note(2);
        assert!(
            !haptics_owns_coils(2),
            "frames without a renderer own nothing"
        );
        set_tier_a(2, true);
        assert!(haptics_owns_coils(2));
        clear_haptics_liveness(2);
        assert!(
            !haptics_owns_coils(2),
            "a cleared stamp must release the coils"
        );
        set_tier_a(2, false);
    }
}
