//! The record of a session: the facts about each frame it sent, and each rate it was given.
//!
//! The host writes it; [`read`] and the printers, [`timeline`], [`csv`] and [`replay`], read it
//! back. The file is a log: an [`Entry`] is appended when the host learns it. A frame's own
//! entries are joined by the frame's index, by the reader.
//!
//! ```text
//! file  = "PFABRREC" ‖ version u16 ‖ started u64 ‖ part u16 ‖ entry…
//! entry = kind u8 ‖ length u16 ‖ time u48 ‖ value, `length` bytes
//! ```
//!
//! Every integer is little-endian. `started` is the session's start in unix milliseconds, `part`
//! counts the session's files from 0, and a time is microseconds since the start on the host's
//! monotonic clock. A reader skips a kind it does not know and ignores bytes past the end of a
//! value it does. All ones in a measured field means "not measured", `None` here.
//!
//! A record holds timings, sizes, counts and quantizers: no address, no name of a host or a
//! device, no title.

use super::frame_rule::{self, Stage, Why};
use crate::error::{PunktfunkError, Result};
use crate::quic::v2::report::{front, put, take, Arrival, FrameTime};
use crate::transport::LinkFacts;

mod print;
mod replay;
pub use print::{csv, timeline};
#[cfg(test)]
pub(crate) use replay::decisions;
pub use replay::replay;

const MAGIC: [u8; 8] = *b"PFABRREC";
/// Every older version reads the same: its config ends earlier, and it never sets the flag bits
/// of the newer fields in a sent frame.
const VERSION: u16 = 3;
/// Bytes of a file before its first entry.
pub const HEADER_LEN: usize = 20;
/// Bytes of an entry before its value.
const ENTRY_HEAD: usize = 9;

const KIND_CONFIG: u8 = 1;
const KIND_SENT: u8 = 2;
const KIND_ARRIVAL: u8 = 3;
const KIND_HANDED: u8 = 4;
const KIND_PICTURE: u8 = 5;
const KIND_RATE: u8 = 6;
const KIND_NOTE: u8 = 7;
const KIND_DECISION: u8 = 8;
const KIND_TRAIN: u8 = 9;
const KIND_TRAIN_ARRIVAL: u8 = 10;

const NOTE_MISSING: u8 = 1;
const NOTE_END: u8 = 2;

const SENT_KEY: u8 = 1;
const SENT_REPEAT: u8 = 1 << 1;
const SENT_QUEUED: u8 = 1 << 2;
/// The value holds [`Sent::encode_stay_us`].
const SENT_STAY: u8 = 1 << 3;
/// The value holds [`Sent::qp`].
const SENT_QP: u8 = 1 << 4;

/// Most runs one frame keeps.
pub const RUNS_MAX: usize = 16;

/// One line of the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// What the session runs. The first entry of a file, and again when any of it changes.
    Config(Config),
    /// A frame left the host. The entry's time is the end of the frame's last run.
    Sent(Sent),
    /// The three facts the client reports, as it sent them. Their times are of its own clock.
    Arrival(Arrival),
    HandedToDecoder(FrameTime),
    PictureOut(FrameTime),
    /// The opening train left, before the first frame, and how it arrived. Its index and its
    /// packets are not a frame's.
    Train(Sent),
    TrainArrival(Arrival),
    /// The session was given a rate.
    Rate {
        kbps: u32,
        by: AskedBy,
    },
    /// What the rule decided. Written when a part of it that is told changes.
    Decision(Decision),
    /// This many facts are missing here: the writer was behind.
    Missing(u32),
    /// The session ended. A file without it was cut off, or the next part goes on.
    End,
}

/// What a session runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub width: u16,
    pub height: u16,
    /// The refresh rate in millihertz.
    pub refresh_mhz: u32,
    pub codec: String,
    /// Empty until the first encoder opened.
    pub encoder: String,
    /// The client's operating system, by its lowercase id. Empty when the client did not say.
    pub client_os: String,
    pub client_link: LinkFacts,
    pub host_link: LinkFacts,
    /// How far the client says its read stamps may be off.
    pub stamp_error_us: Option<u32>,
    pub control: Control,
    /// The host's number for the address the session goes to: two sessions with one number share
    /// a path. This and the rates below are `None` in a file of a host that did not write them.
    pub path: Option<u16>,
    /// The most this mode can use.
    pub upper_kbps: Option<u32>,
    /// The rate the session opened at. A fixed rate opens at itself.
    pub opening_kbps: Option<u32>,
    /// The least the codec needs of this mode. `None` for one that takes any rate.
    pub lower_kbps: Option<u32>,
}

