//! Sending files to the host (`design/clipboard-and-file-transfer.md`). A send rides the
//! session's QUIC connection, one stream per file, and the library reads the files itself.

#[cfg(feature = "quic")]
use crate::*;

/// [`PunktfunkFileEvent::kind`]: how far a send is (`send`, `sent`, `total` valid).
pub const PUNKTFUNK_FILE_PROGRESS: u8 = 1;
/// [`PunktfunkFileEvent::kind`]: a send is over (`send`, `end`, `status`, `items`, `name`,
/// `folder` valid). No further event names it.
pub const PUNKTFUNK_FILE_ENDED: u8 = 2;

/// [`PunktfunkFileEvent::end`]: every file is on the host.
pub const PUNKTFUNK_FILE_END_DONE: u8 = 0;
/// [`PunktfunkFileEvent::end`]: the send was cancelled, or the session ended.
pub const PUNKTFUNK_FILE_END_CANCELLED: u8 = 1;
/// [`PunktfunkFileEvent::end`]: the host refused a file; `status` says why.
pub const PUNKTFUNK_FILE_END_REFUSED: u8 = 2;
/// [`PunktfunkFileEvent::end`]: a file or folder couldn't be read on this device.
pub const PUNKTFUNK_FILE_END_UNREADABLE: u8 = 3;
/// [`PunktfunkFileEvent::end`]: the connection or the host stopped answering.
pub const PUNKTFUNK_FILE_END_LOST: u8 = 4;

/// One event of this connection's sends, from [`punktfunk_connection_next_file_event`]. Flat
/// tagged struct: read the fields named in the `kind`'s doc; the rest are 0.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PunktfunkFileEvent {
    /// `PUNKTFUNK_FILE_PROGRESS` or `PUNKTFUNK_FILE_ENDED`.
    pub kind: u8,
    /// `Ended`: one of `PUNKTFUNK_FILE_END_*`.
    pub end: u8,
    /// `Ended` as `END_REFUSED`: the host's reason, `PUNKTFUNK_FILE_NOT_PERMITTED` to
    /// `PUNKTFUNK_FILE_FAILED`.
    pub status: u8,
    /// The id [`punktfunk_connection_send_files`] gave the send.
    pub send: u32,
    /// `Ended`: sent items with a file on the host. A folder counts once.
    pub items: u32,
    /// `Progress`: bytes handed to the connection so far.
    pub sent: u64,
    /// `Progress`: bytes of the whole send.
    pub total: u64,
    /// `Ended`: the name the first item has on the host, NUL-terminated UTF-8. Valid until the
    /// next `next_file_event` on this handle; NULL for the other kinds.
    pub name: *const std::os::raw::c_char,
    /// `Ended`: the name of the host's folder the items are in. As `name`.
    pub folder: *const std::os::raw::c_char,
}

/// The two strings of the last `Ended` event, kept for the caller to read.
#[cfg(feature = "quic")]
pub(super) type FileWords = Option<(std::ffi::CString, std::ffi::CString)>;

/// A string a host sent as a C string: cut at its first NUL, which no file name holds.
#[cfg(feature = "quic")]
fn c_words(s: String) -> std::ffi::CString {
    let mut bytes = s.into_bytes();
    bytes.truncate(bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len()));
    std::ffi::CString::new(bytes).unwrap_or_default()
}

/// Fill a [`PunktfunkFileEvent`] from a core event. The strings of an `Ended` event are
/// parked in `slot` and `name`/`folder` point at them.
#[cfg(feature = "quic")]
fn build_file_event(
    ev: punktfunk_core::files::FileEvent,
    slot: &mut FileWords,
) -> PunktfunkFileEvent {
    use punktfunk_core::files::{FileEvent as E, SendEnd};
    let mut out = PunktfunkFileEvent {
        kind: 0,
        end: 0,
        status: 0,
        send: 0,
        items: 0,
        sent: 0,
        total: 0,
        name: std::ptr::null(),
        folder: std::ptr::null(),
    };
    *slot = None;
    match ev {
        E::Progress { send, sent, total } => {
            out.kind = PUNKTFUNK_FILE_PROGRESS;
            out.send = send;
            out.sent = sent;
            out.total = total;
        }
        E::Ended { send, report } => {
            out.kind = PUNKTFUNK_FILE_ENDED;
            out.send = send;
            out.items = report.items;
            (out.end, out.status) = match report.end {
                SendEnd::Done => (PUNKTFUNK_FILE_END_DONE, 0),
                SendEnd::Cancelled => (PUNKTFUNK_FILE_END_CANCELLED, 0),
                SendEnd::Refused(status) => (PUNKTFUNK_FILE_END_REFUSED, status),
                SendEnd::Unreadable => (PUNKTFUNK_FILE_END_UNREADABLE, 0),
                SendEnd::Lost => (PUNKTFUNK_FILE_END_LOST, 0),
            };
            let (name, folder) = slot.insert((c_words(report.first), c_words(report.folder)));
            out.name = name.as_ptr();
            out.folder = folder.as_ptr();
        }
    }
    out
}

