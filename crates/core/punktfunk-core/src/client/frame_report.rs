//! The client's side of the frame report: what goes in each datagram, and when it leaves.

use crate::quic::v2::report::{encode, Entry, REPEATS};
use std::time::{Duration, Instant};

/// Longest an entry waits for the next frame's datagram to carry it: past one frame interval at
/// 60 Hz, so only a stream that pauses sends a datagram of its own.
const RIDE: Duration = Duration::from_millis(20);

/// Sends one report datagram.
pub(crate) type FrameReportTx = Box<dyn Fn(Vec<u8>) + Send + Sync>;

/// The newest [`REPEATS`] entries of each kind, all of which every datagram carries.
#[derive(Default)]
pub(crate) struct FrameReport {
    newest: Vec<Entry>,
    /// Entries no datagram carried yet, and when the oldest of them came.
    unsent: usize,
    since: Option<Instant>,
}

impl FrameReport {
    /// Take `entry`; the datagram to send now, if one is due. A frame's arrival sends at once.
    /// Other entries ride the next arrival, unless one more would push one out unsent.
    pub(crate) fn note(&mut self, entry: Entry, now: Instant) -> Option<Vec<u8>> {
        let kind = std::mem::discriminant(&entry);
        let same = |e: &Entry| std::mem::discriminant(e) == kind;
        if self.newest.iter().filter(|e| same(e)).count() == REPEATS {
            let oldest = self.newest.iter().position(same).expect("counted above");
            self.newest.remove(oldest);
        }
        self.newest.push(entry);
        self.unsent += 1;
        self.since.get_or_insert(now);
        let due = matches!(entry, Entry::Frame(_)) || self.unsent == REPEATS;
        due.then(|| self.datagram())
    }

    /// The datagram for entries no frame came to carry.
    pub(crate) fn overdue(&mut self, now: Instant) -> Option<Vec<u8>> {
        let due = self.since.is_some_and(|t| now.duration_since(t) >= RIDE);
        due.then(|| self.datagram())
    }

    fn datagram(&mut self) -> Vec<u8> {
        (self.unsent, self.since) = (0, None);
        encode(&self.newest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quic::v2::dgram::{self, Dgram};
    use crate::quic::v2::report::{decode, Arrival, FrameTime};

    fn entries(datagram: Option<Vec<u8>>) -> Vec<Entry> {
        let datagram = datagram.expect("a datagram is due");
        match dgram::decode(&datagram) {
            Some(Dgram::FrameReport(p)) => decode(p).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn each_frame_sends_the_newest_three_of_each_kind() {
        let now = Instant::now();
        let frame = |index| {
            Entry::Frame(Arrival {
                index,
                ..Default::default()
            })
        };
        let handed = |index| {
            Entry::HandedToDecoder(FrameTime {
                index,
                at_us: Some(1),
            })
        };
        let mut r = FrameReport::default();
        assert_eq!(entries(r.note(frame(0), now)), [frame(0)]);
        for i in 1..5 {
            assert_eq!(r.note(handed(i - 1), now), None, "rides the next frame");
            let sent = entries(r.note(frame(i), now));
            let mut want: Vec<Entry> = (i.saturating_sub(2)..=i).map(frame).collect();
            want.extend((i.saturating_sub(3)..i).map(handed));
            assert_eq!(sent.len(), want.len());
            assert!(want.iter().all(|e| sent.contains(e)), "{sent:?}");
        }
        assert_eq!(r.overdue(now + RIDE), None, "nothing waits");

        // No frame follows: they go on their own after a while, or before one is pushed out.
        assert_eq!(r.note(handed(5), now), None);
        assert_eq!(r.overdue(now + RIDE / 2), None);
        assert!(entries(r.overdue(now + RIDE)).contains(&handed(5)));
        assert_eq!(r.overdue(now + RIDE * 2), None, "sent once");
        assert_eq!(r.note(handed(6), now), None);
        assert_eq!(r.note(handed(7), now), None);
        let burst = entries(r.note(handed(8), now));
        assert!((6..9).map(handed).all(|e| burst.contains(&e)), "{burst:?}");
    }
}