/// Who controls a session's rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Control {
    /// The client's controller asks and the host answers.
    #[default]
    ClientAsks = 0,
    Fixed = 1,
    /// The host's rule decides.
    HostDecides = 2,
}

/// Who asked for a rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AskedBy {
    /// The client's controller.
    Client = 0,
    /// The host itself: the opening rate, or what its encoder made of a rate.
    Host = 1,
    /// The host, dividing one path between sessions.
    Share = 2,
    /// The user, on a session with a fixed rate.
    Fixed = 3,
}

/// The host's facts about one frame that left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sent {
    pub index: u32,
    pub key: bool,
    /// The frame shows the same picture as the one before it.
    pub repeat: bool,
    /// The frame was ready while the host still sent the one before it.
    pub queued: bool,
    /// Packets handed to the socket, parity included.
    pub packets: u32,
    /// Those of them the socket did not take.
    pub refused: u32,
    /// Parity packets per hundred data packets.
    pub parity_pct: u8,
    /// `0` for a frame sent as fast as the socket takes it.
    pub pace_kbps: u32,
    pub target_kbps: u32,
    /// From the frame's hand-over to the encoder, or from the last frame's way out where that is
    /// later, until its last byte came out.
    pub encode_us: Option<u32>,
    /// From the hand-over, for a frame the encoder took while it still held the one before.
    pub encode_stay_us: Option<u32>,
    /// From the capture until that hand-over.
    pub encode_wait_us: Option<u32>,
    /// The frame's average quantizer in the codec's own scale. `None` for a repeat and for an
    /// encoder that reports none. `SENT_QP` alone says whether it is there: 255 is a real
    /// AV1 value.
    pub qp: Option<u8>,
    pub runs: Runs,
}

impl Sent {
    /// Bytes on the wire: UDP payload, headers and parity included, as the client counts them.
    pub fn bytes(&self) -> u64 {
        self.runs.iter().map(|r| u64::from(r.bytes)).sum()
    }
}

/// The rule's [`Decision`](frame_rule::Decision) in whole numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    /// Bytes per frame the smallest stage passes, and those the encoder is asked for.
    pub budget: u32,
    pub target: u32,
    /// The budget as a rate.
    pub rate_kbps: u32,
    /// Pace of the next frame. `None` while the link has no cost.
    pub pace_kbps: Option<u32>,
    /// Pace over the known speed, in hundredths.
    pub factor_pct: u16,
    /// The link's cost, picoseconds per byte.
    pub cost_ps: Option<u32>,
    pub stage: Stage,
    pub why: Why,
    /// Video waits for the opening train's report.
    pub hold_video: bool,
}

impl From<&frame_rule::Decision> for Decision {
    fn from(d: &frame_rule::Decision) -> Decision {
        Decision {
            budget: d.budget.round() as u32,
            target: d.target.round() as u32,
            rate_kbps: (d.rate_bps / 1e3).round() as u32,
            pace_kbps: d.pace.map(|pace| (pace * 8e3).round() as u32),
            factor_pct: (d.factor * 100.0).round() as u16,
            cost_ps: d.cost.map(|cost| (cost * 1e6).round() as u32),
            stage: d.stage,
            why: d.why,
            hold_video: d.hold_video,
        }
    }
}

/// Which decisions a record keeps: one with another target, stage, reason or hold than the one
/// before it, and each at trouble.
#[derive(Default)]
pub struct Told(Option<(u32, Stage, Why, bool)>);

impl Told {
    pub fn take(&mut self, decision: &frame_rule::Decision) -> Option<Decision> {
        let d = Decision::from(decision);
        let tells = Some((d.target, d.stage, d.why, d.hold_video));
        (std::mem::replace(&mut self.0, tells) != tells || decision.trouble).then_some(d)
    }
}

/// The names behind a decision's two numbers, each at its own.
const STAGES: [Stage; 5] = [
    Stage::Link,
    Stage::Encoder,
    Stage::Decoder,
    Stage::Mode,
    Stage::Fixed,
];
const WHYS: [Why; 9] = [
    Why::NoReports,
    Why::LinkTooSlow,
    Why::HostLate,
    Why::LinkBehind,
    Why::LinkLoss,
    Why::EncoderSlow,
    Why::DecoderSlow,
    Why::Bound,
    Why::PictureNeedsNoMore,
];

