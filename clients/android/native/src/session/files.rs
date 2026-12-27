//! File sends: Kotlin opens what a person picked, these shims hand the open files to
//! [`punktfunk_core::client::NativeClient`].
//!
//! Android's picker gives a content address, not a path, and only the descriptor Kotlin
//! opens from it is readable here. Kotlin detaches each descriptor, so this side owns it
//! and the send closes it.
//!
//! Events cross to Kotlin as compact strings from `nativeNextFile`, which never blocks:
//! `progress:<send>:<sent>:<total>` · `ended:<send>:<end>:<items>:<n>:<first><folder>` —
//! null when there is none. `<end>` is `done`, `stopped`, `unreadable`, `lost` or the decimal
//! `FILE_*` status of a refusal. `<n>` counts the UTF-16 units of `<first>`, as a name may
//! hold a colon.

use std::fs::File;
use std::os::fd::FromRawFd;
use std::time::Duration;

use jni::errors::LogErrorAndDefault;
use jni::objects::{JObject, JString};
use jni::sys::{jint, jlong};
use jni::EnvUnowned;
use punktfunk_core::files::{FileEvent, SendEnd};
use punktfunk_core::quic::FILE_FAILED;

use super::{jni_guard, SESSIONS};

/// `NativeBridge.nativeFileGate(handle)`: `FILE_OK` when this session may send, else the
/// `FILE_*` status that says why not. A session that is gone reads as `FILE_FAILED`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeFileGate(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jint {
    let gone = jint::from(FILE_FAILED);
    jni_guard(gone, || {
        SESSIONS
            .get(handle)
            .map_or(gone, |h| jint::from(h.client.file_gate()))
    })
}

/// The files of `picked`, a line `<fd>:<name>` each. Takes every descriptor a line names.
fn picked(picked: &str) -> Vec<(File, String)> {
    let adopt = |line: &str| {
        let (fd, name) = line.split_once(':')?;
        let fd = fd.parse::<i32>().ok().filter(|fd| *fd > 2)?;
        // SAFETY: Kotlin detached `fd` from its `ParcelFileDescriptor` for this call, so it
        // is open and nothing else owns or closes it.
        Some((unsafe { File::from_raw_fd(fd) }, name.to_string()))
    };
    picked.lines().filter_map(adopt).collect()
}

/// `NativeBridge.nativeSendFiles(handle, picked)`: send the open files of `picked`. Returns
/// the send's id, or -1 when none started. The descriptors are closed either way.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeSendFiles(
    mut env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    spec: JString,
) -> jint {
    env.with_env(|env| -> jni::errors::Result<jint> {
        let Ok(spec) = spec.try_to_string(env) else {
            return Ok(-1);
        };
        // Before the session is looked up: a session that is gone still closes them.
        let files = picked(&spec);
        let sent = SESSIONS.get(handle).map(|h| h.client.send_open(files));
        Ok(sent.and_then(Result::ok).map_or(-1, |send| send as jint))
    })
    .resolve::<LogErrorAndDefault>()
}

/// `NativeBridge.nativeCancelFiles(handle, send)`: stop a send. Its `ended` line follows.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeCancelFiles(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
    send: jint,
) {
    jni_guard((), || {
        if let Some(h) = SESSIONS.get(handle) {
            let _ = h.client.cancel_send(send as u32);
        }
    })
}

/// One event of a send as its protocol line (module docs). `None` for a pull or a drag,
/// which this app never starts.
fn file_line(event: FileEvent) -> Option<String> {
    Some(match event {
        FileEvent::Pulling { .. } | FileEvent::Pulled { .. } | FileEvent::Dragged { .. } => {
            return None
        }
        FileEvent::Progress { send, sent, total } => format!("progress:{send}:{sent}:{total}"),
        FileEvent::Ended { send, report } => {
            let end = match report.end {
                SendEnd::Done => "done".into(),
                SendEnd::Cancelled => "stopped".into(),
                SendEnd::Unreadable => "unreadable".into(),
                SendEnd::Lost => "lost".into(),
                SendEnd::Refused(status) => status.to_string(),
            };
            let (items, first) = (report.items, &report.first);
            let units = first.encode_utf16().count();
            format!(
                "ended:{send}:{end}:{items}:{units}:{first}{}",
                report.folder
            )
        }
    })
}

/// `NativeBridge.nativeNextFile(handle)`: the next event of this session's sends as a
/// compact string ([`file_line`]), or null when there is none. Never blocks.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeNextFile<'local>(
    mut env: EnvUnowned<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> JString<'local> {
    env.with_env(|env| -> jni::errors::Result<JString<'local>> {
        let event = SESSIONS
            .get(handle)
            .and_then(|h| h.client.next_file_event(Duration::ZERO).ok());
        match event.and_then(file_line) {
            Some(line) => env.new_string(line),
            None => Ok(JString::default()),
        }
    })
    .resolve::<LogErrorAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::files::SendReport;
    use punktfunk_core::quic::FILE_NO_ROOM;

    #[test]
    fn a_sends_events_cross_as_lines_kotlin_can_split() {
        let progress = FileEvent::Progress {
            send: 7,
            sent: 150,
            total: 300,
        };
        assert_eq!(file_line(progress).unwrap(), "progress:7:150:300");
        let ended = |end, items, first: &str| {
            let report = SendReport {
                end,
                items,
                first: first.into(),
                folder: "Downloads".into(),
                ..SendReport::default()
            };
            file_line(FileEvent::Ended { send: 7, report }).unwrap()
        };
        // The count is in UTF-16 units, the unit a Kotlin string is cut in.
        assert_eq!(
            ended(SendEnd::Done, 1, "a:😀.pdf"),
            "ended:7:done:1:8:a:😀.pdfDownloads"
        );
        assert_eq!(
            ended(SendEnd::Refused(FILE_NO_ROOM), 0, ""),
            "ended:7:4:0:0:Downloads"
        );
        assert_eq!(
            ended(SendEnd::Cancelled, 0, ""),
            "ended:7:stopped:0:0:Downloads"
        );
    }

    #[test]
    fn a_line_without_a_descriptor_takes_none() {
        for spec in ["", "report.pdf", "x:report.pdf", "1:report.pdf", "-4:a"] {
            assert!(picked(spec).is_empty(), "{spec:?}");
        }
    }
}
