//! Session lifecycle and the two hot-path state machines.
//!
//! - **Host** ([`Session::submit_frame`]): encoded access unit → FEC + packetize →
//!   seal under the exporter's media keys → transport send.
//! - **Client** ([`Session::poll_frame`]): transport recv → open → reorder + FEC recover +
//!   reassemble → whole access unit.
//!
//! Input rides the QUIC connection, not this plane.

use crate::config::{Config, Role};
use crate::crypto::{MediaKeys, SessionCrypto};
use crate::error::{PunktfunkError, Result};
use crate::fec::{coder_for, ErasureCoder};
use crate::packet::{
    encode_v2, PacketHeader, Packetizer, Reassembler, ReassemblerLimits, StreamedAu, V2Stamp,
    MAX_DATAGRAM_BYTES,
};
use crate::packet_log::{ReadStamp, SessionLog};
use crate::stats::{Stats, StatsCounters};
use crate::transport::Transport;

/// One contiguous piece of an access unit under [`Session::set_deliver_frame_parts`].
/// Handed up while the rest is still on the wire so a `PARTIAL_FRAME` decoder can start
/// ahead of the last packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePart {
    /// Byte offset of `data` in the AU. The reassembler emits parts in order, but a
    /// memory-pressure or jump-to-live drop can skip entries: treat a mismatch (or a
    /// non-`first` part with no AU open) as the AU lost — flush the decoder, wait for `first`.
    pub offset: u32,
    /// First part of this AU. A `first` for a new `frame_index` while an AU is still open
    /// means that AU died (aged out or cleared) — flush the decoder; no abort part is sent.
    pub first: bool,
    /// Final part: the whole AU is in ([`Frame::complete`] is set on this part only).
    pub last: bool,
}

/// A reassembled, FEC-recovered access unit, ready to hand to the platform decoder.
pub struct Frame {
    /// The AU's bytes, in the memory the session assembles in ([`crate::au`]).
    pub data: crate::au::AuBuf,
    pub frame_index: u32,
    pub pts_ns: u64,
    pub flags: u32,
    /// Config generation the host stamped (`punktfunk/2`): the `StreamConfig` this frame
    /// decodes under.
    pub epoch: u8,
    /// The video stream it rode ([`crate::packet::screen_stream`]): 0 for the first screen.
    /// Epochs count per stream.
    pub stream: u8,
    /// `false` when the frame aged out of the loss window with shards missing and the
    /// session opted in ([`Session::set_deliver_partial_frames`]). Only chunk-aligned AUs
    /// ([`crate::packet::USER_FLAG_CHUNK_ALIGNED`]); missing ranges are zero-filled in place.
    pub complete: bool,
    /// `Some` = one piece of an AU under slice-progressive delivery ([`FramePart`]); `data`
    /// is only that piece. `None` = a whole AU, or an aged-out chunk-aligned partial
    /// (`complete` distinguishes).
    pub part: Option<FramePart>,
    /// Unix-epoch ns (CLOCK_REALTIME, same basis as `pts_ns` and the skew handshake) when
    /// this AU finished reassembly. Stamped by [`Session::poll_frame`]; the reassembler
    /// leaves 0 (it has no clock). Do not stamp at the pre-decode pull — that folds queue
    /// wait into apparent network latency.
    pub received_ns: u64,
    /// `Some` on the first frame handed out under a format other than the one before it: build
    /// the decoder for this format before decoding this frame. Set by
    /// [`NativeClient::next_frame`](crate::client::NativeClient::next_frame), only under
    /// [`FEATURE_FORMAT_EPOCH`](crate::quic::v2::registry::FEATURE_FORMAT_EPOCH), and always
    /// on [`NativeClient::next_screen_frame`](crate::client::NativeClient::next_screen_frame).
    pub new_format: Option<crate::quic::VideoFormat>,
}

/// What a session takes beyond [`Config`] ([`Session::new`]). `Default` is unsealed with capture
/// times from 0, for a loopback.
#[derive(Clone, Debug, Default)]
pub struct MediaV2 {
    /// The host instant, Unix ns, that capture time 0 stands for. Both ends learn it in the
    /// handshake; the wire carries microseconds after it.
    pub clock_origin_ns: u64,
    /// Sealing keys from the connection's exporter. `None` on a carrier that already
    /// encrypts (WebTransport).
    pub keys: Option<MediaKeys>,
    /// Host: the session clock video pts leave in. Its origin is `clock_origin_ns`. `None`
    /// on a receiver, and on a sender whose pts are already wire time.
    pub clock: Option<std::sync::Arc<crate::quic::v2::clock::SessionClock>>,
    /// Sealed packets carry the whole header in the clear, so a receiver opens each shard
    /// straight into its frame ([`FEATURE_CLEAR_PLACEMENT`](crate::quic::v2::registry::FEATURE_CLEAR_PLACEMENT)).
    pub clear_placement: bool,
}

/// One end of a stream. Built for a single [`Role`]; the other role's methods return
/// [`PunktfunkError::InvalidArg`].
///
/// Receive-side anti-replay: each opened datagram's AEAD-authenticated sequence is
/// filtered by [`ReplayWindow`]. Reordering inside the window is accepted; a captured
/// sealed datagram is not. Video also dedups per-frame in the reassembler.
pub struct Session {
    config: Config,
    /// The header fields every packet carries; `seq` is filled per packet.
    stamp: V2Stamp,
    /// Host: the session clock video pts leave in. `None` when pts are already wire time.
    clock: Option<std::sync::Arc<crate::quic::v2::clock::SessionClock>>,
    /// `Arc` so the parity lane can share it; one frame at a time uses it.
    coder: std::sync::Arc<dyn ErasureCoder>,
    /// `Arc` so the second seal lane can share the cipher; uncontended otherwise.
    crypto: Option<std::sync::Arc<SessionCrypto>>,
    /// Receive-side anti-replay over the peer's authenticated sequence. `Some` exactly when
    /// `crypto` is: an unsealed packet's number is not authenticated.
    replay: Option<ReplayWindow>,
    /// Client: the newest `punktfunk/2` epoch a delivered frame carried ([`Session::set_epoch`]).
    newest_epoch: Option<u8>,
    transport: Box<dyn Transport>,
    packetizer: Packetizer,
    reassembler: Reassembler,
    stats: StatsCounters,
    /// Monotonic wire sequence, also the AEAD nonce counter.
    next_seq: u64,
    /// Client: the received batch being consumed, decrypted in place datagram by datagram
    /// across [`poll_frame`](Self::poll_frame) calls from byte `recv_off`.
    recv_cur: Option<crate::transport::RecvBatch>,
    recv_off: usize,
    /// Client: the last read [`Self::stamp_batch`] stamped.
    read: ReadStamp,
    /// Host send pool. `seal_frame` seals in place here; the caller sends then returns the
    /// buffers via [`reclaim_wires`](Self::reclaim_wires). Each buffer keeps its capacity; the
    /// count follows the frame, so the lane split takes exactly the frame's back half.
    wire_pool: Vec<Vec<u8>>,
    /// Receive-path stage timing (`PUNKTFUNK_PERF`); [`take_pump_perf`](Self::take_pump_perf)
    /// reads and resets. `None` when off — the hot path then pays one branch per stage.
    perf: Option<PumpPerf>,
    /// Send-path stage timing (`PUNKTFUNK_PERF`); [`take_seal_perf`](Self::take_seal_perf)
    /// reads and resets. Same arming and branch-cost contract as `perf`.
    seal_perf: Option<SealPerf>,
    /// Second seal lane, spawned by the first frame that crosses
    /// [`seal::TWO_LANE_MIN_PACKETS`] or the first pipelined one. Host only — client sessions
    /// never seal frames.
    seal_lane: Option<SealLane>,
    /// Parity worker of the chunk pipeline, spawned with the seal lane by the first
    /// pipelined frame. Host only.
    parity_lane: Option<ParityLane>,
    /// Two-lane sealing enabled (default). `PUNKTFUNK_SEAL_LANES=1` forces single-lane.
    seal_two_lane: bool,
    /// Reused Vecs for the lane hand-off. The worker's half round-trips here, so
    /// steady-state two-lane frames move `n/2` headers with no allocation.
    lane_scratch: Vec<Vec<u8>>,
    /// Copies of each packet's plaintext as it is staged, for [`Self::reseal`]. `None` off.
    plain_tap: Option<PlainTap>,
    /// `PUNKTFUNK_PACKET_LOG`; `None` off.
    log: Option<SessionLog>,
}

/// Staged plaintext since the last [`Session::drain_plaintext`]; buffers are reused.
#[derive(Default)]
struct PlainTap {
    wires: Vec<Vec<u8>>,
    used: usize,
}

impl PlainTap {
    fn copy(&mut self, wire: &[u8]) {
        if self.used == self.wires.len() {
            self.wires.push(Vec::new());
        }
        let slot = &mut self.wires[self.used];
        slot.clear();
        slot.extend_from_slice(wire);
        self.used += 1;
    }
}

/// The synthetic source's access unit: `idx` as `u32` LE, then byte `i` is `idx + i`
/// (wrapping). Under four bytes it is all zeros. The probe byte-checks it.
pub fn test_frame(idx: u32, len: usize) -> Vec<u8> {
    let mut d = vec![0u8; len];
    if len >= 4 {
        d[0..4].copy_from_slice(&idx.to_le_bytes());
    }
    for (i, b) in d.iter_mut().enumerate().skip(4) {
        *b = (idx as u8).wrapping_add(i as u8);
    }
    d
}

/// Stamp [`Frame::received_ns`] as the frame leaves [`Session::poll_frame`]. Completed
/// frames return as the last shard lands, so this is reassembly completion. CLOCK_REALTIME
/// to match `pts_ns` and the skew handshake — not monotonic; the math is cross-machine.
fn stamp_received(mut f: Frame) -> Frame {
    f.received_ns = crate::quic::wall_clock_ns();
    f
}

/// Write one packet's plaintext at its final wire offset: `header ‖ body`, the packet number
/// inside the header. A sealed wire ends in TAG_LEN zeros for the tag.
fn stage_wire(
    wire: &mut Vec<u8>,
    stamp: &V2Stamp,
    clock: Option<&crate::quic::v2::clock::SessionClock>,
    seq: u64,
    sealed: bool,
    hdr: &PacketHeader,
    body: &[u8],
) {
    wire.clear();
    let pts_ns = clock.map_or(hdr.pts_ns, |c| c.video_to_wire(hdr.pts_ns));
    let hdr = PacketHeader { pts_ns, ..*hdr };
    wire.extend_from_slice(&encode_v2(&hdr, &V2Stamp { seq, ..*stamp }));
    wire.extend_from_slice(body);
    if sealed {
        wire.resize(wire.len() + crate::crypto::TAG_LEN, 0);
    }
}

/// The one call into the transport for media. The packet log, when on, times it.
fn send_logged(
    transport: &dyn Transport,
    log: Option<&SessionLog>,
    packets: &[&[u8]],
) -> std::io::Result<usize> {
    let Some(log) = log else {
        return transport.send_gso(packets);
    };
    let t_ns = crate::stats::now_monotonic_ns();
    let sent = transport.send_gso(packets);
    log.sent(packets, t_ns, sent.as_ref().map_or(0, |n| *n));
    sent
}

mod perf;
mod replay;
mod seal;

pub use perf::{PumpPerf, SealPerf};

use perf::TimedCoder;
use replay::ReplayWindow;
use seal::{
    hand_chunk, parity_beside, seal_staged, seal_wire_slice, ParityLane, SealLane,
    SEAL_CHUNK_SHARDS,
};
pub use seal::{set_lane_boost, SealSink, SendFn};

/// Batches [`Session::flush_backlog`] discards at most: a line-rate sender cannot pin it.
const FLUSH_BATCHES: usize = 128 * 1024;

/// Packets of a session's opening train ([`Session::submit_train`]): enough to show a slow
/// link's rate, few enough to cost a fast one a round trip at most.
const TRAIN_PACKETS: usize = 32;

/// How a received packet was opened.
enum Opened {
    /// In place in the received buffer: the packet is this range of it.
    InPlace(std::ops::Range<usize>),
    /// Straight into its frame's slot: a shard of this many bytes.
    Placed(usize),
}

impl Session {
    /// [`crate::packet::encode_v2`] headers both ways, sealed under `media.keys` when it has
    /// them.
    pub fn new(config: Config, media: MediaV2, transport: Box<dyn Transport>) -> Result<Session> {
        config.validate()?;
        let coder = coder_for(config.fec.scheme).into();
        let crypto = media.keys.as_ref().map(|keys| {
            std::sync::Arc::new(SessionCrypto::media(
                keys,
                config.role,
                media.clear_placement,
            ))
        });
        let replay = crypto.is_some().then(ReplayWindow::new);
        let packetizer = Packetizer::new(&config);
        let reassembler = Reassembler::new(
            ReassemblerLimits::from_config(&config),
            media.clock_origin_ns,
        );
        let mut session = Session {
            stamp: V2Stamp {
                seq: 0,
                epoch: 0,
                stream: 0,
                clock_origin_ns: media.clock_origin_ns,
                max_data_per_block: config.fec.max_data_per_block,
            },
            clock: media.clock,
            coder,
            crypto,
            replay,
            newest_epoch: None,
            transport,
            packetizer,
            reassembler,
            stats: StatsCounters::default(),
            next_seq: 0,
            recv_cur: None,
            recv_off: 0,
            read: ReadStamp::default(),
            wire_pool: Vec::new(),
            // Read once at construct; set `PUNKTFUNK_PERF` before connecting.
            perf: (crate::env_on("PUNKTFUNK_PERF") == Some(true)).then(PumpPerf::default),
            seal_perf: (crate::env_on("PUNKTFUNK_PERF") == Some(true)).then(SealPerf::default),
            seal_lane: None,
            parity_lane: None,
            // Default two-lane; `PUNKTFUNK_SEAL_LANES=1` is single-lane. Byte-identical;
            // only who seals changes.
            seal_two_lane: std::env::var("PUNKTFUNK_SEAL_LANES")
                .map(|v| v != "1")
                .unwrap_or(true),
            lane_scratch: Vec::new(),
            plain_tap: None,
            log: None,
            config,
        };
        if let Some(dir) = crate::packet_log::dir() {
            session.open_packet_log(&dir);
        }
        Ok(session)
    }

    /// Log every media packet and frame of this session to a new file in `dir`
    /// ([`crate::packet_log`]). Without a file the session runs unlogged.
    pub(crate) fn open_packet_log(&mut self, dir: &std::path::Path) {
        match SessionLog::open(dir, self.config.role) {
            Ok(log) => {
                self.reassembler.set_log(log.file());
                self.log = Some(log);
            }
            Err(e) => tracing::warn!(error = %e, "packet log did not open"),
        }
    }

    /// Host: the pacer's rate for the frame in hand and the stream's target bitrate, kbps, for
    /// the packet log. `0` = unknown. No-op when the log is off.
    pub fn note_rates(&self, pace_kbps: u32, bitrate_kbps: u32) {
        if let Some(log) = &self.log {
            log.set_rates(pace_kbps, bitrate_kbps);
        }
    }

    /// Host: stamp `epoch` on every packet from the next frame on, after the `StreamConfig`
    /// that announces it.
    pub fn set_epoch(&mut self, epoch: u8) {
        self.stamp.epoch = epoch;
    }

    /// Host: stamp `stream` on every video packet from the next frame on
    /// ([`crate::packet::screen_stream`]). Probe filler keeps its own.
    pub fn set_stream(&mut self, stream: u8) {
        self.stamp.stream = stream;
    }

    /// Client: take frames of every screen's stream, each in its own index space, besides the
    /// first ([`crate::quic::v2::registry::FEATURE_SCREENS`]).
    pub fn set_screens(&mut self, on: bool) {
        self.reassembler.set_screens(on);
    }

