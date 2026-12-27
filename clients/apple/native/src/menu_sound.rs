//! The console's sound fonts on this device's output, through an `AudioQueue`: one API for the
//! Mac, iOS, tvOS and visionOS, and a thread may block on it. On all but the Mac the app's
//! `AVAudioSession` decides what the sounds mix with (`SessionAudio.standBy`).

use anyhow::{ensure, Context, Result};
use pf_client_core::menu_sound::player::{self, Output};
use pf_client_core::menu_sound::{Sink, RATE};
use std::ffi::{c_void, CString};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

/// Frames in one buffer, 10 ms, and the buffers in turn.
const FRAMES: usize = RATE as usize / 100;
const BUFFERS: usize = 4;
/// A device that hands no buffer back for this long is gone, or the app is in the background.
const STALLED: Duration = Duration::from_millis(500);

/// `AudioStreamBasicDescription`.
#[repr(C)]
struct Format {
    sample_rate: f64,
    id: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

/// `AudioQueueBuffer`.
#[repr(C)]
struct Buffer {
    capacity: u32,
    data: *mut c_void,
    size: u32,
    user: *mut c_void,
    descriptions_capacity: u32,
    descriptions: *mut c_void,
    descriptions_count: u32,
}

type Queue = *mut c_void;
type Played = extern "C" fn(*mut c_void, Queue, *mut Buffer);

/// `kAudioFormatLinearPCM`, packed native f32.
const LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const FLOAT_PACKED: u32 = 1 | 8;
/// `kAudioQueueProperty_CurrentDevice`: a device's UID, as a `CFString`.
const CURRENT_DEVICE: u32 = u32::from_be_bytes(*b"aqcd");
const UTF8: u32 = 0x0800_0100;

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioQueueNewOutput(
        format: *const Format,
        played: Played,
        user: *mut c_void,
        run_loop: *const c_void,
        mode: *const c_void,
        flags: u32,
        queue: *mut Queue,
    ) -> i32;
    fn AudioQueueSetProperty(queue: Queue, id: u32, data: *const c_void, size: u32) -> i32;
    fn AudioQueueAllocateBuffer(queue: Queue, bytes: u32, buffer: *mut *mut Buffer) -> i32;
    fn AudioQueueEnqueueBuffer(q: Queue, b: *mut Buffer, count: u32, d: *const c_void) -> i32;
    fn AudioQueueStart(queue: Queue, at: *const c_void) -> i32;
    fn AudioQueueDispose(queue: Queue, now: u8) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(a: *const c_void, s: *const i8, encoding: u32) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

/// Where the console sends its sounds. `device` names the output the player chose for streams by
/// its UID, empty for the system's own.
pub(crate) fn sink(device: impl Fn() -> String + Send + 'static) -> Sink {
    player::spawn(Box::new(player::embedded), move || {
        // One that is unplugged opens and then does not start: the system's own instead.
        let speaker = match device() {
            uid if uid.is_empty() => Speaker::open(None),
            uid => Speaker::open(Some(&uid)).or_else(|_| Speaker::open(None)),
        };
        Ok(Box::new(speaker?))
    })
    .0
}

/// A buffer the queue is done with, on its way back to the writer.
struct Free(*mut Buffer);
// SAFETY: a buffer has one owner at a time: the queue from its enqueue to the callback, and the
// writer from there on.
unsafe impl Send for Free {}

/// Runs on the queue's own thread.
extern "C" fn played(user: *mut c_void, _: Queue, buffer: *mut Buffer) {
    // SAFETY: `Speaker::back`, which outlives the queue.
    let back = unsafe { &*user.cast::<Sender<Free>>() };
    let _ = back.send(Free(buffer));
}

struct Speaker {
    queue: Queue,
    free: Receiver<Free>,
    /// The callback's end of `free`. Dropped after the queue (`Drop`).
    back: Box<Sender<Free>>,
}

fn check(status: i32, what: &'static str) -> Result<()> {
    ensure!(status == 0, "{what}: OSStatus {status}");
    Ok(())
}

impl Speaker {
    /// Plays on the device with this UID, or on the system's own.
    fn open(device: Option<&str>) -> Result<Speaker> {
        let (back, free) = std::sync::mpsc::channel();
        let format = Format {
            sample_rate: f64::from(RATE),
            id: LINEAR_PCM,
            flags: FLOAT_PACKED,
            bytes_per_packet: 8,
            frames_per_packet: 1,
            bytes_per_frame: 8,
            channels: 2,
            bits: 32,
            reserved: 0,
        };
        let mut s = Speaker {
            queue: std::ptr::null_mut(),
            free,
            back: Box::new(back),
        };
        let user = std::ptr::from_ref(&*s.back).cast_mut().cast();
        let none = std::ptr::null();
        // SAFETY: `format` and the out-pointer outlive the call. `user` is boxed and outlives the
        // queue. No run loop: the queue calls back on a thread of its own.
        let made =
            unsafe { AudioQueueNewOutput(&format, played, user, none, none, 0, &mut s.queue) };
        check(made, "open an audio queue")?;
        if let Some(uid) = device {
            s.choose(uid)?;
        }
        for _ in 0..BUFFERS {
            let mut buffer = std::ptr::null_mut();
            // SAFETY: a live queue and an out-pointer to a local. The queue owns the buffer.
            let made =
                unsafe { AudioQueueAllocateBuffer(s.queue, (FRAMES * 8) as u32, &mut buffer) };
            check(made, "allocate an audio buffer")?;
            let _ = s.back.send(Free(buffer));
        }
        // SAFETY: a live queue; a null time is now.
        let started = unsafe { AudioQueueStart(s.queue, std::ptr::null()) };
        check(started, "start the output")?;
        Ok(s)
    }

