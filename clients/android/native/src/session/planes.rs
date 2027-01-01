//! Plane start/stop: video (decode → Surface), host→client audio, mic uplink — plus the
//! ~1 Hz decode-stats drain for the HUD.

use jni::errors::LogErrorAndDefault;
use jni::objects::{JFloatArray, JIntArray, JObject, JString};
use jni::sys::{jboolean, jfloat, jint, jlong};
use jni::EnvUnowned;

use super::{jni_guard, SESSIONS};

/// Start the retained session's decoder on a `SurfaceView` window.
///
/// Kotlin supplies its ranked codec (`""` selects the platform default), latency/presenter policy,
/// panel rate, the display's vsync offset and presentation deadline, and live surface size. A
/// missing key or an existing worker changes nothing. An invalid window or a failed thread spawn
/// starts the keep-alive drain, so the frame queue never stands; the session stays retryable. The
/// host's video, paused by that drain, starts again once the decoder is up.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeStartVideo(
    mut env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    surface: JObject,
    decoder_name: JString,
    low_latency_mode: jboolean,
    ll_feature: jboolean,
    decoder_pixel_rate: jlong,
    is_tv: jboolean,
    chromeos: jboolean,
    present_priority: jni::sys::jint,
    smooth_buffer: jni::sys::jint,
    panel_fps: jni::sys::jint,
    app_vsync_offset_ns: jlong,
    presentation_deadline_ns: jlong,
    surface_w: jni::sys::jint,
    surface_h: jni::sys::jint,
) {
    use super::VideoThread;

    env.with_env(|env| -> jni::errors::Result<()> {
        if handle == 0 {
            return Ok(());
        }
        // The decoder name Kotlin picked (empty string / read failure ⇒ None ⇒ default resolver).
        let decoder = decoder_name
            .try_to_string(env)
            .ok()
            .filter(|s| !s.is_empty());
        let Some(h) = SESSIONS.get(handle) else {
            return Ok(());
        };
        // A running decoder keeps streaming; the open runs only into an empty slot.
        let open = || {
            // SAFETY: Kotlin declares `surface` a non-null `Surface`.
            let window = match unsafe { crate::window_from_surface(env, &surface) } {
                Some(w) => w,
                None => {
                    log::error!("nativeStartVideo: no ANativeWindow from Surface");
                    h.start_drain(); // nothing else pops the frame queue
                    return None;
                }
            };
            let client = h.client.clone();
            let st = h.stats.clone(); // session-lifetime stats (gate survives surface recreate)

            // Seed the live view size with what the view measures right now; `surfaceChanged`
            // keeps it current from here on (the bars hide and the cutout mode changes AFTER this
            // call).
            h.surface_size.store(
                super::pack_surface_size(surface_w, surface_h),
                std::sync::atomic::Ordering::Relaxed,
            );
            let opts = crate::decode::DecodeOptions {
                decoder_name: decoder,
                decoder_mime: crate::decode::codec_mime(client.video_format().codec),
                ll_feature,
                pixel_rate: u64::try_from(decoder_pixel_rate).unwrap_or(0),
                low_latency_mode,
                is_tv,
                chromeos,
                present_priority,
                smooth_buffer,
                panel_hz: panel_fps,
                grid: crate::vsync_grid::GridFacts {
                    app_offset_ns: app_vsync_offset_ns,
                    lead_ns: presentation_deadline_ns,
                },
                surface_size: h.surface_size.clone(),
                src_crop: h.src_crop.clone(),
                decoded_size: h.decoded_size.clone(),
                layers: h.layers.clone(),
                restart: h
                    .video_started
                    .swap(true, std::sync::atomic::Ordering::Relaxed),
            };
            match VideoThread::spawn("pf-decode", move |sd| {
                crate::decode::run(client, window, sd, st, opts)
            }) {
                Ok(thread) => Some(thread),
                Err(e) => {
                    log::error!("nativeStartVideo: decode thread spawn failed: {e}");
                    h.start_drain(); // nothing else pops the frame queue
                    None
                }
            }
        };
        h.video.start(open, |_| ());
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeVideoSurfaceSize(handle, width, height)` — the video `SurfaceView`'s
/// on-screen pixel size, re-reported on every `surfaceChanged`.
///
/// The ASurfaceControl presenter composites its child layer into exactly this rectangle, and the
/// view resizes UNDER a surface that is never recreated: the stream screen hides the system bars
/// and asks to draw into the display cutout a frame or two after `surfaceCreated`, both of which
/// grow it. Without this the layer would keep painting the picture at its start-up size, in the
/// corner of a bigger surface. Non-positive values are ignored (they'd blank the picture).
/// No-op on a `0` handle. Stored whether or not video is running — the next `nativeStartVideo`
/// then starts from a measured view rather than the window's guess. Not android-gated: pure `jni`
/// + an atomic store, so it links on the host build too.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoSurfaceSize(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    width: jni::sys::jint,
    height: jni::sys::jint,
) {
    jni_guard((), || {
        let packed = super::pack_surface_size(width, height);
        if handle == 0 || packed == 0 {
            return;
        }
        let Some(h) = SESSIONS.get(handle) else {
            return;
        };
        h.surface_size
            .store(packed, std::sync::atomic::Ordering::Relaxed);
    })
}

/// `NativeBridge.nativeVideoSourceCrop(handle, left, top, right, bottom)` — the visible part of
/// the frame as fractions, from Kotlin's placement. The SurfaceView is laid out at the picture's
/// rect; this is the one thing its size cannot say, the edges Crop to fill cuts off. Read live by
/// the ASurfaceControl and PyroWave presenters. Out-of-range values reset to the full frame;
/// no-op on a `0` handle.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoSourceCrop(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    left: jni::sys::jfloat,
    top: jni::sys::jfloat,
    right: jni::sys::jfloat,
    bottom: jni::sys::jfloat,
) {
    jni_guard((), || {
        let Some(h) = SESSIONS.get(handle) else {
            return;
        };
        h.src_crop.store(
            super::pack_src_crop(left, top, right, bottom),
            std::sync::atomic::Ordering::Relaxed,
        );
    })
}

/// `NativeBridge.nativePictureWindow(handle, surface?, width, height)` — the second picture
/// window of a dual-screen handheld (design `android-dual-screen.md` §4), or `null` to drop it.
/// The decode thread builds a compositor layer on it at its next present and takes it down the
/// same way; the surface may come and go any number of times in a stream. No-op on a `0` handle.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePictureWindow(
    mut env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    surface: JObject,
    width: jint,
    height: jint,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let Some(h) = SESSIONS.get(handle) else {
            return Ok(());
        };
        let window = if surface.is_null() {
            None
        } else {
            // SAFETY: a non-null `surface` is a live `Surface` (Kotlin declares `Surface?`).
            unsafe { crate::window_from_surface(env, &surface) }
        };
        h.layers.second_size.store(
            super::pack_surface_size(width, height),
            std::sync::atomic::Ordering::Relaxed,
        );
        *super::lock_recover(&h.layers.second_window) = window;
        h.layers
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativePictureSurfaceSize(handle, width, height)` — the second picture window's
/// live size, as [`Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoSurfaceSize`] is the first's.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePictureSurfaceSize(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    width: jint,
    height: jint,
) {
    jni_guard((), || {
        let packed = super::pack_surface_size(width, height);
        if packed == 0 {
            return;
        }
        if let Some(h) = SESSIONS.get(handle) {
            h.layers
                .second_size
                .store(packed, std::sync::atomic::Ordering::Relaxed);
        }
    })
}

/// `NativeBridge.nativePictureCrop(handle, left, top, right, bottom)` — the part of the frame
/// the second window shows, as [`Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoSourceCrop`]
/// is the first's.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePictureCrop(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    left: jfloat,
    top: jfloat,
    right: jfloat,
    bottom: jfloat,
) {
    jni_guard((), || {
        if let Some(h) = SESSIONS.get(handle) {
            h.layers.second_crop.store(
                super::pack_src_crop(left, top, right, bottom),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
    })
}

/// `NativeBridge.nativePictureShown(handle, mask)` — which picture layers show: bit 0 the
/// first window's, bit 1 the second's. A hidden layer keeps its window and takes no buffer.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePictureShown(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    mask: jint,
) {
    jni_guard((), || {
        if let Some(h) = SESSIONS.get(handle) {
            h.layers
                .shown
                .store((mask & 0b11) as u8, std::sync::atomic::Ordering::Relaxed);
        }
    })
}

/// `NativeBridge.nativeVideoMime(handle): String` — the MediaCodec MIME for the codec the host
/// resolved (`"video/hevc"` / `"video/avc"` / `"video/av01"`), so Kotlin can rank `MediaCodecList`
/// decoders for it before calling [`Java_io_unom_punktfunk_kit_NativeBridge_nativeStartVideo`].
/// Empty string on a `0` or closed handle. Cheap; safe on the UI thread.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoMime<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JString<'local> {
    env.with_env(|env| -> jni::errors::Result<JString<'local>> {
        // Never null: Kotlin declares a non-null `String`.
        let Some(h) = SESSIONS.get(handle) else {
            return env.new_string("");
        };
        env.new_string(crate::decode::codec_mime(h.client.video_format().codec))
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeVideoCodecLabel(handle): String` — a short human label for the codec the
/// host resolved (`"H.264"` / `"HEVC"` / `"AV1"` / `"PyroWave"`), for the stats HUD's video-feed
/// line. Distinct from [`Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoMime`] because the MIME
/// collapses PyroWave onto `video/hevc` and can't name it. Empty string on a `0` handle. Cheap;
/// safe on the UI thread. Android-gated (reads `crate::decode`), matching `nativeVideoMime`.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoCodecLabel<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JString<'local> {
    env.with_env(|env| -> jni::errors::Result<JString<'local>> {
        // `JString::default()` is Java null, which the Kotlin `String` return does not allow.
        let session = if handle == 0 {
            None
        } else {
            SESSIONS.get(handle)
        };
        env.new_string(session.map_or("", |h| h.client.video_format().codec.label()))
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativePyrowaveCapable(): Boolean` — can this device decode PyroWave?
///
/// Session-independent, unlike every other video query here: it asks the GPU, not the host, so
/// Kotlin calls it before connecting to fold `CODEC_PYROWAVE` into the advertised codec bits and
/// to decide whether the Settings picker offers the row at all. Cached in native after the first
/// call (a Vulkan instance is created and destroyed to answer it), so this is safe to call from
/// composition; the first call is the one to keep off the main thread.
///
/// Guarded like the teardown shims: this one runs third-party driver code, and a panic crossing
/// `extern "system"` aborts the app. "No PyroWave" is the right answer for a driver that faults.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePyrowaveCapable(
    _env: EnvUnowned,
    _this: JObject,
) -> jboolean {
    jni_guard(false, crate::pyro::available)
}

/// `NativeBridge.nativeStopVideo(handle)` — stop the decode thread without closing the session,
/// waiting at most `VIDEO_STOP_WAIT` for it. No-op on `0`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeStopVideo(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) {
    jni_guard((), || {
        if let Some(h) = SESSIONS.get(handle) {
            h.video.stop();
        }
    })
}

/// A codec create or stop takes well under a second when the device's decoder service works.
const DECODER_STUCK_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

/// `NativeBridge.nativeVideoDecoderStuck(handle)` — whether a call into the device's video
/// decoder has gone unanswered for `DECODER_STUCK_AFTER`. `false` on `0`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoDecoderStuck(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jboolean {
    jni_guard(false, || {
        SESSIONS
            .get(handle)
            .is_some_and(|h| h.stats.codec_stuck(DECODER_STUCK_AFTER))
    })
}

