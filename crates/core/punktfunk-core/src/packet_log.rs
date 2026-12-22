//! A per-packet timing log, for measuring a link offline.
//!
//! `PUNKTFUNK_PACKET_LOG=<directory>` turns it on. Each [`Session`](crate::session::Session)
//! then writes `<side>-<unix-ms>-<pid>-<n>.pfpl` there: a 64-byte header and 32-byte
//! little-endian records, one per media packet and one per frame. The host stamps a packet
//! before the send call that carried it; the client when the socket read that returned it came
//! back. Every stamp is [`now_monotonic_ns`]. The layout is a file format: `layout_is_pinned`
//! holds each offset, and a change takes a new [`VERSION`].
//!
//! A thread of its own writes the file. A media thread only queues a record, and drops it when
//! the queue is full; the writer then notes how many are missing.

use crate::config::Role;
use crate::packet::{
    decode_v2_header, PacketHeader, FLAG_PROBE, FLAG_SOF, V2_CLEAR_LEN, V2_HEADER_LEN,
};
use crate::stats::now_monotonic_ns;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

const VERSION: u16 = 1;
const HEADER_LEN: usize = 64;
const RECORD_LEN: usize = 32;
type Record = [u8; RECORD_LEN];

const KIND_PACKET: u8 = 0;
const KIND_FRAME_SENT: u8 = 1;
const KIND_FRAME_RECEIVED: u8 = 2;
const KIND_NOTE: u8 = 3;

/// Bit 0 of every packet's and frame's flags: speed-test filler.
const PROBE: u8 = 1;
const PACKET_PARITY: u8 = 1 << 1;
const PACKET_REFUSED: u8 = 1 << 2;
const PACKET_IGNORED: u8 = 1 << 3;
const SENT_KEYFRAME: u8 = 1 << 1;
const SENT_STREAMED: u8 = 1 << 2;
const RECEIVED_COMPLETE: u8 = 1 << 1;
const RECEIVED_PARITY_USED: u8 = 1 << 2;
const RECEIVED_GIVEN_UP: u8 = 1 << 3;

/// Records queued for the writer: over 100 ms of disk stall at a million packets a second.
const QUEUE: usize = 128 * 1024;
/// The writer polls: a record queued for a sleeping thread would cost the media thread a wake.
const POLL: Duration = Duration::from_millis(2);
const FILE_BUF: usize = 1024 * 1024;

