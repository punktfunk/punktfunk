//! The Bluetooth sink. A Bluetooth pad has no audio device: [`BtFramer`] turns the packets into
//! output reports, and Kotlin's `DsBtPad` writes them through [`send`], the one call Android's
//! public Bluetooth API lacks. [`play_cues`] plays the menu's cues the same way.

use super::{haptics_owns_coils, Render, Tally};
use crate::feel;
use jni::objects::{JByteArray, JObject, JString, JValue};
use jni::refs::Global;
use jni::signature::{Primitive, ReturnType};
use jni::vm::JavaVM;
use jni::{jni_sig, jni_str, Env};
use punktfunk_core::audio::pad_bt::{
    rumble_now, BtEncoder, BtFramer, BT_REPORT_PERIOD, MEDIA_REPORT_LEN,
};
use std::error::Error;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The longest wait for a frame, so a stop is seen while the plane is silent.
const IDLE_WAIT: Duration = Duration::from_millis(10);
/// Consecutive refused writes, about half a second, that mean the pad is gone.
const MAX_REFUSED: u32 = 48;
/// The same for a menu cue, which is over after a few reports.
const MAX_CUE_REFUSED: u32 = 3;

/// Render on `link`, a Kotlin `DsBtPad`, until the session stops or the pad goes away.
pub(super) fn render(r: &Render, link: &Global<JObject<'static>>) {
    let ended = JavaVM::singleton()
        .map_err(Into::into)
        .and_then(|vm| vm.attach_current_thread(|env| r.declared(|| pump(r, env, link))));
    if let Err(e) = ended {
        log::warn!("pad audio: bluetooth renderer on pad {} ended: {e}", r.pad);
    }
}

/// Hand arriving packets to the framer, and write each report as it falls due.
fn pump(r: &Render, env: &mut Env, link: &JObject) -> Result<(), Box<dyn Error>> {
    let mut framer = BtFramer::new(r.haptics, r.speaker)?;
    let mut tally = Tally::new();
    let array = env.new_byte_array(MEDIA_REPORT_LEN)?;
    let (mut sent, mut refused) = (0u64, 0u32);
    log::info!("pad audio: pad={} over bluetooth", r.pad);

    while !r.stop.load(Ordering::Relaxed) {
        tally.report(|_| {
            let (depth, concealed) = framer.depth_and_concealed_ms();
            format!("{sent} reports sent, target_ms={depth} plc_ms={concealed}")
        });

        let wait = framer.due().map_or(IDLE_WAIT, |t| {
            t.saturating_duration_since(Instant::now()).min(IDLE_WAIT)
        });
        match r.client.next_pad_audio(wait) {
            Some(frame) => r.absorb(frame, |frame| {
                tally.frames_in += 1;
                if let Some(stereo) = framer.push(frame, Instant::now()) {
                    tally.decoded(stereo);
                }
            }),
            None if r.client.is_session_ended() => break,
            None => {}
        }

        let rumble = if haptics_owns_coils(r.pad) {
            None
        } else {
            rumble_now(r.pad)
        };
        let Some(report) = framer.poll(Instant::now(), rumble)? else {
            continue;
        };
        if write(env, link, &array, &report)? {
            sent += 1;
            refused = 0;
        } else {
            refused += 1;
            if refused >= MAX_REFUSED {
                return Err(format!("the pad refused {refused} reports").into());
            }
        }
    }
    log::info!("pad audio stopped: {sent} reports sent over bluetooth");
    Ok(())
}

/// Play the menu's cues on `pad`, a Kotlin `DsBtPad`, the newest one only, until the lane closes
/// or the pad refuses them.
pub(super) fn play_cues(pad: &Global<JObject<'static>>, cues: &Receiver<Vec<i16>>) {
    let ended = JavaVM::singleton()
        .map_err(Into::into)
        .and_then(|vm| vm.attach_current_thread(|env| cue_pump(env, pad, cues)));
    if let Err(e) = ended {
        log::warn!("pad cues: they play on the motors, bluetooth ended: {e}");
    }
}