/// A working decoder outputs its first frame within half a second. The decode loop asks for a
/// keyframe every 500 ms it owes output (`NO_OUTPUT_PATIENCE`), so five seconds is ten asks: a
/// lost first keyframe is replaced well before this.
const NO_PICTURE_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

/// `NativeBridge.nativeVideoNoPicture(handle)` — whether the stream's current mode has shown no
/// picture ([`crate::stats::VideoStats::no_picture`] at `NO_PICTURE_AFTER`): `0` shown or too
/// soon, `1` frames but no output, `2` every decoder configuration refused. `0` on a `0` handle.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoNoPicture(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jint {
    jni_guard(crate::stats::PICTURE_SHOWN, || {
        SESSIONS
            .get(handle)
            .map_or(crate::stats::PICTURE_SHOWN, |h| {
                h.stats.no_picture(NO_PICTURE_AFTER)
            })
    })
}

/// `NativeBridge.nativeVideoDrain(handle, on)` — the background keep-alive's video drain.
///
/// While the app is backgrounded the decode thread is down: its `Surface` was destroyed with the
/// window. `on` asks the host to send no video, and starts a thread that pops and discards what
/// comes all the same: an older host sends on, and a frame queue nobody pops asks it for a
/// keyframe every `FLUSH_COOLDOWN`. `off` stops and joins the thread; the pause lasts until the
/// next decoder is up. Idempotent either way, and a no-op on `0`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoDrain(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    on: jboolean,
) {
    jni_guard((), || {
        if let Some(h) = SESSIONS.get(handle) {
            if on {
                h.start_drain();
            } else {
                h.drain.stop();
            }
        }
    })
}

