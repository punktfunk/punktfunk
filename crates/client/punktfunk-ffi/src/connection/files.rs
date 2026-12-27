//! Files between this device and the host (`design/clipboard-and-file-transfer.md`). A
//! send pushes files to the host, and the library reads them itself. Copied files cross
//! only when the other side pastes: the library answers for this device's copy, and a
//! pull writes the host's copy where the desktop pastes it.

#[cfg(feature = "quic")]
use crate::*;

/// [`PunktfunkFileEvent::kind`]: how far a send is (`send`, `sent`, `total` valid).
pub const PUNKTFUNK_FILE_PROGRESS: u8 = 1;
/// [`PunktfunkFileEvent::kind`]: a send is over (`send`, `end`, `status`, `items`, `name`,
/// `folder` valid). No further event names it.
pub const PUNKTFUNK_FILE_ENDED: u8 = 2;

/// [`PunktfunkFileEvent::kind`]: how far a pull is (`send` is the pull's id; `sent`,
/// `total` valid).
pub const PUNKTFUNK_FILE_PULLING: u8 = 3;
/// [`PunktfunkFileEvent::kind`]: a pull is over (`send` is the pull's id; `end` valid as
/// `END_DONE`, `END_CANCELLED` or `END_LOST`). Only `END_DONE` left anything at the
/// destination. No further event names it.
pub const PUNKTFUNK_FILE_PULLED: u8 = 4;
/// [`PunktfunkFileEvent::kind`]: the host's answer to a drag ask (`send` is the ask's id
/// from [`punktfunk_connection_drag_ask`]; `seq`, `items` valid). `seq` names the dragged
/// files for [`punktfunk_connection_clipboard_files_list`] and
/// [`punktfunk_connection_clipboard_files_pull`]. `seq` 0: no files are being dragged.
pub const PUNKTFUNK_FILE_DRAGGED: u8 = 5;

/// [`PunktfunkFileEvent::end`]: every file is on the host, or the pull is at its place.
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
    /// One of `PUNKTFUNK_FILE_PROGRESS` to `PUNKTFUNK_FILE_DRAGGED`.
    pub kind: u8,
    /// `Ended`: one of `PUNKTFUNK_FILE_END_*`.
    pub end: u8,
    /// `Ended` as `END_REFUSED`: the host's reason, `PUNKTFUNK_FILE_NOT_PERMITTED` to
    /// `PUNKTFUNK_FILE_FAILED`.
    pub status: u8,
    /// The id [`punktfunk_connection_send_files`] gave the send,
    /// [`punktfunk_connection_clipboard_files_pull`] the pull, or
    /// [`punktfunk_connection_drag_ask`] the ask.
    pub send: u32,
    /// `Ended`: sent items with a file on the host. A folder counts once. `Dragged`: the
    /// items being dragged.
    pub items: u32,
    /// `Dragged`: the number that names the dragged files, 0 for none.
    pub seq: u32,
    /// `Progress`: bytes handed to the connection so far. `Pulling`: bytes written here.
    pub sent: u64,
    /// `Progress`, `Pulling`: bytes of the whole send or pull.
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
        seq: 0,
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
        E::Pulling { pull, got, total } => {
            out.kind = PUNKTFUNK_FILE_PULLING;
            out.send = pull;
            out.sent = got;
            out.total = total;
        }
        E::Pulled { pull, end } => {
            out.kind = PUNKTFUNK_FILE_PULLED;
            out.send = pull;
            out.end = match end {
                SendEnd::Done => PUNKTFUNK_FILE_END_DONE,
                SendEnd::Cancelled => PUNKTFUNK_FILE_END_CANCELLED,
                _ => PUNKTFUNK_FILE_END_LOST,
            };
        }
        E::Dragged { ask, seq, count } => {
            out.kind = PUNKTFUNK_FILE_DRAGGED;
            out.send = ask;
            out.seq = seq;
            out.items = count;
        }
    }
    out
}

/// The `n` paths at `paths`, each a NUL-terminated UTF-8 string.
///
/// # Safety
/// `paths` is null or points to `n` pointers, each null or a NUL-terminated string.
#[cfg(feature = "quic")]
unsafe fn paths_in(
    paths: *const *const std::os::raw::c_char,
    n: usize,
) -> Result<Vec<std::path::PathBuf>, PunktfunkStatus> {
    if paths.is_null() {
        return Err(PunktfunkStatus::NullPointer);
    }
    let max = punktfunk_core::quic::FILE_SEND_MAX as usize;
    if n == 0 || n > max || ffi_slice_bytes::<*const std::os::raw::c_char>(n).is_none() {
        return Err(PunktfunkStatus::InvalidArg);
    }
    // SAFETY: `n` is capped and `ffi_slice_bytes`-checked; borrowed for this call.
    let slice = unsafe { std::slice::from_raw_parts(paths, n) };
    let mut out = Vec::with_capacity(n);
    for p in slice {
        // SAFETY: caller C string, NUL-terminated or null; borrowed for this call only.
        let Ok(Some(path)) = (unsafe { opt_cstr(*p) }) else {
            return Err(PunktfunkStatus::InvalidArg);
        };
        out.push(std::path::PathBuf::from(path));
    }
    Ok(out)
}

