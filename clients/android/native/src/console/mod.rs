//! Skia console UI drawn onto Android's `SurfaceView` through an owned EGL context.
//!
//! Kotlin retains trust, discovery, library, wake, and pairing services and hands their serde
//! models over through one push call, `nativeConsolePush`. Console actions and commands return
//! through a blocking event poll.
//!
//! `nativeConsoleCreate` returns an opaque integer key into an `Arc<ConsoleHost>` table. The console
//! lives for the process, so nothing removes its key. Surface, model, menu, pointer, key, and text
//! calls all use the same keyed lookup rather than exposing a Rust pointer to Kotlin.

mod egl;
mod gpu;
mod host;

// The decode loop draws one frame through the console's EGL bindings.
pub(crate) use egl::post_black_frame;

use host::{Cmd, ConsoleHost};
use jni::errors::LogErrorAndDefault;
use jni::objects::{JBooleanArray, JByteArray, JIntArray, JObject, JShortArray, JString};
use jni::sys::{jboolean, jfloat, jint, jlong};
use jni::EnvUnowned;

use crate::session::{jni_guard, HandleTable};
use pf_client_core::haptics::Feel;
use pf_client_core::menu_nav::MenuSample;
use pf_console_ui::bridge::{self, CreateOptions, MenuCode, Push, Routed};
use pf_console_ui::{Insets, Platform};
use punktfunk_core::config::GamepadPref;
use punktfunk_core::quic::v2::msg::UNLOCK_PASSWORD;

static CONSOLES: HandleTable<ConsoleHost> = HandleTable::new(0x2000_0000_0000_0001);

/// A Kotlin `Int` code as the `u8` the bridge decoders read; out of range is unknown.
fn code(v: jint) -> Option<u8> {
    u8::try_from(v).ok()
}

fn json_arg<T: serde::de::DeserializeOwned>(env: &mut jni::Env, s: &JString) -> Option<T> {
    let text = s.try_to_string(env).ok()?;
    match serde_json::from_str::<T>(&text) {
        Ok(v) => Some(v),
        Err(e) => {
            log::error!("console: bad JSON from Kotlin: {e} in {text:.200}");
            None
        }
    }
}

