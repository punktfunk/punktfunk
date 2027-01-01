//! JNI seam for the management API over the stream port (`punktfunk_core::client::mgmt`), so a
//! paired device reaches a host whose TCP 47990 is closed. Like [`crate::wol`] it takes no
//! session handle and links into the host workspace build.

use jni::errors::LogErrorAndDefault;
use jni::objects::{JByteArray, JObject, JString};
use jni::sys::jint;
use jni::EnvUnowned;
use punktfunk_core::client::mgmt;
use punktfunk_core::error::PunktfunkError;
use punktfunk_core::reject::RejectReason;
use std::time::Duration;

/// `NativeBridge.nativeMgmtRequest(host, port, certPem, keyPem, pinHex, method, path,
/// contentType, body, timeoutMs): ByteArray?` — `method path` with `body` over the stream port
/// as this device, refusing any host but `pinHex`: the ML-DSA-87 identity, and the host's saved
/// ML-DSA-87 pin, else its P-256 one. An empty `contentType` sends none. The reply as two bytes
/// of big-endian status, then its body; `[0, 1]` for a host with no ML-DSA-87 certificate, which
/// needs an update; null when the port carried nothing, so HTTPS may. Blocking — Kotlin runs it
/// off the main thread.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeMgmtRequest<'local>(
    env: EnvUnowned<'local>,
    _this: JObject<'local>,
    host: JString<'local>,
    port: jint,
    cert_pem: JString<'local>,
    key_pem: JString<'local>,
    pin_hex: JString<'local>,
    method: JString<'local>,
    path: JString<'local>,
    content_type: JString<'local>,
    body: JByteArray<'local>,
    timeout_ms: jint,
) -> JByteArray<'local> {
    let ask = (host, port, cert_pem, key_pem, pin_hex);
    call(
        env,
        stream_port,
        ask,
        (method, path, content_type, body, timeout_ms),
    )
}

/// `NativeBridge.nativeHttpsRequest(…)`, [`Java_io_unom_punktfunk_kit_NativeBridge_nativeMgmtRequest`]'s
/// arguments — the same request over HTTPS to the management port, on the stream port's pinned
/// TLS. At most four requests to one host run at once; more wait. The reply in the same form;
/// `[0, 0]` when the host is not the pinned one, or moved to ML-DSA-87 while only its P-256 pin
/// was saved; null when it did not answer.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeHttpsRequest<'local>(
    env: EnvUnowned<'local>,
    _this: JObject<'local>,
    host: JString<'local>,
    port: jint,
    cert_pem: JString<'local>,
    key_pem: JString<'local>,
    pin_hex: JString<'local>,
    method: JString<'local>,
    path: JString<'local>,
    content_type: JString<'local>,
    body: JByteArray<'local>,
    timeout_ms: jint,
) -> JByteArray<'local> {
    let ask = (host, port, cert_pem, key_pem, pin_hex);
    call(
        env,
        mgmt::https,
        ask,
        (method, path, content_type, body, timeout_ms),
    )
}

/// [`mgmt::request`] to a pinned host. A host that is not the pinned one reads as no answer, so
/// Kotlin asks over HTTPS, which names the refusal.
fn stream_port(
    host: &str,
    port: u16,
    identity: (&str, &str),
    pin: [u8; 32],
    dial: Duration,
    req: &mgmt::Request,
) -> punktfunk_core::error::Result<mgmt::MgmtReply> {
    mgmt::request(host, port, identity, Some(pin), dial, req).map_err(|e| match e {
        PunktfunkError::Crypto => PunktfunkError::Closed,
        e => e,
    })
}

type Over = fn(
    &str,
    u16,
    (&str, &str),
    [u8; 32],
    Duration,
    &mgmt::Request,
) -> punktfunk_core::error::Result<mgmt::MgmtReply>;

/// One request read from Java, sent `over` a transport, and its reply as Kotlin reads it.
fn call<'local>(
    mut env: EnvUnowned<'local>,
    over: Over,
    (host, port, cert_pem, key_pem, pin_hex): (
        JString<'local>,
        jint,
        JString<'local>,
        JString<'local>,
        JString<'local>,
    ),
    (method, path, content_type, body, timeout_ms): (
        JString<'local>,
        JString<'local>,
        JString<'local>,
        JByteArray<'local>,
        jint,
    ),
) -> JByteArray<'local> {
    env.with_env(|env| -> jni::errors::Result<JByteArray<'local>> {
        let host: String = host.try_to_string(env)?;
        let cert: String = cert_pem.try_to_string(env)?;
        let key: String = key_pem.try_to_string(env)?;
        let pin_hex: String = pin_hex.try_to_string(env)?;
        let method: String = method.try_to_string(env)?;
        let path: String = path.try_to_string(env)?;
        let content_type: String = content_type.try_to_string(env)?;
        let body = env.convert_byte_array(&body)?;
        let Some(pin) = punktfunk_core::fp::parse_hex32(&pin_hex) else {
            return Ok(JByteArray::default());
        };
        let port = port.clamp(0, u16::MAX as jint) as u16;
        let wait = Duration::from_millis(timeout_ms.max(0) as u64);
        let req = mgmt::Request {
            method: &method,
            path: &path,
            content_type: Some(content_type.as_str()).filter(|c| !c.is_empty()),
            body: &body,
        };
        match over(&host, port, (&cert, &key), pin, wait, &req) {
            Ok(r) => {
                let mut out = r.status.to_be_bytes().to_vec();
                out.extend_from_slice(&r.body);
                env.byte_array_from_slice(&out)
            }
            Err(PunktfunkError::Crypto) => env.byte_array_from_slice(&[0, 0]),
            Err(PunktfunkError::Rejected(RejectReason::HostNeedsUpdate, _)) => {
                env.byte_array_from_slice(&[0, 1])
            }
            Err(e) => {
                log::debug!("management request: {e}");
                Ok(JByteArray::default())
            }
        }
    })
    .resolve::<LogErrorAndDefault>()
}
