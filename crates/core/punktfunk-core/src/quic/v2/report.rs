//! The frame report: what the client saw of each video frame, as facts it does not judge.
//!
//! One datagram ([`DGRAM_FRAME_REPORT`](super::registry::DGRAM_FRAME_REPORT)) holds entries as
//! tagged fields, the tag being the entry's kind. A frame's facts become known one after the
//! other, so each kind has its own entry, and every datagram repeats the newest [`REPEATS`] of
//! each. A reader takes each entry once, skips a kind it does not know, and ignores bytes past
//! the end of an entry it does.
//!
//! Times are microseconds of the client's monotonic clock. All ones means "not measured",
//! `None` here; a value too large for its field is not measured either.

use super::field::*;
use super::registry::DGRAM_FRAME_REPORT;
use crate::error::{PunktfunkError, Result};

/// How many entries of each kind one datagram repeats.
pub const REPEATS: usize = 3;
/// Most entries a reader takes from one datagram; one with more is refused.
pub const ENTRIES_MAX: usize = 16;

const KIND_FRAME: u64 = 1;
const KIND_HANDED: u64 = 2;
const KIND_PICTURE: u64 = 3;
const KIND_TRAIN: u64 = 4;

/// One fact, or one group of facts, about one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// How a frame of the first video stream arrived.
    Frame(Arrival),
    /// When a frame's last bytes went to the decoder.
    HandedToDecoder(FrameTime),
    /// When the decoder gave the frame's picture back.
    PictureOut(FrameTime),
    /// How one packet train of the session's opening arrived; [`Arrival::index`] is the train's.
    Train(Arrival),
}

/// A frame's packets as the client's socket reads returned them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Arrival {
    pub index: u32,
    /// When the first read holding a packet of the frame returned.
    pub first_read_us: Option<u64>,
    /// From there to the return of the last such read.
    pub span_us: Option<u32>,
    /// Bytes that came after the first read: UDP payload, headers and parity included. The
    /// first read's own bytes have no time.
    pub later_bytes: Option<u32>,
    /// The longest time between two reads of the frame; not measured when it had one read.
    pub longest_gap_us: Option<u32>,
    /// Packets received, each once, parity included and resends left out.
    pub packets: Option<u16>,
    /// Those of them among the last quarter of the packets the host sent for the frame.
    pub last_quarter: Option<u16>,
}

/// A moment in one frame's life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameTime {
    pub index: u32,
    pub at_us: Option<u64>,
}

/// Append the low `N` bytes of `v`, or all ones when `v` is `None` or does not fit.
pub(crate) fn put<const N: usize>(out: &mut Vec<u8>, v: Option<impl Into<u64>>) {
    let none = u64::MAX >> (64 - 8 * N);
    let v = v.map(Into::into).filter(|&v| v < none).unwrap_or(none);
    out.extend_from_slice(&v.to_le_bytes()[..N]);
}

/// The integer in the first `N` bytes of `v`, which moves past them.
pub(crate) fn front<const N: usize>(v: &mut &[u8]) -> Result<u64> {
    let short = PunktfunkError::InvalidArg("short report entry");
    let (n, rest) = v.split_first_chunk::<N>().ok_or(short)?;
    *v = rest;
    uint(n)
}

/// [`front`] as a measured value; `None` for all ones.
pub(crate) fn take<const N: usize, T: TryFrom<u64>>(v: &mut &[u8]) -> Result<Option<T>> {
    let n = front::<N>(v)?;
    let measured = n != u64::MAX >> (64 - 8 * N);
    Ok(T::try_from(n).ok().filter(|_| measured))
}

impl Arrival {
    /// 23 bytes: `index u32 ‖ first_read u48 ‖ span u24 ‖ later_bytes u24 ‖ longest_gap u24 ‖
    /// packets u16 ‖ last_quarter u16`.
    pub(crate) fn value(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(23);
        b.extend_from_slice(&self.index.to_le_bytes());
        put::<6>(&mut b, self.first_read_us);
        put::<3>(&mut b, self.span_us);
        put::<3>(&mut b, self.later_bytes);
        put::<3>(&mut b, self.longest_gap_us);
        put::<2>(&mut b, self.packets);
        put::<2>(&mut b, self.last_quarter);
        b
    }

    pub(crate) fn from_value(mut v: &[u8]) -> Result<Arrival> {
        let v = &mut v;
        Ok(Arrival {
            index: front::<4>(v)? as u32,
            first_read_us: take::<6, _>(v)?,
            span_us: take::<3, _>(v)?,
            later_bytes: take::<3, _>(v)?,
            longest_gap_us: take::<3, _>(v)?,
            packets: take::<2, _>(v)?,
            last_quarter: take::<2, _>(v)?,
        })
    }
}

impl FrameTime {
    /// 10 bytes: `index u32 ‖ at u48`.
    pub(crate) fn value(&self) -> Vec<u8> {
        let mut b = self.index.to_le_bytes().to_vec();
        put::<6>(&mut b, self.at_us);
        b
    }