    /// Drain receive-path stage timings since the last call (window semantics: the pump
    /// reads once per report interval). `None` when `PUNKTFUNK_PERF` is off.
    pub fn take_pump_perf(&mut self) -> Option<PumpPerf> {
        self.perf.as_mut().map(std::mem::take)
    }

    /// Drain send-path stage timings since the last call (window semantics: the host send
    /// loop reads once per perf window). `None` when `PUNKTFUNK_PERF` is off.
    pub fn take_seal_perf(&mut self) -> Option<SealPerf> {
        self.seal_perf.as_mut().map(std::mem::take)
    }

    /// Start or stop timing the send path. `PUNKTFUNK_PERF` starts it at construct; the host's
    /// recorder starts it for as long as a capture runs.
    pub fn set_seal_perf(&mut self, on: bool) {
        if on != self.seal_perf.is_some() {
            self.seal_perf = on.then(SealPerf::default);
        }
    }

    /// Fold externally-timed socket time into [`SealPerf::sock_ns`]. The paced video path
    /// times its own `send_sealed` chunks behind a `&self` borrow the session cannot
    /// self-time. No-op when perf is off.
    pub fn note_sock_ns(&mut self, ns: u64) {
        if let Some(p) = self.seal_perf.as_mut() {
            p.sock_ns += ns;
        }
    }

    pub fn role(&self) -> Role {
        self.config.role
    }

    pub fn stats(&self) -> Stats {
        self.stats.snapshot()
    }

    /// Zero probe-scoped arrival stamps ([`Stats::probe_first_arrival_ns`]) so the next
    /// burst's first packet claims the slot. Call before the burst can hit the host
    /// (`ProbeRequest` still queued locally) or the reset races a probe packet. Cumulative
    /// probe counters stay: per-burst deltas come from base snapshots.
    pub fn reset_probe_arrivals(&self) {
        let l = std::sync::atomic::Ordering::Relaxed;
        self.stats.probe_first_arrival_ns.store(0, l);
        self.stats.probe_last_arrival_ns.store(0, l);
        self.stats.probe_prev_arrival_ns.store(0, l);
        self.stats.probe_last_key.store(0, l);
        self.stats.probe_reorders.store(0, l);
        for b in &self.stats.probe_gap_buckets {
            b.store(0, l);
        }
    }

    // -- Host path --------------------------------------------------------

    /// Host: FEC-protect, packetize, and seal one access unit without sending. Counts the
    /// frame as submitted; transmit via [`send_sealed`](Self::send_sealed), whole or paced
    /// so the NIC does not drop a line-rate burst. Nonce advances per packet in order —
    /// seal once, send intact. Holding the `Vec`s keeps the buffers alive for the batch.
    pub fn seal_frame(
        &mut self,
        data: &[u8],
        pts_ns: u64,
        user_flags: u32,
    ) -> Result<Vec<Vec<u8>>> {
        self.seal_frame_inner(data, pts_ns, user_flags, None)
    }

    /// [`seal_frame`](Self::seal_frame) with the caller's `frame_index` instead of the
    /// packetizer counter. The encode loop owns video numbering so encoder invalidation
    /// stays 1:1 with the wire across rebuilds ([`Packetizer::packetize_each`]). One
    /// numbering style per index space.
    pub fn seal_frame_at(
        &mut self,
        data: &[u8],
        pts_ns: u64,
        user_flags: u32,
        frame_index: u32,
    ) -> Result<Vec<Vec<u8>>> {
        self.seal_frame_inner(data, pts_ns, user_flags, Some(frame_index))
    }

    fn seal_frame_inner(
        &mut self,
        data: &[u8],
        pts_ns: u64,
        user_flags: u32,
        frame_index: Option<u32>,
    ) -> Result<Vec<Vec<u8>>> {
        self.log_frame_begins(false, data.len());
        self.seal_run(true, |p, coder, emit| {
            p.packetize_each(data, pts_ns, user_flags, frame_index, coder, emit)
        })
    }

    /// Host: the send path takes a frame up, `bytes` of it known.
    fn log_frame_begins(&self, streamed: bool, bytes: usize) {
        if let Some(log) = &self.log {
            log.frame_begins(streamed);
            log.frame_grows(bytes);
        }
    }

    /// Bytes `frame` sent with `user_flags` puts on the wire at the current geometry
    /// ([`Packetizer::geometry_for`](crate::packet::Packetizer::geometry_for)). An unsealed
    /// session's packets carry the header without the tag.
    pub fn frame_wire_len(&self, frame: &[u8], user_flags: u32) -> usize {
        let header = match self.crypto {
            Some(_) => crate::packet::WIRE_OVERHEAD,
            None => crate::packet::V2_HEADER_LEN,
        };
        self.packetizer
            .geometry_for(frame, user_flags)
            .wire_packets()
            * (self.packetizer.shard_payload() + header)
    }

    /// Host: [`seal_frame_at`](Self::seal_frame_at) that hands `sink` the frame in wire
    /// order as it is sealed — [`SEAL_CHUNK_SHARDS`] data shards at a time, the parity
    /// last — so the first packet leaves after one chunk instead of the whole frame. The
    /// seal lane seals chunk k+1 while `sink` sends chunk k through the `send` it is
    /// given, and the parity lane computes the parity meanwhile. Byte-identical to
    /// `seal_frame_at`. A small or unencrypted frame, or one with a lane that can't
    /// start, reaches `sink` whole. The buffers return to the pool when this returns.
    pub fn seal_frame_chunks_at(
        &mut self,
        data: &[u8],
        pts_ns: u64,
        user_flags: u32,
        frame_index: u32,
        sink: &mut SealSink<'_>,
    ) -> Result<()> {
        if self.config.role != Role::Host {
            return Err(PunktfunkError::InvalidArg(
                "seal_frame called on a client session",
            ));
        }
        let geo = self.packetizer.geometry_for(data, user_flags);
        let pipelined =
            self.seal_two_lane && self.crypto.is_some() && geo.total_data >= 2 * SEAL_CHUNK_SHARDS;
        if pipelined && self.seal_lane.is_none() {
            self.seal_lane = SealLane::spawn(self.crypto.clone().expect("checked above"));
        }
        if pipelined && self.parity_lane.is_none() {
            self.parity_lane = ParityLane::spawn(self.coder.clone());
        }
        if !pipelined || self.seal_lane.is_none() || self.parity_lane.is_none() {
            let wires = self.seal_frame_inner(data, pts_ns, user_flags, Some(frame_index))?;
            let r = sink(&wires, &mut |p| self.send_sealed(p));
            self.reclaim_wires(wires);
            return r;
        }
        self.seal_chunks_pipelined(geo, data, pts_ns, user_flags, frame_index, sink)
    }

    /// The encrypted, multi-chunk half of [`seal_frame_chunks_at`](Self::seal_frame_chunks_at).
    /// `emit` writes plaintext into pooled wires; every [`SEAL_CHUNK_SHARDS`] data wires
    /// go to the seal lane and the chunk before them comes back sealed for `sink`. The
    /// parity lane computes the parity while the data streams; it is sealed here last.
    /// An error counts nothing in the stats; the packet numbers already staged stay spent.
    /// A lane that dies is dropped, and the next pipelined frame starts a fresh one.
    fn seal_chunks_pipelined(
        &mut self,
        geo: crate::packet::Geometry,
        data: &[u8],
        pts_ns: u64,
        user_flags: u32,
        frame_index: u32,
        sink: &mut SealSink<'_>,
    ) -> Result<()> {
        geo.check()?;
        self.log_frame_begins(false, data.len());
        let perf_armed = self.seal_perf.is_some();
        let (stamp, clock) = (self.stamp, self.clock.clone());
        let Session {
            packetizer,
            crypto,
            next_seq,
            wire_pool,
            seal_lane,
            parity_lane,
            lane_scratch,
            transport,
            stats,
            seal_perf,
            plain_tap,
            log,
            ..
        } = self;
        let log = log.as_ref();
        let c = crypto.as_ref().expect("pipelined seal needs crypto");
        let lane = seal_lane.take().expect("pipelined seal needs the lane");
        let mut fec_lane = parity_lane
            .take()
            .expect("pipelined seal needs the parity lane");
        let mut send = |p: &[&[u8]]| -> Result<usize> {
            let sent = send_logged(transport.as_ref(), log, p)?;
            if sent < p.len() {
                StatsCounters::add(&stats.packets_send_dropped, (p.len() - sent) as u64);
            }
            Ok(sent)
        };
        let mut wires = std::mem::take(wire_pool);
        let mut done: Vec<Vec<u8>> = Vec::with_capacity(wires.len());
        let mut scratch = std::mem::take(lane_scratch);
        let mut recovery = packetizer.take_recovery();
        let seq_first = *next_seq;
        let (mut used, mut chunk_start, mut chunk_seq) = (0usize, 0usize, seq_first);
        let mut in_flight = false;
        let (mut seal_ns, mut bytes) = (0u64, 0u64);
        let mut lane_ok = true;
        let mut emit = |hdr: &crate::packet::PacketHeader, body: &[u8]| -> Result<()> {
            let is_data = hdr.shard_index < hdr.data_shards;
            // The data/parity boundary closes a partial chunk; parity gathers as the tail.
            if !is_data && chunk_start < used {
                hand_chunk(
                    &lane,
                    &mut wires,
                    &mut used,
                    chunk_start,
                    chunk_seq,
                    perf_armed,
                    &mut scratch,
                    &mut in_flight,
                    &mut done,
                    &mut seal_ns,
                    sink,
                    &mut send,
                )?;
                chunk_start = used;
                chunk_seq = *next_seq;
            }
            if used == wires.len() {
                wires.push(Vec::new());
            }
            let wire = &mut wires[used];
            used += 1;
            stage_wire(wire, &stamp, clock.as_deref(), *next_seq, true, hdr, body);
            if let Some(t) = plain_tap.as_mut() {
                t.copy(wire);
            }
            if let Some(log) = log {
                log.staged(*next_seq, wire);
            }
            *next_seq = next_seq.wrapping_add(1);
            bytes += wire.len() as u64;
            if is_data && used - chunk_start >= SEAL_CHUNK_SHARDS {
                hand_chunk(
                    &lane,
                    &mut wires,
                    &mut used,
                    chunk_start,
                    chunk_seq,
                    perf_armed,
                    &mut scratch,
                    &mut in_flight,
                    &mut done,
                    &mut seal_ns,
                    sink,
                    &mut send,
                )?;
                chunk_start = used;
                chunk_seq = *next_seq;
            }
            Ok(())
        };
        // The data streams out while the parity lane computes the parity beside it.
        let (emitted, parity) =
            parity_beside(&mut fec_lane, geo, data, &mut recovery, perf_armed, || {
                packetizer.emit_data(&geo, data, pts_ns, user_flags, frame_index, &mut emit)
            });
        let fec_lane_ok = parity.is_some();
        let (fec_ns, parity) =
            parity.unwrap_or((0, Err(PunktfunkError::Unsupported("parity lane died"))));
        let mut result = emitted.and(parity);
        packetizer.put_recovery(recovery);
        if result.is_ok() {
            result = packetizer.emit_parity(&geo, pts_ns, user_flags, frame_index, &mut emit);
        }
        if result.is_ok() {
            if let Some(log) = log {
                log.frame_sealed(packetizer.fec_percent());
            }
            // The tail seals here while the lane finishes the last chunk; wire order holds.
            let t0 = perf_armed.then(std::time::Instant::now);
            result = seal_wire_slice(c, &mut wires[chunk_start..used], chunk_seq);
            if let Some(t0) = t0 {
                seal_ns += t0.elapsed().as_nanos() as u64;
            }
        }
        if in_flight {
            match lane.from_worker.recv() {
                Ok(mut job) => {
                    seal_ns += job.ns;
                    if result.is_ok() {
                        result = job.result.and_then(|()| sink(&job.bufs, &mut send));
                    }
                    done.append(&mut job.bufs);
                    scratch = job.bufs;
                }
                Err(_) => {
                    lane_ok = false;
                    if result.is_ok() {
                        result = Err(PunktfunkError::Unsupported("seal lane died"));
                    }
                }
            }
        }
        if result.is_ok() {
            result = sink(&wires[chunk_start..used], &mut send);
        }
        let packets = next_seq.wrapping_sub(seq_first);
        done.append(&mut wires);
        *wire_pool = done;
        *lane_scratch = scratch;
        if lane_ok {
            *seal_lane = Some(lane);
        }
        if fec_lane_ok {
            *parity_lane = Some(fec_lane);
        }
        if let Some(p) = seal_perf.as_mut() {
            p.fec_ns += fec_ns;
            p.seal_ns += seal_ns;
            p.frames += 1;
            p.packets += packets;
        }
        if result.is_ok() {
            StatsCounters::add(&stats.frames_submitted, 1);
            StatsCounters::add(&stats.packets_sent, packets);
            StatsCounters::add(&stats.bytes_sent, bytes);
        }
        result
    }

    /// Host: open a streamed AU ([`crate::quic::VIDEO_CAP_STREAMED_AU`]) — only toward a
    /// client that advertised it; anyone else uses [`seal_frame_at`](Self::seal_frame_at).
    /// Feed with [`seal_streamed_chunk`](Self::seal_streamed_chunk), close with
    /// [`seal_streamed_finish`](Self::seal_streamed_finish). The three batches are one
    /// frame; nonce order is emission order — send each batch before sealing the next.
    pub fn begin_streamed_frame_at(
        &mut self,
        pts_ns: u64,
        user_flags: u32,
        frame_index: u32,
    ) -> Result<StreamedAu> {
        if self.config.role != Role::Host {
            return Err(PunktfunkError::InvalidArg(
                "seal_frame called on a client session",
            ));
        }
        self.log_frame_begins(true, 0);
        Ok(self
            .packetizer
            .begin_streamed(pts_ns, user_flags, Some(frame_index)))
    }

    /// Feed one encoder chunk into a streamed AU ([`begin_streamed_frame_at`](Self::begin_streamed_frame_at)).
    /// `slice_end` flushes at an encoder slice; false keeps full-FEC-block granularity.
    /// An empty return is normal — the chunk is buffered until a block fills.
    pub fn seal_streamed_chunk(
        &mut self,
        au: &mut StreamedAu,
        chunk: &[u8],
        slice_end: bool,
    ) -> Result<Vec<Vec<u8>>> {
        if let Some(log) = &self.log {
            log.frame_grows(chunk.len());
        }
        self.seal_run(false, |p, coder, emit| {
            p.push_streamed(au, chunk, slice_end, coder, emit)
        })
    }

    /// Close a streamed AU: seal the last block with the real totals, which
    /// retro-validates the frame at the receiver. Counts the frame as submitted.
    pub fn seal_streamed_finish(&mut self, au: StreamedAu) -> Result<Vec<Vec<u8>>> {
        self.seal_run(true, |p, coder, emit| p.finish_streamed(au, coder, emit))
    }