/// `NativeBridge.nativeVideoStatsLines(handle, tier, advanced, panelHz, panelModeHz, preset):
/// String?` — close the overlay window and return it formatted by `punktfunk_core::hud`, one
/// `<role>\t<text>` per line, or `null` when no decode thread runs. `panelHz` is the rate this app
/// may render at and `panelModeHz` the panel's mode (0 = unknown). A picture smaller than the
/// host's mode leads the mode line ([`punktfunk_core::hud::StatsSnapshot::picture`]). Poll ~1 Hz:
/// each call closes the window and keeps it for `nativeVideoStatsPanel` and
/// `nativeVideoStatsSample`. Not android-gated: it links on the host build too.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoStatsLines<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
    tier: jint,
    advanced: jboolean,
    panel_hz: jfloat,
    panel_mode_hz: jfloat,
    preset: JString<'local>,
) -> JString<'local> {
    use punktfunk_core::hud::{self, Extra, Role, StatsVerbosity};
    env.with_env(|env| -> jni::errors::Result<JString<'local>> {
        let Some(h) = SESSIONS.get(handle) else {
            return Ok(JString::default());
        };
        if !h.video.running() {
            return Ok(JString::default()); // not streaming → no stats
        }
        let preset = preset.try_to_string(env).unwrap_or_default();
        let mut s = h.client.hud_snapshot();
        s.decoder = h.stats.decoder_label();
        // SurfaceFlinger's latch is pipeline depth no client paces under: reported, not charged.
        s.shave_os_floor = true;
        s.preset = (!preset.is_empty()).then_some(preset);
        let (judder, coalesced) = (h.stats.judder_permille(), h.stats.coalesced());
        let cadence: Vec<String> = [
            (judder > 0).then(|| format!("judder {judder}‰")),
            (coalesced > 0).then(|| format!("coalesced {coalesced}")),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !cadence.is_empty() {
            s.extras.push(Extra {
                text: cadence.join(" · "),
                tier: StatsVerbosity::Detailed,
                advanced_only: true,
                role: Role::Warn,
            });
        }
        if let Some(text) = panel_warning(panel_hz, panel_mode_hz, s.refresh_hz, s.received) {
            s.extras.push(Extra {
                text,
                tier: StatsVerbosity::Compact,
                advanced_only: false,
                role: Role::Warn,
            });
        }
        h.stats
            .keep_sample(sample_of(&s, &h.stats.newest(), judder));
        let decoded = h.decoded_size.load(std::sync::atomic::Ordering::Relaxed);
        s.picture = super::unpack_surface_size(decoded).map(|(pw, ph)| (pw as u32, ph as u32));
        let lines = hud::format(&s, StatsVerbosity::from_index(tier.max(0) as u32), advanced);
        h.stats.keep_window(s);
        env.new_string(hud::encode_lines(&lines))
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeVideoStatsPanel(handle, tier, advanced): String?` — the window that
/// [`Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoStatsLines`] closed last, as
/// [`punktfunk_core::hud::encode_panel`] writes it, or `null` before the first and at Off. Reads a
/// copy; never closes a window.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoStatsPanel<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
    tier: jint,
    advanced: jboolean,
) -> JString<'local> {
    env.with_env(|env| -> jni::errors::Result<JString<'local>> {
        let tier = punktfunk_core::hud::StatsVerbosity::from_index(tier.max(0) as u32);
        match SESSIONS
            .get(handle)
            .and_then(|h| h.stats.panel(tier, advanced))
        {
            Some(panel) => env.new_string(panel),
            None => Ok(JString::default()),
        }
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeSetDeviceBattery(handle, percent, onPower)` — the charge of the device this
/// app runs on, which every window closed from now on reports. A negative `percent` says it has no
/// battery. No-op on `0`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeSetDeviceBattery(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    percent: jint,
    on_power: jboolean,
) {
    jni_guard((), || {
        if let Some(h) = SESSIONS.get(handle) {
            h.stats
                .set_battery((percent >= 0).then_some(punktfunk_core::hud::Battery {
                    percent: percent.min(100) as u8,
                    charging: on_power,
                }));
        }
    })
}

/// The window as the companion panel's graphs read it, by the index `NativeBridge.STAT_*` names.
/// `x` is the core's sample of the window `s`. A `-1` is a figure this platform does not have.
fn sample_of(
    s: &punktfunk_core::hud::StatsSnapshot,
    x: &punktfunk_core::hud::Sample,
    judder: u32,
) -> Vec<f32> {
    let ms = |us: u32| us as f32 / 1000.0;
    let stage = |us: Option<u32>| us.map_or(0.0, ms);
    // Capture → displayed, or capture → decoded until something reaches glass. The core's headline
    // also falls back to capture → received, which these graphs do not draw.
    let e2e = if s.e2e.n > 0 { &s.e2e } else { &s.e2e_decoded };
    vec![
        s.window_ms as f32,
        x.received_fps,
        x.decoded_fps.unwrap_or(-1.0),
        x.presented_fps.unwrap_or(-1.0),
        x.mbps,
        x.target_mbps.unwrap_or(0.0),
        ms(e2e.p50_us),
        ms(e2e.p95_us),
        stage(x.os_floor_us),
        stage(x.advanced.host_us),
        stage(x.advanced.network_us),
        stage(x.advanced.decode_us),
        stage(x.advanced.display_us),
        x.lost as f32,
        s.skipped.map_or(-1.0, |n| n as f32),
        s.fec as f32,
        s.rtt_us.map_or(-1.0, ms),
        s.audio_buffer_ms as f32,
        s.av_offset_ms as f32,
        judder as f32,
        s.refresh_hz as f32,
        s.width as f32,
        s.height as f32,
        s.rfis_last_min as f32,
        e2e.n as f32,
    ]
}

/// `NativeBridge.nativeVideoStatsSample(handle): FloatArray?` — the last window
/// [`Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoStatsLines`] formatted, as numbers, or
/// `null` before the first. Reads a copy; never closes a window.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoStatsSample<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JFloatArray<'local> {
    env.with_env(|env| -> jni::errors::Result<JFloatArray<'local>> {
        let sample = SESSIONS
            .get(handle)
            .map(|h| h.stats.sample())
            .unwrap_or_default();
        if sample.is_empty() {
            return Ok(JFloatArray::default());
        }
        let arr = env.new_float_array(sample.len())?;
        arr.set_region(env, 0, &sample)?;
        Ok(arr)
    })
    .resolve::<LogErrorAndDefault>()
}

