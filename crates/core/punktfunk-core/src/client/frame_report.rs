//! The client's side of the frame report: what goes in each datagram, and when it leaves.

use crate::quic::v2::report::{encode, Entry, REPEATS};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Monotonic client timestamp in microseconds, on the same clock [`crate::session::Session`]
/// stamps [`crate::quic::v2::report::Arrival::first_read_us`] with.
pub fn now_us() -> u64 {
    crate::stats::now_monotonic_ns() / 1_000
}

/// Convert a wall-clock decode completion timestamp (`decoded_ns`, same epoch as
/// [`crate::quic::wall_clock_ns`]) to the client's monotonic frame-report clock, in microseconds.
/// Returns `None` if the stamp is more than a second old.
pub fn picture_out_us(decoded_ns: u64) -> Option<u64> {
    let age_ns = crate::quic::wall_clock_ns().saturating_sub(decoded_ns);
    if age_ns > 1_000_000_000 {
        return None;
    }
    Some(crate::stats::now_monotonic_ns().saturating_sub(age_ns) / 1_000)
}

/// Longest an entry waits for the next frame's datagram to carry it: past one frame interval at
/// 60 Hz, so only a stream that pauses sends a datagram of its own.
const RIDE: Duration = Duration::from_millis(20);

/// Sends one report datagram.
#[cfg(feature = "quic")]
pub(crate) type FrameReportTx = Box<dyn Fn(Vec<u8>) + Send + Sync>;

/// Frames [`PtsIndex`] remembers: what a decoder and the queue in front of it hold at once.
const PTS_KEPT: usize = 64;

/// The indices of the last frames handed to the decoder, by capture time, for a decoder that
/// gives back only the capture time with a picture. Times match to the microsecond, which is
/// what the wire and a hardware codec's timestamp carry.
#[derive(Default)]
pub struct PtsIndex(VecDeque<(u64, u32)>);

impl PtsIndex {
    pub fn insert(&mut self, pts_ns: u64, index: u32) {
        if self.0.len() == PTS_KEPT {
            self.0.pop_front();
        }
        self.0.push_back((pts_ns / 1_000, index));
    }

    /// The newest frame with this capture time, once.
    pub fn take(&mut self, pts_ns: u64) -> Option<u32> {
        let at = self.0.iter().rposition(|&(us, _)| us == pts_ns / 1_000)?;
        self.0.remove(at).map(|(_, index)| index)
    }
}

/// The newest [`REPEATS`] entries of each kind, all of which every datagram carries. The train's
/// goes in [`REPEATS`] datagrams: nothing newer replaces it, so it would ride for the session.
#[derive(Default)]
pub struct FrameReport {
    newest: Vec<Entry>,
    /// Entries no datagram carried yet, and when the oldest of them came.
    unsent: usize,
    since: Option<Instant>,
    /// Datagrams that still carry the train's entry.
    train_left: usize,
}

impl FrameReport {
    /// Take `entry`; the datagram to send now, if one is due. A frame's arrival sends at once,
    /// and so does the train's: the host holds the first frame for it. Other entries ride the
    /// next arrival, unless one more would push one out unsent.
    pub fn note(&mut self, entry: Entry, now: Instant) -> Option<Vec<u8>> {
        let kind = std::mem::discriminant(&entry);
        let same = |e: &Entry| std::mem::discriminant(e) == kind;
        if self.newest.iter().filter(|e| same(e)).count() == REPEATS {
            let oldest = self.newest.iter().position(same).expect("counted above");
            self.newest.remove(oldest);
        }
        self.newest.push(entry);
        if matches!(entry, Entry::Train(_)) {
            self.train_left = REPEATS;
        }
        self.unsent += 1;
        self.since.get_or_insert(now);
        let due = matches!(entry, Entry::Frame(_) | Entry::Train(_)) || self.unsent == REPEATS;
        due.then(|| self.datagram(now))
    }

    /// The datagram for entries no frame came to carry, the train's repeats included.
    pub fn overdue(&mut self, now: Instant) -> Option<Vec<u8>> {
        let due = self.since.is_some_and(|t| now.duration_since(t) >= RIDE);
        due.then(|| self.datagram(now))
    }

    /// Everything held, as one datagram. While the train's entry has repeats left, the next
    /// datagram is due [`RIDE`] from `now` at the latest.
    fn datagram(&mut self, now: Instant) -> Vec<u8> {
        let datagram = encode(&self.newest);
        self.train_left = self.train_left.saturating_sub(1);
        if self.train_left == 0 {
            self.newest.retain(|e| !matches!(e, Entry::Train(_)));
        }
        (self.unsent, self.since) = (0, (self.train_left > 0).then_some(now));
        datagram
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
    fn a_capture_time_finds_its_newest_frame_once() {
        let mut t = PtsIndex::default();
        t.insert(5_000, 1);
        t.insert(5_000, 2);
        assert_eq!(t.take(5_999), Some(2), "matched to the microsecond");
        assert_eq!(t.take(5_000), Some(1));
        assert_eq!(t.take(5_000), None);
        assert_eq!(t.take(7_000), None, "never handed out");

        for i in 0..=PTS_KEPT as u32 {
            t.insert(u64::from(i) * 1_000, i);
        }
        assert_eq!(t.0.len(), PTS_KEPT);
        assert_eq!(t.take(0), None, "the oldest left");
        assert_eq!(t.take(1_000), Some(1));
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

    /// The train's entry goes at once, then twice more: with the next datagrams, or on its own
    /// when none comes in time.
    #[test]
    fn the_train_goes_out_three_times() {
        let now = Instant::now();
        let train = Entry::Train(Arrival::default());
        let frame = Entry::Frame(Arrival::default());

        let mut r = FrameReport::default();
        assert_eq!(entries(r.note(train, now)), [train]);
        assert_eq!(entries(r.note(frame, now)), [train, frame]);
        assert_eq!(entries(r.note(frame, now)), [train, frame, frame]);
        assert_eq!(entries(r.note(frame, now)), [frame; 3]);
        assert_eq!(r.overdue(now + RIDE), None, "nothing waits");

        let mut r = FrameReport::default();
        assert_eq!(entries(r.note(train, now)), [train]);
        assert_eq!(r.overdue(now + RIDE / 2), None);
        assert_eq!(entries(r.overdue(now + RIDE)), [train]);
        assert_eq!(r.overdue(now + RIDE * 3 / 2), None);
        assert_eq!(entries(r.overdue(now + RIDE * 2)), [train]);
        assert_eq!(r.overdue(now + RIDE * 9), None, "never again");
    }
}
