//! The console's sound fonts on this device's output, the one its media volume sets. The fonts
//! are the app's assets, one copy for every ABI.

use anyhow::{ensure, Context, Result};
use jni::objects::JObject;
use jni::Env;
use ndk::asset::AssetManager;
use ndk::audio::{
    AudioContentType, AudioDirection, AudioFormat, AudioPerformanceMode, AudioSharingMode,
    AudioStream, AudioStreamBuilder, AudioUsage,
};
use pf_client_core::menu_sound::player::{self, Output};
use pf_client_core::menu_sound::{Font, Sink, RATE};
use std::ffi::CString;
use std::io::Read;
use std::ptr::NonNull;

/// Frames in one write, 10 ms, and in the stream's buffer: room for four writes, since the
/// thread that writes has no real-time priority.
const FRAMES: usize = RATE as usize / 100;
const BUFFER: i32 = FRAMES as i32 * 4;
/// A device that takes nothing for this long is gone.
const STALLED_NS: i64 = 500_000_000;

/// Where the console sends its sounds. `assets` is the app's `AssetManager`.
pub(crate) fn sink(env: &mut Env, assets: &JObject) -> Result<Sink> {
    // The native manager lives as long as the Java one, which this reference keeps.
    let kept = env.new_global_ref(assets)?;
    // SAFETY: `env` is this thread's, and `assets` is a live `android.content.res.AssetManager`.
    let raw =
        unsafe { ndk_sys::AAssetManager_fromJava(env.get_raw().cast(), assets.as_raw().cast()) };
    let raw = NonNull::new(raw).context("reach the app's assets")?;
    // SAFETY: from `AAssetManager_fromJava`, and `kept` moves into the closure beside it.
    let assets = unsafe { AssetManager::from_ptr(raw) };
    let load = move |font: Font| {
        let _ = &kept;
        let name = CString::new(format!("menu-sounds/{}.opus", font.id())).ok()?;
        let mut file = Vec::new();
        assets.open(&name)?.read_to_end(&mut file).ok()?;
        Some(file)
    };
    Ok(player::spawn(Box::new(load), || Ok(Box::new(Speaker::open()?))).0)
}

struct Speaker(AudioStream);

impl Speaker {
    fn open() -> Result<Speaker> {
        let stream = AudioStreamBuilder::new()?
            .direction(AudioDirection::Output)
            .format(AudioFormat::PCM_Float)
            .channel_count(2)
            .sample_rate(RATE as i32)
            .sharing_mode(AudioSharingMode::Shared)
            .performance_mode(AudioPerformanceMode::LowLatency)
            .usage(AudioUsage::Game)
            .content_type(AudioContentType::Sonification)
            .open_stream()?;
        // The wrapper reports the size it got as an error.
        let _ = stream.set_buffer_size_in_frames(BUFFER);
        stream.request_start()?;
        Ok(Speaker(stream))
    }
}

impl Output for Speaker {
    fn frames(&self) -> usize {
        FRAMES
    }

    fn write(&mut self, pcm: &[f32]) -> Result<()> {
        let mut left = pcm;
        while !left.is_empty() {
            let frames = (left.len() / 2) as i32;
            // `AudioStream::write` reports the count of a good write as an error.
            // SAFETY: a live stream, and `left` holds `frames` stereo frames of f32, its format.
            let took = unsafe {
                let data = left.as_ptr().cast();
                ndk_sys::AAudioStream_write(self.0.as_ptr(), data, frames, STALLED_NS)
            };
            ensure!(took > 0, "the output takes no sound: {took}");
            left = &left[took as usize * 2..];
        }
        Ok(())
    }
}