/// Build the console and return its opaque table key.
///
/// The render thread parks until a surface arrives. `0` means setup failed and Kotlin keeps its
/// fallback console; no Rust allocation address crosses JNI.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleCreate(
    mut env: EnvUnowned,
    _this: JObject,
    options: JString,
    assets: JObject,
) -> jlong {
    env.with_env(|env| -> jni::errors::Result<jlong> {
        let Some(mut opts) = json_arg::<CreateOptions>(env, &options) else {
            return Ok(0);
        };
        // The same probe that gates the `CODEC_PYROWAVE` advertisement, so the codec
        // row cannot offer a picture this GPU would never decode. Cached per process.
        opts.device.pyrowave_ok = crate::pyro::available();
        let (console_opts, entry, store) = opts.into_console(Platform::Android);
        let sounds = crate::menu_sound::sink(env, &assets)
            .inspect_err(|e| log::warn!("console: no menu sounds: {e:#}"))
            .ok();
        let host = match ConsoleHost::start(console_opts, entry, store, sounds) {
            Ok(host) => host,
            Err(e) => {
                log::error!("console: render thread spawn failed: {e}");
                return Ok(0);
            }
        };
        Ok(CONSOLES.insert(host))
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativePadMark(pref)` — the console's 24-unit outline for a `GamepadPref` wire
/// byte's pad family ([`pf_console_ui::glyphs::pad_icon`]), as SVG path data; empty for Automatic.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePadMark<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    pref: jint,
) -> JString<'local> {
    let pref = GamepadPref::from_u8(pref.clamp(0, u8::MAX as jint) as u8);
    let path = match pref {
        GamepadPref::Auto => "",
        other => pf_console_ui::glyphs::pad_icon(other).0,
    };
    env.with_env(|env| env.new_string(path))
        .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativePlayers(event)` — one event into the process's player-number table, as a
/// JSON object; the board back, as JSON (`pf_client_core::players::table` names both). Needs no
/// console. An event Kotlin could not hand over is the time passing.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativePlayers<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    event: JString<'local>,
) -> JString<'local> {
    env.with_env(|env| {
        let event = event
            .try_to_string(env)
            .unwrap_or_else(|_| r#"{"event":"tick"}"#.into());
        let board = pf_client_core::players::table::step_json(&event);
        env.new_string(board)
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeParseLink(url)`: a `punktfunk://` link's fields as JSON, or why it was
/// refused (`pf_client_core::deeplink::parse_json` names both).
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeParseLink<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    url: JString<'local>,
) -> JString<'local> {
    env.with_env(|env| {
        let url = url.try_to_string(env)?;
        env.new_string(pf_client_core::deeplink::parse_json(&url))
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeConsoleSurfaceCreated(handle, surface)` — the `SurfaceView`'s surface is
/// up; the render thread wraps it in EGL and starts drawing.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleSurfaceCreated(
    mut env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    surface: JObject,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let Some(h) = CONSOLES.get(handle) else {
            return Ok(());
        };
        // SAFETY: Kotlin declares `surface` a non-null `Surface`.
        match unsafe { crate::window_from_surface(env, &surface) } {
            Some(w) => h.shared.send(Cmd::SurfaceCreated(w)),
            None => log::error!("console: no ANativeWindow from Surface"),
        }
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeConsoleSurfaceChanged(handle)` — size changed; the thread re-reads it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleSurfaceChanged(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) {
    jni_guard((), || {
        if let Some(h) = CONSOLES.get(handle) {
            h.shared.send(Cmd::SurfaceChanged);
        }
    })
}

/// `NativeBridge.nativeConsoleSurfaceDestroyed(handle)` — BLOCKS until the render thread has
/// released the EGL surface: Android forbids touching a `Surface` after `surfaceDestroyed`
/// returns, and the GL driver would otherwise still be presenting into it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleSurfaceDestroyed(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) {
    jni_guard((), || {
        if let Some(h) = CONSOLES.get(handle) {
            h.shared.destroy_surface_blocking(Cmd::SurfaceDestroyed);
        }
    })
}

/// `NativeBridge.nativeConsoleSetViewport(handle, left, top, right, bottom, scale)` — safe-area
/// insets in surface pixels and the design-unit scale (`0` = the shell's own couch formula).
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleSetViewport(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    left: jfloat,
    top: jfloat,
    right: jfloat,
    bottom: jfloat,
    scale: jfloat,
) {
    jni_guard((), || {
        if let Some(h) = CONSOLES.get(handle) {
            h.shared.send(Cmd::Viewport {
                insets: Insets {
                    left: left.max(0.0),
                    top: top.max(0.0),
                    right: right.max(0.0),
                    bottom: bottom.max(0.0),
                },
                scale: (scale > 0.0).then_some(f64::from(scale)),
            });
        }
    })
}

/// `NativeBridge.nativeConsolePadSample(handle, buttons, lx, ly, dpad, lt, rt, kind)` — the raw
/// pad, whenever it changes: `buttons` bit i = a, b, x, y, l1, r1, ☰, ⧉ held; `lx`/`ly` the left stick
/// in wire units (±32767, +y = down); `dpad` bit i = up, down, left, right held; `lt`/`rt` how far
/// down L2 and R2 are (0..32767). The shared `MenuNav` turns it into menu events with the same
/// dead zone, repeat cadence and hysteresis as the desktop. `kind` is the `GamepadPref` wire
/// byte of the pad that pressed last, by whose letters the console reads the buttons; -1
/// while unknown.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsolePadSample(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    buttons: jint,
    lx: jint,
    ly: jint,
    dpad: jint,
    lt: jint,
    rt: jint,
    kind: jint,
) {
    jni_guard((), || {
        if let Some(h) = CONSOLES.get(handle) {
            let bit = |v: jint, i: u32| v & (1 << i) != 0;
            let kind = u8::try_from(kind).ok().map(GamepadPref::from_u8);
            let sample = MenuSample {
                buttons: [
                    bit(buttons, 0),
                    bit(buttons, 1),
                    bit(buttons, 2),
                    bit(buttons, 3),
                    bit(buttons, 4),
                    bit(buttons, 5),
                    bit(buttons, 6),
                    bit(buttons, 7),
                ],
                triggers: [lt, rt].map(|v| v.clamp(0, 32767) as i16),
                lx: lx.clamp(-32767, 32767) as i16,
                ly: ly.clamp(-32767, 32767) as i16,
                dpad: [bit(dpad, 0), bit(dpad, 1), bit(dpad, 2), bit(dpad, 3)],
            };
            h.shared.send(Cmd::PadSample(sample, kind));
        }
    })
}

/// `NativeBridge.nativeConsoleMenu(handle, event)` — a discrete menu event, for input that is
/// already an event on the Kotlin side (a TV remote's D-pad `KeyEvent`s, the touch escape hatch):
/// 0..3 = move up/down/left/right, 4 confirm, 5 back, 6 secondary (Y), 7 tertiary (X),
/// 8 jump back (L1), 9 jump forward (R1), 10/11 a remote's OK down/up (acts on release, held
/// it is the card's menu), 12 ☰, 13 ⧉, 14 page back (L2), 15 page forward (R2).
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleMenu(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    event: jint,
) {
    jni_guard((), || {
        let (Some(h), Some(code)) = (
            CONSOLES.get(handle),
            code(event).and_then(bridge::menu_code),
        ) else {
            return;
        };
        h.shared.send(match code {
            MenuCode::Ok(down) => Cmd::Ok(down),
            MenuCode::Menu(ev) => Cmd::Menu(ev),
        });
    })
}

/// `NativeBridge.nativeConsolePointer(handle, kind, x, y, dy)` — touch/mouse in surface pixels:
/// kind 0 move, 1 primary down (a mouse — acts immediately), 2 primary up, 3 secondary down
/// (= Back), 4 wheel (`dy` steps, + = up), 5 cancel, 6 primary down from a finger/stylus on
/// the glass — the shell defers it so a swipe scrolls instead of acting on contact.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsolePointer(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    kind: jint,
    x: jfloat,
    y: jfloat,
    dy: jfloat,
) {
    jni_guard((), || {
        let input = code(kind).and_then(|kind| bridge::pointer_code(kind, x, y, dy));
        if let (Some(h), Some(input)) = (CONSOLES.get(handle), input) {
            h.shared.send(Cmd::Pointer(input));
        }
    })
}

/// `NativeBridge.nativeConsoleKey(handle, key, shift, repeat)` — a hardware key the console
/// understands: 0..3 left/right/up/down, 4 return, 5 space, 6 escape, 7 backspace, 8 page up,
/// 9 page down, 10 tab, 11 the letter Y, 12 the letter X. Anything else is Kotlin's to keep.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleKey(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    key: jint,
    shift: jboolean,
    repeat: jboolean,
) {
    jni_guard((), || {
        if let (Some(h), Some(key)) = (CONSOLES.get(handle), code(key).and_then(bridge::key_code)) {
            h.shared.send(Cmd::Key { key, shift, repeat });
        }
    })
}

/// `NativeBridge.nativeConsoleText(handle, text)` — typed characters while the console reports
/// `editing` (see the `editing` event).
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleText(
    mut env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    text: JString,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        if let (Some(h), Ok(t)) = (CONSOLES.get(handle), text.try_to_string(env)) {
            h.shared.send(Cmd::Text(t));
        }
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeConsoleSessionPhase(handle, phase, message)` — where the session the
/// console asked for stands: 0 connecting, 1 streaming, 2 failed(message), 3 ended(message or
/// empty = clean), 4 reconnecting(message). The remaining codes are in `bridge::phase_code`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleSessionPhase(
    mut env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    phase: jint,
    message: JString,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let Some(h) = CONSOLES.get(handle) else {
            return Ok(());
        };
        // Decoded on the render thread: `SessionPhase` borrows the message.
        let msg = message.try_to_string(env).unwrap_or_default();
        if let Some(phase) = code(phase) {
            h.shared.send(Cmd::Phase(phase, msg));
        }
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeConsoleHoldsLaunch(handle): Boolean` — the shell's launch hold is up, so
/// the session it launched waits for `ShowStream`. False when the shell raised no hold, as for a
/// desktop.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleHoldsLaunch(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jboolean {
    jni_guard(false, || {
        CONSOLES
            .get(handle)
            .is_some_and(|h| h.shared.holds_launch())
    })
}

/// `NativeBridge.nativeConsoleTakeUnlock(handle, stays): ByteArray?` — the password the
/// console's prompt holds for the `Launch` it just raised, moved out of the console's model:
/// null when it holds none. `stays[0]` gets its "Stay signed in" switch. The model's copy wipes
/// as this returns; Kotlin wipes the array once its dial returns.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleTakeUnlock<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
    stays: JBooleanArray<'local>,
) -> JByteArray<'local> {
    env.with_env(|env| -> jni::errors::Result<JByteArray<'local>> {
        let taken = CONSOLES
            .get(handle)
            .and_then(|h| h.handles.console.take_unlock());
        // The console's prompt makes only passwords.
        let Some(u) = taken.filter(|u| u.kind == UNLOCK_PASSWORD) else {
            return Ok(JByteArray::default());
        };
        stays.set_region(env, 0, &[u.stay_signed_in])?;
        env.byte_array_from_slice(&u.secret)
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeConsolePush(handle, kind, json)` — one model update: `kind` a
/// `bridge::Push` code, `json` the JSON that kind takes, which `bridge::apply_push` maps as it
/// does for every host. The navigate entry, the pads, the prompt and a dial's end go to the
/// render thread. A bad handle, kind or JSON is a logged no-op.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsolePush(
    mut env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    kind: jint,
    json: JString,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let Some(h) = CONSOLES.get(handle) else {
            return Ok(());
        };
        let Some(push) = code(kind).and_then(Push::from_code) else {
            log::error!("console push kind is unknown: {kind}");
            return Ok(());
        };
        let Ok(json) = json.try_to_string(env) else {
            return Ok(());
        };
        match bridge::apply_push(&h.handles, &h.store, push, &json) {
            Some(Routed::Navigate(entry)) => h.shared.send(Cmd::Navigate(entry)),
            Some(Routed::Pads((label, pref, pads))) => {
                h.shared.send(Cmd::Pads { label, pref, pads })
            }
            Some(Routed::Prompt(prompt)) => h.shared.send(Cmd::Prompt(prompt)),
            Some(Routed::Ended(outcome)) => h.shared.send(Cmd::Ended(outcome)),
            Some(Routed::Done) | None => {}
        }
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeConsoleNextEvent(handle): String` — block until the next event:
/// `{"action": <OverlayAction>}`, `{"feel": …}` (a cue, as `bridge::feel_json` writes it),
/// `{"editing": bool}`, `{"edit_text": <EditField>}`, `{"announce": "…"}`,
/// `{"settings": <Settings>}` (persist it), `{"cmds": [<ConsoleCmd>]}` (run them),
/// `{"pictures": [{"id", "kind"}]}` (answer each with `nativeConsolePicture`), `{"gles": 2|3}`,
/// `{"dead": "<why>"}`. Empty string for an unknown handle. Run from a Kotlin thread of its own.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleNextEvent<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JString<'local> {
    env.with_env(|env| -> jni::errors::Result<JString<'local>> {
        let out = match CONSOLES.get(handle).and_then(|h| h.shared.next_event()) {
            Some(ev) => ev.to_json(),
            None => String::new(),
        };
        env.new_string(out)
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeFeelCoils(key, rate): ShortArray` — a cue as interleaved stereo PCM for a
/// pad's two voice coils. Empty for an unknown key.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeFeelCoils<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    key: JString<'local>,
    rate: jint,
) -> JShortArray<'local> {
    env.with_env(|env| -> jni::errors::Result<JShortArray<'local>> {
        let feel = Feel::from_key(&key.try_to_string(env)?);
        let pcm = match (feel, u32::try_from(rate)) {
            (Some(feel), Ok(rate)) => crate::feel::coils(&feel, rate),
            _ => Vec::new(),
        };
        let out = env.new_short_array(pcm.len())?;
        out.set_region(env, 0, &pcm)?;
        Ok(out)
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeFeelPulses(key): IntArray` — a cue as a Steam pad's pulse trains, laid out
/// as [`crate::feel::pulses`] says. Empty for an unknown key.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeFeelPulses<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    key: JString<'local>,
) -> JIntArray<'local> {
    env.with_env(|env| -> jni::errors::Result<JIntArray<'local>> {
        let feel = Feel::from_key(&key.try_to_string(env)?);
        let pulses = feel.map(|f| crate::feel::pulses(&f)).unwrap_or_default();
        let out = env.new_int_array(pulses.len())?;
        out.set_region(env, 0, &pulses)?;
        Ok(out)
    })
    .resolve::<LogErrorAndDefault>()
}