/// Whether this session can send files now: `PUNKTFUNK_FILE_OK`, or why not as
/// `PUNKTFUNK_FILE_HOST_OLD`, `PUNKTFUNK_FILE_OFF` or `PUNKTFUNK_FILE_NOT_PERMITTED`.
/// Read live, so ask before each send and to grey out a control. A null handle reads as
/// `PUNKTFUNK_FILE_FAILED`.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_file_gate(c: *const PunktfunkConnection) -> u8 {
    let mut gate = punktfunk_core::quic::FILE_FAILED;
    let _ = with_conn!(c => {
        gate = c.inner.file_gate();
        PunktfunkStatus::Ok
    });
    gate
}

/// Send the `n` files and folders at `paths` to the host; a folder goes with what is in it.
/// The library reads them, so each path must stay readable until the send's `Ended` event.
/// Writes the send's id to `send_out`. [`PunktfunkStatus::Unsupported`] unless
/// [`punktfunk_connection_file_gate`] is open.
///
/// # Safety
/// `c` is a valid connection handle. `paths` points to `n` NUL-terminated UTF-8 paths.
/// `send_out` is null or writable for one `u32`.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_send_files(
    c: *const PunktfunkConnection,
    paths: *const *const std::os::raw::c_char,
    n: usize,
    send_out: *mut u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        if paths.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        let max = punktfunk_core::quic::FILE_SEND_MAX as usize;
        if n == 0 || n > max || ffi_slice_bytes::<*const std::os::raw::c_char>(n).is_none() {
            return PunktfunkStatus::InvalidArg;
        }
        // SAFETY: `n` is capped and `ffi_slice_bytes`-checked; borrowed for this call.
        let slice = unsafe { std::slice::from_raw_parts(paths, n) };
        let mut out = Vec::with_capacity(n);
        for p in slice {
            // SAFETY: caller C string, NUL-terminated or null; borrowed for this call only.
            let Ok(Some(path)) = (unsafe { opt_cstr(*p) }) else {
                return PunktfunkStatus::InvalidArg;
            };
            out.push(std::path::PathBuf::from(path));
        }
        match c.inner.send_files(out) {
            Ok(send) => {
                // SAFETY: `send_out` is null or writable for one value (caller contract).
                unsafe { put(send_out, send) };
                PunktfunkStatus::Ok
            }
            Err(e) => e.status(),
        }
    })
}

/// Stop the send `send`. Its `Ended` event follows; files that landed stay on the host.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_cancel_send(
    c: *const PunktfunkConnection,
    send: u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        status_of(c.inner.cancel_send(send))
    })
}

/// Pull the next event of this connection's sends into `*out`. [`PunktfunkStatus::NoFrame`]
/// on timeout, [`PunktfunkStatus::Closed`] once ended. `name`/`folder` borrow until the next
/// `next_file_event` on this handle. One thread pulls this plane.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for one `PunktfunkFileEvent`.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_next_file_event(
    c: *mut PunktfunkConnection,
    out: *mut PunktfunkFileEvent,
    timeout_ms: u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        if out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        let timeout = std::time::Duration::from_millis(timeout_ms as u64);
        match c.inner.next_file_event(timeout) {
            Ok(ev) => {
                let mut slot = lock_recover(&c.last_file);
                let event = build_file_event(ev, &mut slot);
                // SAFETY: caller out-param, non-null on this path, written once.
                unsafe { *out = event };
                PunktfunkStatus::Ok
            }
            Err(e) => e.status(),
        }
    })
}

#[cfg(all(test, feature = "quic"))]
mod tests {
    use super::*;
    use punktfunk_core::files::{FileEvent, SendEnd, SendReport};
    use std::ffi::CStr;

    #[test]
    fn an_ended_send_carries_its_words_until_the_next_event() {
        let mut slot = None;
        let report = SendReport {
            end: SendEnd::Refused(punktfunk_core::quic::FILE_NO_ROOM),
            items: 2,
            first: "a\0b.txt".into(),
            folder: "Downloads".into(),
            ..SendReport::default()
        };
        let ev = build_file_event(FileEvent::Ended { send: 7, report }, &mut slot);
        assert_eq!((ev.kind, ev.send, ev.items), (PUNKTFUNK_FILE_ENDED, 7, 2));
        assert_eq!(ev.end, PUNKTFUNK_FILE_END_REFUSED);
        assert_eq!(ev.status, punktfunk_core::quic::FILE_NO_ROOM);
        // SAFETY: both point into `slot`, which is alive and holds NUL-terminated strings.
        let (name, folder) = unsafe { (CStr::from_ptr(ev.name), CStr::from_ptr(ev.folder)) };
        assert_eq!(
            (name.to_bytes(), folder.to_bytes()),
            (&b"a"[..], &b"Downloads"[..])
        );

        let progress = FileEvent::Progress {
            send: 7,
            sent: 3,
            total: 9,
        };
        let ev = build_file_event(progress, &mut slot);
        assert_eq!(
            (ev.kind, ev.sent, ev.total),
            (PUNKTFUNK_FILE_PROGRESS, 3, 9)
        );
        assert!(ev.name.is_null() && ev.folder.is_null() && slot.is_none());
    }
}