/// The entries of a list as the caller reads them: for each, `f` for a file or `d` for a
/// folder, the size in decimal, a tab, the name, a NUL. An entry whose name can't be one
/// entry of a folder here is left out.
#[cfg(feature = "quic")]
fn list_records(entries: &[punktfunk_core::quic::FileEntry]) -> Vec<u8> {
    use punktfunk_core::quic::FILE_KIND_FOLDER;
    let mut records = Vec::new();
    for entry in entries {
        if !punktfunk_core::copied::plain_name(&entry.name) {
            continue;
        }
        let kind = if entry.kind == FILE_KIND_FOLDER {
            'd'
        } else {
            'f'
        };
        records.extend_from_slice(format!("{kind}{}\t{}\0", entry.size, entry.name).as_bytes());
    }
    records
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
        // SAFETY: the caller's `paths` and `n`, as this function's contract gives them.
        let out = match unsafe { paths_in(paths, n) } {
            Ok(out) => out,
            Err(status) => return status,
        };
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

/// Name the `n` files and folders this device copied, for the offer `seq` that announces
/// them with the kind `application/x-punktfunk-files`. Call it before
/// [`punktfunk_connection_clipboard_offer`]. The library answers what the host asks about
/// them and reads them itself, so each path must stay readable while the copy is on the
/// clipboard. Nothing crosses until the host pastes.
///
/// # Safety
/// `c` is a valid connection handle. `paths` points to `n` NUL-terminated UTF-8 paths.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_clipboard_files(
    c: *const PunktfunkConnection,
    seq: u32,
    paths: *const *const std::os::raw::c_char,
    n: usize,
) -> PunktfunkStatus {
    with_conn!(c => {
        // SAFETY: the caller's `paths` and `n`, as this function's contract gives them.
        match unsafe { paths_in(paths, n) } {
            Ok(paths) => status_of(c.inner.clip_files(seq, paths)),
            Err(status) => status,
        }
    })
}

/// What the host's copy of offer `seq` holds at `path`: the copied items for an empty or
/// null `path`, else the entries of a folder. Blocks up to `timeout_ms`, so call it off
/// the thread that draws. Writes records to `*data_out` and their byte count to
/// `*len_out`: for each entry `f` (file) or `d` (folder), the size in decimal, a tab, the
/// name, a NUL. The records stay valid until the next call of this function on this
/// handle. [`PunktfunkStatus::Timeout`] when the host does not answer in time or no
/// longer holds the copy.
///
/// # Safety
/// `c` is a valid connection handle. `path` is null or a NUL-terminated UTF-8 string.
/// `data_out` and `len_out` are each writable for one value.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_clipboard_files_list(
    c: *const PunktfunkConnection,
    seq: u32,
    path: *const std::os::raw::c_char,
    timeout_ms: u32,
    data_out: *mut *const u8,
    len_out: *mut usize,
) -> PunktfunkStatus {
    use tokio::sync::oneshot::error::TryRecvError;
    with_conn!(c => {
        if data_out.is_null() || len_out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        // SAFETY: caller C string, NUL-terminated or null; borrowed for this call only.
        let Ok(path) = (unsafe { opt_cstr(path) }) else {
            return PunktfunkStatus::InvalidArg;
        };
        let mut answer = c.inner.clip_files_list(seq, path.unwrap_or_default().to_owned());
        let until = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms.into());
        let listed = loop {
            match answer.try_recv() {
                Ok(listed) => break listed.ok(),
                Err(TryRecvError::Empty) if std::time::Instant::now() < until => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break None,
            }
        };
        let Some(listed) = listed else {
            return PunktfunkStatus::Timeout;
        };
        let mut slot = lock_recover(&c.last_list);
        let records = slot.insert(list_records(&listed));
        // SAFETY: both out-params are non-null on this path and writable for one value.
        unsafe {
            *data_out = records.as_ptr();
            *len_out = records.len();
        }
        PunktfunkStatus::Ok
    })
}