    fn choose(&mut self, uid: &str) -> Result<()> {
        let uid = CString::new(uid).context("read the output's name")?;
        // SAFETY: a NUL-terminated string.
        let name = unsafe { CFStringCreateWithCString(std::ptr::null(), uid.as_ptr(), UTF8) };
        ensure!(!name.is_null(), "read the output's name");
        // SAFETY: the property takes a pointer to a `CFStringRef`, which the queue copies.
        let chosen = unsafe {
            let at = std::ptr::from_ref(&name).cast();
            let size = size_of::<*const c_void>() as u32;
            let status = AudioQueueSetProperty(self.queue, CURRENT_DEVICE, at, size);
            CFRelease(name);
            status
        };
        check(chosen, "choose the output")
    }
}

impl Output for Speaker {
    fn frames(&self) -> usize {
        FRAMES
    }

    fn write(&mut self, pcm: &[f32]) -> Result<()> {
        let Free(buffer) =
            (self.free.recv_timeout(STALLED)).context("the output takes no sound")?;
        // SAFETY: the writer owns `buffer` until the enqueue. It holds `FRAMES` stereo frames of
        // f32, which is what `player` writes.
        let queued = unsafe {
            let bytes = size_of_val(pcm).min((*buffer).capacity as usize);
            std::ptr::copy_nonoverlapping(pcm.as_ptr().cast::<u8>(), (*buffer).data.cast(), bytes);
            (*buffer).size = bytes as u32;
            AudioQueueEnqueueBuffer(self.queue, buffer, 0, std::ptr::null())
        };
        check(queued, "queue an audio buffer")
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        if !self.queue.is_null() {
            // SAFETY: a live queue, not used again. Disposing at once ends its callbacks before
            // the call returns, so `back` goes after the last one.
            unsafe { AudioQueueDispose(self.queue, 1) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The device takes a third of a second of silence at its own pace, more buffers than the
    /// queue has.
    #[test]
    #[ignore = "needs an audio output"]
    fn the_output_takes_silence_in_real_time() {
        let mut out = Speaker::open(None).expect("an output");
        let began = std::time::Instant::now();
        for _ in 0..33 {
            out.write(&[0.0; FRAMES * 2]).expect("a write");
        }
        let took = began.elapsed().as_millis();
        assert!((150..1500).contains(&took), "{took} ms");
    }

    /// `sink` counts on the refusal to play on the system's own output instead.
    #[test]
    #[ignore = "needs an audio output"]
    fn a_device_that_is_gone_does_not_open() {
        assert!(Speaker::open(Some("no such device")).is_err());
    }
}