    /// Packetize → pooled-wire → seal for [`seal_frame`](Self::seal_frame) and the streamed
    /// sealers. `run` writes each packet's plaintext at its final wire offset; the seal
    /// pass then encrypts in place. `count_frame` is per-AU — a streamed AU counts once,
    /// at finish. An error counts nothing and leaves the pool empty; the packet numbers
    /// already staged stay spent.
    fn seal_run(
        &mut self,
        count_frame: bool,
        run: impl FnOnce(
            &mut Packetizer,
            &dyn ErasureCoder,
            &mut dyn FnMut(&PacketHeader, &[u8]) -> Result<()>,
        ) -> Result<()>,
    ) -> Result<Vec<Vec<u8>>> {
        if self.config.role != Role::Host {
            return Err(PunktfunkError::InvalidArg(
                "seal_frame called on a client session",
            ));
        }
        // Disjoint field borrows: emit needs `crypto` / `next_seq` / the pool while
        // `packetizer` is `&mut`. Plaintext lands at the final wire offset (no per-packet Vec).
        let perf_armed = self.seal_perf.is_some();
        let fec_ns = std::sync::atomic::AtomicU64::new(0);
        let two_lane = self.seal_two_lane;
        let (stamp, clock) = (self.stamp, self.clock.clone());
        let Session {
            packetizer,
            coder,
            crypto,
            next_seq,
            wire_pool,
            seal_lane,
            lane_scratch,
            plain_tap,
            log,
            ..
        } = self;
        let log = log.as_ref();
        // TimedCoder shims FEC into SealPerf; the seal phase times itself.
        let timed_coder;
        let coder_ref: &dyn ErasureCoder = if perf_armed {
            timed_coder = TimedCoder {
                inner: coder.as_ref(),
                ns: &fec_ns,
            };
            &timed_coder
        } else {
            coder.as_ref()
        };
        let mut wires = std::mem::take(wire_pool);
        let mut used = 0usize;
        // Packetize through `stage_wire`. Nonce advances in emission order; sealing is a
        // later pass so it can split across lanes.
        let seq_base = *next_seq;
        let encrypting = crypto.is_some();
        let result = {
            let wires = &mut wires;
            let used = &mut used;
            let mut emit = move |hdr: &PacketHeader, body: &[u8]| -> Result<()> {
                if *used == wires.len() {
                    wires.push(Vec::new());
                }
                let wire = &mut wires[*used];
                *used += 1;
                stage_wire(
                    wire,
                    &stamp,
                    clock.as_deref(),
                    *next_seq,
                    encrypting,
                    hdr,
                    body,
                );
                if let Some(t) = plain_tap.as_mut() {
                    t.copy(wire);
                }
                if let Some(log) = log {
                    log.staged(*next_seq, wire);
                }
                *next_seq = next_seq.wrapping_add(1);
                Ok(())
            };
            run(packetizer, coder_ref, &mut emit)
        };
        result?;
        // Drop unused pool tail before sealing so a two-lane split hands the worker
        // exactly the frame's back half.
        wires.truncate(used);
        let seal_ns = match crypto {
            Some(c) => seal_staged(
                c,
                &mut wires,
                seq_base,
                two_lane,
                seal_lane,
                lane_scratch,
                perf_armed,
            )?,
            None => 0,
        };
        if let Some(p) = self.seal_perf.as_mut() {
            p.fec_ns += fec_ns.load(std::sync::atomic::Ordering::Relaxed);
            p.seal_ns += seal_ns;
            p.frames += count_frame as u64;
            p.packets += used as u64;
        }
        if count_frame {
            StatsCounters::add(&self.stats.frames_submitted, 1);
            if let Some(log) = &self.log {
                log.frame_sealed(self.packetizer.fec_percent());
            }
        }
        let bytes: u64 = wires.iter().map(|w| w.len() as u64).sum();
        StatsCounters::add(&self.stats.packets_sent, wires.len() as u64);
        StatsCounters::add(&self.stats.bytes_sent, bytes);
        Ok(wires)
    }

    /// Return [`seal_frame`](Self::seal_frame) buffers to the reuse pool after send.
    /// Optional: dropping them only forfeits reuse.
    pub fn reclaim_wires(&mut self, wires: Vec<Vec<u8>>) {
        self.wire_pool = wires;
    }

    /// Host: keep a copy of every packet's plaintext as it is staged, for [`Self::reseal`].
    pub fn tap_plaintext(&mut self, on: bool) {
        self.plain_tap = on.then(PlainTap::default);
    }

    /// Host: each packet's plaintext staged since the last call, in emission order, in the
    /// tap's own buffer. `f` may keep the buffer by swapping in a spare: the tap writes over
    /// whatever buffer it is left with.
    pub fn drain_plaintext(&mut self, f: impl FnMut(&mut Vec<u8>)) {
        if let Some(t) = self.plain_tap.as_mut() {
            t.wires[..t.used].iter_mut().for_each(f);
            t.used = 0;
        }
    }

    /// Host: a tapped packet ([`Self::tap_plaintext`]) sealed again under a fresh packet
    /// number, so a client's replay window takes it; its reassembler places it by its
    /// header. The caller sends it.
    pub fn reseal(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        use crate::packet::{V2_CLEAR_LEN, V2_HEADER_LEN};
        if plaintext.len() < V2_HEADER_LEN {
            return Err(PunktfunkError::BadPacket);
        }
        let mut buf = plaintext.to_vec();
        let seq = self.next_seq;
        self.next_seq = seq.wrapping_add(1);
        buf[1..V2_CLEAR_LEN].copy_from_slice(&(seq as u32).to_le_bytes());
        if let Some(log) = &self.log {
            log.staged(seq, &buf);
        }
        if let Some(c) = &self.crypto {
            c.seal_wire(seq, &mut buf)?;
        }
        Ok(buf)
    }

    /// Client: a NACK went out, or one was answered in time.
    pub fn note_nack(&self, filled: bool) {
        let c = &self.stats;
        StatsCounters::add(if filled { &c.nack_filled } else { &c.nack_sent }, 1);
    }

    /// Host: send one chunk of already-sealed packets as one batch. Returns how many the
    /// kernel accepted; the rest are send-buffer drops. Whole frame, or per paced chunk.
    pub fn send_sealed(&self, packets: &[&[u8]]) -> Result<usize> {
        // GSO where the transport has it, else a batch — same short-count drop contract.
        let sent = send_logged(self.transport.as_ref(), self.log.as_ref(), packets)?;
        if sent < packets.len() {
            StatsCounters::add(
                &self.stats.packets_send_dropped,
                (packets.len() - sent) as u64,
            );
        }
        Ok(sent)
    }

    /// Host: [`Transport::follow_frame`], a moment after a frame's last packet has left.
    pub fn follow_frame(&self) {
        self.transport.follow_frame();
    }

    /// Host: seal and send one access unit in one batched send. [`seal_frame`](Self::seal_frame)
    /// plus [`send_sealed`](Self::send_sealed) for callers that do not pace (synthetic, probe).
    pub fn submit_frame(&mut self, data: &[u8], pts_ns: u64, user_flags: u32) -> Result<()> {
        let wires = self.seal_frame(data, pts_ns, user_flags)?;
        let refs: Vec<&[u8]> = wires.iter().map(|w| w.as_slice()).collect();
        let t0 = self.seal_perf.is_some().then(std::time::Instant::now);
        let r = self.send_sealed(&refs);
        drop(refs); // release `wires` before reclaim_wires
        if let Some(t0) = t0 {
            self.note_sock_ns(t0.elapsed().as_nanos() as u64);
        }
        self.reclaim_wires(wires);
        r.map(|_| ())
    }

    /// Host: seal and send one probe filler in the probe index space
    /// ([`crate::packet::FLAG_PROBE`]) so a burst never consumes video `frame_index`es.
    /// Only against a client that advertised [`crate::quic::VIDEO_CAP_PROBE_SEQ`]; an
    /// older single-window reassembler would drop probe indexes as stale video.
    ///
    /// Returns `(wire packets offered, packets the send buffer refused)`. A burst adds these
    /// up itself: video shares the send loop, so a [`Stats`] delta would count its shards too.
    pub fn submit_probe_frame(&mut self, data: &[u8], pts_ns: u64) -> Result<(u32, u32)> {
        self.submit_probe(data, pts_ns, 0)
    }

    /// Host: seal and send an opening train, [`TRAIN_PACKETS`] packets of the shard size back to
    /// back, for a client that measures it: once before the first video frame, and once before
    /// the first after a video pause. No parity goes with it. Returns what
    /// [`Self::submit_probe_frame`] does.
    pub fn submit_train(&mut self, pts_ns: u64) -> Result<(u32, u32)> {
        let filler = vec![0u8; TRAIN_PACKETS * self.packetizer.shard_payload()];
        let fec_percent = self.fec_percent();
        self.set_fec_percent(0);
        let sent = self.submit_probe(&filler, pts_ns, crate::packet::FLAG_TRAIN);
        self.set_fec_percent(fec_percent);
        sent
    }

    /// One frame of probe filler, `mark` beside its [`crate::packet::FLAG_PROBE`].
    fn submit_probe(&mut self, data: &[u8], pts_ns: u64, mark: u32) -> Result<(u32, u32)> {
        let idx = self.packetizer.alloc_probe_index();
        let flags = u32::from(crate::packet::FLAG_PROBE) | mark;
        let wires = self.seal_frame_inner(data, pts_ns, flags, Some(idx))?;
        let refs: Vec<&[u8]> = wires.iter().map(|w| w.as_slice()).collect();
        let offered = refs.len() as u32;
        let t0 = self.seal_perf.is_some().then(std::time::Instant::now);
        let r = self.send_sealed(&refs);
        drop(refs);
        if let Some(t0) = t0 {
            self.note_sock_ns(t0.elapsed().as_nanos() as u64);
        }
        self.reclaim_wires(wires);
        r.map(|accepted| (offered, offered.saturating_sub(accepted as u32)))
    }

    /// Host: live-adjust FEC recovery percent. Affects the next sealed AU; the receiver
    /// needs no notification (each header carries that block's data/recovery counts).
    pub fn set_fec_percent(&mut self, pct: u8) {
        self.packetizer.set_fec_percent(pct);
    }

    /// Host: live-swap shard payload between AUs (`design/shard-payload-reneg.md`). Never
    /// with a `StreamedAu` in flight ([`Packetizer::set_shard_payload`]). Bounds match
    /// `Config::validate`. Shrink may go immediately; grow must be client-acked and must
    /// not exceed `Hello::max_shard_payload`.
    pub fn set_shard_payload(&mut self, shard_payload: usize) -> Result<()> {
        if self.config.role != Role::Host {
            return Err(PunktfunkError::InvalidArg(
                "set_shard_payload called on a client session",
            ));
        }
        // Probe a copy so `Config::validate` cannot drift; its key/salt copies zeroize on drop.
        let mut probe = self.config.clone();
        probe.shard_payload = shard_payload;
        probe.validate()?;
        self.config.shard_payload = shard_payload;
        self.packetizer.set_shard_payload(shard_payload);
        Ok(())
    }

    pub fn fec_percent(&self) -> u8 {
        self.packetizer.fec_percent()
    }

    /// Host: whether a PyroWave AU's tail carries its percent beside the head's parity
    /// ([`Packetizer::set_whole_frame_parity`](crate::packet::Packetizer::set_whole_frame_parity)).
    /// Next AU; every other AU carries parity whole either way.
    pub fn set_whole_frame_parity(&mut self, on: bool) {
        self.packetizer.set_whole_frame_parity(on);
    }

    // -- Client path ------------------------------------------------------

    /// Client opt-in: deliver incomplete chunk-aligned frames as [`Frame`]`{ complete: false }`
    /// instead of dropping them: one a newer frame overtook at once, any other when its loss
    /// window ends or [`release_partial`](Self::release_partial) lets it go. A lost datagram
    /// costs a few blocks of blur, not the frame. No effect on AUs that do not carry the flag.
    pub fn set_deliver_partial_frames(&mut self, on: bool) {
        self.reassembler.set_deliver_partial(on);
    }

    /// The frame a NACK is out for, which a newer frame does not hand up.
    pub fn set_partial_hold(&mut self, frame: Option<u32>) {
        self.reassembler.set_partial_hold(frame);
    }

    /// Client: a partial waits for the next [`poll_frame`](Self::poll_frame).
    pub fn partial_pending(&self) -> bool {
        self.reassembler.partial_pending()
    }

    /// Hand chunk-aligned frame `frame_index` up as a partial now; with `need_head`, only once
    /// its head block is whole. The next [`poll_frame`](Self::poll_frame) returns it.
    pub fn release_partial(&mut self, frame_index: u32, need_head: bool) -> bool {
        self.reassembler
            .release_partial(frame_index, need_head, &self.stats)
    }

    /// Client opt-in: deliver each AU's newly-contiguous prefix as [`Frame`]s with
    /// [`Frame::part`]` = Some` while the rest is still on the wire
    /// ([`crate::packet::USER_FLAG_SLICE_STREAM`]). Every video delivery then carries
    /// `part: Some`; a frame with no early parts is the degenerate `{offset: 0, first, last}`.
    ///
    /// Do not combine with an all-intra (PyroWave) stream: `FrameChannel::pop` counts
    /// queue entries as whole AUs, so parts make one AU K entries and `len > 1` drains
    /// mid-AU (newest suffix, prefixes dropped). PyroWave's sequence header lives in
    /// window 0 of every AU — every frame would arrive headerless.
    ///
    /// Distinct from streamed-AU wire ([`crate::quic::VIDEO_CAP_STREAMED_AU`]): a streamed
    /// AU still completes as one `Frame` here.
    pub fn set_deliver_frame_parts(&mut self, on: bool) {
        self.reassembler.set_deliver_parts(on);
    }

