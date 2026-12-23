//! Sound through SDL's ALSA driver, on the device Kodi plays on.

use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::time::{Duration, Instant};

use anyhow::{ensure, Result};
use pf_console_app::platform::{AudioOut, AudioPort};
use sdl3::sys::audio::{
    SDL_AudioSpec, SDL_AudioStream, SDL_DestroyAudioStream, SDL_GetAudioDeviceFormat,
    SDL_GetAudioStreamDevice, SDL_GetAudioStreamQueued, SDL_OpenAudioDeviceStream,
    SDL_PutAudioStreamData, SDL_ResumeAudioStreamDevice, SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
    SDL_AUDIO_F32,
};

/// Frames in one write: 5.3 ms at 48 kHz.
const GRAIN: usize = 256;

/// The frames SDL asks ALSA for at a time.
pub const DEVICE_FRAMES: &str = "256";

/// How long the device may take nothing before the port counts as gone.
const STALLED: Duration = Duration::from_millis(500);

/// [`crate::pads::SdlPads`] starts SDL's audio before anything opens a port.
pub struct SdlAudio;

impl AudioOut for SdlAudio {
    fn open(&self, channels: u8, rate: u32) -> Result<Box<dyn AudioPort>> {
        let spec = SDL_AudioSpec {
            format: SDL_AUDIO_F32,
            channels: channels.into(),
            freq: rate as i32,
        };
        // SAFETY: `spec` outlives the call, and the callback uses none of its arguments.
        let stream = unsafe {
            SDL_OpenAudioDeviceStream(
                SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
                &spec,
                Some(on_sound_thread),
                std::ptr::null_mut(),
            )
        };
        ensure!(
            !stream.is_null(),
            "open {channels} channels at {rate} Hz: {}",
            sdl3::get_error()
        );
        let mut port = SdlPort {
            stream,
            frame_bytes: usize::from(channels) * size_of::<f32>(),
            device_frames: 0,
        };
        let (mut device, mut frames) = (spec, 0);
        // SAFETY: the stream is live and both out-pointers are to locals.
        let resumed = unsafe {
            SDL_GetAudioDeviceFormat(SDL_GetAudioStreamDevice(stream), &mut device, &mut frames);
            SDL_ResumeAudioStreamDevice(stream)
        };
        ensure!(resumed, "start the sound device: {}", sdl3::get_error());
        port.device_frames = frames.max(0) as usize;
        tracing::info!(
            channels = device.channels,
            rate = device.freq,
            frames,
            "sound device"
        );
        Ok(Box::new(port))
    }
}

/// Runs on SDL's sound thread each time the device wants more. The device holds two helpings,
/// 10.7 ms, so a wake-up later than that is a click. Real time lets the thread run before every
/// ordinary one. It only copies one helping each time, so it starves nobody.
unsafe extern "C" fn on_sound_thread(_: *mut c_void, _: *mut SDL_AudioStream, _: c_int, _: c_int) {
    thread_local!(static RAISED: Cell<bool> = const { Cell::new(false) });
    if RAISED.replace(true) {
        return;
    }
    let param = libc::sched_param { sched_priority: 10 };
    let policy = libc::SCHED_RR | libc::SCHED_RESET_ON_FORK;
    // SAFETY: `param` is live for the call, and 0 names this thread.
    if unsafe { libc::sched_setscheduler(0, policy, &param) } != 0 {
        let error = std::io::Error::last_os_error();
        tracing::warn!(%error, "sound thread priority not raised");
    }
}

struct SdlPort {
    stream: *mut SDL_AudioStream,
    frame_bytes: usize,
    /// What the device takes from the stream at once.
    device_frames: usize,
}

// SAFETY: SDL takes calls on an audio stream from any thread, and the port owns its stream.
unsafe impl Send for SdlPort {}

impl SdlPort {
    /// Frames the device has not taken yet.
    fn waiting(&self) -> usize {
        // SAFETY: the stream lives as long as `self`.
        let bytes = unsafe { SDL_GetAudioStreamQueued(self.stream) };
        bytes.max(0) as usize / self.frame_bytes
    }
}

impl AudioPort for SdlPort {
    fn grain_frames(&self) -> usize {
        GRAIN
    }

    fn write(&mut self, pcm: &[f32]) -> Result<()> {
        ensure!(
            size_of_val(pcm) == GRAIN * self.frame_bytes,
            "a write of {} samples, not one grain",
            pcm.len()
        );
        // One helping for the device stays queued behind this grain, so it never comes up short.
        let since = Instant::now();
        while self.waiting() > self.device_frames {
            ensure!(since.elapsed() < STALLED, "the sound device stopped");
            std::thread::sleep(Duration::from_millis(1));
        }
        // SAFETY: SDL copies the slice's bytes before it returns, and the stream is live.
        let put = unsafe {
            SDL_PutAudioStreamData(self.stream, pcm.as_ptr().cast(), size_of_val(pcm) as i32)
        };
        ensure!(put, "queue sound: {}", sdl3::get_error());
        Ok(())
    }

    /// What SDL holds, and the two helpings its ALSA driver keeps in the device.
    fn queued_frames(&self) -> usize {
        self.waiting() + 2 * self.device_frames
    }
}

impl Drop for SdlPort {
    fn drop(&mut self) {
        // SAFETY: the port's own stream, used by nothing after this. It closes its device too.
        unsafe { SDL_DestroyAudioStream(self.stream) };
    }
}
