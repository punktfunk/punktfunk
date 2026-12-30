//! The management API over the stream port, for a shell that cannot dial TCP 47990.

#[cfg(feature = "quic")]
use crate::*;

/// One management request over the stream port, as this device's identity, refusing any host
/// but `pin_sha256`: `method` `path` with `body`, sent as `content_type` unless that is NULL.
/// Blocks for the reply. One connection per host serves every call; a new one is dialled for at
/// most `timeout_ms`. On `OK` the reply's HTTP status is in `status_out` and its body in
/// `body_out`/`body_len_out`; free that with [`punktfunk_mgmt_body_free`]. Pass the ML-DSA-87
/// identity, and as `pin_sha256` the host's saved ML-DSA-87 pin, else its P-256 one. `CRYPTO`: the
/// host is not the pinned one, or it moved to ML-DSA-87 and only its P-256 pin was saved: say to
/// pair again. `REJECTED_HOST_NEEDS_UPDATE`: the host has no ML-DSA-87 certificate. Retry neither
/// over HTTPS. Any other failure: the host may still answer on its management port.
///
/// # Safety
/// `host`/`client_cert_pem`/`client_key_pem`/`method`/`path` are NUL-terminated UTF-8, and so
/// is `content_type` unless NULL; `pin_sha256` is valid for 32 bytes; `body` is NULL or valid
/// for `body_len` bytes; the three out-pointers are writable.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_mgmt_request(
    host: *const std::os::raw::c_char,
    port: u16,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    method: *const std::os::raw::c_char,
    path: *const std::os::raw::c_char,
    content_type: *const std::os::raw::c_char,
    body: *const u8,
    body_len: usize,
    timeout_ms: u32,
    status_out: *mut u16,
    body_out: *mut *mut u8,
    body_len_out: *mut usize,
) -> PunktfunkStatus {
    // SAFETY: this function's contract is `call`'s.
    unsafe {
        call(
            stream_port,
            (host, port, client_cert_pem, client_key_pem, pin_sha256),
            (method, path, content_type, body, body_len, timeout_ms),
            (status_out, body_out, body_len_out),
        )
    }
}

/// [`punktfunk_mgmt_request`] over HTTPS to `host:port`, the management port, on the same
/// pinned TLS as the stream port. Identity, pin, `CRYPTO` and `REJECTED_HOST_NEEDS_UPDATE` are as
/// there. Connections are kept per host and identity, and at most four requests to one host run
/// at once; more wait. `TIMEOUT`: no connection within `timeout_ms`, or no whole reply within
/// 10 s.
///
/// # Safety
/// As [`punktfunk_mgmt_request`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_https_request(
    host: *const std::os::raw::c_char,
    port: u16,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    method: *const std::os::raw::c_char,
    path: *const std::os::raw::c_char,
    content_type: *const std::os::raw::c_char,
    body: *const u8,
    body_len: usize,
    timeout_ms: u32,
    status_out: *mut u16,
    body_out: *mut *mut u8,
    body_len_out: *mut usize,
) -> PunktfunkStatus {
    // SAFETY: this function's contract is `call`'s.
    unsafe {
        call(
            punktfunk_core::client::mgmt::https,
            (host, port, client_cert_pem, client_key_pem, pin_sha256),
            (method, path, content_type, body, body_len, timeout_ms),
            (status_out, body_out, body_len_out),
        )
    }
}

#[cfg(feature = "quic")]
use punktfunk_core::client::mgmt::{MgmtReply, Request};

/// [`punktfunk_core::client::mgmt::request`] to a pinned host.
#[cfg(feature = "quic")]
fn stream_port(
    host: &str,
    port: u16,
    identity: (&str, &str),
    pin: [u8; 32],
    dial: std::time::Duration,
    req: &Request,
) -> punktfunk_core::error::Result<MgmtReply> {
    punktfunk_core::client::mgmt::request(host, port, identity, Some(pin), dial, req)
}
#[cfg(feature = "quic")]
type CStr = *const std::os::raw::c_char;