    /// Client: `(pts_ns, capture → first-shard arrival)` for every frame that opened
    /// since the last call, ns, oldest first. Raw `arrival − pts_ns`; the caller adds
    /// the clock offset. A frame parity never recovers still has a sample here, which
    /// a completed-AU delay reading loses exactly when the queue is deepest.
    pub fn take_shard_delays(&mut self) -> std::vec::Drain<'_, (u64, i64)> {
        self.reassembler.take_shard_delays()
    }

    /// See [`Reassembler::take_short_tails`].
    pub fn take_short_tails(&mut self) -> std::vec::Drain<'_, u32> {
        self.reassembler.take_short_tails()
    }

    /// Client: note when each frame's packets came in, for [`Self::take_arrivals`].
    pub fn set_note_arrivals(&mut self, on: bool) {
        self.reassembler.set_note_arrivals(on);
    }

    /// Client: measure the next opening train, for [`Self::take_train`]. Arrivals must be noted
    /// too.
    pub fn set_measure_train(&mut self, on: bool) {
        self.reassembler.set_measure_train(on);
    }

    /// See [`Reassembler::take_train`].
    pub fn take_train(&mut self) -> Option<crate::quic::v2::report::Arrival> {
        self.reassembler
            .take_train(crate::stats::now_monotonic_ns() / 1_000)
    }

    /// The opening train is arriving, so [`Self::take_train`] has a deadline to meet.
    pub fn train_arriving(&self) -> bool {
        self.reassembler.train_arriving()
    }

    /// See [`Reassembler::take_arrivals`].
    pub fn take_arrivals(&mut self) -> Vec<crate::quic::v2::report::Arrival> {
        self.reassembler.take_arrivals()
    }

    /// See [`Reassembler::take_loss_positions`].
    pub fn take_loss_positions(&mut self) -> crate::packet::LossPositions {
        self.reassembler.take_loss_positions()
    }

    /// Client: frame `frame_index` is still being reassembled.
    pub fn frame_in_flight(&self, frame_index: u32) -> bool {
        self.reassembler.frame_in_flight(frame_index)
    }

    /// See [`Reassembler::flags_in_flight`].
    pub fn flags_in_flight(&self, frame_index: u32) -> Option<u32> {
        self.reassembler.flags_in_flight(frame_index)
    }

    /// See [`Reassembler::missing_shards`].
    pub fn missing_shards(&self, frame_index: u32, max: usize) -> Option<Vec<u16>> {
        self.reassembler.missing_shards(frame_index, max)
    }

    /// See [`Reassembler::missing_beyond_parity`].
    pub fn missing_beyond_parity(&self, frame_index: u32) -> Option<(u32, u32)> {
        self.reassembler.missing_beyond_parity(frame_index)
    }

    /// Negotiated wire shard payload (bytes of AU per datagram) — the window size for
    /// chunk-aligned AUs (`USER_FLAG_CHUNK_ALIGNED`).
    pub fn shard_payload(&self) -> usize {
        self.config.shard_payload
    }

    /// Client: whether a frame of `epoch` predates the newest seen, wrapping (1–128 behind).
    /// It was encoded before a mode switch, so its decoder is gone.
    fn behind_epoch(&mut self, epoch: u8) -> bool {
        let newest = *self.newest_epoch.get_or_insert(epoch);
        let ahead = epoch.wrapping_sub(newest);
        if ahead >= 128 {
            return true;
        }
        self.newest_epoch = Some(epoch);
        false
    }

    /// Client: assemble access units in `memory` from the next frame on ([`crate::au`]).
    pub fn set_au_memory(&mut self, memory: std::sync::Arc<dyn crate::au::AuMemory>) {
        self.reassembler.set_memory(memory);
    }

    /// Client, idle wire: wait up to `timeout` for datagrams, which the next
    /// [`poll_frame`](Self::poll_frame) reads. `true` when some arrived.
    pub fn wait_packets(&mut self, timeout: std::time::Duration) -> Result<bool> {
        if self.recv_cur.is_none() {
            self.recv_cur = self.transport.wait_owned(timeout)?;
            self.recv_off = 0;
            self.stamp_batch();
        }
        Ok(self.recv_cur.is_some())
    }

    /// Client: stamp a batch whose transport took no stamp at its read, when the packet log or
    /// the frame report reads it.
    fn stamp_batch(&mut self) {
        let wanted = self.log.is_some() || self.reassembler.notes_arrivals();
        if let Some(batch) = self
            .recv_cur
            .as_mut()
            .filter(|b| wanted && !b.read.is_set())
        {
            self.read = self.read.next();
            batch.read = self.read;
        }
    }

    /// Client: drain the transport until a whole access unit is recovered, or no more
    /// packets are pending ([`PunktfunkError::NoFrame`]).
    pub fn poll_frame(&mut self) -> Result<Frame> {
        if self.config.role != Role::Client {
            return Err(PunktfunkError::InvalidArg(
                "poll_frame called on a host session",
            ));
        }
        // A partial released between polls goes up before anything newer is read.
        if let Some(p) = self.reassembler.take_partial() {
            if !self.behind_epoch(p.epoch) {
                return Ok(stamp_received(p));
            }
            StatsCounters::add(&self.stats.frames_dropped, 1);
        }
        loop {
            let Some(range) = self.recv_cur.as_ref().and_then(|b| b.at(self.recv_off)) else {
                let t0 = self.perf.is_some().then(std::time::Instant::now);
                // Dropping the spent batch hands its buffer back to the demux.
                self.recv_cur = self.transport.recv_owned()?;
                self.recv_off = 0;
                self.stamp_batch();
                if let (Some(p), Some(t0)) = (self.perf.as_mut(), t0) {
                    p.recv_ns += t0.elapsed().as_nanos() as u64;
                    p.batches += 1;
                }
                if self.recv_cur.is_none() {
                    // Idle wire: hand over an aged-out partial if one is waiting (it only gets staler).
                    if let Some(p) = self.reassembler.take_partial() {
                        if !self.behind_epoch(p.epoch) {
                            return Ok(stamp_received(p));
                        }
                        StatsCounters::add(&self.stats.frames_dropped, 1);
                    }
                    return Err(PunktfunkError::NoFrame);
                }
                continue;
            };
            self.recv_off = range.end;
            let len = range.len();
            // A read that filled its buffer may be truncated: drop it rather than hand it up.
            if len > MAX_DATAGRAM_BYTES {
                continue;
            }
            let Some(batch) = self.recv_cur.as_mut() else {
                continue;
            };
            // A data shard whose clear header names a slot already in flight opens straight
            // into it; anything else opens in place in the received buffer and is copied by
            // the reassembler. A probe datagram is the packet. Short or undecryptable
            // `continue`s skip decrypt accounting (exception path, not line rate).
            let t_dec = self.perf.is_some().then(std::time::Instant::now);
            let (opened, seq) = match &self.crypto {
                Some(c) => {
                    use crate::packet::{V2_CLEAR_LEN, V2_HEADER_LEN};
                    if len < crate::packet::WIRE_OVERHEAD {
                        continue;
                    }
                    let wire = batch.bytes_mut(range.clone());
                    let low = u32::from_le_bytes(wire[1..V2_CLEAR_LEN].try_into().unwrap());
                    let reference = self.replay.as_ref().map_or(0, |w| w.reference());
                    let seq = crate::packet::expand_seq(reference, low);
                    if !self.replay.as_ref().is_none_or(|w| w.plausible(seq)) {
                        StatsCounters::add(&self.stats.packets_dropped, 1);
                        continue;
                    }
                    let body = len - crate::crypto::TAG_LEN - c.clear_len();
                    let slot = if c.clear_len() == V2_HEADER_LEN {
                        self.reassembler.data_slot(&wire[..V2_HEADER_LEN], body)
                    } else {
                        None
                    };
                    let opened = match slot {
                        Some(slot) => c
                            .open_wire_into(seq, wire, slot)
                            .map(|()| Opened::Placed(body)),
                        None => c.open_wire(seq, wire).map(|n| Opened::InPlace(0..n)),
                    };
                    match opened {
                        Ok(o) => (o, Some(seq)),
                        Err(_) => continue,
                    }
                }
                None => (Opened::InPlace(0..len), None),
            };
            if let (Some(p), Some(t)) = (self.perf.as_mut(), t_dec) {
                p.decrypt_ns += t.elapsed().as_nanos() as u64;
            }
            let arrival = self.log.as_ref().and_then(|log| {
                let packet = match &opened {
                    Opened::InPlace(r) => &batch.bytes(range.clone())[r.clone()],
                    Opened::Placed(_) => batch.bytes(range.clone()),
                };
                log.arrival(packet, batch.read, len)
            });
            // Reject a datagram whose authenticated sequence was already seen. Video also
            // dedups per-frame downstream; filtering here is uniform and cheap.
            if let (Some(w), Some(seq)) = (self.replay.as_mut(), seq) {
                if !w.accept(seq) {
                    StatsCounters::add(&self.stats.packets_dropped, 1);
                    if let (Some(log), Some(arrival)) = (&self.log, arrival) {
                        log.received(arrival, true);
                    }
                    continue;
                }
            }
            let read = batch.read;
            let wire = batch.bytes(range);
            let (pkt_len, placed) = match &opened {
                Opened::InPlace(r) => (r.len(), false),
                Opened::Placed(body) => (crate::packet::V2_HEADER_LEN + body, true),
            };
            StatsCounters::add(&self.stats.packets_received, 1);
            StatsCounters::add(&self.stats.bytes_received, pkt_len as u64);
            let t_push = self.perf.is_some().then(std::time::Instant::now);
            let number = wire
                .get(1..crate::packet::V2_CLEAR_LEN)
                .and_then(|b| b.try_into().ok());
            self.reassembler.arriving(crate::packet::Received {
                read,
                bytes: len as u32,
                number: number.map_or(0, u32::from_le_bytes),
            });
            let pushed = match opened {
                Opened::InPlace(r) => {
                    self.reassembler
                        .push(&wire[r], self.coder.as_ref(), &self.stats)?
                }
                Opened::Placed(body) => {
                    self.reassembler
                        .push_placed(wire, body, self.coder.as_ref(), &self.stats)?
                }
            };
            if let (Some(log), Some(arrival)) = (&self.log, arrival) {
                log.received(arrival, self.reassembler.take_ignored());
            }
            if let (Some(p), Some(t)) = (self.perf.as_mut(), t_push) {
                p.reasm_ns += t.elapsed().as_nanos() as u64;
                // Datagrams that reached the reassembler (replay-rejected ones do not).
                p.packets += 1;
                p.placed += u64::from(placed);
            }
            if let Some(frame) = pushed {
                // Another screen's frame counts its epochs apart; its lane judges them.
                if frame.stream > crate::packet::V2_STREAM_PROBE {
                    return Ok(stamp_received(frame));
                }
                // Prefix parts are not completions: only the delivery that closes the AU,
                // or parts would multiply the completion rate.
                if frame.complete {
                    StatsCounters::add(&self.stats.frames_completed, 1);
                }
                if self.behind_epoch(frame.epoch) {
                    StatsCounters::add(&self.stats.frames_dropped, 1);
                    continue;
                }
                return Ok(stamp_received(frame));
            }
            // A no-complete push may still have aged a partial out; deliver it before
            // draining further (its successors are already arriving).
            if let Some(p) = self.reassembler.take_partial() {
                if self.behind_epoch(p.epoch) {
                    StatsCounters::add(&self.stats.frames_dropped, 1);
                    continue;
                }
                return Ok(stamp_received(p));
            }
        }
    }

    /// Client: discard the pending receive backlog (the current batch plus every queued one)
    /// and reset the reassembler. Returns datagrams thrown away (`packets_dropped`). The
    /// receive path has no other skip-ahead: packets arrive in order, and
    /// consume-at-arrival-rate never shrinks a standing queue. [`FLUSH_BATCHES`] only caps a
    /// line-rate sender outrunning the loop.
    pub fn flush_backlog(&mut self) -> Result<u64> {
        if self.config.role != Role::Client {
            return Err(PunktfunkError::InvalidArg(
                "flush_backlog called on a host session",
            ));
        }
        // The undelivered tail of the current batch is backlog too.
        let mut flushed = self
            .recv_cur
            .take()
            .map_or(0, |b| b.remaining(self.recv_off)) as u64;
        self.recv_off = 0;
        for _ in 0..FLUSH_BATCHES {
            let Some(batch) = self.transport.recv_owned()? else {
                break;
            };
            flushed += batch.remaining(0) as u64;
        }
        self.reassembler.reset();
        StatsCounters::add(&self.stats.packets_dropped, flushed);
        Ok(flushed)
    }
}

#[cfg(test)]
mod wire_equivalence_tests {
    use super::seal::{lane_split, SealJob, TWO_LANE_MIN_PACKETS};
    use super::*;
    use crate::config::{FecConfig, FecScheme};
    use crate::crypto::MediaSuite;
    use crate::transport::loopback_pair;

    fn host_cfg(scheme: FecScheme, fec_percent: u8) -> Config {
        Config {
            role: Role::Host,
            fec: FecConfig {
                scheme,
                fec_percent,
                max_data_per_block: 8,
            },
            shard_payload: 64,
            max_frame_bytes: 8 * 1024 * 1024,
            loopback_drop_period: 0,
        }
    }

    /// Sealed under test keys when `sealed`, else as on a carrier that already encrypts.
    /// Capture times count from 0.
    fn media(sealed: bool) -> MediaV2 {
        MediaV2 {
            clock_origin_ns: 0,
            keys: sealed.then(|| media_keys(MediaSuite::Aes128Gcm)),
            clock: None,
            clear_placement: false,
        }
    }

    fn host_session(cfg: Config, sealed: bool) -> Session {
        let (h, _c) = loopback_pair(0, 0);
        Session::new(cfg, media(sealed), Box::new(h)).unwrap()
    }

    #[test]
    fn wait_packets_sleeps_an_idle_wire_and_hands_the_next_poll_its_datagrams() {
        let mk = |role| Config {
            role,
            fec: FecConfig {
                scheme: FecScheme::Gf16,
                fec_percent: 0,
                max_data_per_block: 64,
            },
            shard_payload: 1024,
            max_frame_bytes: 8 * 1024 * 1024,
            loopback_drop_period: 0,
        };
        let (h, c) = loopback_pair(0, 0);
        let mut host = Session::new(mk(Role::Host), media(false), Box::new(h)).unwrap();
        let mut client = Session::new(mk(Role::Client), media(false), Box::new(c)).unwrap();
        let wait = std::time::Duration::from_millis(1);
        let t0 = std::time::Instant::now();
        assert!(!client.wait_packets(wait).unwrap());
        assert!(
            t0.elapsed() >= wait,
            "the idle wait is the loopback's sleep"
        );
        host.submit_frame(&[7u8; 200], 1_000, 0).unwrap();
        assert!(client.wait_packets(wait).unwrap());
        let f = client.poll_frame().unwrap();
        assert!(f.data.len() == 200 && f.data.iter().all(|&b| b == 7));
    }