/// A panel below the stream costs judder plus a refresh of latency, and reads as a host fault
/// without this line. `rate` is what this app may render at and `mode` the panel's active mode:
/// the first below the second is Android's per-uid cap (the game default frame rate). A window
/// with no frames `received` warns of nothing: a still picture lets the panel idle.
fn panel_warning(rate: f32, mode: f32, stream_hz: u32, received: u32) -> Option<String> {
    if received == 0 {
        return None;
    }
    let shown = rate.round() as i32;
    if rate > 0.0 && mode > 0.0 && rate + 1.0 < mode {
        return Some(pf_l10n::android::android_overlay_app_capped(shown));
    }
    (rate > 0.0 && stream_hz > 0 && rate + 1.0 < stream_hz as f32)
        .then(|| pf_l10n::android::android_overlay_panel_rate(shown, stream_hz))
}

/// `NativeBridge.nativeVideoSize(handle): IntArray?` — the negotiated video mode as
/// `[width, height, refreshHz, refreshMilliHz]`. Resolved at the handshake (Welcome), so it is
/// known before a single frame arrives: the UI sizes the video surface to the STREAM's aspect
/// rather than stretching it to the panel's, and pins the panel's display mode to the stream
/// refresh. `null` on a `0` handle. Not android-gated — pure `jni` + a connector read, so it
/// links on the host build too. Cheap; safe on the UI thread.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoSize<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JIntArray<'local> {
    env.with_env(|env| -> jni::errors::Result<JIntArray<'local>> {
        if handle == 0 {
            return Ok(JIntArray::default());
        }
        let Some(h) = SESSIONS.get(handle) else {
            return Ok(JIntArray::default());
        };
        let mode = h.client.mode();
        let buf: [i32; 4] = [
            mode.width as i32,
            mode.height as i32,
            mode.refresh_hz as i32,
            mode.millihz() as i32,
        ];
        let arr = env.new_int_array(buf.len())?;
        arr.set_region(env, 0, &buf)?;
        Ok(arr)
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeModeRefusals(handle): Int` — how many mode asks of this session the host
/// has refused. A refusal leaves [`Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoSize`] as it
/// was, so this count is its only sign. `0` on a `0` handle. One atomic load; safe on the UI thread.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeModeRefusals(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jint {
    jni_guard(0, || {
        SESSIONS
            .get(handle)
            .map_or(0, |h| h.client.mode_refusals() as jint)
    })
}

/// `NativeBridge.nativeVideoDecodedSize(handle): IntArray?` — the decoder's picture size as
/// `[width, height]`, or `null` before the first output format (or on a `0` handle). Differs from
/// [`Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoSize`] when the host frames the picture
/// for this device. Cheap (one atomic load); safe on the UI thread.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeVideoDecodedSize<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JIntArray<'local> {
    env.with_env(|env| -> jni::errors::Result<JIntArray<'local>> {
        let size = SESSIONS.get(handle).and_then(|h| {
            super::unpack_surface_size(h.decoded_size.load(std::sync::atomic::Ordering::Relaxed))
        });
        let Some((w, h)) = size else {
            return Ok(JIntArray::default());
        };
        let arr = env.new_int_array(2)?;
        arr.set_region(env, 0, &[w, h])?;
        Ok(arr)
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeSetVideoStatsEnabled(handle, enabled)` — gate per-frame stats sampling on the
/// HUD actually being visible: while disabled the decode thread skips the clock read + lock per AU.
/// Enabling resets the measurement window so a later show never reports stale data. Sticky for the
/// session (survives video stop/start across surface recreation). No-op on `0`. Not android-gated —
/// pure `jni` + an atomic store, so it links on the host build too.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeSetVideoStatsEnabled(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    enabled: jboolean,
) {
    jni_guard((), || {
        if let Some(h) = SESSIONS.get(handle) {
            // Re-enabling opens a fresh window seeded from the current counters.
            h.client.set_hud_enabled(enabled);
        }
    })
}

