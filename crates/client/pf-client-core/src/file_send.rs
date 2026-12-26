//! What a client says about a file send: why one can't start, how far it is, how it ended.
//!
//! Core reports a send in statuses and counts ([`punktfunk_core::files`]). These functions
//! word them, so every client that links this crate says the same sentence for the same
//! cause. `host` is the host's name as the client shows it. Apple and Android mirror the
//! mapping rather than linking this crate.

use pf_l10n::client as c;
use punktfunk_core::files::{SendEnd, SendReport};
use punktfunk_core::quic::{
    FILE_BAD_NAME, FILE_HOST_OLD, FILE_NOBODY, FILE_NOT_PERMITTED, FILE_NO_ROOM, FILE_OFF, FILE_OK,
    FILE_TOO_MANY,
};

/// Why this session can't send files now, from `NativeClient::file_gate`. `None` when it can.
pub fn closed(gate: u8, host: &str) -> Option<String> {
    (gate != FILE_OK).then(|| refused(gate, host))
}

/// The sentence for the `FILE_*` status a host refused a file with, or for [`FILE_HOST_OLD`].
fn refused(status: u8, host: &str) -> String {
    match status {
        FILE_NOT_PERMITTED => c::files_not_permitted(host),
        FILE_OFF => c::files_host_off(host),
        FILE_HOST_OLD => c::files_host_old(host),
        FILE_NOBODY => c::files_nobody_signed_in(host),
        FILE_NO_ROOM => c::files_no_room(host),
        FILE_BAD_NAME => c::files_bad_name(host),
        FILE_TOO_MANY => c::files_too_many().into(),
        _ => c::files_host_failed(host),
    }
}

/// The line while a send runs: `sent` of `total` bytes.
pub fn progress(sent: u64, total: u64, host: &str) -> String {
    let percent = match total {
        0 => 100,
        total => (sent.saturating_mul(100) / total).min(100),
    };
    c::files_sending(host, percent)
}

/// The line once a send is over.
pub fn ended(report: &SendReport, host: &str) -> String {
    match report.end {
        SendEnd::Done if report.items == 0 => c::files_none().into(),
        SendEnd::Done if report.items == 1 => {
            c::files_landed_one(&report.first, &report.folder, host)
        }
        SendEnd::Done => c::files_landed_many(report.items.into(), &report.folder, host),
        SendEnd::Cancelled => c::files_stopped().into(),
        SendEnd::Refused(status) => refused(status, host),
        SendEnd::Unreadable => c::files_unreadable().into(),
        SendEnd::Lost => c::files_lost(host),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::quic::FILE_FAILED;

    fn report(end: SendEnd, items: u32) -> SendReport {
        SendReport {
            end,
            items,
            first: "report.pdf".into(),
            folder: "Downloads".into(),
            ..SendReport::default()
        }
    }

    #[test]
    fn a_send_says_where_its_files_are_or_why_they_are_not() {
        let said = |end, items| ended(&report(end, items), "Studio");
        assert_eq!(
            said(SendEnd::Done, 1),
            "report.pdf is in Downloads on Studio"
        );
        assert_eq!(said(SendEnd::Done, 3), "3 items are in Downloads on Studio");
        assert_eq!(said(SendEnd::Done, 0), "No files to send");
        assert_eq!(said(SendEnd::Cancelled, 0), "Stopped sending files");
        assert_eq!(
            said(SendEnd::Refused(FILE_NO_ROOM), 0),
            "Studio doesn't have enough free space for these files"
        );
        // A status this build has no sentence for reads as the host's failure.
        for status in [FILE_FAILED, 200] {
            let said = said(SendEnd::Refused(status), 0);
            assert_eq!(said, "Studio couldn't save the files");
        }
    }

    #[test]
    fn a_session_that_cannot_send_says_why_before_it_tries() {
        assert_eq!(closed(FILE_OK, "Studio"), None);
        let why = |gate| closed(gate, "Studio").unwrap();
        assert_eq!(why(FILE_OFF), "Studio doesn't accept files");
        assert_eq!(
            why(FILE_HOST_OLD),
            "Studio needs a newer Punktfunk to receive files"
        );
        assert_eq!(
            why(FILE_NOT_PERMITTED),
            "This device isn't allowed to send files to Studio"
        );
    }

    #[test]
    fn progress_is_a_whole_percent_and_never_past_a_hundred() {
        assert_eq!(progress(0, 300, "Studio"), "Sending to Studio… 0%");
        assert_eq!(progress(100, 300, "Studio"), "Sending to Studio… 33%");
        assert_eq!(progress(400, 300, "Studio"), "Sending to Studio… 100%");
        assert_eq!(progress(0, 0, "Studio"), "Sending to Studio… 100%");
    }
}
