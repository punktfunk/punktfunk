//! JNI seam for one host's library change watch over the stream port
//! (`punktfunk_core::client::library_watch`), so a shelf refreshes when the host's library
//! changes. Like [`crate::mgmt`] it takes no session handle.

use crate::session::{jni_guard, lock_recover, HandleTable};
use jni::errors::LogErrorAndDefault;
use jni::objects::{JObject, JString};
use jni::sys::{jint, jlong};
use jni::EnvUnowned;
use punktfunk_core::client::library_watch::{LibraryWatch, Next};
use std::sync::Mutex;
use std::time::Duration;

static WATCHES: HandleTable<Mutex<LibraryWatch>> = HandleTable::new(0x4000_0000_0000_0001);

/// `NativeBridge.nativeLibraryWatchOpen(host, port, certPem, keyPem, pinHex, since): Long` — a
/// watch on the host at `host:port`, the stream port, as this device, refusing any host but
/// `pinHex`, from `since`: the `event_seq` of the catalog on screen. `0` when none opened.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeLibraryWatchOpen<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    host: JString<'local>,
    port: jint,
    cert_pem: JString<'local>,
    key_pem: JString<'local>,
    pin_hex: JString<'local>,
    since: jlong,
) -> jlong {
    env.with_env(|env| -> jni::errors::Result<jlong> {
        let host: String = host.try_to_string(env)?;
        let cert: String = cert_pem.try_to_string(env)?;
        let key: String = key_pem.try_to_string(env)?;
        let pin_hex: String = pin_hex.try_to_string(env)?;
        let Some(pin) = punktfunk_core::fp::parse_hex32(&pin_hex) else {
            return Ok(0);
        };
        let port = port.clamp(0, u16::MAX as jint) as u16;
        match LibraryWatch::open(&host, port, (&cert, &key), Some(pin), since.max(0) as u64) {
            Ok(watch) => Ok(WATCHES.insert(Mutex::new(watch))),
            Err(e) => {
                log::debug!("library watch did not open: {e}");
                Ok(0)
            }
        }
    })
    .resolve::<LogErrorAndDefault>()
}

/// `nativeLibraryWatchNext(handle, timeoutMs): Int` — waits up to `timeoutMs`, 1000 at most, for a
/// change. `1`: the library changed since the last `1`, so fetch it again. `0`: nothing yet.
/// `-1`: the host refused the watch or the handle is gone, so stop asking. Blocking; one thread
/// calls it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeLibraryWatchNext(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    timeout_ms: jint,
) -> jint {
    jni_guard(-1, || {
        let Some(watch) = WATCHES.get(handle) else {
            return -1;
        };
        let wait = Duration::from_millis(timeout_ms.clamp(0, 1000) as u64);
        match lock_recover(&watch).next(wait) {
            Next::Changed => 1,
            Next::Idle => 0,
            Next::Unsupported => -1,
        }
    })
}

/// `nativeLibraryWatchCursor(handle): Long` — the seq a watch opened later on the same host
/// resumes from; `0` for a gone handle.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeLibraryWatchCursor(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jlong {
    jni_guard(0, || {
        WATCHES
            .get(handle)
            .map_or(0, |watch| lock_recover(&watch).cursor() as jlong)
    })
}

/// `nativeLibraryWatchClose(handle)` — ends the watch. A `next` in flight keeps it until that call
/// returns. Zero, stale and repeated closes are no-ops.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeLibraryWatchClose(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) {
    jni_guard((), || drop(WATCHES.remove(handle)))
}