/// Write each cue on the pad's clock. Nothing is written between cues, which spares its battery.
fn cue_pump(env: &mut Env, pad: &JObject, cues: &Receiver<Vec<i16>>) -> Result<(), Box<dyn Error>> {
    let mut reports = BtEncoder::new()?;
    let array = env.new_byte_array(MEDIA_REPORT_LEN)?;
    let mut refused = 0;
    while let Ok(pcm) = cues.recv() {
        // An empty cue silences the one before it, which is over.
        if pcm.is_empty() {
            continue;
        }
        let (mut playing, mut at) = (feel::blocks(&pcm), 0);
        let mut due = Instant::now();
        while let Some(block) = playing.get(at..at + feel::BLOCK) {
            let report = reports.report(block, None)?;
            refused = if write(env, pad, &array, &report)? {
                0
            } else {
                refused + 1
            };
            if refused >= MAX_CUE_REFUSED {
                return Err(format!("the pad refused {refused} reports").into());
            }
            at += feel::BLOCK;
            due += BT_REPORT_PERIOD;
            loop {
                match cues.recv_timeout(due.saturating_duration_since(Instant::now())) {
                    Ok(newer) => (playing, at) = (feel::blocks(&newer), 0),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                }
            }
        }
    }
    Ok(())
}

/// `DsBtPad.write(byte[])`.
fn write(
    env: &mut Env,
    link: &JObject,
    array: &JByteArray,
    report: &[u8; MEDIA_REPORT_LEN],
) -> jni::errors::Result<bool> {
    array.set_region(env, 0, &report.map(|b| b as i8))?;
    env.call_method(
        link,
        jni_str!("write"),
        jni_sig!("([B)Z"),
        &[JValue::Object(array)],
    )?
    .z()
}

/// `BluetoothHidHost.sendData`, or `None` where this Android refuses it. The platform hides the
/// method, and the lookup is judged by the calling Java class. A thread the VM has just attached
/// has no Java frame and so no such class, which is why the lookup gets a thread of its own. The
/// class is on the boot class path and never unloads, so the id stays valid.
fn send_data() -> Option<jni::ids::JMethodID> {
    static ID: OnceLock<Option<jni::ids::JMethodID>> = OnceLock::new();
    *ID.get_or_init(|| {
        let vm = JavaVM::singleton().ok()?;
        let found = std::thread::spawn(move || {
            vm.attach_current_thread(|env| {
                env.get_method_id(
                    jni_str!("android/bluetooth/BluetoothHidHost"),
                    jni_str!("sendData"),
                    jni_sig!("(Landroid/bluetooth/BluetoothDevice;Ljava/lang/String;)Z"),
                )
            })
        })
        .join()
        .ok()?;
        found
            .inspect_err(|e| log::warn!("pad over bluetooth: no HID write on this Android: {e}"))
            .ok()
    })
}

/// Whether [`send`] can work here. The framework logs every report it sends as a debug line of
/// hex, 5 MB a minute under haptics, so the first call also drops this process's debug lines.
pub(crate) fn ready() -> bool {
    let found = send_data().is_some();
    if found {
        const ANDROID_LOG_INFO: i32 = 4;
        // SAFETY: `RTLD_DEFAULT` searches the loaded libraries, liblog among them, and the type
        // is the symbol's C signature (API 30).
        let set = unsafe {
            crate::sym::<extern "C" fn(i32) -> i32>(
                libc::RTLD_DEFAULT,
                c"__android_log_set_minimum_priority",
            )
        };
        if let Some(set) = set {
            set(ANDROID_LOG_INFO);
        }
    }
    found
}

/// Write one output report, as hex, to `device` through `host`, its `BluetoothHidHost` proxy.
/// `false` when the platform refuses it. A report lost later, on the radio, still answers `true`.
pub(crate) fn send(
    env: &mut Env,
    host: &JObject,
    device: &JObject,
    hex: &JString,
) -> jni::errors::Result<bool> {
    let Some(id) = send_data() else {
        return Ok(false);
    };
    // SAFETY: `id` is `sendData(BluetoothDevice, String): boolean`, which these arguments match;
    // `host` is the HID host proxy Kotlin got from `getProfileProxy`.
    unsafe {
        env.call_method_unchecked(
            host,
            id,
            ReturnType::Primitive(Primitive::Boolean),
            &[
                JValue::Object(device).as_jni(),
                JValue::Object(hex).as_jni(),
            ],
        )?
    }
    .z()
}