/// Bytes the host sent without a pause of its own: the pacer's waits are part of a run, an
/// encoder's pause between slices and a stall of the host end it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Run {
    /// From the start of the frame's first run.
    pub start_us: u32,
    pub bytes: u32,
    /// How long the socket was fed with them: the bytes at the frame's pace, or for a frame
    /// without one the time of the send calls. A short run takes 0.
    pub fed_us: u32,
}

/// One frame's runs, in order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Runs {
    list: [Run; RUNS_MAX],
    len: usize,
}

impl std::ops::Deref for Runs {
    type Target = [Run];
    fn deref(&self) -> &[Run] {
        &self.list[..self.len]
    }
}

impl Runs {
    /// Adds the bytes of one send call of a frame paced at `pace_kbps`, 0 for none, with the
    /// call's start and end counted from the frame's first. A call that does not go on with the
    /// run before it begins a new one. Past [`RUNS_MAX`] the last run takes everything.
    pub fn add(
        &mut self,
        goes_on: bool,
        (start_us, end_us): (u32, u32),
        bytes: u32,
        pace_kbps: u32,
    ) {
        if self.len == 0 || (!goes_on && self.len < RUNS_MAX) {
            self.list[self.len].start_us = start_us;
            self.len += 1;
        }
        let run = &mut self.list[self.len - 1];
        run.bytes = run.bytes.saturating_add(bytes);
        run.fed_us = match u64::from(pace_kbps) {
            0 => end_us.saturating_sub(run.start_us),
            pace => u32::try_from(u64::from(run.bytes) * 8_000 / pace).unwrap_or(u32::MAX),
        };
    }

    /// The end of the last run, from the start of the first.
    pub fn end_us(&self) -> u32 {
        self.last().map_or(0, |r| r.start_us + r.fed_us)
    }
}

/// `v` as an `N`-byte count, or the largest one that is not "not measured".
fn put_count<const N: usize>(out: &mut Vec<u8>, v: u32) {
    let most = (u64::MAX >> (64 - 8 * N)) - 1;
    put::<N>(out, Some(u64::from(v).min(most)));
}

/// The first 255 bytes of `s`, after their number.
fn put_str(out: &mut Vec<u8>, s: &str) {
    let b = &s.as_bytes()[..s.len().min(255)];
    out.push(b.len() as u8);
    out.extend_from_slice(b);
}

fn front_str(v: &mut &[u8]) -> Result<String> {
    let len = front::<1>(v)? as usize;
    let (s, rest) = v
        .split_at_checked(len)
        .ok_or(PunktfunkError::InvalidArg("short record text"))?;
    *v = rest;
    Ok(String::from_utf8_lossy(s).into_owned())
}

impl Config {
    fn put(&self, out: &mut Vec<u8>) {
        out.extend(self.width.to_le_bytes());
        out.extend(self.height.to_le_bytes());
        out.extend(self.refresh_mhz.to_le_bytes());
        for link in [self.client_link, self.host_link] {
            out.push(link.kind);
            out.extend(link.mbps.to_le_bytes());
        }
        put::<4>(out, self.stamp_error_us);
        out.push(self.control as u8);
        for s in [&self.codec, &self.encoder, &self.client_os] {
            put_str(out, s);
        }
        put::<2>(out, self.path);
        put::<4>(out, self.upper_kbps);
        put::<4>(out, self.opening_kbps);
        put::<4>(out, self.lower_kbps);
    }

    /// A value that ends after the names comes from a host without the last four.
    fn from_value(v: &mut &[u8]) -> Result<Config> {
        let link = |v: &mut &[u8]| -> Result<LinkFacts> {
            Ok(LinkFacts {
                kind: front::<1>(v)? as u8,
                mbps: front::<4>(v)? as u32,
            })
        };
        Ok(Config {
            width: front::<2>(v)? as u16,
            height: front::<2>(v)? as u16,
            refresh_mhz: front::<4>(v)? as u32,
            client_link: link(v)?,
            host_link: link(v)?,
            stamp_error_us: take::<4, _>(v)?,
            control: match front::<1>(v)? {
                0 => Control::ClientAsks,
                1 => Control::Fixed,
                2 => Control::HostDecides,
                _ => return Err(PunktfunkError::InvalidArg("unknown rate control")),
            },
            codec: front_str(v)?,
            encoder: front_str(v)?,
            client_os: front_str(v)?,
            path: if v.is_empty() { None } else { take::<2, _>(v)? },
            upper_kbps: if v.is_empty() { None } else { take::<4, _>(v)? },
            opening_kbps: if v.is_empty() { None } else { take::<4, _>(v)? },
            lower_kbps: if v.is_empty() { None } else { take::<4, _>(v)? },
        })
    }
}