/// Copy the host's item at `path` of offer `seq` to `dest` on this device: a file, or a
/// folder with what is in it. `path` is a copied item's name, or names below one joined by
/// `/`. Writes the pull's id to `pull_out`. `PUNKTFUNK_FILE_PULLING` events say how far it
/// is and one `PUNKTFUNK_FILE_PULLED` how it ended, and
/// [`punktfunk_connection_cancel_send`] with the id stops it. Nothing is at `dest` unless
/// it ended as `PUNKTFUNK_FILE_END_DONE`, and a `dest` that exists is never replaced.
///
/// # Safety
/// `c` is a valid connection handle. `path` and `dest` are NUL-terminated UTF-8 strings.
/// `pull_out` is null or writable for one `u32`.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_clipboard_files_pull(
    c: *const PunktfunkConnection,
    seq: u32,
    path: *const std::os::raw::c_char,
    dest: *const std::os::raw::c_char,
    pull_out: *mut u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        // SAFETY: caller C strings, NUL-terminated or null; borrowed for this call only.
        let (path, dest) = unsafe { (opt_cstr(path), opt_cstr(dest)) };
        let (Ok(Some(path)), Ok(Some(dest))) = (path, dest) else {
            return PunktfunkStatus::InvalidArg;
        };
        match c.inner.clip_files_pull(seq, path.to_owned(), dest.into()) {
            Ok(pull) => {
                // SAFETY: `pull_out` is null or writable for one value (caller contract).
                unsafe { put(pull_out, pull) };
                PunktfunkStatus::Ok
            }
            Err(e) => e.status(),
        }
    })
}

/// The pointer left the stream with a button held, at `x`, `y` of a surface `width` by
/// `height` on `screen`, as an absolute mouse motion has them. The host looks whether files are being
/// dragged there and answers with one `PUNKTFUNK_FILE_DRAGGED` event. Writes the ask's
/// id to `ask_out`. [`PunktfunkStatus::Unsupported`] when the host can't look or the
/// device lacks the Clipboard right. End every ask with
/// [`punktfunk_connection_drag_end`], before the button's release is sent.
///
/// # Safety
/// `c` is a valid connection handle. `ask_out` is null or writable for one `u32`.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_drag_ask(
    c: *const PunktfunkConnection,
    screen: u8,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    ask_out: *mut u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        match c.inner.drag_ask(screen, x, y, width, height) {
            Ok(ask) => {
                // SAFETY: `ask_out` is null or writable for one value (caller contract).
                unsafe { put(ask_out, ask) };
                PunktfunkStatus::Ok
            }
            Err(e) => e.status(),
        }
    })
}

/// What became of the drag of `ask`: `PUNKTFUNK_DRAG_BACK` when the pointer is back on
/// the stream or no drag began here, `PUNKTFUNK_DRAG_TAKEN` when something on this
/// device took the files, `PUNKTFUNK_DRAG_DROPPED` when the drag ended and nothing did.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_drag_end(
    c: *const PunktfunkConnection,
    ask: u32,
    end: u8,
) -> PunktfunkStatus {
    with_conn!(c => {
        status_of(c.inner.drag_end(ask, end))
    })
}

/// Stop the send or the pull `send`. Its `Ended` or `Pulled` event follows. Files of a
/// send that landed stay on the host, and a pull leaves nothing.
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

        let pulled = FileEvent::Pulled {
            pull: 9,
            end: SendEnd::Lost,
        };
        let ev = build_file_event(pulled, &mut slot);
        assert_eq!(
            (ev.kind, ev.send, ev.end),
            (PUNKTFUNK_FILE_PULLED, 9, PUNKTFUNK_FILE_END_LOST)
        );

        let dragged = FileEvent::Dragged {
            ask: 4,
            seq: 9,
            count: 2,
        };
        let ev = build_file_event(dragged, &mut slot);
        assert_eq!(
            (ev.kind, ev.send, ev.seq, ev.items),
            (PUNKTFUNK_FILE_DRAGGED, 4, 9, 2)
        );
        // `seq` fills what was padding where a u64 aligns to 8: `sent` kept its place.
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::offset_of!(PunktfunkFileEvent, sent), 16);
    }

    #[test]
    fn a_list_is_one_record_per_entry_a_caller_can_split() {
        use punktfunk_core::quic::{FileEntry, FILE_KIND_FILE, FILE_KIND_FOLDER};
        let entry = |name: &str, kind, size| FileEntry {
            name: name.into(),
            kind,
            size,
            modified: 0,
        };
        let records = list_records(&[
            entry("a\tb.txt", FILE_KIND_FILE, 12),
            entry("../up", FILE_KIND_FILE, 1),
            entry("Trip", FILE_KIND_FOLDER, 0),
        ]);
        assert_eq!(records, b"f12\ta\tb.txt\0d0\tTrip\0");
    }
}