/// The directory `PUNKTFUNK_PACKET_LOG` names; `None` when it is unset or empty.
pub(crate) fn dir() -> Option<PathBuf> {
    std::env::var_os("PUNKTFUNK_PACKET_LOG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// When a socket read returned, and the wrapping number of that read. `ns` 0 = not stamped.
#[derive(Clone, Copy, Default)]
pub(crate) struct ReadStamp {
    ns: u64,
    number: u16,
}

impl ReadStamp {
    /// The read after `self`, returning now.
    pub(crate) fn next(self) -> ReadStamp {
        ReadStamp {
            ns: now_monotonic_ns(),
            number: self.number.wrapping_add(1),
        }
    }

    pub(crate) fn is_set(self) -> bool {
        self.ns != 0
    }
}

fn put<const N: usize>(out: &mut [u8], at: usize, field: [u8; N]) {
    out[at..at + N].copy_from_slice(&field);
}

fn saturate(n: u64) -> u32 {
    n.min(u64::from(u32::MAX)) as u32
}

fn probe_bit(user_flags: u32) -> u8 {
    if user_flags & u32::from(FLAG_PROBE) != 0 {
        PROBE
    } else {
        0
    }
}

/// The fields every record but a note starts with.
fn record(kind: u8, flags: u8, stream: u8, frame_index: u32, t_ns: u64) -> Record {
    let mut r = [0; RECORD_LEN];
    r[0] = kind;
    r[1] = flags;
    r[2] = stream;
    put(&mut r, 4, frame_index.to_le_bytes());
    put(&mut r, 8, t_ns.to_le_bytes());
    r
}

/// One media packet. `batch` numbers the send call or socket read `t_ns` belongs to.
fn packet_record(
    (hdr, stream): &(PacketHeader, u8),
    outcome: u8,
    t_ns: u64,
    dt_ns: u64,
    wire_bytes: usize,
    batch: u16,
) -> Record {
    let parity = if hdr.shard_index >= hdr.data_shards {
        PACKET_PARITY
    } else {
        0
    };
    let flags = probe_bit(hdr.user_flags) | parity | outcome;
    let mut r = record(KIND_PACKET, flags, *stream, hdr.frame_index, t_ns);
    put(&mut r, 16, saturate(dt_ns).to_le_bytes());
    put(&mut r, 20, hdr.block_index.to_le_bytes());
    put(&mut r, 22, hdr.shard_index.to_le_bytes());
    put(&mut r, 24, (wire_bytes as u16).to_le_bytes());
    put(&mut r, 26, batch.to_le_bytes());
    put(&mut r, 28, hdr.data_shards.to_le_bytes());
    put(&mut r, 30, hdr.recovery_shards.to_le_bytes());
    r
}

/// A frame the reassembler finished or gave up on.
pub(crate) struct FrameReceived {
    pub(crate) user_flags: u32,
    pub(crate) stream: u8,
    pub(crate) frame_index: u32,
    pub(crate) complete: bool,
    pub(crate) parity_used: bool,
    /// 0 when no packet that arrived told the frame's size.
    pub(crate) frame_bytes: usize,
    pub(crate) data_shards: usize,
    pub(crate) recovery_shards: usize,
}

impl FrameReceived {
    fn record(&self, t_ns: u64) -> Record {
        let mut flags = probe_bit(self.user_flags);
        flags |= if self.complete {
            RECEIVED_COMPLETE
        } else {
            RECEIVED_GIVEN_UP
        };
        if self.complete && self.parity_used {
            flags |= RECEIVED_PARITY_USED;
        }
        let (kind, stream) = (KIND_FRAME_RECEIVED, self.stream);
        let mut r = record(kind, flags, stream, self.frame_index, t_ns);
        let u16_of = |n: usize| n.min(usize::from(u16::MAX)) as u16;
        put(&mut r, 16, (self.frame_bytes as u32).to_le_bytes());
        put(&mut r, 20, u16_of(self.data_shards).to_le_bytes());
        put(&mut r, 22, u16_of(self.recovery_shards).to_le_bytes());
        r
    }
}

/// `count` records are missing here: the queue was full.
fn note_record(count: u32, t_ns: u64) -> Record {
    let mut r = [0; RECORD_LEN];
    r[0] = KIND_NOTE;
    put(&mut r, 4, count.to_le_bytes());
    put(&mut r, 8, t_ns.to_le_bytes());
    r
}

fn file_header(role: Role, unix_ns: u64, monotonic_ns: u64) -> [u8; HEADER_LEN] {
    let mut h = [0; HEADER_LEN];
    put(&mut h, 0, *b"PFPKTLOG");
    put(&mut h, 8, VERSION.to_le_bytes());
    h[10] = u8::from(role == Role::Client);
    put(&mut h, 12, (RECORD_LEN as u32).to_le_bytes());
    put(&mut h, 16, unix_ns.to_le_bytes());
    put(&mut h, 24, monotonic_ns.to_le_bytes());
    put(&mut h, 32, std::process::id().to_le_bytes());
    h
}

/// One open log file and the thread that writes it. The last drop waits until every queued
/// record is on disk.
pub(crate) struct LogFile {
    queue: Option<SyncSender<Record>>,
    missing: Arc<AtomicU32>,
    writer: Option<std::thread::JoinHandle<()>>,
}

impl LogFile {
    fn open(dir: &Path, role: Role) -> std::io::Result<LogFile> {
        static OPENED: AtomicU32 = AtomicU32::new(0);
        let side = match role {
            Role::Host => "host",
            Role::Client => "client",
        };
        let unix_ns = crate::quic::wall_clock_ns();
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!(
            "{side}-{}-{}-{}.pfpl",
            unix_ns / 1_000_000,
            std::process::id(),
            OPENED.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = std::io::BufWriter::with_capacity(FILE_BUF, std::fs::File::create(&path)?);
        file.write_all(&file_header(role, unix_ns, now_monotonic_ns()))?;
        let (queue, records) = sync_channel(QUEUE);
        let missing = Arc::new(AtomicU32::new(0));
        let writer = std::thread::Builder::new()
            .name("punktfunk-pktlog".into())
            .spawn({
                let missing = missing.clone();
                move || {
                    if let Err(e) = write_records(&records, file, &missing) {
                        tracing::warn!(error = %e, "packet log write");
                    }
                }
            })?;
        tracing::info!(path = %path.display(), "packet log open");
        Ok(LogFile {
            queue: Some(queue),
            missing,
            writer: Some(writer),
        })
    }

    fn write(&self, record: Record) {
        let queued = self.queue.as_ref().map(|q| q.try_send(record));
        if !matches!(queued, Some(Ok(()))) {
            self.missing.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) fn frame_received(&self, frame: &FrameReceived) {
        self.write(frame.record(now_monotonic_ns()));
    }
}

impl Drop for LogFile {
    fn drop(&mut self) {
        drop(self.queue.take());
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

/// Writes queued records until the queue closes, and a note once it has caught up after a loss.
fn write_records(
    records: &Receiver<Record>,
    mut out: impl Write,
    missing: &AtomicU32,
) -> std::io::Result<()> {
    loop {
        let empty = match records.try_recv() {
            Ok(r) => {
                out.write_all(&r)?;
                continue;
            }
            Err(e) => e,
        };
        let count = missing.swap(0, Ordering::Relaxed);
        if count > 0 {
            out.write_all(&note_record(count, now_monotonic_ns()))?;
        }
        if empty == TryRecvError::Disconnected {
            return out.flush();
        }
        std::thread::sleep(POLL);
    }
}

/// A packet's header and stream, from its bytes with the header readable.
fn header_of(packet: &[u8]) -> Option<(PacketHeader, u8)> {
    let body_len = packet.len().checked_sub(V2_HEADER_LEN)?;
    decode_v2_header(packet, body_len, 0, &mut None).map(|(hdr, _, stream)| (hdr, stream))
}

/// A session's log: the file, and what the session knows before a record can be written.
pub(crate) struct SessionLog {
    file: Arc<LogFile>,
    /// Client: the last read this log stamped itself ([`Self::stamp`]).
    read: ReadStamp,
    /// Host. A cell: a send call has the session borrowed.
    sending: RefCell<Sending>,
}

#[derive(Default)]
struct Sending {
    /// The packets staged since the frame in hand began, by packet number without a gap. A
    /// sealed packet hides its header, so its record starts from here.
    staged: VecDeque<(PacketHeader, u8)>,
    /// Packet number of `staged`'s front.
    first_seq: u64,
    calls: u16,
    taken_up_ns: u64,
    streamed: bool,
    frame_bytes: usize,
    pace_kbps: u32,
    bitrate_kbps: u32,
    /// The frame's record, and the number of the packet that must leave first.
    sealed: Option<(u64, Record)>,
}

impl SessionLog {
    pub(crate) fn open(dir: &Path, role: Role) -> std::io::Result<SessionLog> {
        Ok(SessionLog {
            file: Arc::new(LogFile::open(dir, role)?),
            read: ReadStamp::default(),
            sending: RefCell::default(),
        })
    }

    pub(crate) fn file(&self) -> Arc<LogFile> {
        self.file.clone()
    }

    /// Host: the send path took a frame up. A frame whose last packet never reached a send
    /// call gets its record here.
    pub(crate) fn frame_begins(&self, streamed: bool) {
        let mut s = self.sending.borrow_mut();
        if let Some((_, record)) = s.sealed.take() {
            self.file.write(record);
        }
        s.staged.clear();
        s.taken_up_ns = now_monotonic_ns();
        s.streamed = streamed;
        s.frame_bytes = 0;
    }

    /// Host: `n` more bytes of the frame in hand.
    pub(crate) fn frame_grows(&self, n: usize) {
        self.sending.borrow_mut().frame_bytes += n;
    }

    /// Host: the rates in force, for the frame records from now on.
    pub(crate) fn set_rates(&self, pace_kbps: u32, bitrate_kbps: u32) {
        let mut s = self.sending.borrow_mut();
        (s.pace_kbps, s.bitrate_kbps) = (pace_kbps, bitrate_kbps);
    }

    /// Host: packet `seq` is staged as `plaintext`, not yet sealed.
    pub(crate) fn staged(&self, seq: u64, plaintext: &[u8]) {
        let mut s = self.sending.borrow_mut();
        if s.staged.is_empty() {
            s.first_seq = seq;
        }
        s.staged.push_back(header_of(plaintext).unwrap_or_default());
    }

    /// Host: the last packet of the frame in hand is staged.
    pub(crate) fn frame_sealed(&self, fec_percent: u8) {
        let mut s = self.sending.borrow_mut();
        let Some((hdr, stream)) = s.staged.back().copied() else {
            return;
        };
        let probe = probe_bit(hdr.user_flags);
        let mut flags = probe;
        if hdr.user_flags & u32::from(FLAG_SOF) != 0 {
            flags |= SENT_KEYFRAME;
        }
        if s.streamed {
            flags |= SENT_STREAMED;
        }
        let (kind, index) = (KIND_FRAME_SENT, hdr.frame_index);
        let mut r = record(kind, flags, stream, index, s.taken_up_ns);
        r[3] = fec_percent;
        put(&mut r, 16, (s.frame_bytes as u32).to_le_bytes());
        // Filler leaves on the speed test's own clock, not the pacer's.
        let pace_kbps = if probe == 0 { s.pace_kbps } else { 0 };
        put(&mut r, 20, pace_kbps.to_le_bytes());
        put(&mut r, 24, s.bitrate_kbps.to_le_bytes());
        let last_seq = s.first_seq + s.staged.len() as u64 - 1;
        s.sealed = Some((last_seq, r));
    }

    /// Host: one send call took `packets`, starting at `t_ns`, and the transport accepted
    /// `accepted` of them. It reports a count, so the refused ones are marked from the end.
    pub(crate) fn sent(&self, packets: &[&[u8]], t_ns: u64, accepted: usize) {
        if packets.is_empty() {
            return;
        }
        let dt_ns = now_monotonic_ns().saturating_sub(t_ns);
        let s = &mut *self.sending.borrow_mut();
        s.calls = s.calls.wrapping_add(1);
        for (i, p) in packets.iter().enumerate() {
            let at = p.get(1..V2_CLEAR_LEN).map(|low| {
                let low = u32::from_le_bytes(low.try_into().expect("four bytes"));
                low.wrapping_sub(s.first_seq as u32) as usize
            });
            let Some((at, hdr)) = at.and_then(|at| Some((at, s.staged.get(at)?))) else {
                self.file.missing.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            let outcome = if i < accepted { 0 } else { PACKET_REFUSED };
            let r = packet_record(hdr, outcome, t_ns, dt_ns, p.len(), s.calls);
            self.file.write(r);
            let seq = s.first_seq + at as u64;
            if let Some((_, frame)) = s.sealed.take_if(|(last, _)| *last == seq) {
                self.file.write(frame);
            }
        }
    }

    /// Client: `read`, or a stamp taken now when the transport did not stamp its read.
    pub(crate) fn stamp(&mut self, read: ReadStamp) -> ReadStamp {
        if read.is_set() {
            return read;
        }
        self.read = self.read.next();
        self.read
    }

    /// Client: the record of a packet of `wire_bytes` from `read`, its header now readable in
    /// `packet`. [`Self::received`] writes it.
    pub(crate) fn arrival(
        &self,
        packet: &[u8],
        read: ReadStamp,
        wire_bytes: usize,
    ) -> Option<Record> {
        let hdr = header_of(packet)?;
        let dt_ns = now_monotonic_ns().saturating_sub(read.ns);
        let (t_ns, batch) = (read.ns, read.number);
        Some(packet_record(&hdr, 0, t_ns, dt_ns, wire_bytes, batch))
    }

    /// Client: write an [`Self::arrival`]; `ignored` when the reassembler had no use for it.
    pub(crate) fn received(&self, mut arrival: Record, ignored: bool) {
        if ignored {
            arrival[1] |= PACKET_IGNORED;
        }
        self.file.write(arrival);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, FecConfig, FecScheme};
    use crate::crypto::{MediaKeys, MediaSuite};
    use crate::packet::{V2_STREAM_PROBE, V2_STREAM_VIDEO};
    use crate::session::{MediaV2, Session};
    use crate::transport::{loopback_pair, LoopbackTransport, Transport};
    use std::collections::HashMap;
    use std::sync::Mutex;

    fn u16_at(r: &[u8], at: usize) -> u16 {
        u16::from_le_bytes(r[at..at + 2].try_into().unwrap())
    }
    fn u32_at(r: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(r[at..at + 4].try_into().unwrap())
    }
    fn u64_at(r: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(r[at..at + 8].try_into().unwrap())
    }

    /// A directory of its own under the system's, removed on drop.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> TempDir {
            let dir = format!("pf-packet-log-{name}-{}", std::process::id());
            TempDir(std::env::temp_dir().join(dir))
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The records of the one `side` file in `dir`, its header checked.
    fn read_log(dir: &Path, side: &str) -> Vec<Record> {
        let mut files = std::fs::read_dir(dir)
            .unwrap()
            .map(|f| f.unwrap().path())
            .filter(|p| {
                let name = p.file_name().unwrap().to_str().unwrap();
                name.starts_with(side) && name.ends_with(".pfpl")
            });
        let bytes = std::fs::read(files.next().expect("a log")).unwrap();
        assert!(files.next().is_none(), "one {side} log");
        let (head, records) = bytes.split_at(HEADER_LEN);
        assert_eq!(head[..8], *b"PFPKTLOG");
        assert_eq!((u16_at(head, 8), head[10]), (1, u8::from(side == "client")));
        assert_eq!(u32_at(head, 12), 32);
        assert!(u64_at(head, 16) > 0 && u64_at(head, 24) > 0);
        assert_eq!(records.len() % RECORD_LEN, 0);
        records
            .chunks(RECORD_LEN)
            .map(|r| r.try_into().unwrap())
            .collect()
    }

    fn of_kind(records: &[Record], kind: u8) -> Vec<Record> {
        records.iter().filter(|r| r[0] == kind).copied().collect()
    }

    /// Frame, stream, block and shard of a packet record.
    type Key = (u32, u8, u16, u16);
    fn key(r: &Record) -> Key {
        (u32_at(r, 4), r[2], u16_at(r, 20), u16_at(r, 22))
    }

    /// Packet stamps never go back, and one stamp has one batch number.
    fn assert_stamps(packets: &[Record]) {
        for w in packets.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            assert!(u64_at(a, 8) <= u64_at(b, 8));
            if u16_at(a, 26) == u16_at(b, 26) {
                assert_eq!(u64_at(a, 8), u64_at(b, 8));
            }
        }
        assert!(packets.iter().all(|r| u64_at(r, 8) > 0));
    }

    #[test]
    fn layout_is_pinned() {
        let h = file_header(Role::Client, 0x0102_0304_0506_0708, 0x1112_1314_1516_1718);
        assert_eq!(h[..8], *b"PFPKTLOG");
        assert_eq!(h[8..16], [1, 0, 1, 0, 32, 0, 0, 0]);
        assert_eq!(h[16..24], [8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(h[24..32], [0x18, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11]);
        assert_eq!(h[32..36], std::process::id().to_le_bytes());
        assert_eq!(h[36..], [0; 28]);
        assert_eq!(file_header(Role::Host, 0, 0)[10], 0);

        let hdr = PacketHeader {
            frame_index: 0x0403_0201,
            user_flags: u32::from(FLAG_PROBE),
            block_index: 0x0605,
            shard_index: 0x0807,
            data_shards: 0x0708,
            recovery_shards: 0x0A09,
            ..Default::default()
        };
        let t = 0x1817_1615_1413_1211;
        let r = packet_record(&(hdr, 1), PACKET_REFUSED, t, 0x2423_2221, 0x3231, 0x3433);
        assert_eq!(r[..8], [0, 0b0111, 1, 0, 1, 2, 3, 4]);
        assert_eq!(r[8..16], [0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18]);
        assert_eq!(r[16..24], [0x21, 0x22, 0x23, 0x24, 5, 6, 7, 8]);
        assert_eq!(r[24..], [0x31, 0x32, 0x33, 0x34, 8, 7, 9, 0x0A]);
        let late = packet_record(&(hdr, 1), PACKET_IGNORED, t, u64::MAX, 0, 0);
        assert_eq!((late[1], u32_at(&late, 16)), (0b1011, u32::MAX));

        let frame = FrameReceived {
            user_flags: 0,
            stream: 2,
            frame_index: 0x0403_0201,
            complete: true,
            parity_used: true,
            frame_bytes: 0x2423_2221,
            data_shards: 0x2625,
            recovery_shards: 0x2827,
        };
        let r = frame.record(t);
        assert_eq!(r[..8], [2, 0b0110, 2, 0, 1, 2, 3, 4]);
        assert_eq!(u64_at(&r, 8), t);
        assert_eq!(r[16..24], [0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28]);
        assert_eq!(r[24..], [0; 8]);
        let gone = FrameReceived {
            complete: false,
            ..frame
        };
        assert_eq!(gone.record(t)[1], 0b1000);

        let n = note_record(0x0403_0201, t);
        assert_eq!(n[..8], [3, 0, 0, 0, 1, 2, 3, 4]);
        assert_eq!(u64_at(&n, 8), t);
        assert_eq!(n[16..], [0; 16]);
    }

    /// Records the full queue refused are counted in a note once the writer has caught up.
    #[test]
    fn a_note_counts_the_missing_records() {
        let (tx, rx) = sync_channel(2);
        let missing = AtomicU32::new(5);
        tx.try_send([9; RECORD_LEN]).unwrap();
        drop(tx);
        let mut out = Vec::new();
        write_records(&rx, &mut out, &missing).unwrap();
        assert_eq!(out.len(), 2 * RECORD_LEN);
        assert_eq!(out[..RECORD_LEN], [9; RECORD_LEN]);
        assert_eq!((out[RECORD_LEN], u32_at(&out, RECORD_LEN + 4)), (3, 5));
    }

    /// Each packet handed to the transport: its place and its length.
    type Seen = Arc<Mutex<Vec<(Key, usize)>>>;

    /// The host's end: keeps each packet's place in its frame, and can refuse the last packets
    /// of a call.
    struct Wire {
        inner: LoopbackTransport,
        seen: Seen,
        refuse: Arc<AtomicU32>,
    }

    impl Transport for Wire {
        fn send(&self, p: &[u8]) -> std::io::Result<bool> {
            self.inner.send(p)
        }
        fn send_gso(&self, packets: &[&[u8]]) -> std::io::Result<usize> {
            let refused = self.refuse.load(Ordering::Relaxed) as usize;
            let taken = packets.len().saturating_sub(refused);
            for p in packets {
                let (h, stream) = header_of(p).unwrap();
                let key = (h.frame_index, stream, h.block_index, h.shard_index);
                self.seen.lock().unwrap().push((key, p.len()));
            }
            self.inner.send_batch(&packets[..taken])
        }
        fn recv(&self) -> std::io::Result<Option<Vec<u8>>> {
            self.inner.recv()
        }
    }

    /// A sealed host and client over a loopback that loses every `drop_period`th packet, both
    /// logging to `dir`. The header stays clear, so [`Wire`] can read it.
    fn pair(dir: &Path, drop_period: u32) -> (Session, Session, Seen, Arc<AtomicU32>) {
        let config = |role| Config {
            role,
            fec: FecConfig {
                scheme: FecScheme::Gf16,
                fec_percent: 25,
                max_data_per_block: 64,
            },
            shard_payload: 512,
            max_frame_bytes: 8 * 1024 * 1024,
            loopback_drop_period: 0,
        };
        let media = MediaV2 {
            keys: Some(MediaKeys::derive(&[7; 32], MediaSuite::Aes128Gcm)),
            clear_placement: true,
            ..Default::default()
        };
        let (h, c) = loopback_pair(drop_period, 0);
        let (seen, refuse) = (Arc::default(), Arc::new(AtomicU32::new(0)));
        let wire = Wire {
            inner: h,
            seen: Arc::clone(&seen),
            refuse: refuse.clone(),
        };
        let mut host = Session::new(config(Role::Host), media.clone(), Box::new(wire)).unwrap();
        let mut client = Session::new(config(Role::Client), media, Box::new(c)).unwrap();
        host.open_packet_log(dir);
        client.open_packet_log(dir);
        (host, client, seen, refuse)
    }

    fn poll_all(client: &mut Session) -> Vec<(u32, usize)> {
        let mut got = Vec::new();
        while let Ok(f) = client.poll_frame() {
            got.push((f.frame_index, f.data.len()));
        }
        got
    }

    /// Whole, chunk-pipelined and streamed frames and probe filler, sent and received: each
    /// packet and frame has its one record on both sides, and the two sides agree.
    #[test]
    fn both_logs_hold_every_packet_and_frame() {
        let dir = TempDir::new("round-trip");
        let (mut host, mut client, seen, _) = pair(&dir.0, 0);
        host.note_rates(90_000, 40_000);
        let mut frames = Vec::new();
        for i in 0..48u32 {
            // Up to 401 data shards: past 256 the chunk pipeline seals and sends at once.
            let len = [1, 700, 9_000, 65_000, 205_000][i as usize % 5];
            let data = vec![i as u8; len];
            let pts = u64::from(i + 1) * 1_000_000;
            if i % 4 == 3 {
                let mut au = host.begin_streamed_frame_at(pts, 0, i).unwrap();
                for chunk in data.chunks(40_000) {
                    let wires = host.seal_streamed_chunk(&mut au, chunk, false).unwrap();
                    host.send_sealed(&wires.iter().map(Vec::as_slice).collect::<Vec<_>>())
                        .unwrap();
                }
                let wires = host.seal_streamed_finish(au).unwrap();
                host.send_sealed(&wires.iter().map(Vec::as_slice).collect::<Vec<_>>())
                    .unwrap();
            } else {
                let flags = if i == 0 { u32::from(FLAG_SOF) } else { 0 };
                host.seal_frame_chunks_at(&data, pts, flags, i, &mut |wires, send| {
                    let refs: Vec<&[u8]> = wires.iter().map(Vec::as_slice).collect();
                    refs.chunks(40)
                        .try_for_each(|group| send(group).map(|_| ()))
                })
                .unwrap();
            }
            if i % 6 == 0 {
                host.submit_probe_frame(&[0; 3_000], pts).unwrap();
            }
            frames.push((i, len));
            let got = poll_all(&mut client);
            assert_eq!(got[0], (i, len));
        }
        let received = client.stats().packets_received as usize;
        drop((host, client));

        let (host, client) = (read_log(&dir.0, "host"), read_log(&dir.0, "client"));
        assert!(of_kind(&host, KIND_NOTE).is_empty() && of_kind(&client, KIND_NOTE).is_empty());
        let (sent, got) = (of_kind(&host, KIND_PACKET), of_kind(&client, KIND_PACKET));
        assert_stamps(&sent);
        assert_stamps(&got);
        let bytes = |r: &Record| usize::from(u16_at(r, 24));
        let logged: Vec<_> = sent.iter().map(|r| (key(r), bytes(r))).collect();
        assert_eq!(
            logged,
            *seen.lock().unwrap(),
            "one record a packet, in order"
        );
        assert_eq!(got.len(), received);
        // The same place, geometry and flags on both sides; what the reassembler had no more
        // use for is parity.
        for (s, g) in sent.iter().zip(&got) {
            assert_eq!((key(s), s[24..26].to_vec()), (key(g), g[24..26].to_vec()));
            assert_eq!(s[28..], g[28..]);
            assert_eq!(s[1], g[1] & !PACKET_IGNORED);
            assert_eq!(s[1] & PACKET_PARITY != 0, u16_at(s, 22) >= u16_at(s, 28));
            assert!(g[1] & PACKET_IGNORED == 0 || g[1] & PACKET_PARITY != 0);
        }
        // A packet reaches the client's read after the host's send call began.
        assert!(sent
            .iter()
            .zip(&got)
            .all(|(s, g)| u64_at(s, 8) <= u64_at(g, 8)));

        let sent = of_kind(&host, KIND_FRAME_SENT);
        let (probes, video): (Vec<Record>, Vec<Record>) =
            sent.iter().copied().partition(|r| r[1] & PROBE != 0);
        assert_eq!(probes.len(), 8);
        for r in &probes {
            assert_eq!(
                (r[2], u32_at(r, 16), u32_at(r, 20)),
                (V2_STREAM_PROBE, 3_000, 0)
            );
        }
        assert_eq!(video.len(), frames.len());
        for (r, (i, len)) in video.iter().zip(&frames) {
            assert_eq!((r[2], r[3], u32_at(r, 4)), (V2_STREAM_VIDEO, 25, *i));
            assert_eq!(r[1] & SENT_KEYFRAME != 0, *i == 0);
            assert_eq!(r[1] & SENT_STREAMED != 0, i % 4 == 3);
            assert_eq!(u32_at(r, 16) as usize, *len);
            assert_eq!((u32_at(r, 20), u32_at(r, 24)), (90_000, 40_000));
        }
        // Taken up before its first packet left, and written after its last.
        let mut first = HashMap::new();
        for r in &host {
            let frame = (u32_at(r, 4), r[2]);
            match r[0] {
                KIND_PACKET => {
                    first.entry(frame).or_insert(u64_at(r, 8));
                }
                _ => assert!(u64_at(r, 8) <= first[&frame]),
            }
        }

        let done = of_kind(&client, KIND_FRAME_RECEIVED);
        assert!(done.iter().all(|r| r[1] & !PROBE == RECEIVED_COMPLETE));
        let video: Vec<_> = done
            .iter()
            .filter(|r| r[1] & PROBE == 0)
            .map(|r| (u32_at(r, 4), u32_at(r, 16) as usize))
            .collect();
        assert_eq!(video, frames);
        assert_eq!(done.len(), frames.len() + 8);
        for (r, (_, len)) in done.iter().filter(|r| r[1] & PROBE == 0).zip(&frames) {
            assert_eq!(usize::from(u16_at(r, 20)), len.div_ceil(512));
        }
    }

    /// Loss shows as a repaired frame or a given-up one, a refused packet carries its bit, a
    /// resent packet is logged, and a replayed one is marked ignored.
    #[test]
    fn loss_refusal_and_resend_are_marked() {
        let dir = TempDir::new("loss");
        let (mut host, mut client, seen, refuse) = pair(&dir.0, 0);
        let au = vec![5; 20 * 512]; // one block: 20 data, 5 parity
        host.tap_plaintext(true);
        let send = |host: &mut Session, i: u32, skip: usize| {
            let wires = host
                .seal_frame_at(&au, u64::from(i) * 100_000_000, 0, i)
                .unwrap();
            let refs: Vec<&[u8]> = wires.iter().map(Vec::as_slice).collect();
            host.send_sealed(&refs[skip..]).unwrap();
            wires
        };
        send(&mut host, 0, 2); // repaired
        send(&mut host, 1, 9); // short past parity
        let mut plain = Vec::new();
        host.drain_plaintext(|p| plain.push(p.clone()));
        let resent = host.reseal(&plain[25]).unwrap();
        host.send_sealed(&[&resent]).unwrap();
        refuse.store(3, Ordering::Relaxed);
        let wires = send(&mut host, 2, 0); // its last three refused
        refuse.store(0, Ordering::Relaxed);
        host.send_sealed(&[&wires[0]]).unwrap(); // a replay
        send(&mut host, 3, 0); // 200 ms on: frame 1 ages out
        assert_eq!(poll_all(&mut client).len(), 3);
        drop((host, client));

        let (host, client) = (read_log(&dir.0, "host"), read_log(&dir.0, "client"));
        let sent = of_kind(&host, KIND_PACKET);
        let logged: Vec<_> = sent.iter().map(key).collect();
        let seen: Vec<_> = seen.lock().unwrap().iter().map(|(k, _)| *k).collect();
        assert_eq!(logged, seen);
        let refused: Vec<_> = sent.iter().filter(|r| r[1] & PACKET_REFUSED != 0).collect();
        let shards: Vec<_> = refused
            .iter()
            .map(|r| (u32_at(*r, 4), u16_at(*r, 22)))
            .collect();
        assert_eq!(shards, [(2, 22), (2, 23), (2, 24)]);
        assert_eq!(logged.iter().filter(|k| k.0 == 1).count(), 16 + 1);
        assert_eq!(of_kind(&host, KIND_FRAME_SENT).len(), 4);

        let got = of_kind(&client, KIND_PACKET);
        assert_eq!(got.len(), sent.len() - 3);
        let twice: Vec<_> = got.iter().filter(|r| key(r) == (2, 0, 0, 0)).collect();
        assert_eq!(twice.len(), 2);
        assert_eq!((twice[0][1], twice[1][1]), (0, PACKET_IGNORED));
        let done: Vec<_> = of_kind(&client, KIND_FRAME_RECEIVED)
            .iter()
            .map(|r| (u32_at(r, 4), r[1], u16_at(r, 20), u16_at(r, 22)))
            .collect();
        let repaired = RECEIVED_COMPLETE | RECEIVED_PARITY_USED;
        assert_eq!(
            done,
            [
                (0, repaired, 18, 2),
                (2, RECEIVED_COMPLETE, 20, 0),
                (1, RECEIVED_GIVEN_UP, 11 + 1, 5),
                (3, RECEIVED_COMPLETE, 20, 0),
            ]
        );
    }

    /// Two tests on real UDP sockets, in a process started with the variable set: the socket's
    /// reader stamps every batch, and a whole client session logs what it read.
    #[cfg(feature = "quic")]
    #[test]
    fn the_variable_logs_a_session_on_a_real_socket() {
        let dir = TempDir::new("socket");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "transport::shared::tests::media_and_quic_share_one_socket",
                "client::pump::handshake::tests::a_vr_answer_to_no_offer_leaves_the_session_plain",
            ])
            .env("PUNKTFUNK_PACKET_LOG", &dir.0)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("2 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // One 32 KiB frame of 32 data and 8 parity shards; it completes on any 32 of them.
        let client = read_log(&dir.0, "client");
        let got = of_kind(&client, KIND_PACKET);
        assert_stamps(&got);
        assert!((32..=40).contains(&got.len()), "{} packets", got.len());
        for r in &got {
            assert_eq!((u32_at(r, 4), r[2], u16_at(r, 20)), (0, 0, 0));
            assert_eq!((u16_at(r, 28), u16_at(r, 30)), (32, 8));
        }
        let done = of_kind(&client, KIND_FRAME_RECEIVED);
        assert_eq!(done.len(), 1);
        assert_eq!(
            (done[0][1] & RECEIVED_COMPLETE, u32_at(&done[0], 16)),
            (RECEIVED_COMPLETE, 32 * 1024)
        );
        assert!(of_kind(&client, KIND_NOTE).is_empty());
    }
}