impl Sent {
    /// 24 bytes: `index u32 ‖ flags u8 ‖ packets u16 ‖ refused u16 ‖ parity u8 ‖ pace u32 ‖
    /// target u32 ‖ encode u24 ‖ wait u24`, 3 more with [`SENT_STAY`]: `stay u24`, 1 more with
    /// [`SENT_QP`]: `qp u8`, then 9 a run: `start u24 ‖ bytes u24 ‖ fed u24`.
    fn put(&self, out: &mut Vec<u8>) {
        out.extend(self.index.to_le_bytes());
        let flag = |on: bool, bit: u8| if on { bit } else { 0 };
        out.push(
            flag(self.key, SENT_KEY)
                | flag(self.repeat, SENT_REPEAT)
                | flag(self.queued, SENT_QUEUED)
                | flag(self.encode_stay_us.is_some(), SENT_STAY)
                | flag(self.qp.is_some(), SENT_QP),
        );
        put_count::<2>(out, self.packets);
        put_count::<2>(out, self.refused);
        out.push(self.parity_pct);
        out.extend(self.pace_kbps.to_le_bytes());
        out.extend(self.target_kbps.to_le_bytes());
        put::<3>(out, self.encode_us);
        put::<3>(out, self.encode_wait_us);
        if self.encode_stay_us.is_some() {
            put::<3>(out, self.encode_stay_us);
        }
        out.extend(self.qp);
        for run in self.runs.iter() {
            for n in [run.start_us, run.bytes, run.fed_us] {
                put_count::<3>(out, n);
            }
        }
    }

    fn from_value(v: &mut &[u8]) -> Result<Sent> {
        let index = front::<4>(v)? as u32;
        let flags = front::<1>(v)? as u8;
        let mut sent = Sent {
            index,
            key: flags & SENT_KEY != 0,
            repeat: flags & SENT_REPEAT != 0,
            queued: flags & SENT_QUEUED != 0,
            packets: front::<2>(v)? as u32,
            refused: front::<2>(v)? as u32,
            parity_pct: front::<1>(v)? as u8,
            pace_kbps: front::<4>(v)? as u32,
            target_kbps: front::<4>(v)? as u32,
            encode_us: take::<3, _>(v)?,
            encode_wait_us: take::<3, _>(v)?,
            encode_stay_us: match flags & SENT_STAY {
                0 => None,
                _ => take::<3, _>(v)?,
            },
            qp: match flags & SENT_QP {
                0 => None,
                _ => Some(front::<1>(v)? as u8),
            },
            runs: Runs::default(),
        };
        while !v.is_empty() && sent.runs.len < RUNS_MAX {
            sent.runs.list[sent.runs.len] = Run {
                start_us: front::<3>(v)? as u32,
                bytes: front::<3>(v)? as u32,
                fed_us: front::<3>(v)? as u32,
            };
            sent.runs.len += 1;
        }
        Ok(sent)
    }
}

impl Decision {
    /// 25 bytes: `budget u32 ‖ target u32 ‖ rate u32 ‖ pace u32 ‖ factor u16 ‖ cost u32 ‖ stage u8 ‖
    /// why u8 ‖ hold u8`.
    fn put(&self, out: &mut Vec<u8>) {
        for n in [self.budget, self.target, self.rate_kbps] {
            out.extend(n.to_le_bytes());
        }
        put::<4>(out, self.pace_kbps);
        out.extend(self.factor_pct.to_le_bytes());
        put::<4>(out, self.cost_ps);
        out.extend([self.stage as u8, self.why as u8, self.hold_video.into()]);
    }

    /// `None` for a stage or a reason this build does not know.
    fn from_value(v: &mut &[u8]) -> Result<Option<Decision>> {
        let numbers = Decision {
            budget: front::<4>(v)? as u32,
            target: front::<4>(v)? as u32,
            rate_kbps: front::<4>(v)? as u32,
            pace_kbps: take::<4, _>(v)?,
            factor_pct: front::<2>(v)? as u16,
            cost_ps: take::<4, _>(v)?,
            stage: Stage::Link,
            why: Why::Bound,
            hold_video: false,
        };
        let stage = STAGES.get(front::<1>(v)? as usize);
        let why = WHYS.get(front::<1>(v)? as usize);
        let hold_video = front::<1>(v)? != 0;
        Ok(stage.zip(why).map(|(&stage, &why)| Decision {
            stage,
            why,
            hold_video,
            ..numbers
        }))
    }
}