/// `NativeBridge.nativeStartAudio(handle, lowLatencyMode, isTv)` — start the Opus→AAudio playback
/// supervisor. `lowLatencyMode` (the experimental toggle) tags the stream usage=Game for the HAL's
/// game-audio routing; `isTv` steers the AAudio open ladder (`crate::audio_policy::ladder_for`).
/// No-op if already started or on a `0` handle. Best-effort: a failure leaves video streaming.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeStartAudio(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    low_latency_mode: jboolean,
    is_tv: jboolean,
) {
    jni_guard((), || {
        let Some(h) = SESSIONS.get(handle) else {
            return;
        };
        let open = || {
            let p = crate::audio::AudioPlayback::start(h.client.clone(), low_latency_mode, is_tv);
            if p.is_none() {
                log::error!("nativeStartAudio: playback init failed (video unaffected)");
            }
            p
        };
        h.audio.start(open, |_| ());
    })
}

/// `NativeBridge.nativeSetLowLatencyAudio(enabled)`: the player's "Low-latency audio" switch,
/// for every output opened from now on. See [`crate::audio::set_low_latency_audio`].
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeSetLowLatencyAudio(
    _env: EnvUnowned,
    _this: JObject,
    enabled: jboolean,
) {
    jni_guard((), || crate::audio::set_low_latency_audio(enabled))
}

/// `NativeBridge.nativeTestSurround(channels, lowLatencyMode, isTv)` — see
/// [`crate::audio::test_surround`]. Returns at once.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeTestSurround(
    _env: EnvUnowned,
    _this: JObject,
    channels: jint,
    low_latency_mode: jboolean,
    is_tv: jboolean,
) {
    jni_guard((), || {
        crate::audio::test_surround(channels as u8, low_latency_mode, is_tv);
    })
}

/// `NativeBridge.nativeStopAudio(handle)` — stop + join the audio thread and close AAudio (without
/// closing the session). No-op on `0`.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeStopAudio(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) {
    jni_guard((), || {
        if let Some(h) = SESSIONS.get(handle) {
            h.audio.stop();
        }
    })
}

/// `NativeBridge.nativeTakesAudioAsks(handle): Boolean` — whether this is a pad session whose host
/// sends its sound when asked. Settled at the handshake. `false` in a stream or on a `0` handle.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeTakesAudioAsks(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jboolean {
    jni_guard(false, || {
        SESSIONS
            .get(handle)
            .is_some_and(|h| h.client.takes_audio_asks())
    })
}

/// `NativeBridge.nativeRequestAudio(handle, wanted): Boolean` — ask a pad session's host to send
/// its sound or to stop. Drops the packets that came in after an earlier playback stopped, so the
/// next one starts at the live sound: call it with `true` only while no playback runs, which would
/// lose them. `false` = nothing was asked, by a host that takes no ask or a session that is over.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeRequestAudio(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    wanted: jboolean,
) -> jboolean {
    jni_guard(false, || {
        let Some(h) = SESSIONS.get(handle) else {
            return false;
        };
        while wanted && h.client.next_audio(std::time::Duration::ZERO).is_ok() {}
        h.client.request_audio(wanted).is_ok()
    })
}

