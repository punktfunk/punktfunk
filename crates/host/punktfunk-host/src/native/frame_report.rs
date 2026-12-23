//! The client's frame report as one session reads it: each entry once, however often the
//! client repeats it.

use punktfunk_core::quic::v2::report::{Arrival, Entry, FrameTime};

/// Frames an entry can lag behind the newest of its kind and still be taken: a quarter of a
/// second at 240 Hz. A client repeats an entry over three datagrams.
const RECENT: usize = 64;

/// One session's report. Its size does not depend on what the client sends.
pub(super) struct FrameReports {
    /// Per kind of entry, the newest index taken in each slot.
    taken: [[Option<u32>; RECENT]; 4],
    /// Entries taken.
    pub(super) entries: u64,
    /// Datagrams that did not decode.
    pub(super) malformed: u64,
}

impl FrameReports {
    pub(super) fn new(stamp_error_us: Option<u32>) -> FrameReports {
        tracing::debug!(?stamp_error_us, "client sends frame reports");
        FrameReports {
            taken: [[None; RECENT]; 4],
            entries: 0,
            malformed: 0,
        }
    }

    /// One datagram's entries; `None` for one that did not decode.
    pub(super) fn take(&mut self, report: Option<Vec<Entry>>) {
        let Some(entries) = report else {
            self.malformed += 1;
            return;
        };
        for entry in entries {
            if self.first_time(&entry) {
                self.entry(entry);
            }
        }
    }

    /// Whether `entry` was not taken yet. One older than its slot's newest was, or is too old.
    fn first_time(&mut self, entry: &Entry) -> bool {
        let (kind, index) = match entry {
            Entry::Frame(Arrival { index, .. }) => (0, *index),
            Entry::HandedToDecoder(FrameTime { index, .. }) => (1, *index),
            Entry::PictureOut(FrameTime { index, .. }) => (2, *index),
            Entry::Train(Arrival { index, .. }) => (3, *index),
        };
        let slot = &mut self.taken[kind][index as usize % RECENT];
        let new = slot.is_none_or(|newest| index.wrapping_sub(newest) as i32 > 0);
        if new {
            *slot = Some(index);
        }
        new
    }

    /// Each entry of the session, once, in the order it arrived.
    fn entry(&mut self, entry: Entry) {
        self.entries += 1;
        tracing::trace!(?entry, "frame report");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(index: u32) -> Entry {
        Entry::Frame(Arrival {
            index,
            ..Arrival::default()
        })
    }

    fn picture(index: u32) -> Entry {
        Entry::PictureOut(FrameTime { index, at_us: None })
    }

    #[test]
    fn a_repeated_entry_counts_once() {
        let mut r = FrameReports::new(None);
        r.take(Some(vec![frame(0)]));
        r.take(Some(vec![frame(0), frame(1)]));
        // Datagrams overtake each other: 3 and 4 come first, then the repeat brings 2.
        r.take(Some(vec![frame(3), frame(4), picture(1)]));
        r.take(Some(vec![frame(1), frame(2), frame(3), picture(1)]));
        assert_eq!((r.entries, r.malformed), (6, 0));
        // An index may wrap, and jump by any distance.
        for i in [u32::MAX, 0, 1 << 31, 5] {
            r.take(Some(vec![frame(i)]));
        }
        assert!(r.entries > 6);
    }

    #[test]
    fn a_datagram_that_does_not_decode_is_counted() {
        let mut r = FrameReports::new(Some(384));
        r.take(None);
        r.take(Some(vec![]));
        assert_eq!((r.entries, r.malformed), (0, 1));
    }
}