impl Entry {
    /// Appends the entry, learned `at_us` microseconds into the session.
    pub fn encode(&self, at_us: u64, out: &mut Vec<u8>) {
        let head = out.len();
        out.extend([0; ENTRY_HEAD]);
        let kind = match self {
            Entry::Config(c) => {
                c.put(out);
                KIND_CONFIG
            }
            Entry::Sent(s) => {
                s.put(out);
                KIND_SENT
            }
            Entry::Train(s) => {
                s.put(out);
                KIND_TRAIN
            }
            Entry::Arrival(a) => {
                out.extend(a.value());
                KIND_ARRIVAL
            }
            Entry::TrainArrival(a) => {
                out.extend(a.value());
                KIND_TRAIN_ARRIVAL
            }
            Entry::HandedToDecoder(t) => {
                out.extend(t.value());
                KIND_HANDED
            }
            Entry::PictureOut(t) => {
                out.extend(t.value());
                KIND_PICTURE
            }
            Entry::Rate { kbps, by } => {
                out.extend(kbps.to_le_bytes());
                out.push(*by as u8);
                KIND_RATE
            }
            Entry::Decision(d) => {
                d.put(out);
                KIND_DECISION
            }
            Entry::Missing(n) => {
                out.push(NOTE_MISSING);
                out.extend(n.to_le_bytes());
                KIND_NOTE
            }
            Entry::End => {
                out.push(NOTE_END);
                KIND_NOTE
            }
        };
        let len = (out.len() - head - ENTRY_HEAD) as u16;
        out[head] = kind;
        out[head + 1..head + 3].copy_from_slice(&len.to_le_bytes());
        out[head + 3..head + 9].copy_from_slice(&at_us.to_le_bytes()[..6]);
    }

    /// `None` for a kind, or a name inside one, that this build does not know.
    fn decode(kind: u8, mut v: &[u8]) -> Result<Option<Entry>> {
        let v = &mut v;
        Ok(Some(match kind {
            KIND_CONFIG => Entry::Config(Config::from_value(v)?),
            KIND_SENT => Entry::Sent(Sent::from_value(v)?),
            KIND_TRAIN => Entry::Train(Sent::from_value(v)?),
            KIND_ARRIVAL => Entry::Arrival(Arrival::from_value(v)?),
            KIND_TRAIN_ARRIVAL => Entry::TrainArrival(Arrival::from_value(v)?),
            KIND_HANDED => Entry::HandedToDecoder(FrameTime::from_value(v)?),
            KIND_PICTURE => Entry::PictureOut(FrameTime::from_value(v)?),
            KIND_RATE => Entry::Rate {
                kbps: front::<4>(v)? as u32,
                by: match front::<1>(v)? {
                    0 => AskedBy::Client,
                    1 => AskedBy::Host,
                    2 => AskedBy::Share,
                    3 => AskedBy::Fixed,
                    _ => return Ok(None),
                },
            },
            KIND_DECISION => match Decision::from_value(v)? {
                Some(d) => Entry::Decision(d),
                None => return Ok(None),
            },
            KIND_NOTE => match front::<1>(v)? as u8 {
                NOTE_MISSING => Entry::Missing(front::<4>(v)? as u32),
                NOTE_END => Entry::End,
                _ => return Ok(None),
            },
            _ => return Ok(None),
        }))
    }
}

/// The start of a session's file number `part`.
pub fn header(started_unix_ms: u64, part: u16) -> [u8; HEADER_LEN] {
    let mut h = [0; HEADER_LEN];
    h[..8].copy_from_slice(&MAGIC);
    h[8..10].copy_from_slice(&VERSION.to_le_bytes());
    h[10..18].copy_from_slice(&started_unix_ms.to_le_bytes());
    h[18..].copy_from_slice(&part.to_le_bytes());
    h
}