/// `NativeBridge.nativeStartMic(handle, echoCancel): Int` — start mic capture (AAudio input →
/// Opus → host `send_mic`). `echoCancel` opens the capture under the `VoiceCommunication` preset
/// (the HAL's echo canceller / noise suppressor) and allocates an audio session id; the return
/// value is that id (`> 0`), so Kotlin can attach the Java `AcousticEchoCanceler`/`NoiseSuppressor`
/// as a backstop — `0` when none was allocated (echoCancel off, the preset fell back to the plain
/// open, a `0` handle, or the mic failed entirely). Already running (a surface recreate) returns
/// the running capture's id. Caller MUST hold RECORD_AUDIO; a failure (e.g. no permission) leaves
/// the rest of the session streaming.
///
/// The open blocks while it walks up to four AAudio rungs. It runs outside the slot lock, so
/// `nativeStopMic` and `nativeMicActive` never wait on it. A stop during the open wins: this call
/// drops the late capture and returns `0`.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeStartMic(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    echo_cancel: jboolean,
) -> jni::sys::jint {
    jni_guard(0, || {
        let Some(h) = SESSIONS.get(handle) else {
            return 0;
        };
        // The capture SHARES the session's mute flag, so one started while muted stays muted (and
        // sends nothing) from its very first frame — see `SessionHandle::mic_muted`.
        let open = || {
            let m =
                crate::mic::MicCapture::start(h.client.clone(), echo_cancel, h.mic_muted.clone());
            if m.is_none() {
                log::error!("nativeStartMic: mic init failed (RECORD_AUDIO? — session unaffected)");
            }
            m
        };
        // A running capture answers with its own id: same stream, same session.
        h.mic
            .start_unlocked(open, crate::mic::MicCapture::session_id)
            .unwrap_or(0)
    })
}

/// `NativeBridge.nativeStopMic(handle)` — stop + join the mic thread and close the AAudio input
/// stream (without closing the session). No-op on `0`. Leaves the session's mute state alone: a
/// surface recreate stops and restarts the mic, and a user who muted must stay muted through it.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeStopMic(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) {
    jni_guard((), || {
        if let Some(h) = SESSIONS.get(handle) {
            h.mic.stop();
        }
    })
}

/// `NativeBridge.nativeStartPadAudio(handle, pad, fd, haptics, speaker): Boolean` — start tier-A
/// DualSense pad audio on a descriptor Kotlin has already obtained.
///
/// `fd` comes from `UsbDeviceConnection.getFileDescriptor()` **after** claiming the pad's audio
/// streaming interface. Kotlin owns that connection and **must keep it open until
/// `nativeStopPadAudio` returns**: the renderer borrows the descriptor and never closes it, so
/// closing early would pull it out from under an in-flight isochronous transfer.
///
/// Returns `false` when there is nothing to render (both kinds disabled) or the thread would not
/// start. A kernel that refuses the interface claim is NOT reported here — the renderer discovers
/// that on its own thread and degrades to tier C, because some OEM kernels refuse and there is no
/// app-side fix worth blocking a session on.
#[unsafe(no_mangle)]
#[cfg(target_os = "android")]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeStartPadAudio(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    pad: jni::sys::jint,
    fd: jni::sys::jint,
    haptics: jboolean,
    speaker: jboolean,
) -> jboolean {
    jni_guard(false, || {
        let Some(h) = SESSIONS.get(handle).filter(|_| fd >= 0) else {
            return false;
        };
        let Some(slot) = h.pad_audio_slot(pad) else {
            return false;
        };
        // This pad's previous renderer is joined before the new one starts, so two of them can
        // never hold the same descriptor at once. Other pads' renderers play on.
        let open = || {
            // SAFETY: Kotlin keeps the connection that owns `fd` open until `nativeStopPadAudio`
            // returns, and that call (or `nativeClose`) drops, and so joins, this renderer first.
            unsafe {
                crate::pad_audio::start(
                    std::sync::Arc::clone(&h.client),
                    pad as u8,
                    fd,
                    haptics,
                    speaker,
                )
            }
        };
        // The capability declaration and the rumble suppression are NOT done here: the renderer
        // makes both only once its USB stream actually opens (see `pad_audio::render`). Doing them
        // at spawn time would, on a kernel that refuses the interface claim, take the pad off wire
        // rumble and give it nothing in return — no haptics of any kind.
        slot.replace(open)
    })
}