/// One request's arguments checked, sent `over` a transport, and its reply written out.
///
/// # Safety
/// As [`punktfunk_mgmt_request`].
#[cfg(feature = "quic")]
unsafe fn call(
    over: impl FnOnce(
        &str,
        u16,
        (&str, &str),
        [u8; 32],
        std::time::Duration,
        &Request,
    ) -> punktfunk_core::error::Result<MgmtReply>,
    (host, port, client_cert_pem, client_key_pem, pin_sha256): (CStr, u16, CStr, CStr, *const u8),
    (method, path, content_type, body, body_len, timeout_ms): (
        CStr,
        CStr,
        CStr,
        *const u8,
        usize,
        u32,
    ),
    (status_out, body_out, body_len_out): (*mut u16, *mut *mut u8, *mut usize),
) -> PunktfunkStatus {
    guard(|| {
        // SAFETY: each pointer is caller-supplied and null-checked by `opt_cstr`.
        let strs = unsafe {
            (
                opt_cstr(host),
                opt_cstr(client_cert_pem),
                opt_cstr(client_key_pem),
                opt_cstr(method),
                opt_cstr(path),
                opt_cstr(content_type),
            )
        };
        let (
            Ok(Some(host)),
            Ok(Some(cert)),
            Ok(Some(key)),
            Ok(Some(method)),
            Ok(Some(path)),
            Ok(content_type),
        ) = strs
        else {
            return PunktfunkStatus::NullPointer;
        };
        if pin_sha256.is_null() || status_out.is_null() || body_out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        if body_len_out.is_null() || (body.is_null() && body_len > 0) {
            return PunktfunkStatus::NullPointer;
        }
        let mut pin = [0u8; 32];
        // SAFETY: `pin_sha256` is non-null and valid for 32 bytes (caller contract).
        pin.copy_from_slice(unsafe { std::slice::from_raw_parts(pin_sha256, 32) });
        let sent: &[u8] = match body_len {
            0 => &[],
            // SAFETY: `body` is non-null here and valid for `body_len` bytes.
            n => unsafe { std::slice::from_raw_parts(body, n) },
        };
        let wait = std::time::Duration::from_millis(u64::from(timeout_ms));
        let req = Request {
            method,
            path,
            content_type,
            body: sent,
        };
        let reply = over(host, port, (cert, key), pin, wait, &req);
        let reply = match reply {
            Ok(r) => r,
            Err(e) => return e.status(),
        };
        let (ptr, len) = match reply.body.len() {
            0 => (std::ptr::null_mut(), 0),
            n => (Box::into_raw(reply.body.into_boxed_slice()).cast::<u8>(), n),
        };
        // SAFETY: the three out-pointers are non-null and writable (checked above).
        unsafe {
            put(status_out, reply.status);
            put(body_out, ptr);
            put(body_len_out, len);
        }
        PunktfunkStatus::Ok
    })
}

/// Free a reply body from [`punktfunk_mgmt_request`]. NULL is a no-op.
///
/// # Safety
/// `body`/`len` are exactly what one `punktfunk_mgmt_request` wrote, freed once.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_mgmt_body_free(body: *mut u8, len: usize) {
    if body.is_null() {
        return;
    }
    // SAFETY: `body`/`len` came from `Box::<[u8]>::into_raw` in `punktfunk_mgmt_request`.
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(body, len)) });
}

/// One host's library changes, watched for a shell: from [`punktfunk_library_watch_open`].
#[cfg(feature = "quic")]
pub struct PunktfunkLibraryWatch {
    inner: punktfunk_core::client::library_watch::LibraryWatch,
}

/// Watches the library of the host at `host:port`, the stream port, as this device's identity,
/// refusing any host but `pin_sha256`, from `since`: the `event_seq` of the library page the
/// shell shows. Open one only when that page carried `event_seq`. On `OK` the watch is in
/// `*out`. One thread calls [`punktfunk_library_watch_next`] in a loop, fetching the library
/// again on each `OK`, and calls [`punktfunk_library_watch_close`] after its loop.
///
/// # Safety
/// `host`/`client_cert_pem`/`client_key_pem` are NUL-terminated UTF-8; `pin_sha256` is valid for
/// 32 bytes; `out` is writable.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_library_watch_open(
    host: *const std::os::raw::c_char,
    port: u16,
    client_cert_pem: *const std::os::raw::c_char,
    client_key_pem: *const std::os::raw::c_char,
    pin_sha256: *const u8,
    since: u64,
    out: *mut *mut PunktfunkLibraryWatch,
) -> PunktfunkStatus {
    guard(|| {
        // SAFETY: each pointer is caller-supplied and null-checked by `opt_cstr`.
        let strs = unsafe {
            (
                opt_cstr(host),
                opt_cstr(client_cert_pem),
                opt_cstr(client_key_pem),
            )
        };
        let (Ok(Some(host)), Ok(Some(cert)), Ok(Some(key))) = strs else {
            return PunktfunkStatus::NullPointer;
        };
        if pin_sha256.is_null() || out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        let mut pin = [0u8; 32];
        // SAFETY: `pin_sha256` is non-null and valid for 32 bytes (caller contract).
        pin.copy_from_slice(unsafe { std::slice::from_raw_parts(pin_sha256, 32) });
        use punktfunk_core::client::library_watch::LibraryWatch;
        match LibraryWatch::open(host, port, (cert, key), Some(pin), since) {
            Ok(inner) => {
                let watch = Box::into_raw(Box::new(PunktfunkLibraryWatch { inner }));
                // SAFETY: `out` is non-null and writable (checked above).
                unsafe { put(out, watch) };
                PunktfunkStatus::Ok
            }
            Err(e) => e.status(),
        }
    })
}