/// `file` in at most `max` bytes, still readable alone: its header, the config and the rate in
/// force at the cut, and every entry after it. One that fits stays whole.
pub fn newest(file: &[u8], max: usize) -> Vec<u8> {
    if file.len() <= max || file.len() < HEADER_LEN {
        return file.to_vec();
    }
    let (mut at, mut config, mut rate) = (HEADER_LEN, 0..0, 0..0);
    while HEADER_LEN + config.len() + rate.len() + file.len() - at > max {
        let Some(head) = file.get(at..at + ENTRY_HEAD) else {
            break;
        };
        let end = at + ENTRY_HEAD + usize::from(u16::from_le_bytes([head[1], head[2]]));
        if end > file.len() {
            break;
        }
        match head[0] {
            KIND_CONFIG => config = at..end,
            KIND_RATE => rate = at..end,
            _ => {}
        }
        at = end;
    }
    [&file[..HEADER_LEN], &file[config], &file[rate], &file[at..]].concat()
}

/// One file, read back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub started_unix_ms: u64,
    pub part: u16,
    /// Each entry after its time in microseconds.
    pub entries: Vec<(u64, Entry)>,
    /// Entries this build cannot read.
    pub skipped: usize,
    /// The byte where the file breaks off inside an entry.
    pub cut_at: Option<usize>,
}