/// `NativeBridge.nativeStartPadAudioBt(handle, pad, link, haptics, speaker): Boolean` — start pad
/// audio for a Bluetooth DualSense, writing each output report through `link`, a `DsBtPad`.
/// `false` when there is nothing to render or a renderer already runs, this pad's or another's.
#[unsafe(no_mangle)]
#[cfg(target_os = "android")]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeStartPadAudioBt<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
    pad: jni::sys::jint,
    link: JObject<'local>,
    haptics: jboolean,
    speaker: jboolean,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<jboolean> {
        let Some(h) = SESSIONS.get(handle).filter(|_| !link.is_null()) else {
            return Ok(false);
        };
        let Some(slot) = h.pad_audio_slot(pad) else {
            return Ok(false);
        };
        if h.pad_audio.iter().any(|slot| slot.running()) {
            return Ok(false);
        }
        let link = env.new_global_ref(&link)?;
        let client = std::sync::Arc::clone(&h.client);
        Ok(slot.replace(|| {
            crate::pad_audio::start_bluetooth(client, pad as u8, link, haptics, speaker)
        }))
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

/// `NativeBridge.nativeHidHostReady(): Boolean` — whether [`nativeHidHostSend`] works here.
///
/// [`nativeHidHostSend`]: Java_io_unom_punktfunk_kit_NativeBridge_nativeHidHostSend
#[unsafe(no_mangle)]
#[cfg(target_os = "android")]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeHidHostReady(
    mut env: EnvUnowned,
    _this: JObject,
) -> jboolean {
    // `with_env` for its side effect: the lookup needs the Java VM this records.
    env.with_env(|_| -> jni::errors::Result<jboolean> { Ok(crate::pad_audio::bluetooth::ready()) })
        .resolve::<jni::errors::LogErrorAndDefault>()
}

/// `NativeBridge.nativeHidHostSend(host, device, hex): Boolean` — write one Bluetooth output
/// report ([`crate::pad_audio::bluetooth::send`]).
#[unsafe(no_mangle)]
#[cfg(target_os = "android")]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeHidHostSend<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    host: JObject<'local>,
    device: JObject<'local>,
    hex: jni::objects::JString<'local>,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<jboolean> {
        if host.is_null() || device.is_null() {
            return Ok(false);
        }
        crate::pad_audio::bluetooth::send(env, &host, &device, &hex)
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

/// `NativeBridge.nativeSetPadSpeakerVolume(pad, percent)` — the speaker gain the decode stage
/// applies to wire pad `pad`. Static per pad, so it needs no session and may precede the renderer.
#[unsafe(no_mangle)]
#[cfg(target_os = "android")]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeSetPadSpeakerVolume(
    _env: EnvUnowned,
    _this: JObject,
    pad: jni::sys::jint,
    percent: jni::sys::jint,
) {
    jni_guard((), || {
        if (0..16).contains(&pad) {
            punktfunk_core::audio::pad_mix::set_speaker_volume(
                pad as u8,
                percent.clamp(0, 100) as u8,
            );
        }
    })
}

/// `NativeBridge.nativePadAudioSelfTest(fd, seconds, hz): Int` — drive the pad directly with a
/// tone through the real client render path, with no host and no session involved.
///
/// The check a standalone harness cannot make: it owns its descriptor by construction, so it can
/// never reveal that the client handed the renderer a descriptor something else was already
/// driving. Returns sample frames written, or negative on failure (see `pad_audio::SelfTest`).
#[unsafe(no_mangle)]
#[cfg(target_os = "android")]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePadAudioSelfTest(
    _env: EnvUnowned,
    _this: JObject,
    fd: jni::sys::jint,
    seconds: jni::sys::jint,
    hz: jni::sys::jint,
) -> jni::sys::jint {
    jni_guard(-1, || {
        if fd < 0 {
            return -1;
        }
        // SAFETY: Kotlin holds the owning UsbDeviceConnection open across this call and drives no
        // other transfers on it (it opens a dedicated connection for exactly this).
        unsafe { crate::pad_audio::self_test(fd, seconds, hz) }
    })
}

/// `NativeBridge.nativePadCuesOpen(fd): Boolean` — open a wired DualSense for the console's cues.
/// `false` when its audio stream does not open. Kotlin keeps the connection behind `fd` open until
/// `nativePadCuesClose` returns, and drives no other transfers on it.
#[unsafe(no_mangle)]
#[cfg(target_os = "android")]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePadCuesOpen(
    _env: EnvUnowned,
    _this: JObject,
    fd: jint,
) -> jboolean {
    jni_guard(false, || {
        // SAFETY: Kotlin holds the connection open and to itself, as documented above.
        fd >= 0 && unsafe { crate::pad_audio::open_cues(fd) }
    })
}

/// `NativeBridge.nativePadCuesOpenBt(pad): Boolean` — open a Bluetooth DualSense for the console's
/// cues, each report going out through `pad`, a `DsBtPad`. `false` when the thread does not start.
#[unsafe(no_mangle)]
#[cfg(target_os = "android")]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePadCuesOpenBt<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    pad: JObject<'local>,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<jboolean> {
        if pad.is_null() {
            return Ok(false);
        }
        let pad = env.new_global_ref(&pad)?;
        Ok(crate::pad_audio::open_cues_bluetooth(pad))
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativePadCue(key, coils, speakerPercent): Boolean` — play a cue on the pad that is
/// open for cues, in place of the one still playing. `false` when nothing plays it.
#[unsafe(no_mangle)]
#[cfg(target_os = "android")]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePadCue<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    key: JString<'local>,
    coils: jboolean,
    speaker_percent: jint,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<jboolean> {
        let speaker = speaker_percent.clamp(0, 100) as f32 / 100.0;
        Ok(
            pf_client_core::haptics::Feel::from_key(&key.try_to_string(env)?).is_some_and(|feel| {
                crate::pad_audio::play_cue(crate::feel::pad_pcm(&feel, coils, speaker))
            }),
        )
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativePadCuesClose()` — close the pad that is open for cues and join its thread.
/// Kotlin may close a wired pad's connection once this returns.
#[unsafe(no_mangle)]
#[cfg(target_os = "android")]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePadCuesClose(
    _env: EnvUnowned,
    _this: JObject,
) {
    jni_guard((), crate::pad_audio::close_cues)
}