    /// Reference wire path: every packet collected first, then each staged and sealed on its
    /// own. Shares session state with `seal_frame` and nothing else, so the equality pin is real.
    fn seal_one_by_one(sess: &mut Session, frame: &[u8], pts_ns: u64, flags: u32) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        sess.packetizer
            .packetize_each(frame, pts_ns, flags, None, sess.coder.as_ref(), |h, b| {
                packets.push((*h, b.to_vec()));
                Ok(())
            })
            .unwrap();
        let mut wires = Vec::new();
        for (hdr, body) in &packets {
            let seq = sess.next_seq;
            sess.next_seq += 1;
            let sealed = sess.crypto.is_some();
            let mut wire = Vec::new();
            stage_wire(&mut wire, &sess.stamp, None, seq, sealed, hdr, body);
            if let Some(c) = &sess.crypto {
                c.seal_wire(seq, &mut wire).unwrap();
            }
            wires.push(wire);
        }
        wires
    }

    /// `seal_frame`'s pooled-wire path must be byte-identical to `seal_one_by_one`
    /// (same plaintext, same nonce sequence) across schemes, FEC percents, crypto on/off,
    /// and the frame shapes below.
    #[test]
    fn zero_copy_seal_matches_one_by_one_path() {
        for scheme in [FecScheme::Gf8, FecScheme::Gf16] {
            for fec_percent in [0u8, 50] {
                for encrypt in [true, false] {
                    let mut opt = host_session(host_cfg(scheme, fec_percent), encrypt);
                    let mut refr = host_session(host_cfg(scheme, fec_percent), encrypt);

                    // shard_payload 64 × max_data_per_block 8: >512 B spans FEC blocks.
                    let frames: Vec<Vec<u8>> = vec![
                        pattern(3000),  // multi-block + partial tail shard
                        pattern(1024),  // exact multiple (2 full blocks)
                        pattern(100),   // single block, partial tail
                        Vec::new(),     // empty frame → 1 zeroed shard
                        pattern(64),    // exactly one full shard
                        pattern(20000), // > TWO_LANE_MIN_PACKETS wire packets → two-lane seal
                    ];
                    for (i, frame) in frames.iter().enumerate() {
                        let got = opt.seal_frame(frame, 1000 * i as u64, i as u32).unwrap();
                        let want = seal_one_by_one(&mut refr, frame, 1000 * i as u64, i as u32);
                        assert_eq!(
                            got, want,
                            "wire mismatch: scheme={scheme:?} fec={fec_percent}% encrypt={encrypt} frame#{i}"
                        );
                        // Return buffers so later frames exercise pooled reuse (bigger after
                        // smaller and vice versa).
                        opt.reclaim_wires(got);
                    }
                    // 20000 bytes (313 data shards at shard 64) crosses TWO_LANE_MIN_PACKETS:
                    // equality above must have held through the two-lane split, not a fallback.
                    if encrypt {
                        assert!(
                            opt.seal_lane.is_some(),
                            "two-lane seal lane should have spawned for the large frame"
                        );
                    }
                }
            }
        }
    }

    /// The chunk pipeline puts the same bytes on the wire as the whole-frame seal, in
    /// the same order, and hands a large frame over one chunk at a time.
    #[test]
    fn chunk_pipeline_matches_the_whole_frame_seal() {
        for encrypt in [true, false] {
            for fec_percent in [0u8, 50] {
                let cfg = host_cfg(FecScheme::Gf16, fec_percent);
                let mut piped = host_session(cfg.clone(), encrypt);
                let mut whole = host_session(cfg, encrypt);
                // At shard 64: 47, 2, 313 and 1 data shards; 313 is three chunks of 128. The
                // last two are a PyroWave AU split into a 6-shard head and 300 tail shards,
                // with parity on the head only, then on the whole frame.
                let frames = [
                    pattern(3000),
                    pattern(100),
                    pattern(20000),
                    Vec::new(),
                    crate::pyrowave::windowed_au(64, 6, 300),
                    crate::pyrowave::windowed_au(64, 6, 300),
                ];
                for (i, frame) in frames.iter().enumerate() {
                    let pts = 1000 * i as u64;
                    let flags = match i {
                        4 | 5 => crate::packet::USER_FLAG_CHUNK_ALIGNED,
                        i => i as u32,
                    };
                    piped.set_whole_frame_parity(i == 5);
                    whole.set_whole_frame_parity(i == 5);
                    let want = whole.seal_frame_at(frame, pts, flags, i as u32).unwrap();
                    let mut got: Vec<Vec<u8>> = Vec::new();
                    let mut calls = 0usize;
                    piped
                        .seal_frame_chunks_at(frame, pts, flags, i as u32, &mut |chunk, send| {
                            calls += 1;
                            let refs: Vec<&[u8]> = chunk.iter().map(|b| b.as_slice()).collect();
                            send(&refs)?;
                            got.extend(chunk.iter().cloned());
                            Ok(())
                        })
                        .unwrap();
                    assert_eq!(got, want, "encrypt={encrypt} fec={fec_percent} frame#{i}");
                    let shards = piped.packetizer.geometry(frame.len()).total_data;
                    if encrypt && shards >= 2 * SEAL_CHUNK_SHARDS {
                        assert!(
                            calls >= shards / SEAL_CHUNK_SHARDS,
                            "{calls} sink calls for {shards} data shards"
                        );
                    } else {
                        assert_eq!(calls, 1, "a whole frame reaches the sink once");
                    }
                    assert_eq!(
                        piped.frame_wire_len(frame, flags),
                        want.iter().map(Vec::len).sum::<usize>(),
                        "frame_wire_len frame#{i}"
                    );
                    whole.reclaim_wires(want);
                }
            }
        }
    }

    /// Time to the first and the last packet of a sealed frame at the wire shard size: the
    /// chunk pipeline, the whole-frame seal on two lanes, and on one. A timing, not a check:
    /// `cargo test -p punktfunk-core --release --features quic --lib -- --ignored seal_latency --nocapture`
    /// Each chunk hand-off parks and wakes a thread: below the [`SEAL_CHUNK_SHARDS`] floor
    /// the pipeline's last packet leaves later than the whole seal's, not earlier.
    #[test]
    #[ignore = "prints a timing"]
    fn seal_latency_chunked_against_whole() {
        let cfg = Config {
            role: Role::Host,
            fec: FecConfig {
                scheme: FecScheme::Gf16,
                fec_percent: 20,
                max_data_per_block: 64,
            },
            shard_payload: 1408,
            max_frame_bytes: 8 * 1024 * 1024,
            loopback_drop_period: 0,
        };
        let n = 500u32;
        // The median in µs: a busy box skews the mean.
        let p50 = |mut ns: Vec<u128>| {
            ns.sort_unstable();
            ns[ns.len() / 2] as f64 / 1000.0
        };
        for kb in [300, 400, 512, 700, 1024, 2048] {
            let frame = pattern(kb * 1024);
            let mut chunked = host_session(cfg.clone(), true);
            let (mut first, mut last) = (Vec::new(), Vec::new());
            for i in 0..n {
                let t0 = std::time::Instant::now();
                let mut t_first = None;
                chunked
                    .seal_frame_chunks_at(&frame, u64::from(i), 0, i, &mut |chunk, send| {
                        t_first.get_or_insert_with(|| t0.elapsed());
                        let refs: Vec<&[u8]> = chunk.iter().map(|b| b.as_slice()).collect();
                        send(&refs).map(|_| ())
                    })
                    .unwrap();
                last.push(t0.elapsed().as_nanos());
                first.push(t_first.expect("the sink ran").as_nanos());
            }
            let mut whole_us = [0f64; 2];
            for (slot, lanes) in whole_us.iter_mut().zip([true, false]) {
                let mut whole = host_session(cfg.clone(), true);
                whole.seal_two_lane = lanes;
                let mut took = Vec::new();
                for i in 0..n {
                    let t0 = std::time::Instant::now();
                    let wires = whole.seal_frame_at(&frame, u64::from(i), 0, i).unwrap();
                    let refs: Vec<&[u8]> = wires.iter().map(|b| b.as_slice()).collect();
                    whole.send_sealed(&refs).unwrap();
                    took.push(t0.elapsed().as_nanos());
                    whole.reclaim_wires(wires);
                }
                *slot = p50(took);
            }
            println!(
                "{kb} KB, {} wires, p50: chunked first {:.1} us, last {:.1} us | whole two-lane {:.1} us, one lane {:.1} us",
                chunked.frame_wire_len(&frame, 0) / (1408 + crate::packet::WIRE_OVERHEAD),
                p50(first),
                p50(last),
                whole_us[0],
                whole_us[1]
            );
        }
    }

    /// A windowed PyroWave AU seals as a head block with all the parity and tail blocks with
    /// none: a lost head shard is rebuilt, a lost tail shard leaves only its window empty, and
    /// the partial carries everything else intact.
    #[test]
    fn a_pyrowave_au_protects_its_head_only() {
        use crate::packet::USER_FLAG_CHUNK_ALIGNED;
        let mk = |role| Config {
            role,
            fec: FecConfig {
                scheme: FecScheme::Gf16,
                fec_percent: 10,
                max_data_per_block: 64,
            },
            shard_payload: 1024,
            max_frame_bytes: 8 * 1024 * 1024,
            loopback_drop_period: 0,
        };
        let (wire, c) = loopback_pair(0, 0);
        let mut client = Session::new(mk(Role::Client), media(false), Box::new(c)).unwrap();
        client.set_deliver_partial_frames(true);
        let (spare, _) = loopback_pair(0, 0);
        let mut host = Session::new(mk(Role::Host), media(false), Box::new(spare)).unwrap();

        let au = crate::pyrowave::windowed_au(1024, 11, 190);
        let wires = host
            .seal_frame_at(&au, 1_000, USER_FLAG_CHUNK_ALIGNED, 0)
            .unwrap();
        assert_eq!(
            wires.len(),
            201 + 4,
            "four head parity shards, none on the tail"
        );
        for (i, w) in wires.iter().enumerate() {
            if i != 3 && i != 100 {
                wire.send(w).unwrap();
            }
        }
        // A newer frame ages the lossy one out as a partial.
        let next = crate::pyrowave::windowed_au(1024, 11, 190);
        for w in host
            .seal_frame_at(&next, 200_000_000, USER_FLAG_CHUNK_ALIGNED, 1)
            .unwrap()
        {
            wire.send(&w).unwrap();
        }
        let mut partial = None;
        loop {
            match client.poll_frame() {
                Ok(f) if !f.complete => partial = Some(f),
                Ok(f) => assert_eq!(f.frame_index, 1, "only the clean frame completes"),
                Err(PunktfunkError::NoFrame) => break,
                Err(e) => panic!("unexpected: {e}"),
            }
        }
        let p = partial.expect("the lossy frame arrives partial");
        for (w, (got, sent)) in p.data.chunks(1024).zip(au.chunks(1024)).enumerate() {
            if w == 100 {
                assert!(got.iter().all(|&b| b == 0), "the lost tail window is empty");
            } else {
                assert_eq!(got, sent, "window {w}");
            }
        }
    }

    /// On a lossy link the same AU keeps its head block and floor, and each tail block carries
    /// its percent: a lost tail shard is rebuilt with the head shard. Off again, only the head
    /// carries parity.
    #[test]
    fn a_pyrowave_au_on_a_lossy_link_protects_its_whole_frame() {
        use crate::packet::USER_FLAG_CHUNK_ALIGNED;
        let mk = |role| Config {
            role,
            fec: FecConfig {
                scheme: FecScheme::Gf16,
                fec_percent: 10,
                max_data_per_block: 64,
            },
            shard_payload: 1024,
            max_frame_bytes: 8 * 1024 * 1024,
            loopback_drop_period: 0,
        };
        let (wire, c) = loopback_pair(0, 0);
        let mut client = Session::new(mk(Role::Client), media(false), Box::new(c)).unwrap();
        client.set_deliver_partial_frames(true);
        let (spare, _) = loopback_pair(0, 0);
        let mut host = Session::new(mk(Role::Host), media(false), Box::new(spare)).unwrap();

        let au = crate::pyrowave::windowed_au(1024, 11, 190);
        host.set_whole_frame_parity(true);
        let wires = host
            .seal_frame_at(&au, 1_000, USER_FLAG_CHUNK_ALIGNED, 0)
            .unwrap();
        // Tail blocks of 64, 64 and 62 shards carry 7 each at 10 %; the head keeps its 4.
        assert_eq!(wires.len(), 201 + 4 + 3 * 7);
        for (i, w) in wires.iter().enumerate() {
            if i != 3 && i != 100 {
                wire.send(w).unwrap();
            }
        }
        let f = client.poll_frame().expect("the frame completes");
        assert!(f.complete);
        assert_eq!(f.data, au);
        assert_eq!(client.stats().fec_recovered_shards, 2);

        host.set_whole_frame_parity(false);
        let wires = host
            .seal_frame_at(&au, 2_000, USER_FLAG_CHUNK_ALIGNED, 1)
            .unwrap();
        assert_eq!(wires.len(), 201 + 4, "back on the head only");
    }

    /// Partials go up when they can no longer complete, not a loss window later: a newer
    /// frame's first packet hands the short one up, unless a NACK is out for it, and a frame
    /// let go on its head waits for the head's parity. One with its head whole is a picture,
    /// not a dropped frame; its holes count as loss.
    #[test]
    fn a_short_pyrowave_frame_goes_up_when_it_cannot_complete() {
        use crate::packet::USER_FLAG_CHUNK_ALIGNED;
        let mk = |role| Config {
            role,
            fec: FecConfig {
                scheme: FecScheme::Gf16,
                fec_percent: 10,
                max_data_per_block: 64,
            },
            shard_payload: 1024,
            max_frame_bytes: 8 * 1024 * 1024,
            loopback_drop_period: 0,
        };
        let (wire, c) = loopback_pair(0, 0);
        let mut client = Session::new(mk(Role::Client), media(false), Box::new(c)).unwrap();
        client.set_deliver_partial_frames(true);
        let (spare, _) = loopback_pair(0, 0);
        let mut host = Session::new(mk(Role::Host), media(false), Box::new(spare)).unwrap();
        let au = crate::pyrowave::windowed_au(1024, 11, 40);
        // 51 data shards, then 4 head parity; `keep` picks by wire position.
        let mut send = |index: u32, pts_ms: u64, keep: &dyn Fn(usize) -> bool| {
            let wires = host
                .seal_frame_at(&au, pts_ms * 1_000_000, USER_FLAG_CHUNK_ALIGNED, index)
                .unwrap();
            for (i, w) in wires.iter().enumerate() {
                if keep(i) {
                    wire.send(w).unwrap();
                }
            }
        };
        let poll = |client: &mut Session| {
            let mut got = Vec::new();
            loop {
                match client.poll_frame() {
                    Ok(f) => got.push((f.frame_index, f.complete)),
                    Err(PunktfunkError::NoFrame) => return got,
                    Err(e) => panic!("unexpected: {e}"),
                }
            }
        };

        // A tail shard lost; the next frame, 16 ms on, hands it up before itself completes.
        send(0, 0, &|i| i != 30);
        assert_eq!(poll(&mut client), vec![]);
        send(1, 16, &|_| true);
        assert_eq!(poll(&mut client), vec![(0, false), (1, true)]);
        let st = client.stats();
        assert_eq!(
            (
                st.frames_dropped,
                st.partial_shards_lost,
                st.dead_shards_lost
            ),
            (0, 1, 0)
        );

        // Held for a NACK, the newer frame does not take it.
        send(2, 33, &|i| i != 30);
        client.set_partial_hold(Some(2));
        send(3, 50, &|_| true);
        assert_eq!(poll(&mut client), vec![(3, true)]);
        assert!(client.release_partial(2, true), "its head is whole");
        assert_eq!(poll(&mut client), vec![(2, false)]);

        // A head shard lost too: let go on its head, it waits for the head's parity.
        send(4, 66, &|i| i < 51 && i != 3 && i != 30);
        assert_eq!(poll(&mut client), vec![]);
        assert!(
            !client.release_partial(4, true),
            "the head waits for its parity"
        );
        send(4, 66, &|i| i >= 51);
        assert_eq!(poll(&mut client), vec![]);
        assert!(client.release_partial(4, true));
        assert_eq!(poll(&mut client), vec![(4, false)]);
        assert_eq!(client.stats().frames_dropped, 0);

        // Five head shards lost and no parity: no picture goes up, the frame is dropped.
        send(5, 83, &|i| (5..51).contains(&i));
        send(6, 100, &|_| true);
        assert_eq!(poll(&mut client), vec![(6, true)]);
        assert_eq!(client.stats().frames_dropped, 1);
    }

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 + 7) as u8).collect()
    }

    /// A dead seal lane must fall back to a single-lane seal of the whole frame, and the
    /// corpse must be dropped so the next large frame respawns a fresh lane.
    #[test]
    fn dead_seal_lane_falls_back_to_single_lane_whole_frame() {
        let mut opt = host_session(host_cfg(FecScheme::Gf16, 20), true);
        let mut refr = host_session(host_cfg(FecScheme::Gf16, 20), true);
        // Worker already gone: both far ends dropped, so `send` fails immediately and
        // hands the job (back half of the frame) back.
        let (to_worker, jobs) = std::sync::mpsc::sync_channel::<SealJob>(1);
        let (done_tx, from_worker) = std::sync::mpsc::sync_channel::<SealJob>(1);
        drop(jobs);
        drop(done_tx);
        opt.seal_lane = Some(SealLane {
            to_worker,
            from_worker,
        });
        let frame = pattern(20000); // > TWO_LANE_MIN_PACKETS wire packets → takes the split path
        let got = opt.seal_frame(&frame, 7, 0).unwrap();
        let want = seal_one_by_one(&mut refr, &frame, 7, 0);
        assert_eq!(got, want, "fallback must seal the whole frame, not half");
        assert!(
            opt.seal_lane.is_none(),
            "the dead lane must be dropped, not retried forever"
        );
        opt.reclaim_wires(got);
        let got2 = opt.seal_frame(&frame, 8, 1).unwrap();
        let want2 = seal_one_by_one(&mut refr, &frame, 8, 1);
        assert_eq!(got2, want2);
        assert!(
            opt.seal_lane.is_some(),
            "a fresh lane respawns on the next large frame"
        );
    }

    /// AU memory that holds a previous AU's bytes, as a reused buffer does.
    struct DirtyMemory;
    struct DirtyStore(Vec<u8>);
    impl crate::au::AuStore for DirtyStore {
        fn bytes(&self) -> &[u8] {
            &self.0
        }
        fn bytes_mut(&mut self) -> &mut [u8] {
            &mut self.0
        }
    }
    impl crate::au::AuMemory for DirtyMemory {
        fn take(&self, len: usize) -> Option<Box<dyn crate::au::AuStore>> {
            Some(Box::new(DirtyStore(vec![0xAA; len])))
        }
    }

    /// A chunk-aligned frame that loses tail shards past FEC is delivered once it ages out
    /// (`complete: false`, survivors at exact offsets, holes zero-filled even in reused
    /// memory). Unflagged AUs still drop, even with the opt-in on.
    #[test]
    fn partial_delivery_of_chunk_aligned_frames() {
        use crate::packet::USER_FLAG_CHUNK_ALIGNED;
        let mk = |role| Config {
            role,
            fec: FecConfig {
                scheme: FecScheme::Gf16,
                fec_percent: 0, // no parity — any drop leaves a hole
                max_data_per_block: 64,
            },
            shard_payload: 1024,
            max_frame_bytes: 8 * 1024 * 1024,
            loopback_drop_period: 0,
        };
        let (h, c) = crate::transport::loopback_pair(3, 1);
        let mut host = Session::new(mk(Role::Host), media(false), Box::new(h)).unwrap();
        let mut client = Session::new(mk(Role::Client), media(false), Box::new(c)).unwrap();
        client.set_deliver_partial_frames(true);
        client.set_au_memory(std::sync::Arc::new(DirtyMemory));

        // The loopback drops datagrams 0, 3, 6: one filler ahead keeps the two head shards.
        host.submit_frame(&pattern(1024), 500, USER_FLAG_CHUNK_ALIGNED)
            .unwrap();
        let frame = crate::pyrowave::windowed_au(1024, 2, 6);
        host.submit_frame(&frame, 1_000, USER_FLAG_CHUNK_ALIGNED)
            .unwrap();
        // Age the incomplete frame off the hard index window: push enough newer complete
        // frames past it, and collect everything the client emits.
        let mut got_partial = None;
        let mut completes = 0;
        for i in 0..80u64 {
            let filler = pattern(1024);
            host.submit_frame(&filler, 2_000 + i, USER_FLAG_CHUNK_ALIGNED)
                .unwrap();
            loop {
                match client.poll_frame() {
                    Ok(f) if !f.complete => got_partial = Some(f),
                    Ok(_) => completes += 1,
                    Err(PunktfunkError::NoFrame) => break,
                    Err(e) => panic!("unexpected: {e}"),
                }
            }
        }
        let p = got_partial.expect("the lossy frame must be delivered partial");
        assert_eq!(p.pts_ns, 1_000);
        assert_eq!(p.data.len(), frame.len());
        assert!(p.flags & USER_FLAG_CHUNK_ALIGNED != 0);
        let mut zero_windows = 0;
        for w in 0..8 {
            let win = &p.data[w * 1024..(w + 1) * 1024];
            if win.iter().all(|&b| b == 0) {
                zero_windows += 1;
            } else {
                assert_eq!(win, &frame[w * 1024..(w + 1) * 1024], "window {w} corrupt");
            }
        }
        // loopback_pair(3, _) drops every 3rd datagram, so several of the 8 shards are
        // gone — the exact count depends on phase; some zeroed, every survivor intact.
        assert!(
            (1..8).contains(&zero_windows),
            "dropped shards zero-filled (got {zero_windows})"
        );
        assert!(completes > 40, "surviving filler frames flow normally");

        // Control: without the chunk-aligned flag the same loss is a drop, opt-in or not.
        let (h2, c2) = crate::transport::loopback_pair(3, 1);
        let mut host2 = Session::new(mk(Role::Host), media(false), Box::new(h2)).unwrap();
        let mut client2 = Session::new(mk(Role::Client), media(false), Box::new(c2)).unwrap();
        client2.set_deliver_partial_frames(true);
        host2.submit_frame(&pattern(8 * 1024), 1_000, 0).unwrap();
        let mut saw_partial = false;
        for i in 0..80u64 {
            host2.submit_frame(&pattern(1024), 2_000 + i, 0).unwrap();
            loop {
                match client2.poll_frame() {
                    Ok(f) => saw_partial |= !f.complete,
                    Err(PunktfunkError::NoFrame) => break,
                    Err(e) => panic!("unexpected: {e}"),
                }
            }
        }
        assert!(
            !saw_partial,
            "unflagged AUs must never be delivered partial"
        );
    }

    /// Chunk-aligned sessions do not renegotiate mid-session (`design/shard-payload-reneg.md`):
    /// `Welcome::shard_payload` is fixed at handshake, host packetizes at it, the client
    /// parse window is [`Session::shard_payload`], and partial delivery zero-fills exact
    /// windows of it. Pin 1216 (typical VPN MTU budget) and 512 (floor): frames deliver,
    /// loss is whole windows, window math matches the session value.
    #[test]
    fn chunk_aligned_sessions_work_at_clamped_shard_sizes() {
        use crate::packet::USER_FLAG_CHUNK_ALIGNED;
        for shard in [1216usize, crate::config::MIN_SHARD_PAYLOAD] {
            let mk = |role| Config {
                role,
                fec: FecConfig {
                    scheme: FecScheme::Gf16,
                    fec_percent: 0, // no parity — any drop leaves a hole
                    max_data_per_block: 64,
                },
                shard_payload: shard,
                max_frame_bytes: 8 * 1024 * 1024,
                loopback_drop_period: 0,
            };
            let (h, c) = crate::transport::loopback_pair(3, 1);
            let mut host = Session::new(mk(Role::Host), media(true), Box::new(h)).unwrap();
            let mut client = Session::new(mk(Role::Client), media(true), Box::new(c)).unwrap();
            client.set_deliver_partial_frames(true);
            // Parse window every embedder walks is the clamped session value.
            assert_eq!(client.shard_payload(), shard);
            assert_eq!(host.shard_payload(), shard);

            // The loopback drops datagrams 0, 3, 6: one filler ahead keeps the two head shards.
            host.submit_frame(&pattern(shard), 500, USER_FLAG_CHUNK_ALIGNED)
                .unwrap();
            let frame = crate::pyrowave::windowed_au(shard, 2, 6);
            host.submit_frame(&frame, 1_000, USER_FLAG_CHUNK_ALIGNED)
                .unwrap();
            let mut got_partial = None;
            let mut completes = 0;
            for i in 0..80u64 {
                host.submit_frame(&pattern(shard), 2_000 + i, USER_FLAG_CHUNK_ALIGNED)
                    .unwrap();
                loop {
                    match client.poll_frame() {
                        Ok(f) if !f.complete => got_partial = Some(f),
                        Ok(_) => completes += 1,
                        Err(PunktfunkError::NoFrame) => break,
                        Err(e) => panic!("shard {shard}: unexpected: {e}"),
                    }
                }
            }
            let p = got_partial.expect("the lossy frame must be delivered partial");
            assert_eq!(p.data.len(), frame.len(), "shard {shard}");
            // Loss lands on exact `shard`-sized windows: zeroed for dropped datagrams,
            // byte-identical survivors — nothing spliced across windows.
            let mut zero_windows = 0;
            for w in 0..8 {
                let win = &p.data[w * shard..(w + 1) * shard];
                if win.iter().all(|&b| b == 0) {
                    zero_windows += 1;
                } else {
                    assert_eq!(
                        win,
                        &frame[w * shard..(w + 1) * shard],
                        "shard {shard}: window {w} corrupt"
                    );
                }
            }
            assert!(
                (1..8).contains(&zero_windows),
                "shard {shard}: dropped shards zero-filled (got {zero_windows})"
            );
            assert!(
                completes > 40,
                "shard {shard}: surviving filler frames flow normally"
            );
        }
    }

    /// Mid-session shard swap over the sealed loopback (`design/shard-payload-reneg.md`):
    /// shrink, jumbo grow, revert through one crypto/replay stream. Assert delivered
    /// frames byte-identical — never the mere absence of errors.
    #[test]
    fn mid_session_shard_swap_delivers_frames_over_the_sealed_wire() {
        let mk = |role: Role| {
            let mut c = host_cfg(FecScheme::Gf16, 20);
            c.role = role;
            c.shard_payload = 1408;
            c.fec.max_data_per_block = 64;
            c
        };
        let (ht, ct) = loopback_pair(0, 0);
        let mut host = Session::new(mk(Role::Host), media(true), Box::new(ht)).unwrap();
        let mut client = Session::new(mk(Role::Client), media(true), Box::new(ct)).unwrap();

        let phases: [(usize, &[usize]); 4] = [
            (1408, &[3000, 3 * 1408]),    // negotiated default (incl. exact multiple)
            (512, &[2000, 5 * 512 + 17]), // shrink
            (8908, &[100_000]),           // grow to jumbo (9000-MTU)
            (1216, &[2 * 1216 + 9]),      // revert
        ];
        let mut pts = 0u64;
        let mut delivered = 0usize;
        for (shard, lens) in phases {
            host.set_shard_payload(shard).unwrap();
            assert_eq!(host.shard_payload(), shard);
            for &len in lens {
                pts += 1_000_000;
                let src = pattern(len);
                host.submit_frame(&src, pts, 0).unwrap();
                let f = client
                    .poll_frame()
                    .unwrap_or_else(|e| panic!("shard {shard}: frame must be DELIVERED ({e})"));
                assert_eq!(
                    f.data, src,
                    "shard {shard}: {len} B frame must be byte-identical"
                );
                assert!(f.complete);
                delivered += 1;
            }
        }
        assert_eq!(delivered, 6, "every submitted frame must be delivered");
        // Host-only setter: a client must refuse it, and an invalid size must not stick.
        assert!(client.set_shard_payload(1408).is_err());
        assert!(
            host.set_shard_payload(1407).is_err(),
            "odd must be rejected"
        );
        assert!(
            host.set_shard_payload(crate::config::max_shard_payload() + 2)
                .is_err(),
            "oversized must be rejected"
        );
        assert_eq!(host.shard_payload(), 1216, "failed swaps must not stick");
    }

    fn v2_pair(drop_period: u32) -> (Session, Session) {
        v2_pair_keyed(drop_period, None)
    }

    fn v2_pair_keyed(drop_period: u32, keys: Option<MediaKeys>) -> (Session, Session) {
        v2_pair_with(drop_period, keys, None, false)
    }

    /// Sealed under `suite`, the header in the clear when `clear`.
    fn v2_pair_sealed(
        drop_period: u32,
        suite: crate::crypto::MediaSuite,
        clear: bool,
    ) -> (Session, Session) {
        v2_pair_with(drop_period, Some(media_keys(suite)), None, clear)
    }

    /// `clock` is the host's alone; the client reads wire time against its origin.
    fn v2_pair_with(
        drop_period: u32,
        keys: Option<MediaKeys>,
        clock: Option<std::sync::Arc<crate::quic::v2::clock::SessionClock>>,
        clear_placement: bool,
    ) -> (Session, Session) {
        let mk = |role: Role| {
            let mut c = host_cfg(FecScheme::Gf16, 25);
            c.role = role;
            c.shard_payload = 512;
            c
        };
        let media = MediaV2 {
            clock_origin_ns: clock
                .as_ref()
                .map_or(1_700_000_000_000_000_000, |c| c.origin_ns()),
            keys,
            clock: None,
            clear_placement,
        };
        let (ht, ct) = loopback_pair(drop_period, 0);
        let host_media = MediaV2 {
            clock,
            ..media.clone()
        };
        let host = Session::new(mk(Role::Host), host_media, Box::new(ht)).unwrap();
        let client = Session::new(mk(Role::Client), media, Box::new(ct)).unwrap();
        (host, client)
    }

    /// A frame from before the newest epoch is dropped, across the u8 wrap; equal and newer pass.
    #[test]
    fn a_frame_behind_the_newest_epoch_is_dropped() {
        let (_host, mut client) = v2_pair(0);
        assert!(
            !client.behind_epoch(250),
            "the first epoch seen sets the mark"
        );
        assert!(!client.behind_epoch(250));
        assert!(!client.behind_epoch(2), "2 is six past 250");
        assert!(client.behind_epoch(250), "an encode from before the switch");
        assert!(client.behind_epoch(1));
        assert!(!client.behind_epoch(2));
    }

    /// A host clock puts session time on the wire: each frame reaches the client at the value
    /// its `HostTiming` names, near the capture time it left with.
    #[test]
    fn v2_frames_carry_the_host_session_clock() {
        let clock = std::sync::Arc::new(crate::quic::v2::clock::SessionClock::new());
        let (mut host, mut client) = v2_pair_with(0, None, Some(clock.clone()), false);
        for len in [100, 8 * 512 + 1] {
            let pts = crate::quic::wall_clock_ns();
            host.submit_frame(&pattern(len), pts, 0).unwrap();
            let f = client.poll_frame().unwrap();
            assert_eq!(f.pts_ns, clock.video_to_wire(pts));
            assert!(f.pts_ns.abs_diff(pts) < 50_000_000, "{} vs {pts}", f.pts_ns);
        }
    }

    fn media_keys(suite: crate::crypto::MediaSuite) -> MediaKeys {
        MediaKeys::derive(&[0x42; 32], suite)
    }

    /// Two screens interleave on one session, sealed or not, header clear or not: each frame
    /// comes back on its stream with its own index and epoch. Without screens the second is dropped.
    #[test]
    fn v2_screens_interleave_on_their_own_streams() {
        let origin = 1_700_000_000_000_000_000u64;
        let send = |host: &mut Session, stream: u8, epoch: u8, index: u32, len: usize| {
            host.set_stream(stream);
            host.set_epoch(epoch);
            let pts = origin + u64::from(index + 1) * 1_000_000;
            let wires = host.seal_frame_at(&pattern(len), pts, 0, index).unwrap();
            let refs: Vec<&[u8]> = wires.iter().map(|w| w.as_slice()).collect();
            host.send_sealed(&refs).unwrap();
        };
        let suite = crate::crypto::MediaSuite::Aes128Gcm;
        for (pair, screens) in [
            (v2_pair(0), true),
            (v2_pair_sealed(0, suite, true), true),
            (v2_pair_sealed(0, suite, false), false),
        ] {
            let (mut host, mut client) = pair;
            client.set_screens(screens);
            let second = crate::packet::screen_stream(1);
            // The same indexes on both streams, and the second screen's epoch behind the first's.
            for i in 0..4u32 {
                send(&mut host, 0, 3, i, 2000 + i as usize);
                send(&mut host, second, 0, i, 700);
            }
            let mut got = Vec::new();
            while let Ok(f) = client.poll_frame() {
                assert_eq!(f.data, pattern(f.data.len()));
                got.push((f.stream, f.frame_index, f.epoch, f.data.len()));
            }
            let first: Vec<_> = (0..4u32).map(|i| (0, i, 3, 2000 + i as usize)).collect();
            let other: Vec<_> = (0..4u32).map(|i| (second, i, 0, 700)).collect();
            let want: Vec<_> = if screens {
                first
                    .iter()
                    .zip(&other)
                    .flat_map(|(a, b)| [*a, *b])
                    .collect()
            } else {
                first
            };
            assert_eq!(got, want, "screens {screens}");
        }
    }

    /// Whole frames of every shape cross the `punktfunk/2` wire byte-identical, with their
    /// capture time, flags and epoch, and probe filler stays out of the video index space.
    #[test]
    fn v2_frames_cross_the_wire_with_their_epoch() {
        let (mut host, mut client) = v2_pair(0);
        let origin = 1_700_000_000_000_000_000u64;
        for (i, len) in [
            0usize,
            1,
            511,
            512,
            513,
            8 * 512,
            8 * 512 + 1,
            100 * 512 + 3,
        ]
        .into_iter()
        .enumerate()
        {
            host.set_epoch(i as u8);
            let src = pattern(len);
            let pts = origin + (i as u64 + 1) * 16_666_000;
            host.submit_frame(&src, pts, crate::packet::USER_FLAG_RECOVERY_ANCHOR)
                .unwrap();
            let f = client.poll_frame().unwrap();
            assert_eq!((f.data.len(), f.epoch, f.pts_ns), (len, i as u8, pts));
            assert_eq!(f.data, src);
            assert!(f.flags & crate::packet::USER_FLAG_RECOVERY_ANCHOR != 0);
        }
        host.submit_probe_frame(&pattern(500), origin).unwrap();
        let probe = client.poll_frame().unwrap();
        assert!(probe.flags & crate::packet::FLAG_PROBE as u32 != 0);
    }

    /// A train is its data packets alone, reported once. The stream's parity stands after it.
    #[test]
    fn an_opening_train_is_reported_once() {
        let origin = 1_700_000_000_000_000_000;
        let (mut host, mut client) = v2_pair(0);
        client.set_note_arrivals(true);
        client.set_measure_train(true);
        host.submit_probe_frame(&pattern(9_000), origin).unwrap();
        client.poll_frame().unwrap();
        assert!(!client.train_arriving(), "a speed test's burst is no train");
        assert_eq!(client.take_train(), None);

        assert_eq!(host.submit_train(origin).unwrap(), (32, 0));
        assert_eq!(host.fec_percent(), 25);
        let filler = client.poll_frame().unwrap();
        assert!(filler.flags & crate::packet::FLAG_PROBE as u32 != 0);
        assert!(client.train_arriving());
        let train = client.take_train().unwrap();
        assert_eq!((train.packets, train.last_quarter), (Some(32), Some(8)));
        host.submit_train(origin).unwrap();
        client.poll_frame().unwrap();
        assert_eq!(
            (client.take_train(), client.train_arriving()),
            (None, false)
        );
        assert_eq!(client.take_arrivals(), [], "no video frame came");
    }

    /// Once video has started, or without [`Session::set_measure_train`], a train is not
    /// reported.
    #[test]
    fn a_train_behind_video_is_not_reported() {
        let origin = 1_700_000_000_000_000_000;
        for measured in [true, false] {
            let (mut host, mut client) = v2_pair(0);
            client.set_note_arrivals(true);
            client.set_measure_train(measured);
            if measured {
                host.submit_frame(&pattern(5_000), origin, 0).unwrap();
                client.poll_frame().unwrap();
            }
            host.submit_train(origin).unwrap();
            client.poll_frame().unwrap();
            assert_eq!(client.take_train(), None);
        }
    }

    /// Parity repairs a dropped shard on the v2 wire.
    #[test]
    fn v2_parity_repairs_loss() {
        // Every 17th packet: at most one loss in any 8 + 2 block, always within parity.
        let (mut host, mut client) = v2_pair(17);
        let mut got = 0;
        for i in 0..20u64 {
            let src = pattern(20 * 512 + i as usize);
            host.submit_frame(&src, 1_700_000_000_000_000_000 + i * 1_000_000, 0)
                .unwrap();
            if let Ok(f) = client.poll_frame() {
                assert_eq!(f.data, src);
                got += 1;
            }
        }
        assert_eq!(got, 20);
        assert!(client.stats().fec_recovered_shards > 0);
    }

    /// A streamed frame in slice mode reassembles on the v2 wire whichever block lands first.
    #[test]
    fn v2_streamed_slices_reassemble() {
        let (mut host, mut client) = v2_pair(0);
        let src = pattern(40 * 512 + 9);
        let mut au = host
            .begin_streamed_frame_at(5, crate::packet::USER_FLAG_SLICE_STREAM, 3)
            .unwrap();
        let mut wires = Vec::new();
        for chunk in src.chunks(17 * 512) {
            wires.extend(host.seal_streamed_chunk(&mut au, chunk, true).unwrap());
        }
        wires.extend(host.seal_streamed_finish(au).unwrap());
        wires.reverse();
        let refs: Vec<&[u8]> = wires.iter().map(|w| w.as_slice()).collect();
        host.send_sealed(&refs).unwrap();
        let f = client.poll_frame().unwrap();
        assert_eq!((f.frame_index, f.data.len()), (3, src.len()));
        assert_eq!(f.data, src);
    }

    /// A frame short more than its parity completes once the host reseals the packets it
    /// lacks from their tapped plaintext: fresh numbers pass the client's replay window,
    /// which has seen the originals' neighbours, and the reassembler places them by header.
    #[test]
    fn a_resealed_packet_completes_a_short_frame() {
        for (suite, clear) in suites_and_modes() {
            let (mut host, mut client) = v2_pair_sealed(0, suite, clear);
            host.tap_plaintext(true);
            let src = pattern(40 * 512 + 9);
            let wires = host.seal_frame(&src, 1_700_000_000_000_000_000, 0).unwrap();
            let mut plain = Vec::new();
            host.drain_plaintext(|p| plain.push(p.to_vec()));
            assert_eq!(plain.len(), wires.len());
            let kept: Vec<&[u8]> = wires
                .iter()
                .enumerate()
                .filter(|(i, _)| !(3..6).contains(i))
                .map(|(_, w)| w.as_slice())
                .collect();
            host.send_sealed(&kept).unwrap();
            assert!(matches!(client.poll_frame(), Err(PunktfunkError::NoFrame)));
            assert_eq!(client.missing_shards(0, 16), Some(vec![3, 4, 5]));
            assert!(client.frame_in_flight(0));
            let resent: Vec<Vec<u8>> = (3..6).map(|i| host.reseal(&plain[i]).unwrap()).collect();
            let refs: Vec<&[u8]> = resent.iter().map(Vec::as_slice).collect();
            host.send_sealed(&refs).unwrap();
            let f = client.poll_frame().expect("the resend completes the frame");
            assert_eq!(f.data, src, "{suite:?} clear {clear}");
            assert!(!client.frame_in_flight(0), "a completed frame asks nothing");
            // Parity covered two of the three; the rest land after the frame and are late.
            assert!(client.poll_frame().is_err());
            // The original sealing replayed is refused: its number was seen.
            host.send_sealed(&[wires[0].as_slice()]).unwrap();
            let before = client.stats().packets_dropped;
            assert!(client.poll_frame().is_err());
            assert_eq!(client.stats().packets_dropped, before + 1);
        }
    }

    /// Sealed v2 media crosses under both suites, and every packet is 16 bytes longer than the
    /// unsealed one: the tag, no sequence prefix.
    #[test]
    fn v2_sealed_frames_cross_under_both_suites() {
        for (suite, clear) in suites_and_modes() {
            let (mut host, mut client) = v2_pair_sealed(0, suite, clear);
            for i in 0..6usize {
                let src = pattern(i * 3000 + 1);
                host.submit_frame(&src, 1_700_000_000_000_000_000 + i as u64 * 1000, 0)
                    .unwrap();
                assert_eq!(
                    client.poll_frame().unwrap().data,
                    src,
                    "{suite:?} clear {clear} frame {i}"
                );
            }
            let wires = host.seal_frame(&pattern(100), 0, 0).unwrap();
            assert_eq!(
                wires[0].len(),
                crate::packet::V2_HEADER_LEN + 512 + crate::crypto::TAG_LEN
            );
        }
    }

    /// A tampered clear prefix fails the tag, a replayed packet is dropped, and a frame that
    /// straddles a key change opens on both sides of it.
    #[test]
    fn v2_sealed_wire_resists_tamper_and_replay_across_a_key_change() {
        for clear in [false, true] {
            let (mut host, mut client) =
                v2_pair_sealed(0, crate::crypto::MediaSuite::Aes128Gcm, clear);
            host.next_seq = crate::crypto::MEDIA_KEY_PACKETS - 3;
            let src = pattern(20 * 512);
            let wires = host.seal_frame(&src, 1_700_000_000_000_000_000, 0).unwrap();
            assert!(wires.len() > 6, "the frame must straddle the key change");
            let mut tampered = wires[0].clone();
            tampered[0] = crate::packet::V2_STREAM_PROBE;
            let refs: Vec<&[u8]> = std::iter::once(tampered.as_slice())
                .chain(wires.iter().map(|w| w.as_slice()))
                .chain(std::iter::once(wires[1].as_slice()))
                .collect();
            host.send_sealed(&refs).unwrap();
            let f = client.poll_frame().unwrap();
            assert_eq!(f.data, src, "clear {clear}");
            assert!(matches!(client.poll_frame(), Err(PunktfunkError::NoFrame)));
            assert_eq!(client.stats().packets_received as usize, wires.len());
            assert!(
                client.stats().packets_dropped >= 1,
                "the replayed packet is dropped"
            );
        }
    }

    /// Both suites, each with the header sealed and in the clear.
    fn suites_and_modes() -> impl Iterator<Item = (crate::crypto::MediaSuite, bool)> {
        use crate::crypto::MediaSuite;
        [MediaSuite::Aes128Gcm, MediaSuite::ChaCha20Poly1305]
            .into_iter()
            .flat_map(|s| [(s, false), (s, true)])
    }

    /// With the header in the clear, every data shard after its block's first opens straight
    /// into the frame; sealed, none can.
    #[test]
    fn clear_placement_opens_shards_into_their_frame() {
        for (suite, clear) in suites_and_modes() {
            let (mut host, mut client) = v2_pair_sealed(0, suite, clear);
            client.perf = Some(PumpPerf::default());
            let src = pattern(40 * 512 + 9);
            host.submit_frame(&src, 1_700_000_000_000_000_000, 0)
                .unwrap();
            assert_eq!(
                client.poll_frame().unwrap().data,
                src,
                "{suite:?} clear {clear}"
            );
            let p = client.take_pump_perf().unwrap();
            if clear {
                // 41 data shards in blocks of 8: one copy opens each of the 6 blocks.
                assert_eq!(p.placed, 41 - 6, "{suite:?}");
            } else {
                assert_eq!(p.placed, 0, "{suite:?}");
            }
        }
    }

    /// A forged packet whose clear header names an empty slot of a frame in flight fails its
    /// tag there: the slot stays unclaimed and the real shard fills it.
    #[test]
    fn a_forged_clear_header_cannot_claim_a_slot() {
        let (mut host, mut client) = v2_pair_sealed(0, crate::crypto::MediaSuite::Aes128Gcm, true);
        let src = pattern(8 * 512);
        let wires = host.seal_frame(&src, 1_700_000_000_000_000_000, 0).unwrap();
        // Packet 1 relabelled as shard 5 (`shard u16` at bytes 22..24): its tag no longer fits.
        let mut forged = wires[1].clone();
        forged[22..24].copy_from_slice(&5u16.to_le_bytes());
        let refs: Vec<&[u8]> = std::iter::once(wires[0].as_slice())
            .chain(std::iter::once(forged.as_slice()))
            .chain(wires[1..].iter().map(|w| w.as_slice()))
            .collect();
        host.send_sealed(&refs).unwrap();
        assert_eq!(client.poll_frame().unwrap().data, src);
    }

    /// The index leads, the pattern counts on from it, and a frame too short for the
    /// index is zeros rather than a panic.
    #[test]
    fn test_frame_pattern() {
        assert_eq!(test_frame(0x0102_0304, 6), [4, 3, 2, 1, 8, 9]);
        assert_eq!(test_frame(7, 3), [0, 0, 0]);
        assert!(test_frame(7, 0).is_empty());
    }

    /// A packet number far past the newest is dropped before any key is derived for it.
    #[test]
    fn v2_implausible_packet_numbers_are_dropped_unopened() {
        for clear in [false, true] {
            let (mut host, mut client) =
                v2_pair_sealed(0, crate::crypto::MediaSuite::Aes128Gcm, clear);
            host.next_seq = 3 * crate::crypto::MEDIA_KEY_PACKETS;
            host.submit_frame(&pattern(700), 1_700_000_000_000_000_000, 0)
                .unwrap();
            assert!(matches!(client.poll_frame(), Err(PunktfunkError::NoFrame)));
            assert!(client.stats().packets_dropped >= 2);
            assert_eq!(client.stats().packets_received, 0);
        }
    }

    // -- `seal_run`: counters, errors, and the lane hand-off --------------------------

    /// A host with 64-byte shards and no parity: `pattern(n * 64)` is `n` wire packets.
    fn bare_host(sealed: bool) -> Session {
        host_session(host_cfg(FecScheme::Gf16, 0), sealed)
    }

    /// A lane and the worker's two ends of it: the jobs in, the answers out.
    fn lane_and_worker_ends() -> (
        SealLane,
        std::sync::mpsc::Receiver<SealJob>,
        std::sync::mpsc::SyncSender<SealJob>,
    ) {
        let (to_worker, jobs) = std::sync::mpsc::sync_channel(1);
        let (done_tx, from_worker) = std::sync::mpsc::sync_channel(1);
        let lane = SealLane {
            to_worker,
            from_worker,
        };
        (lane, jobs, done_tx)
    }

    /// A lane whose worker seals nothing and answers every job with `result`.
    fn lane_answering(result: fn() -> Result<()>) -> SealLane {
        let (lane, jobs, done_tx) = lane_and_worker_ends();
        std::thread::spawn(move || {
            while let Ok(mut job) = jobs.recv() {
                job.result = result();
                if done_tx.send(job).is_err() {
                    break;
                }
            }
        });
        lane
    }

    #[test]
    fn a_client_session_seals_nothing() {
        let (_, mut client) = v2_pair_sealed(0, MediaSuite::Aes128Gcm, false);
        let (mut host, _) = v2_pair(0);
        let mut au = host.begin_streamed_frame_at(1, 0, 0).unwrap();
        let invalid = |r: Result<Vec<Vec<u8>>>| matches!(r, Err(PunktfunkError::InvalidArg(_)));
        assert!(invalid(client.seal_frame(&pattern(100), 0, 0)));
        assert!(invalid(client.seal_streamed_chunk(
            &mut au,
            &pattern(100),
            false
        )));
        assert!(invalid(client.seal_streamed_finish(au)));
        assert_eq!(client.next_seq, 0);
        assert_eq!(client.stats().packets_sent, 0);
    }

    /// One frame is one `frames_submitted`; `packets_sent` and `bytes_sent` are the sealed
    /// wires (tag included); the packet number runs on across frames.
    #[test]
    fn a_sealed_frame_is_counted_by_its_wires() {
        for encrypt in [true, false] {
            let mut host = host_session(host_cfg(FecScheme::Gf16, 25), encrypt);
            let (mut packets, mut bytes) = (0u64, 0u64);
            for (i, len) in [3000, 100, 20000].into_iter().enumerate() {
                let wires = host.seal_frame(&pattern(len), 5, 0).unwrap();
                packets += wires.len() as u64;
                bytes += wires.iter().map(|w| w.len() as u64).sum::<u64>();
                let s = host.stats();
                assert_eq!(
                    (s.frames_submitted, s.packets_sent, s.bytes_sent),
                    (i as u64 + 1, packets, bytes)
                );
                assert_eq!(host.next_seq, packets);
                host.reclaim_wires(wires);
            }
        }
    }

    /// A streamed AU counts its packets as they are sealed and its frame once, at finish.
    #[test]
    fn a_streamed_au_counts_its_frame_at_finish() {
        let (mut host, _) = v2_pair_sealed(0, MediaSuite::Aes128Gcm, false);
        let src = pattern(40 * 512 + 9);
        let mut au = host.begin_streamed_frame_at(5, 0, 3).unwrap();
        let mut wires = Vec::new();
        for chunk in src.chunks(17 * 512) {
            wires.extend(host.seal_streamed_chunk(&mut au, chunk, false).unwrap());
        }
        assert!(!wires.is_empty());
        let s = host.stats();
        assert_eq!(s.frames_submitted, 0);
        assert_eq!(s.packets_sent, wires.len() as u64);
        wires.extend(host.seal_streamed_finish(au).unwrap());
        let s = host.stats();
        assert_eq!(s.frames_submitted, 1);
        assert_eq!(s.packets_sent, wires.len() as u64);
        assert_eq!(
            s.bytes_sent,
            wires.iter().map(|w| w.len() as u64).sum::<u64>()
        );
        assert_eq!(host.next_seq, wires.len() as u64);
    }

    /// Armed, the perf window counts the sealed frame, its packets, and the time in FEC and
    /// AES-GCM; a take resets it.
    #[test]
    fn seal_perf_counts_the_sealed_frame() {
        let mut host = host_session(host_cfg(FecScheme::Gf16, 25), true);
        host.set_seal_perf(true);
        let wires = host.seal_frame(&pattern(20000), 5, 0).unwrap();
        let p = host.take_seal_perf().unwrap();
        assert_eq!((p.frames, p.packets), (1, wires.len() as u64));
        assert!(p.fec_ns > 0 && p.seal_ns > 0);
        let again = host.take_seal_perf().unwrap();
        assert_eq!((again.frames, again.packets, again.seal_ns), (0, 0, 0));
        let mut au = host.begin_streamed_frame_at(5, 0, 3).unwrap();
        host.seal_streamed_chunk(&mut au, &pattern(40 * 64), false)
            .unwrap();
        assert_eq!(host.take_seal_perf().unwrap().frames, 0);
        host.seal_streamed_finish(au).unwrap();
        assert_eq!(host.take_seal_perf().unwrap().frames, 1);
    }

    /// The pooled buffers return in the same order, so a reclaimed frame allocates nothing
    /// on the next one of its size, with or without the lane.
    #[test]
    fn a_reclaimed_pool_is_reused_in_order() {
        for lanes in [true, false] {
            let mut host = host_session(host_cfg(FecScheme::Gf16, 25), true);
            host.seal_two_lane = lanes;
            let first = host.seal_frame(&pattern(20000), 5, 0).unwrap();
            let ptrs: Vec<*const u8> = first.iter().map(|w| w.as_ptr()).collect();
            host.reclaim_wires(first);
            let second = host.seal_frame(&pattern(20000), 6, 0).unwrap();
            let again: Vec<*const u8> = second.iter().map(|w| w.as_ptr()).collect();
            assert_eq!(ptrs, again, "lanes={lanes}");
        }
    }

    /// The lane splits a frame of `TWO_LANE_MIN_PACKETS` and more; below that, without
    /// keys, or with `seal_two_lane` off, the frame seals in one pass. Bytes match either way.
    #[test]
    fn only_a_large_sealed_frame_takes_the_lane() {
        let rows = [
            // (sealed, two_lane, packets, lane spawned)
            (true, true, TWO_LANE_MIN_PACKETS - 1, false),
            (true, true, TWO_LANE_MIN_PACKETS, true),
            (true, false, TWO_LANE_MIN_PACKETS + 200, false),
            (false, true, TWO_LANE_MIN_PACKETS + 200, false),
        ];
        for (sealed, two_lane, packets, spawned) in rows {
            let mut opt = bare_host(sealed);
            opt.seal_two_lane = two_lane;
            let mut refr = bare_host(sealed);
            let frame = pattern(packets * 64);
            let got = opt.seal_frame(&frame, 7, 0).unwrap();
            assert_eq!(got.len(), packets, "{sealed} {two_lane} {packets}");
            assert_eq!(got, seal_one_by_one(&mut refr, &frame, 7, 0));
            assert_eq!(
                opt.seal_lane.is_some(),
                spawned,
                "{sealed} {two_lane} {packets}"
            );
        }
    }

    #[test]
    fn the_back_half_starts_at_the_middle_of_a_large_frame() {
        let min = TWO_LANE_MIN_PACKETS;
        assert_eq!(lane_split(true, 0), None);
        assert_eq!(lane_split(true, min - 1), None);
        assert_eq!(lane_split(true, min), Some(128));
        assert_eq!(lane_split(true, min + 1), Some(128));
        assert_eq!(lane_split(true, 301), Some(150));
        assert_eq!(lane_split(false, min), None);
        assert_eq!(lane_split(false, 10 * min), None);
    }

    /// A worker that dies holding the back half fails the frame: no `Ok` with half an AU,
    /// nothing counted, and the corpse is dropped so the next large frame respawns.
    #[test]
    fn a_lane_that_dies_mid_frame_fails_it() {
        let mut opt = host_session(host_cfg(FecScheme::Gf16, 20), true);
        let mut refr = host_session(host_cfg(FecScheme::Gf16, 20), true);
        // The job goes in (`_jobs` stays open) but no answer ever comes back.
        let (lane, _jobs, done_tx) = lane_and_worker_ends();
        drop(done_tx);
        opt.seal_lane = Some(lane);
        let frame = pattern(20000);
        let r = opt.seal_frame(&frame, 7, 0);
        assert!(matches!(
            r,
            Err(PunktfunkError::Unsupported("seal lane died"))
        ));
        assert!(opt.seal_lane.is_none());
        let s = opt.stats();
        assert_eq!(
            (s.frames_submitted, s.packets_sent, s.bytes_sent),
            (0, 0, 0)
        );
        // The dead frame spent its packet numbers and its frame index: gaps are legal.
        assert!(opt.next_seq > 0);
        refr.next_seq = opt.next_seq;
        refr.packetizer.begin_streamed(0, 0, None);
        let got = opt.seal_frame(&frame, 8, 1).unwrap();
        assert_eq!(got, seal_one_by_one(&mut refr, &frame, 8, 1));
        assert!(
            opt.seal_lane.is_some(),
            "the next large frame respawns the lane"
        );
    }

    /// A worker that reports a seal error fails the frame and stays in service.
    #[test]
    fn a_lane_error_fails_the_frame_and_keeps_the_lane() {
        let mut host = host_session(host_cfg(FecScheme::Gf16, 20), true);
        host.seal_lane = Some(lane_answering(|| Err(PunktfunkError::Crypto)));
        let r = host.seal_frame(&pattern(20000), 7, 0);
        assert!(matches!(r, Err(PunktfunkError::Crypto)));
        assert!(host.seal_lane.is_some());
        assert_eq!(host.stats().frames_submitted, 0);
    }

    /// A chunked frame that fails, in the sink or in the lane, counts nothing — as in
    /// `seal_run` — and the next frame counts only itself.
    #[test]
    fn a_failed_chunked_frame_counts_nothing() {
        let frame = pattern(20000);
        let mut host = host_session(host_cfg(FecScheme::Gf16, 20), true);
        let r = host.seal_frame_chunks_at(&frame, 7, 0, 0, &mut |_, _| Err(PunktfunkError::Crypto));
        assert!(matches!(r, Err(PunktfunkError::Crypto)));
        let none = |h: &Session| {
            let s = h.stats();
            (s.frames_submitted, s.packets_sent, s.bytes_sent)
        };
        assert_eq!(none(&host), (0, 0, 0), "sink refused");
        host.seal_lane = Some(lane_answering(|| Err(PunktfunkError::Crypto)));
        let r = host.seal_frame_chunks_at(&frame, 7, 0, 1, &mut |_, _| Ok(()));
        assert!(matches!(r, Err(PunktfunkError::Crypto)));
        assert_eq!(none(&host), (0, 0, 0), "lane refused");
        assert!(host.seal_lane.is_some());
        host.seal_lane = None;
        let before = host.next_seq;
        host.seal_frame_chunks_at(&frame, 7, 0, 2, &mut |_, _| Ok(()))
            .unwrap();
        let s = host.stats();
        assert_eq!(s.frames_submitted, 1);
        assert_eq!(s.packets_sent, host.next_seq - before);
    }

    /// Every wire `seal_frame_chunks_at` hands its sink, in order.
    fn chunked(sess: &mut Session, frame: &[u8], i: u32) -> Result<Vec<Vec<u8>>> {
        let mut got = Vec::new();
        sess.seal_frame_chunks_at(frame, u64::from(i), 0, i, &mut |chunk, send| {
            let refs: Vec<&[u8]> = chunk.iter().map(|b| b.as_slice()).collect();
            send(&refs)?;
            got.extend(chunk.iter().cloned());
            Ok(())
        })?;
        Ok(got)
    }

    /// The Gf16 coder, counting each block's parity it computes. `fail` refuses the parity,
    /// `panic` panics, and `slow` takes a millisecond per block.
    #[derive(Default)]
    struct ScriptedCoder {
        inner: crate::fec::Gf16Coder,
        encodes: std::sync::atomic::AtomicUsize,
        fail: std::sync::atomic::AtomicBool,
        panic: bool,
        slow: bool,
    }

    impl ErasureCoder for ScriptedCoder {
        fn scheme(&self) -> FecScheme {
            FecScheme::Gf16
        }
        fn encode(
            &self,
            data: &[&[u8]],
            recovery_count: usize,
        ) -> std::result::Result<Vec<Vec<u8>>, crate::fec::FecError> {
            self.inner.encode(data, recovery_count)
        }
        fn encode_into(
            &self,
            data: &[&[u8]],
            recovery_count: usize,
            out: &mut Vec<Vec<u8>>,
        ) -> std::result::Result<(), crate::fec::FecError> {
            use std::sync::atomic::Ordering::Relaxed;
            assert!(!self.panic, "scripted coder panic");
            if self.fail.load(Relaxed) {
                return Err(crate::fec::FecError::Backend("scripted refusal"));
            }
            if self.slow {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            self.encodes.fetch_add(1, Relaxed);
            self.inner.encode_into(data, recovery_count, out)
        }
        fn reconstruct(
            &self,
            data_count: usize,
            recovery_count: usize,
            received: &mut [Option<Vec<u8>>],
        ) -> std::result::Result<Vec<Vec<u8>>, crate::fec::FecError> {
            self.inner.reconstruct(data_count, recovery_count, received)
        }
        fn reconstruct_into(
            &self,
            recovery_count: usize,
            data: &mut [&mut [u8]],
            have: &[bool],
            recovery: &[(usize, &[u8])],
        ) -> std::result::Result<(), crate::fec::FecError> {
            self.inner
                .reconstruct_into(recovery_count, data, have, recovery)
        }
    }

    /// One parity lane serves every pipelined frame, byte-identical to the whole-frame seal.
    /// A coder error fails only its frame: the lane stays and the next frame is whole.
    #[test]
    fn the_parity_lane_serves_every_frame_and_outlives_an_error() {
        use std::sync::atomic::Ordering::Relaxed;
        let mut piped = host_session(host_cfg(FecScheme::Gf16, 20), true);
        let mut whole = host_session(host_cfg(FecScheme::Gf16, 20), true);
        let coder = std::sync::Arc::new(ScriptedCoder::default());
        piped.parity_lane = ParityLane::spawn(coder.clone());
        let frame = pattern(20000); // 313 data shards at shard 64: pipelined
        let mut per_frame = 0;
        for i in 0..64u32 {
            coder.fail.store(i == 20, Relaxed);
            let got = chunked(&mut piped, &frame, i);
            assert!(piped.parity_lane.is_some(), "frame {i}");
            if i == 20 {
                assert!(matches!(got, Err(PunktfunkError::Fec(_))), "frame {i}");
                whole.next_seq = piped.next_seq;
                continue;
            }
            let want = whole.seal_frame_at(&frame, u64::from(i), 0, i).unwrap();
            assert_eq!(got.unwrap(), want, "frame {i}");
            whole.reclaim_wires(want);
            if i == 0 {
                per_frame = coder.encodes.load(Relaxed);
            }
        }
        assert!(per_frame > 0);
        assert_eq!(
            coder.encodes.load(Relaxed),
            63 * per_frame,
            "every frame's parity came from the one lane"
        );
        assert_eq!(piped.stats().frames_submitted, 63);
    }

    /// A parity worker that dies mid-frame fails the frame instead of hanging it. The corpse
    /// is dropped and the next pipelined frame starts a fresh lane on the session's coder.
    #[test]
    fn a_parity_lane_that_dies_mid_frame_fails_it() {
        let mut piped = host_session(host_cfg(FecScheme::Gf16, 20), true);
        let mut whole = host_session(host_cfg(FecScheme::Gf16, 20), true);
        let dying = ScriptedCoder {
            panic: true,
            ..Default::default()
        };
        piped.parity_lane = ParityLane::spawn(std::sync::Arc::new(dying));
        let frame = pattern(20000);
        let r = chunked(&mut piped, &frame, 0);
        assert!(matches!(
            r,
            Err(PunktfunkError::Unsupported("parity lane died"))
        ));
        assert!(piped.parity_lane.is_none());
        assert_eq!(piped.stats().frames_submitted, 0);
        whole.next_seq = piped.next_seq;
        let want = whole.seal_frame_at(&frame, 1, 0, 1).unwrap();
        assert_eq!(chunked(&mut piped, &frame, 1).unwrap(), want);
        assert!(
            piped.parity_lane.is_some(),
            "the next pipelined frame respawns the lane"
        );
    }

    /// A panic in the sink leaves the call only after the parity lane has finished with the
    /// frame. The session then seals the next frame on fresh lanes.
    #[test]
    fn a_panicking_sink_waits_for_the_parity_lane() {
        use std::sync::atomic::Ordering::Relaxed;
        let mut piped = host_session(host_cfg(FecScheme::Gf16, 20), true);
        let mut whole = host_session(host_cfg(FecScheme::Gf16, 20), true);
        let slow = std::sync::Arc::new(ScriptedCoder {
            slow: true,
            ..Default::default()
        });
        piped.parity_lane = ParityLane::spawn(slow.clone());
        let frame = pattern(20000);
        let geo = piped.packetizer.geometry(frame.len());
        let blocks = (0..geo.block_count)
            .filter(|&b| geo.parity_of(b) > 0)
            .count();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            piped.seal_frame_chunks_at(&frame, 0, 0, 0, &mut |_, _| panic!("sink"))
        }));
        assert!(panicked.is_err());
        assert_eq!(slow.encodes.load(Relaxed), blocks);
        whole.next_seq = piped.next_seq;
        let want = whole.seal_frame_at(&frame, 1, 0, 1).unwrap();
        assert_eq!(chunked(&mut piped, &frame, 1).unwrap(), want);
    }

    /// Each lane runs the embedder's boost on its own thread before its first job.
    #[test]
    fn both_lanes_run_the_boost_hook() {
        static BOOSTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        set_lane_boost(|| {
            let name = std::thread::current().name().unwrap_or_default().to_owned();
            BOOSTED.lock().unwrap().push(name);
        });
        let mut host = host_session(host_cfg(FecScheme::Gf16, 20), true);
        chunked(&mut host, &pattern(20000), 0).unwrap();
        let boosted = BOOSTED.lock().unwrap();
        for lane in ["punktfunk-seal2", "punktfunk-fec"] {
            assert!(boosted.iter().any(|n| n == lane), "{lane} in {boosted:?}");
        }
    }

    /// A packetizer refusal leaves the counters, the packet number and the frame index alone.
    #[test]
    fn a_refused_frame_leaves_the_session_as_it_was() {
        let mut opt = bare_host(true);
        let mut refr = bare_host(true);
        // 65 537 blocks of 8 shards of 64 bytes: past the u16 block count.
        let huge = vec![0u8; 8 * 64 * 65_537];
        let r = opt.seal_frame(&huge, 7, 0);
        assert!(matches!(r, Err(PunktfunkError::Unsupported(_))));
        assert_eq!(opt.next_seq, 0);
        assert_eq!(opt.stats().packets_sent, 0);
        let frame = pattern(300);
        assert_eq!(
            opt.seal_frame(&frame, 8, 0).unwrap(),
            seal_one_by_one(&mut refr, &frame, 8, 0)
        );
    }

    /// The tap holds each packet as staged, before the seal: the same bytes on a bare
    /// session, and on a sealed one the same length with the tag still zero.
    #[test]
    fn the_tap_holds_every_packet_before_it_is_sealed() {
        for sealed in [true, false] {
            let mut host = host_session(host_cfg(FecScheme::Gf16, 25), sealed);
            host.tap_plaintext(true);
            let wires = host.seal_frame(&pattern(20000), 5, 0).unwrap();
            let mut plain = Vec::new();
            host.drain_plaintext(|p| plain.push(p.to_vec()));
            assert_eq!(plain.len(), wires.len());
            for (p, w) in plain.iter().zip(&wires) {
                assert_eq!(p.len(), w.len());
                if sealed {
                    assert_eq!(
                        p[..crate::packet::V2_CLEAR_LEN],
                        w[..crate::packet::V2_CLEAR_LEN]
                    );
                    assert!(p[p.len() - crate::crypto::TAG_LEN..]
                        .iter()
                        .all(|&b| b == 0));
                } else {
                    assert_eq!(p, w);
                }
            }
        }
    }
}