/// Waits up to `timeout_ms`, 1000 at most, for a change. `OK`: the library changed since the
/// last `OK`, so fetch it again; changes made during that fetch answer the next call. `NO_FRAME`:
/// nothing yet. `UNSUPPORTED`: the host has no change route or no longer serves this device, so
/// stop calling. The watch reconnects by itself after any other failure.
///
/// # Safety
/// `w` is a live watch from [`punktfunk_library_watch_open`], used by one thread.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_library_watch_next(
    w: *mut PunktfunkLibraryWatch,
    timeout_ms: u32,
) -> PunktfunkStatus {
    guard(|| {
        // SAFETY: `w` is NULL or a live watch that only this thread uses (caller contract).
        let Some(w) = (unsafe { w.as_mut() }) else {
            return PunktfunkStatus::NullPointer;
        };
        use punktfunk_core::client::library_watch::Next;
        let wait = std::time::Duration::from_millis(u64::from(timeout_ms.min(1000)));
        match w.inner.next(wait) {
            Next::Changed => PunktfunkStatus::Ok,
            Next::Idle => PunktfunkStatus::NoFrame,
            Next::Unsupported => PunktfunkStatus::Unsupported,
        }
    })
}

/// The seq the watch resumes from, for a watch opened later on the same host; 0 for NULL.
///
/// # Safety
/// `w` is NULL or a live watch from [`punktfunk_library_watch_open`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_library_watch_cursor(w: *const PunktfunkLibraryWatch) -> u64 {
    // SAFETY: `w` is NULL or a live watch (caller contract).
    unsafe { w.as_ref() }.map_or(0, |w| w.inner.cursor())
}

/// Ends the watch and frees it. NULL is a no-op.
///
/// # Safety
/// `w` is NULL or a live watch from [`punktfunk_library_watch_open`], closed once, by the
/// thread that calls its `next`.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_library_watch_close(w: *mut PunktfunkLibraryWatch) {
    if w.is_null() {
        return;
    }
    // SAFETY: `w` came from `Box::into_raw` in `punktfunk_library_watch_open`, freed once.
    guard_void(|| drop(unsafe { Box::from_raw(w) }));
}

#[cfg(all(test, feature = "quic"))]
mod tests {
    use super::*;

    /// A null argument opens nothing; NULL is answered, never read.
    #[test]
    fn a_watch_with_a_missing_argument_opens_nothing() {
        let s = c"x";
        let mut out = std::ptr::null_mut();
        // SAFETY: every non-null pointer is a live C string or a writable local.
        let got = unsafe {
            punktfunk_library_watch_open(
                s.as_ptr(),
                9777,
                s.as_ptr(),
                s.as_ptr(),
                std::ptr::null(),
                0,
                &mut out,
            )
        };
        assert_eq!(got, PunktfunkStatus::NullPointer);
        assert!(out.is_null());
        // SAFETY: NULL is the documented answer for each.
        unsafe {
            let next = punktfunk_library_watch_next(std::ptr::null_mut(), 1);
            assert_eq!(next, PunktfunkStatus::NullPointer);
            assert_eq!(punktfunk_library_watch_cursor(std::ptr::null()), 0);
            punktfunk_library_watch_close(std::ptr::null_mut());
        }
    }

    /// A null argument is refused before anything dials.
    #[test]
    fn a_missing_argument_dials_nothing() {
        let (mut status, mut body, mut len) = (0u16, std::ptr::null_mut(), 0usize);
        let s = c"x";
        // SAFETY: every non-null pointer is a live C string or a writable local.
        let got = unsafe {
            punktfunk_mgmt_request(
                s.as_ptr(),
                9777,
                s.as_ptr(),
                s.as_ptr(),
                std::ptr::null(),
                s.as_ptr(),
                s.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                1,
                &mut status,
                &mut body,
                &mut len,
            )
        };
        assert_eq!(got, PunktfunkStatus::NullPointer);
        assert!(body.is_null());
        // SAFETY: NULL is the documented no-op.
        unsafe { punktfunk_mgmt_body_free(std::ptr::null_mut(), 0) };
    }
}