/// `NativeBridge.nativeStopPadAudio(handle, pad)` — stop `pad`'s renderer and join its thread.
/// Other pads' renderers play on.
///
/// Returns only once the render thread is joined, which is the point: Kotlin may close the
/// `UsbDeviceConnection` as soon as this returns and not before.
#[unsafe(no_mangle)]
#[cfg(target_os = "android")]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeStopPadAudio(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    pad: jni::sys::jint,
) {
    jni_guard((), || {
        let Some(h) = SESSIONS.get(handle) else {
            return;
        };
        if let Some(slot) = h.pad_audio_slot(pad) {
            slot.stop();
            // Withdraw the capability and hand the pad back to wire rumble, in that order: the
            // host stops sending 0xD1 before tier C resumes, so the two never overlap.
            h.client.set_pad_audio_caps(pad as u8, 0);
            crate::pad_audio::set_tier_a(pad as u8, false);
            crate::pad_audio::clear_haptics_liveness(pad as u8);
        }
    })
}

/// `NativeBridge.nativeSetMicMuted(handle, muted)` — mute/unmute the mic uplink mid-stream.
///
/// Muting deliberately does NOT stop the capture: the AAudio input stream, the input-preset rung
/// it settled on and its primed buffers all stay exactly as they are, and the encode loop simply
/// drops each 10 ms frame instead of encoding + sending it. A stop/start would re-run the preset
/// fallback ladder and re-prime buffers on every toggle — hundreds of ms, and possibly a different
/// rung (echo cancellation silently lost). This way a toggle costs one atomic store here and one
/// relaxed load per frame there, and takes effect on the very next 10 ms boundary.
///
/// Sticky for the SESSION (the flag lives on the handle, not on the capture), so the mic restart a
/// surface recreate performs comes back muted with no window for an unmuted frame to escape. The
/// app seeds it at session start from the mute the player last left. No-op on `0`. Not
/// android-gated — pure `jni` + an atomic store, so it links on the host build too.
///
/// One honest consequence of keeping the stream open: the platform's own recording indicator stays
/// lit while muted, because the mic really is still open. What stops is the encode and the send —
/// no captured audio leaves the process.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeSetMicMuted(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    muted: jboolean,
) {
    jni_guard((), || {
        if let Some(h) = SESSIONS.get(handle) {
            h.mic_muted
                .store(muted, std::sync::atomic::Ordering::Relaxed);
        }
    })
}

/// `NativeBridge.nativeMicActive(handle): Boolean` — is a mic capture actually RUNNING? `true` only
/// between a `nativeStartMic` that opened a stream and the matching `nativeStopMic`. The in-stream
/// mute control is offered on this evidence rather than on the user's setting, so a device that
/// refused every AAudio input rung (or a missing RECORD_AUDIO grant) shows no control instead of a
/// lie about a mic that is being heard. `false` on a `0` handle. Cheap (one uncontended lock).
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeMicActive(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jboolean {
    jni_guard(false, || {
        SESSIONS.get(handle).is_some_and(|h| h.mic.running())
    })
}

/// `NativeBridge.nativeSetStreamMuted(handle, muted)` — silence this device's speakers.
///
/// Local: nothing reaches the host, so a second client joined to the same display keeps hearing
/// the game. Packets keep arriving and keep decoding — the decode thread zeroes only what it
/// queues for AAudio — so the decoder holds its state, the ring keeps its cadence, and unmute
/// lands in step instead of re-priming. No-op on `0`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeSetStreamMuted(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    muted: jboolean,
) {
    jni_guard((), || {
        if let Some(h) = SESSIONS.get(handle) {
            h.client.set_audio_muted(muted);
        }
    })
}

/// `NativeBridge.nativeAudioMute(handle): Int` — why this session is silent:
/// `AUDIO_MUTE_LOCAL` (1), `AUDIO_MUTE_HOST` (2), both, or `0`. The overlay names the reason
/// from this; a local unmute leaves an operator mute standing and the player is owed the
/// difference. `0` on a `0` handle.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeAudioMute(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jint {
    jni_guard(0, || {
        SESSIONS
            .get(handle)
            .map_or(0, |h| jint::from(h.client.audio_mute()))
    })
}

#[cfg(test)]
mod panel_tests {
    use super::panel_warning;

    /// A per-uid cap, a real mode below the stream, and a full-rate or idling panel that warns
    /// of nothing.
    #[test]
    fn a_panel_below_the_stream_is_named() {
        assert_eq!(
            panel_warning(60.0, 120.0, 120, 60).as_deref(),
            Some("⚠ app capped at 60 Hz by the system")
        );
        assert_eq!(
            panel_warning(60.0, 60.0, 120, 60).as_deref(),
            Some("⚠ panel 60 Hz, not 120 · check the game frame-rate limit")
        );
        assert_eq!(panel_warning(120.0, 120.0, 120, 120), None);
        assert_eq!(panel_warning(0.0, 0.0, 120, 120), None);
        assert_eq!(panel_warning(60.0, 60.0, 90, 0), None);
    }
}