// ---- encoded images ---------------------------------------------------------------------

/// `NativeBridge.nativeConsoleLibraryArt(handle, id, bytes)` — one title's poster, encoded
/// (JPEG/PNG); the shell decodes at the size it draws.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleLibraryArt(
    mut env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    id: JString,
    bytes: JByteArray,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let Some(h) = CONSOLES.get(handle) else {
            return Ok(());
        };
        let id = id.try_to_string(env)?;
        let bytes = env.convert_byte_array(&bytes)?;
        h.handles.library.push_art(id, bytes);
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeConsolePicture(handle, id, kind, bytes)` — the answer to one entry of a
/// `pictures` event: the picture, encoded, or no bytes where there is none.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsolePicture(
    mut env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    id: JString,
    kind: JString,
    bytes: JByteArray,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let Some(h) = CONSOLES.get(handle) else {
            return Ok(());
        };
        let id = id.try_to_string(env)?;
        let kind = kind.try_to_string(env)?;
        let bytes = env.convert_byte_array(&bytes)?;
        bridge::push_picture(&h.handles.library, &id, &kind, bytes);
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeConsoleAvatar(handle, url, bytes)` — a profile's picture, encoded,
/// under the URL `ConsoleCmd::FetchAvatar` named.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeConsoleAvatar(
    mut env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    url: JString,
    bytes: JByteArray,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let Some(h) = CONSOLES.get(handle) else {
            return Ok(());
        };
        let url = url.try_to_string(env)?;
        let bytes = env.convert_byte_array(&bytes)?;
        h.handles.console.set_avatar(&url, bytes);
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}