/// Reads a record. One that breaks off gives what it holds.
pub fn read(file: &[u8]) -> Result<Record> {
    let mut v = file
        .strip_prefix(&MAGIC)
        .ok_or(PunktfunkError::InvalidArg("not a session record"))?;
    let version = front::<2>(&mut v)?;
    if !(1..=u64::from(VERSION)).contains(&version) {
        return Err(PunktfunkError::InvalidArg(
            "a session record of another version",
        ));
    }
    let mut record = Record {
        started_unix_ms: front::<8>(&mut v)?,
        part: front::<2>(&mut v)? as u16,
        entries: Vec::new(),
        skipped: 0,
        cut_at: None,
    };
    while !v.is_empty() {
        let at = file.len() - v.len();
        let value = v.split_at_checked(ENTRY_HEAD).and_then(|(head, rest)| {
            let len = usize::from(u16::from_le_bytes([head[1], head[2]]));
            Some((head, rest.split_at_checked(len)?))
        });
        let Some((head, (value, rest))) = value else {
            record.cut_at = Some(at);
            break;
        };
        v = rest;
        match Entry::decode(head[0], value) {
            Ok(Some(entry)) => record.entries.push((front::<6>(&mut &head[3..])?, entry)),
            Ok(None) | Err(_) => record.skipped += 1,
        }
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(calls: &[(u32, u32, u32)]) -> Runs {
        let mut runs = Runs::default();
        for &(start, end, bytes) in calls {
            runs.add(false, (start, end), bytes, 0);
        }
        runs
    }

    pub(super) const DECISION: Decision = Decision {
        budget: 150_000,
        target: 140_000,
        rate_kbps: 72_000,
        pace_kbps: None,
        factor_pct: 125,
        cost_ps: Some(77_000),
        stage: Stage::Decoder,
        why: Why::PictureNeedsNoMore,
        hold_video: true,
    };

    pub(super) fn every_kind() -> Vec<(u64, Entry)> {
        let config = Config {
            width: 2560,
            height: 1440,
            refresh_mhz: 59_940,
            codec: "hevc".into(),
            encoder: "nvenc".into(),
            client_os: "android".into(),
            client_link: LinkFacts { kind: 2, mbps: 866 },
            host_link: LinkFacts {
                kind: 1,
                mbps: 2_500,
            },
            stamp_error_us: Some(384),
            control: Control::ClientAsks,
            path: Some(2),
            upper_kbps: Some(290_000),
            opening_kbps: Some(20_000),
            lower_kbps: Some(62_000),
        };
        let sent = Sent {
            index: u32::MAX,
            key: true,
            repeat: false,
            queued: true,
            packets: 171,
            refused: 2,
            parity_pct: 10,
            pace_kbps: 900_000,
            target_kbps: 20_000,
            encode_us: Some(4_100),
            encode_stay_us: Some(21_300),
            encode_wait_us: None,
            qp: Some(u8::MAX),
            runs: runs(&[(0, 40, 80_000), (900, 940, 80_000)]),
        };
        let arrival = Arrival {
            index: u32::MAX,
            first_read_us: Some(7_000_000),
            span_us: Some(4_170),
            later_bytes: Some(150_000),
            longest_gap_us: Some(900),
            packets: Some(169),
            last_quarter: Some(43),
        };
        let at = |at_us| FrameTime {
            index: u32::MAX,
            at_us,
        };
        vec![
            (0, Entry::Config(config)),
            (0, Entry::Config(Config::default())),
            (
                1,
                Entry::Rate {
                    kbps: 20_000,
                    by: AskedBy::Client,
                },
            ),
            (2_000, Entry::Sent(sent)),
            (2_100, Entry::Sent(Sent::default())),
            (9_000, Entry::Arrival(arrival)),
            (9_000, Entry::HandedToDecoder(at(Some(7_004_300)))),
            (12_000, Entry::PictureOut(at(None))),
            (12_000, Entry::Train(sent)),
            (12_000, Entry::TrainArrival(arrival)),
            (12_001, Entry::Missing(7)),
            (12_002, Entry::Decision(DECISION)),
            ((1 << 48) - 1, Entry::End),
        ]
    }

    pub(super) fn file(entries: &[(u64, Entry)]) -> Vec<u8> {
        let mut out = header(1_766_470_000_000, 3).to_vec();
        for (at, entry) in entries {
            entry.encode(*at, &mut out);
        }
        out
    }

    #[test]
    fn every_entry_kind_round_trips() {
        let all = every_kind();
        let record = read(&file(&all)).unwrap();
        assert_eq!(
            (record.started_unix_ms, record.part),
            (1_766_470_000_000, 3)
        );
        assert_eq!(record.entries, all);
        assert_eq!((record.skipped, record.cut_at), (0, None));
        assert!(read(b"PFPKTLOG").is_err());
        let mut newer = file(&[]);
        newer[8] = 4;
        assert!(read(&newer).is_err());
    }

    /// A cut file reads alone: it opens with the config and the rate in force, and goes on whole.
    #[test]
    fn the_newest_part_of_a_file_reads_alone() {
        let config = |width| {
            Entry::Config(Config {
                width,
                ..Config::default()
            })
        };
        let rate = Entry::Rate {
            kbps: 9_000,
            by: AskedBy::Host,
        };
        let mut all = vec![(0, config(1)), (1, rate.clone()), (2, config(2))];
        all.extend((3..200).map(|at| (at, Entry::Missing(at as u32))));
        let whole = file(&all);
        let cut = newest(&whole, 500);
        assert!((480..=500).contains(&cut.len()), "{}", cut.len());
        let record = read(&cut).unwrap();
        assert_eq!(
            (record.started_unix_ms, record.part),
            (1_766_470_000_000, 3)
        );
        assert_eq!(record.entries[..2], [(2, config(2)), (1, rate)]);
        assert_eq!(
            record.entries[2..],
            all[all.len() + 2 - record.entries.len()..]
        );
        assert_eq!((record.skipped, record.cut_at), (0, None));
        assert_eq!(newest(&whole, whole.len()), whole);
        // A file cut off inside an entry, and one that is no record, end the walk.
        newest(&whole[..whole.len() - 3], 60);
        newest(&[7; 64], 30);
    }

    /// The bytes of a sent frame as versions 1 and 2 wrote them: neither has [`SENT_QP`], and
    /// version 1 has no [`SENT_STAY`].
    #[test]
    fn a_file_of_an_older_version_reads() {
        let head = |flags| [7, 0, 0, 0, flags, 171, 0, 2, 0, 10];
        let rates = [160, 187, 13, 0, 32, 78, 0, 0];
        let (encode, wait, stay) = ([4, 16, 0], [255; 3], [52, 83, 0]);
        let run = [0, 0, 0, 128, 56, 1, 40, 0, 0];
        let v1 = [&head(1)[..], &rates, &encode, &wait, &run].concat();
        let v2 = [&head(9)[..], &rates, &encode, &wait, &stay, &run].concat();
        for (version, value, encode_stay_us) in [(1, v1, None), (2, v2, Some(21_300))] {
            let mut f = file(&[]);
            assert_eq!(f[8..10], [3, 0]);
            f[8] = version;
            f.extend([KIND_SENT, value.len() as u8, 0, 5, 0, 0, 0, 0, 0]);
            f.extend(value);
            let sent = Sent {
                index: 7,
                key: true,
                packets: 171,
                refused: 2,
                parity_pct: 10,
                pace_kbps: 900_000,
                target_kbps: 20_000,
                encode_us: Some(4_100),
                encode_stay_us,
                runs: runs(&[(0, 40, 80_000)]),
                ..Sent::default()
            };
            assert_eq!(read(&f).unwrap().entries, [(5, Entry::Sent(sent))]);
        }
    }

    /// A frame with its report at one run, as a client on a clean link leaves it.
    #[test]
    fn a_frame_takes_113_bytes() {
        let mut out = Vec::new();
        for (_, entry) in every_kind() {
            match entry {
                Entry::Sent(s) if s.runs.is_empty() => {
                    let runs = runs(&[(0, 40, 80_000)]);
                    let qp = Some(14);
                    Entry::Sent(Sent { qp, runs, ..s }).encode(1, &mut out);
                }
                Entry::Arrival(_) | Entry::HandedToDecoder(_) | Entry::PictureOut(_) => {
                    entry.encode(1, &mut out)
                }
                _ => {}
            }
        }
        assert_eq!(out.len(), 113);
    }

    #[test]
    fn a_reader_skips_what_it_does_not_know() {
        let mut f = file(&every_kind()[..1]);
        f.extend([200, 3, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3]);
        // A note, a requester and a control of a newer build.
        f.extend([KIND_NOTE, 1, 0, 0, 0, 0, 0, 0, 0, 99]);
        f.extend([KIND_RATE, 5, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 99]);
        // A value longer than this build writes it.
        f.extend([KIND_NOTE, 3, 0, 5, 0, 0, 0, 0, 0, NOTE_END, 1, 2]);
        let record = read(&f).unwrap();
        assert_eq!(record.skipped, 3);
        assert_eq!(record.entries.len(), 2);
        assert_eq!(record.entries[1], (5, Entry::End));
    }

    /// A config entry that ends after its names, as version 1 files began with, and one that ends
    /// before the least rate.
    #[test]
    fn a_file_without_the_later_config_fields_reads() {
        for (missing, later) in [(14, [None; 3]), (4, [Some(2), Some(290_000), Some(20_000)])] {
            let mut f = file(&every_kind()[..1]);
            f.truncate(f.len() - missing);
            let left = (f.len() - HEADER_LEN - ENTRY_HEAD) as u16;
            f[HEADER_LEN + 1..HEADER_LEN + 3].copy_from_slice(&left.to_le_bytes());
            let record = read(&f).unwrap();
            let Entry::Config(config) = &record.entries[0].1 else {
                unreachable!()
            };
            assert_eq!((record.skipped, record.cut_at), (0, None));
            assert_eq!(config.client_os, "android");
            let path = config.path.map(u32::from);
            assert_eq!([path, config.upper_kbps, config.opening_kbps], later);
            assert_eq!(config.lower_kbps, None);
        }
    }

    /// The numbers in a file are the places of the rule's own names.
    #[test]
    fn a_decisions_names_keep_their_numbers() {
        assert!((0..).zip(STAGES).all(|(n, stage)| stage as u8 == n));
        assert!((0..).zip(WHYS).all(|(n, why)| why as u8 == n));
        let mut f = file(&[(0, Entry::Decision(DECISION))]);
        let why = f.len() - 2;
        f[why] = 200;
        assert_eq!(read(&f).unwrap().skipped, 1);
    }

    #[test]
    fn a_file_that_breaks_off_gives_what_it_holds() {
        let all = every_kind();
        let whole = file(&all);
        let ends: Vec<usize> = (0..=all.len()).map(|n| file(&all[..n]).len()).collect();
        for cut in HEADER_LEN..=whole.len() {
            let record = read(&whole[..cut]).unwrap();
            let held = ends.iter().filter(|&&e| e <= cut).count() - 1;
            assert_eq!(record.entries, all[..held]);
            let inside = (ends[held] != cut).then_some(ends[held]);
            assert_eq!(record.cut_at, inside);
        }
        assert!(read(&whole[..HEADER_LEN - 1]).is_err());
    }

    #[test]
    fn a_run_takes_its_calls_and_the_last_takes_the_rest() {
        let run = |start_us, bytes, fed_us| Run {
            start_us,
            bytes,
            fed_us,
        };
        let mut r = runs(&[(0, 40, 64)]);
        r.add(true, (45, 80), 64, 0);
        r.add(false, (100, 130), 32, 0);
        assert_eq!(r[..], [run(0, 128, 80), run(100, 32, 30)]);
        // 80 Mbit/s are 10 bytes per microsecond, whenever the calls were.
        let mut r = Runs::default();
        r.add(true, (0, 5), 5_000, 80_000);
        r.add(true, (500, 503), 5_000, 80_000);
        assert_eq!(r[..], [run(0, 10_000, 1_000)]);
        let calls: Vec<_> = (0..20).map(|i| (i * 1_000, i * 1_000 + 10, 1)).collect();
        let r = runs(&calls);
        assert_eq!(r.len(), RUNS_MAX);
        assert_eq!(r[RUNS_MAX - 1], run(15_000, 5, 4_010));
        assert_eq!(r.end_us(), 19_010);
    }
}