    pub(crate) fn from_value(mut v: &[u8]) -> Result<FrameTime> {
        let v = &mut v;
        Ok(FrameTime {
            index: front::<4>(v)? as u32,
            at_us: take::<6, _>(v)?,
        })
    }
}

/// `entries` as one datagram, its kind included.
pub fn encode(entries: &[Entry]) -> Vec<u8> {
    let body = entries.iter().fold(Fields::new(), |f, e| match e {
        Entry::Frame(a) => f.bytes(KIND_FRAME, &a.value()),
        Entry::HandedToDecoder(t) => f.bytes(KIND_HANDED, &t.value()),
        Entry::PictureOut(t) => f.bytes(KIND_PICTURE, &t.value()),
        Entry::Train(a) => f.bytes(KIND_TRAIN, &a.value()),
    });
    super::dgram::encode(DGRAM_FRAME_REPORT, &body.into_body())
}

/// The entries of a report datagram's payload, in the order written.
pub fn decode(payload: &[u8]) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut r = FieldReader::new(payload);
    while let Some((kind, v)) = r.next_field()? {
        let entry = match kind {
            KIND_FRAME => Entry::Frame(Arrival::from_value(v)?),
            KIND_HANDED => Entry::HandedToDecoder(FrameTime::from_value(v)?),
            KIND_PICTURE => Entry::PictureOut(FrameTime::from_value(v)?),
            KIND_TRAIN => Entry::Train(Arrival::from_value(v)?),
            _ => continue,
        };
        push_bounded(&mut entries, entry, ENTRIES_MAX)?;
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::super::dgram::{self, Dgram};
    use super::*;
    use proptest::prelude::*;

    const FULL: Arrival = Arrival {
        index: 0xFFFF_FFFF,
        first_read_us: Some(3_600_000_000),
        span_us: Some(4_170),
        later_bytes: Some(180_000),
        longest_gap_us: Some(0),
        packets: Some(151),
        last_quarter: Some(0),
    };

    fn every_kind() -> Vec<Entry> {
        let unmeasured = Arrival {
            index: 7,
            ..Arrival::default()
        };
        let time = |at_us| FrameTime { index: 9, at_us };
        vec![
            Entry::Frame(FULL),
            Entry::Frame(unmeasured),
            Entry::HandedToDecoder(time(Some(0))),
            Entry::HandedToDecoder(time(None)),
            Entry::PictureOut(time(Some(1 << 40))),
            Entry::PictureOut(time(None)),
            Entry::Train(FULL),
            Entry::Train(unmeasured),
        ]
    }

    fn read(datagram: &[u8]) -> Option<Vec<Entry>> {
        match dgram::decode(datagram)? {
            Dgram::FrameReport(p) => decode(p).ok(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn every_kind_round_trips_measured_or_not() {
        let all = every_kind();
        assert_eq!(read(&encode(&all)), Some(all));
        assert_eq!(read(&encode(&[])), Some(vec![]));
        // Kind, then tag and length before each entry's value.
        assert_eq!(encode(&[Entry::Frame(FULL)]).len(), 1 + 2 + 23);
        assert_eq!(encode(&every_kind()[2..3]).len(), 1 + 2 + 10);
    }

    #[test]
    fn a_value_past_its_field_is_not_measured() {
        let e = |span_us, first_read_us| {
            Entry::Frame(Arrival {
                span_us,
                first_read_us,
                ..FULL
            })
        };
        let last = e(Some(0xFF_FFFE), Some((1 << 48) - 2));
        assert_eq!(read(&encode(&[last])), Some(vec![last]));
        let past = e(Some(0xFF_FFFF), Some(1 << 48));
        assert_eq!(read(&encode(&[past])), Some(vec![e(None, None)]));
    }

    #[test]
    fn a_reader_skips_what_a_newer_client_adds() {
        let mut longer = FULL.value();
        longer.extend([1, 2, 3]);
        let body = Fields::new()
            .bytes(900, b"a kind this build does not know")
            .bytes(KIND_FRAME, &longer)
            .into_body();
        assert_eq!(decode(&body).unwrap(), [Entry::Frame(FULL)]);
    }

    #[test]
    fn a_cut_or_overfull_report_is_refused() {
        let whole = encode(&every_kind());
        let mut read_whole = 0;
        for cut in 1..whole.len() {
            // A cut between two entries is a shorter report.
            if let Some(entries) = read(&whole[..cut]) {
                assert_eq!(entries, every_kind()[..entries.len()]);
                read_whole += 1;
            }
        }
        assert_eq!(read_whole, every_kind().len());
        let many = vec![Entry::Frame(FULL); ENTRIES_MAX + 1];
        assert_eq!(read(&encode(&many)), None);
        assert_eq!(read(&encode(&many[1..])).unwrap().len(), ENTRIES_MAX);
        let short = Fields::new().bytes(KIND_HANDED, &[1, 2, 3]).into_body();
        assert!(decode(&short).is_err());
    }

    proptest! {
        #[test]
        fn any_bytes_decode_or_are_refused(b in proptest::collection::vec(any::<u8>(), 0..96)) {
            let _ = decode(&b);
        }
    }
}
