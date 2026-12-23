use super::reassemble::LOSS_WINDOW_NS;
use super::*;
use crate::config::{Config, FecScheme};
use crate::fec::{coder_for, ErasureCoder};
use crate::quic::v2::report::Arrival;
use crate::stats::StatsCounters;

/// One packet as the packetizer hands it over: the logical header and its shard.
type Pkt = (PacketHeader, Vec<u8>);

fn limits() -> ReassemblerLimits {
    // min == max pins every shard at 16 B. 4096/16 = 256 shards → 32 blocks.
    ReassemblerLimits {
        min_shard_bytes: 16,
        max_shard_bytes: 16,
        max_data_shards: 8,
        max_total_shards: 12,
        max_frame_bytes: 4096,
    }
}

/// One 16 B frame in one shard.
fn base_header() -> PacketHeader {
    PacketHeader {
        frame_bytes: 16,
        block_count: 1,
        data_shards: 1,
        shard_bytes: 16,
        ..PacketHeader::default()
    }
}

/// The receive side of a test: a reassembler with its coder and counters.
struct Rig {
    r: Reassembler,
    coder: Box<dyn ErasureCoder>,
    stats: StatsCounters,
    /// What [`Rig::push`] stamps on each packet, as the host's session does.
    stamp: V2Stamp,
}

impl Rig {
    /// Limits and FEC scheme from `cfg`, as a client session builds them.
    fn new(cfg: &Config) -> Rig {
        Rig::with(ReassemblerLimits::from_config(cfg), cfg.fec.scheme)
    }

    fn with(limits: ReassemblerLimits, scheme: FecScheme) -> Rig {
        Rig {
            r: Reassembler::new(limits, 0),
            coder: coder_for(scheme),
            stats: StatsCounters::default(),
            stamp: V2Stamp {
                seq: 0,
                epoch: 0,
                stream: 0,
                clock_origin_ns: 0,
                max_data_per_block: limits.max_data_shards as u16,
            },
        }
    }

    /// `p` through the production path: [`encode_v2`], then [`Reassembler::push`].
    fn push(&mut self, p: &Pkt) -> Option<crate::session::Frame> {
        let mut wire = encode_v2(&p.0, &self.stamp).to_vec();
        wire.extend_from_slice(&p.1);
        self.stamp.seq += 1;
        self.r
            .push(&wire, self.coder.as_ref(), &self.stats)
            .unwrap()
    }

    /// The one frame `delivery` completes, if any. Completing twice fails the test.
    fn push_all(&mut self, delivery: &[Pkt]) -> Option<crate::session::Frame> {
        let mut got = None;
        for p in delivery {
            if let Some(f) = self.push(p) {
                assert!(got.is_none(), "frame must complete exactly once");
                got = Some(f);
            }
        }
        got
    }

    /// Every frame or part `delivery` completes, in order.
    fn push_collect(&mut self, delivery: &[Pkt]) -> Vec<crate::session::Frame> {
        delivery.iter().filter_map(|p| self.push(p)).collect()
    }
}

fn hdr(p: &Pkt) -> PacketHeader {
    p.0
}

/// `(header, body)`, as the packetizer's emit callback hands it over.
fn wire(h: &PacketHeader, body: &[u8]) -> Pkt {
    (*h, body.to_vec())
}

/// The packets whose header passes `keep`.
fn select(pkts: &[Pkt], keep: impl Fn(&PacketHeader) -> bool) -> Vec<Pkt> {
    pkts.iter().filter(|p| keep(&p.0)).cloned().collect()
}

/// `p` with its header rewritten by `f`.
fn patch(p: &Pkt, f: impl FnOnce(&mut PacketHeader)) -> Pkt {
    let mut out = p.clone();
    f(&mut out.0);
    out
}

fn packet(h: PacketHeader) -> Pkt {
    (h, vec![0xAB; h.shard_bytes as usize])
}

/// One AU from [`Packetizer::packetize_each`], every packet kept, the index drawn from
/// the packetizer's own counter.
fn packetize(pk: &mut Packetizer, frame: &[u8], pts_ns: u64, coder: &dyn ErasureCoder) -> Vec<Pkt> {
    let mut pkts = Vec::new();
    pk.packetize_each(frame, pts_ns, 0, None, coder, |h, b| {
        pkts.push(wire(h, b));
        Ok(())
    })
    .unwrap();
    pkts
}

/// 65535+65535 shards must drop, not allocate.
#[test]
fn rejects_oversized_shard_counts() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    let mut h = base_header();
    h.data_shards = 65535;
    h.recovery_shards = 65535;
    assert!(rig.push(&packet(h)).is_none());
    assert_eq!(rig.stats.snapshot().packets_dropped, 1);
}

/// A later packet with different geometry must drop, not index past the first packet's shard vec.
#[test]
fn rejects_inconsistent_block_geometry_without_panicking() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);

    let mut h1 = base_header();
    h1.data_shards = 4;
    h1.recovery_shards = 2;
    h1.frame_bytes = 64;
    assert!(rig.push(&packet(h1)).is_none());

    // shard_index 7 is in-range for this header's 8 slots, past the pinned 6.
    let mut h2 = base_header();
    h2.data_shards = 6;
    h2.recovery_shards = 2;
    h2.shard_index = 7;
    h2.frame_bytes = 64;
    assert!(rig.push(&packet(h2)).is_none());
    assert_eq!(rig.stats.snapshot().packets_dropped, 1);
}

/// Loss window is capture-pts, not frame count: 67 ms late at 120 fps is late, not lost.
#[test]
fn incomplete_frames_age_out_by_capture_time_not_frame_count() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    const FRAME_NS: u64 = 8_333_333; // 120 fps

    let mut h = base_header();
    h.data_shards = 2;
    h.frame_bytes = 32;
    assert!(rig.push(&packet(h)).is_none());

    // 8 frames at 120 fps ≈ 67 ms, inside LOSS_WINDOW_NS; frame 0 must still be live.
    for i in 1..=8u32 {
        let mut h = base_header();
        h.frame_index = i;
        h.pts_ns = i as u64 * FRAME_NS;
        assert!(rig.push(&packet(h)).is_some());
    }
    assert_eq!(rig.stats.snapshot().frames_dropped, 0);

    // ~66 ms late at 120 fps — still inside the window.
    let mut h = base_header();
    h.data_shards = 2;
    h.frame_bytes = 32;
    h.shard_index = 1;
    assert!(rig.push(&packet(h)).is_some());

    let mut h = base_header();
    h.frame_index = 20;
    h.pts_ns = 20 * FRAME_NS;
    h.data_shards = 2;
    h.frame_bytes = 32;
    assert!(rig.push(&packet(h)).is_none());
    let mut h = base_header();
    h.frame_index = 21;
    h.pts_ns = 20 * FRAME_NS + LOSS_WINDOW_NS + 1_000;
    assert!(rig.push(&packet(h)).is_some());
    assert_eq!(rig.stats.snapshot().frames_dropped, 1);

    let mut h = base_header();
    h.frame_index = 20;
    h.pts_ns = 20 * FRAME_NS;
    h.data_shards = 2;
    h.frame_bytes = 32;
    h.shard_index = 1;
    assert!(rig.push(&packet(h)).is_none());
    assert_eq!(rig.stats.snapshot().frames_dropped, 1, "no double-count");
}

/// A flush tears the frame in flight and leaves the parity of the one it had just finished
/// on the wire. What arrives after it is the client's own discard: no frame is booked lost.
#[test]
fn a_frame_a_flush_tore_is_no_drop() {
    const FRAME_NS: u64 = 8_333_333;
    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    let shard = |frame_index: u32, shard_index: u16| {
        let mut h = base_header();
        h.frame_index = frame_index;
        h.pts_ns = u64::from(frame_index) * FRAME_NS;
        h.data_shards = 2;
        h.recovery_shards = 1;
        h.frame_bytes = 32;
        h.shard_index = shard_index;
        packet(h)
    };
    assert!(rig.push_all(&[shard(0, 0), shard(0, 1)]).is_some());
    assert!(rig.push(&shard(1, 0)).is_none());
    rig.r.reset();
    assert!(
        rig.push(&shard(1, 1)).is_none(),
        "the torn frame stays gone"
    );
    assert!(
        rig.push(&shard(0, 2)).is_none(),
        "the finished one's parity too"
    );
    for i in 2..=20 {
        assert!(rig.push_all(&[shard(i, 0), shard(i, 1)]).is_some());
    }
    assert_eq!(rig.stats.snapshot().frames_dropped, 0);
}

/// Explicit `frame_index` must not bump the packetizer's internal video or probe counters.
#[test]
fn explicit_frame_index_is_stamped_and_internal_counter_untouched() {
    use crate::config::{FecConfig, FecScheme, Role};
    let cfg = Config {
        role: Role::Host,
        fec: FecConfig {
            scheme: FecScheme::Gf16,
            fec_percent: 0,
            max_data_per_block: 8,
        },
        shard_payload: 16,
        max_frame_bytes: 4096,
        loopback_drop_period: 0,
    };
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    let mut seen = Vec::new();
    pk.packetize_each(&[1u8; 16], 0, 0, Some(4242), coder.as_ref(), |hdr, _| {
        seen.push(hdr.frame_index);
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, vec![4242]);
    let pkts = packetize(&mut pk, &[1u8; 16], 0, coder.as_ref());
    let hdr = hdr(&pkts[0]);
    assert_eq!(hdr.frame_index, 0);
    // Probe indexes are a third counter, not the video one.
    assert_eq!(pk.alloc_probe_index(), 0);
    assert_eq!(pk.alloc_probe_index(), 1);
}

/// FLAG_PROBE frames reassemble in their own window; they must not age out against video indexes.
#[test]
fn probe_frames_reassemble_in_their_own_window() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);

    let mut v = base_header();
    v.frame_index = 100_000;
    v.pts_ns = 1_000_000_000;
    assert!(rig.push(&packet(v)).is_some());

    // Probe index 0 is 100k behind the video window and must still complete.
    let mut p = base_header();
    p.frame_index = 0;
    p.pts_ns = 1_000_000_100;
    p.user_flags = FLAG_PROBE as u32;
    let got = rig.push(&packet(p));
    assert!(got.is_some(), "probe frame must complete in its own window");
    assert_eq!(got.unwrap().flags & FLAG_PROBE as u32, FLAG_PROBE as u32);

    // Next video index must still be contiguous; probe must not have aged video.
    let mut v2 = base_header();
    v2.frame_index = 100_001;
    v2.pts_ns = 1_000_000_200;
    assert!(rig.push(&packet(v2)).is_some());
    assert_eq!(rig.stats.snapshot().frames_dropped, 0);
}

/// Probe-window age-out must not increment video `frames_dropped` (that fires client recovery).
#[test]
fn aged_out_probe_frames_do_not_count_as_dropped() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);

    let mut p = base_header();
    p.user_flags = FLAG_PROBE as u32;
    p.data_shards = 2;
    p.frame_bytes = 32;
    assert!(rig.push(&packet(p)).is_none());

    let mut p2 = base_header();
    p2.user_flags = FLAG_PROBE as u32;
    p2.frame_index = 1;
    p2.pts_ns = LOSS_WINDOW_NS + 1_000;
    assert!(rig.push(&packet(p2)).is_some());
    assert_eq!(
        rig.stats.snapshot().frames_dropped,
        0,
        "probe-window drops must not fire video loss recovery"
    );
}

/// Probe filler never takes the decoder's lent memory: a probe left incomplete after its burst
/// would hold a slot until the next burst.
#[test]
fn probe_frames_never_take_lent_memory() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    struct Counting(AtomicUsize);
    impl crate::au::AuMemory for Counting {
        fn take(&self, _: usize) -> Option<Box<dyn crate::au::AuStore>> {
            self.0.fetch_add(1, Relaxed);
            None
        }
    }
    let lent = std::sync::Arc::new(Counting(AtomicUsize::new(0)));
    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    rig.r.set_memory(lent.clone());

    let mut p = base_header();
    p.user_flags = FLAG_PROBE as u32;
    p.data_shards = 2;
    p.frame_bytes = 32;
    assert!(rig.push(&packet(p)).is_none());
    assert!(rig.push(&packet(base_header())).is_some());
    assert_eq!(lent.0.load(Relaxed), 1, "only the video frame borrows");
}

fn e2e_config(scheme: FecScheme, fec_percent: u8) -> Config {
    use crate::config::{FecConfig, Role};
    Config {
        role: Role::Host,
        fec: FecConfig {
            scheme,
            fec_percent,
            max_data_per_block: 4,
        },
        shard_payload: 16,
        max_frame_bytes: 4096,
        loopback_drop_period: 0,
    }
}

/// Reverse reconstructs early; `fec_recovered_shards - fec_late_shards` must still equal
/// the kill count or reorder reads as loss.
fn e2e_roundtrip(
    scheme: FecScheme,
    frame_len: usize,
    fec_percent: u8,
    kill: &[usize],
    reverse: bool,
) {
    let cfg = e2e_config(scheme, fec_percent);
    let coder = coder_for(scheme);
    let mut pk = Packetizer::new(&cfg);
    let src: Vec<u8> = (0..frame_len).map(|i| (i * 131 + 7) as u8).collect();
    let pkts = packetize(&mut pk, &src, 12_345_000, coder.as_ref());

    let mut delivery: Vec<Pkt> = pkts
        .iter()
        .enumerate()
        .filter(|(i, _)| !kill.contains(i))
        .map(|(_, p)| p.clone())
        .collect();
    if reverse {
        delivery.reverse(); // data-first wire: reverse puts parity first
    }
    if let Some(dup) = delivery.first().cloned() {
        delivery.push(dup);
    }

    let mut rig = Rig::new(&cfg);
    let f = rig
        .push_all(&delivery)
        .expect("frame must complete within the FEC budget");
    assert_eq!(f.data, src, "reassembled AU must be byte-identical");
    assert_eq!(f.pts_ns, 12_345_000);
    let snap = rig.stats.snapshot();
    let (recovered, late) = (snap.fec_recovered_shards, snap.fec_late_shards);
    if reverse {
        assert!(
            recovered >= kill.len() as u64,
            "early reconstruct counts more"
        );
    } else {
        assert_eq!(recovered, kill.len() as u64);
    }
    assert_eq!(
        recovered - late,
        kill.len() as u64,
        "net recovered (recovered - late) must equal the true loss regardless of order \
             (recovered={recovered} late={late} killed={})",
        kill.len()
    );
}

/// 100 B / 16 B = 7 data shards → blocks (4+2) and (3+2).
#[test]
fn e2e_multiblock_loss_reorder_dup_gf16() {
    // Data-first: blk0 data 0..4, blk1 data 4..7, blk0 rec 7..9, blk1 rec 9..11.
    // Kill 0,2,5: two data in block 0 and one in block 1, all within 50% FEC.
    e2e_roundtrip(FecScheme::Gf16, 100, 50, &[0, 2, 5], false);
    e2e_roundtrip(FecScheme::Gf16, 100, 50, &[0, 2, 5], true);
}

#[test]
fn e2e_multiblock_loss_reorder_dup_gf8() {
    e2e_roundtrip(FecScheme::Gf8, 100, 50, &[1, 3, 6], false);
    e2e_roundtrip(FecScheme::Gf8, 100, 50, &[1, 3, 6], true);
}

/// All data shards then all parity; at 0% FEC the last packet is data.
#[test]
fn packetize_emits_all_data_before_any_parity() {
    let cfg = e2e_config(FecScheme::Gf16, 50);
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    // 100 B / 16 → 7 data shards → blocks (4 data + 2 rec) + (3 data + 2 rec).
    let src: Vec<u8> = (0..100).map(|i| (i * 31 + 3) as u8).collect();
    let pkts = packetize(&mut pk, &src, 1, coder.as_ref());
    assert_eq!(pkts.len(), 11);
    let hdrs: Vec<PacketHeader> = pkts.iter().map(hdr).collect();
    let layout: Vec<(u16, u16)> = hdrs
        .iter()
        .map(|h| (h.block_index, h.shard_index))
        .collect();
    assert_eq!(
        layout,
        vec![
            (0, 0),
            (0, 1),
            (0, 2),
            (0, 3),
            (1, 0),
            (1, 1),
            (1, 2),
            (0, 4),
            (0, 5),
            (1, 3),
            (1, 4),
        ],
        "data-first wire order"
    );
    let first_parity = hdrs
        .iter()
        .position(|h| h.shard_index >= h.data_shards)
        .unwrap();
    assert!(
        hdrs[first_parity..]
            .iter()
            .all(|h| h.shard_index >= h.data_shards),
        "no data shard after the first parity shard"
    );

    // No FEC: the last packet is the last data shard.
    let cfg0 = e2e_config(FecScheme::Gf16, 0);
    let mut pk0 = Packetizer::new(&cfg0);
    let pkts0 = packetize(&mut pk0, &src, 2, coder.as_ref());
    assert_eq!(pkts0.len(), 7, "no parity at 0% FEC");
    let last = hdr(pkts0.last().unwrap());
    assert!(last.shard_index < last.data_shards, "last packet is data");
}

#[test]
fn e2e_clean_delivery_gf16() {
    e2e_roundtrip(FecScheme::Gf16, 100, 50, &[], false);
}

/// Empty AU is one zero-padded shard; reassemble to zero bytes.
#[test]
fn e2e_empty_frame() {
    let cfg = e2e_config(FecScheme::Gf16, 0);
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    let pkts = packetize(&mut pk, &[], 7, coder.as_ref());
    assert_eq!(pkts.len(), 1);
    let mut rig = Rig::new(&cfg);
    let f = rig.push(&pkts[0]).expect("empty frame completes");
    assert!(f.data.is_empty());
}

/// Loss past FEC ages out as dropped; unrecoverable-block must not fire (never gathered k).
#[test]
fn e2e_unrecoverable_loss_ages_out() {
    let cfg = e2e_config(FecScheme::Gf16, 50);
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    let src = vec![0x5Au8; 64]; // 64/16 = 4 data + 50% = 2 recovery
    let pkts = packetize(&mut pk, &src, 1_000_000, coder.as_ref());
    let mut rig = Rig::new(&cfg);
    // 3 of 6 shards, k=4: cannot reconstruct.
    for p in &pkts[..3] {
        assert!(rig.push(p).is_none());
    }
    let next = packetize(
        &mut pk,
        &src,
        1_000_000 + LOSS_WINDOW_NS + 1_000,
        coder.as_ref(),
    );
    let mut done = false;
    for p in &next {
        done |= rig.push(p).is_some();
    }
    assert!(done);
    assert_eq!(rig.stats.snapshot().frames_dropped, 1);
}

/// The count the RFI line carries: what a short frame lacks past its parity.
#[test]
fn missing_beyond_parity_counts_what_parity_cannot_rebuild() {
    let cfg = e2e_config(FecScheme::Gf16, 50);
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    let mut rig = Rig::new(&cfg);
    // Frame 0: 64 B = 4 data + 2 parity. Three data lost, both parity in: one short.
    let one = packetize(&mut pk, &[1u8; 64], 1_000, coder.as_ref());
    for i in [0, 4, 5] {
        rig.push(&one[i]);
    }
    assert_eq!(rig.r.missing_beyond_parity(0), Some((1, 2)));
    // Frame 1: 100 B = blocks (4+2) and (3+2). Block 0 is a sentinel: no size until block 1
    // shows a shard, then its 3 data less the 1 parity in count.
    let two = packetize(&mut pk, &[2u8; 100], 2_000, coder.as_ref());
    for i in [0, 1, 2, 3, 7, 8] {
        rig.push(&two[i]);
    }
    assert_eq!(rig.r.missing_beyond_parity(1), None, "size not pinned");
    rig.push(&two[9]);
    assert_eq!(rig.r.missing_beyond_parity(1), Some((2, 4)));
    assert_eq!(
        rig.r.missing_beyond_parity(2),
        None,
        "no shard of it arrived"
    );
}

/// A block's last shard that leaves it short is the early loss signal: once per frame, only
/// when parity cannot close it, never for probe filler, and gone after a reset.
#[test]
fn a_short_tail_is_reported_once_when_parity_cannot_close_the_block() {
    let cfg = e2e_config(FecScheme::Gf16, 50);
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    let mut rig = Rig::new(&cfg);
    // Frame 0: 64 B = 4 data + 2 parity. The head's three data shards are lost.
    let head_lost = packetize(&mut pk, &[1u8; 64], 1_000, coder.as_ref());
    for i in [3, 4] {
        assert!(rig.push(&head_lost[i]).is_none());
    }
    assert_eq!(
        rig.r.take_short_tails().count(),
        0,
        "parity still on the way"
    );
    assert!(rig.push(&head_lost[5]).is_none());
    assert_eq!(rig.r.take_short_tails().collect::<Vec<_>>(), vec![0]);
    rig.push(&head_lost[5]);
    assert_eq!(rig.r.take_short_tails().count(), 0, "a duplicate tail");

    // Frame 1: one data shard lost, parity closes it.
    let repaired = packetize(&mut pk, &[2u8; 64], 2_000, coder.as_ref());
    assert!(rig.push_all(&repaired[1..]).is_some());
    // Frame 2: the tail itself is lost; only the gap can tell.
    let tail_lost = packetize(&mut pk, &[3u8; 64], 3_000, coder.as_ref());
    for i in [2, 3, 4] {
        rig.push(&tail_lost[i]);
    }
    assert_eq!(rig.r.take_short_tails().count(), 0);

    // Frame 3: blocks (4+2) and (3+2). Block 1's data is lost; block 0 completes.
    let two = packetize(&mut pk, &[4u8; 100], 4_000, coder.as_ref());
    for i in [0, 1, 2, 3, 7, 8, 9, 10] {
        rig.push(&two[i]);
    }
    assert_eq!(rig.r.take_short_tails().collect::<Vec<_>>(), vec![3]);

    // Probe filler never reports, and a reset forgets what was not drained.
    let probe = packetize(&mut pk, &[5u8; 64], 5_000, coder.as_ref());
    for i in [3, 4, 5] {
        rig.push(&patch(&probe[i], |h| h.user_flags = FLAG_PROBE as u32));
    }
    assert_eq!(rig.r.take_short_tails().count(), 0, "probe filler");
    let last = packetize(&mut pk, &[6u8; 64], 6_000, coder.as_ref());
    rig.push(&last[5]);
    rig.r.reset();
    assert_eq!(rig.r.take_short_tails().count(), 0, "reset");
}

/// In-flight budget is [`IN_FLIGHT_BUF_FACTOR`] × max_frame_bytes, not one max-size buffer per first shard.
#[test]
fn in_flight_buffer_budget_bounds_allocation() {
    // limits(): max_frame_bytes 4096 → budget 4 × 4096 = 16384 B.
    let lim = limits();
    let budget = IN_FLIGHT_BUF_FACTOR * lim.max_frame_bytes;
    // One frame opened by its last block: the 4×8×16 B buffer + that block's state; both
    // are metered.
    let per_frame = 512 + block_state_bytes(8, 0);
    let fits = budget / per_frame;
    let mut rig = Rig::with(lim, FecScheme::Gf8);
    for i in 0..=fits as u32 {
        let mut h = base_header();
        h.frame_index = i;
        h.frame_bytes = 512;
        h.block_index = 3;
        h.block_count = 4;
        h.data_shards = 8;
        rig.push(&packet(h));
    }
    assert_eq!(
        rig.stats.snapshot().packets_dropped,
        1,
        "the frame past the budget is dropped, everything under it accepted"
    );
    assert!(
        rig.r.in_flight() <= budget,
        "in-flight commitment {} must never exceed the {budget} B budget",
        rig.r.in_flight(),
    );
}

/// Recovery-shard payloads count toward in-flight and are credited when the frame ages out.
#[test]
fn recovery_shard_payloads_are_metered_and_released() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);

    // 4+4 block, 3 parity only (k=4): cannot reconstruct; each 16 B payload stays charged.
    let mut h = base_header();
    h.data_shards = 4;
    h.recovery_shards = 4;
    h.frame_bytes = 64;
    for j in 4..7u16 {
        let mut h = h;
        h.shard_index = j;
        assert!(rig.push(&packet(h)).is_none());
    }
    assert_eq!(
        rig.r.in_flight(),
        64 + block_state_bytes(4, 4) + 3 * 16,
        "held parity payloads must be part of the in-flight commitment"
    );

    // Age-out must credit the parity bytes or the session budget drifts.
    let mut h = base_header();
    h.frame_index = 1;
    h.pts_ns = LOSS_WINDOW_NS + 1_000;
    assert!(rig.push(&packet(h)).is_some());
    assert_eq!(
        rig.r.in_flight(),
        0,
        "released frames must return every charged byte"
    );
}

#[test]
fn rejects_wrong_shard_bytes_and_oversized_frame() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    let mut h = base_header();
    h.shard_bytes = 8; // != negotiated 16
    assert!(rig.push(&packet(h)).is_none());
    assert_eq!(rig.stats.snapshot().packets_dropped, 1);

    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    let mut h = base_header();
    // > max_frame_bytes. The slice form puts the size on the wire as `base + K`.
    h.user_flags = USER_FLAG_SLICE_STREAM;
    h.frame_bytes = 1_000_000;
    assert!(rig.push(&packet(h)).is_none());
    assert_eq!(rig.stats.snapshot().packets_dropped, 1);
}

/// Receiver `max_total_shards` is frozen at session start. The packetizer clamps parity to its
/// own session-start ceiling, so a mid-session `fec_percent` ramp cannot emit undeliverable blocks.
#[test]
fn adaptive_fec_ramp_keeps_maximal_blocks_within_the_peers_ceiling() {
    let cfg = e2e_config(FecScheme::Gf16, 10);
    let coder = coder_for(FecScheme::Gf16);
    let lim = ReassemblerLimits::from_config(&cfg);
    let mut pk = Packetizer::new(&cfg);

    // Mid-session ramp past the negotiated 10%, as `apply_fec_target` does under loss.
    pk.set_fec_percent(90);

    let frame_len = cfg.shard_payload * cfg.fec.max_data_per_block as usize * 2;
    let src: Vec<u8> = (0..frame_len).map(|i| (i * 131 + 7) as u8).collect();
    let pkts = packetize(&mut pk, &src, 1, coder.as_ref());

    let k = cfg.fec.max_data_per_block as usize;
    let mut clamped = false;
    for p in &pkts {
        let hdr = hdr(p);
        let total = hdr.data_shards as usize + hdr.recovery_shards as usize;
        assert!(
            total <= lim.max_total_shards,
            "block total {total} exceeds the peer's ceiling {} — every packet of this block \
             would be dropped",
            lim.max_total_shards
        );
        // Unclamped 90% would put 4 parity on a full block; the 10% ceiling leaves 2.
        if hdr.data_shards as usize == k {
            assert!(
                (hdr.recovery_shards as usize) < cfg.fec.recovery_for(k).max(1) + 1,
                "parity must be clamped to the peer's ceiling"
            );
            clamped = true;
        }
    }
    assert!(clamped, "test must exercise a maximal block");

    let mut rig = Rig::with(lim, FecScheme::Gf16);
    let mut got = None;
    for p in &pkts {
        if let Some(f) = rig.push(p) {
            got = Some(f);
        }
    }
    assert_eq!(
        got.expect("frame must complete after an adaptive-FEC ramp")
            .data,
        src
    );
}

// ---------------------------------------------------------------------------
// Streamed access units (VIDEO_CAP_STREAMED_AU)
// ---------------------------------------------------------------------------

/// A full-K streamed AU of `chunks` (sizes) at [`e2e_config`]'s 4-shard blocks.
fn streamed_packets(scheme: FecScheme, chunks: &[usize]) -> (Vec<Pkt>, Vec<u8>) {
    // slice_end=true with USER_FLAG_SLICE_STREAM unset must be inert.
    streamed_packets_with(&e2e_config(scheme, 50), 0, 12_345_000, false, chunks)
}

/// Reverse delivery: final-block real totals arrive first; sentinels must still match the pin.
fn streamed_roundtrip(scheme: FecScheme, kill: &[usize], reverse: bool) {
    let (pkts, src) = streamed_packets(scheme, &[50, 50, 50]);
    // 150 B / 16 B / 4-shard blocks → sentinels 0,1 (4+2 each) + final (2+2, the
    // `MIN_RECOVERY_SHARDS` floor) = 16 packets.
    assert_eq!(
        pkts.len(),
        16,
        "expected geometry changed — update the kills"
    );

    let mut delivery: Vec<Pkt> = pkts
        .iter()
        .enumerate()
        .filter(|(i, _)| !kill.contains(i))
        .map(|(_, p)| p.clone())
        .collect();
    if reverse {
        delivery.reverse();
    }
    if let Some(dup) = delivery.first().cloned() {
        delivery.push(dup);
    }

    let cfg = e2e_config(scheme, 50);
    let mut rig = Rig::new(&cfg);
    let f = rig
        .push_all(&delivery)
        .expect("streamed frame must complete within the FEC budget");
    assert_eq!(
        f.data, src,
        "reassembled streamed AU must be byte-identical"
    );
    assert_eq!(f.pts_ns, 12_345_000);
    assert!(f.complete);
}

#[test]
fn streamed_roundtrip_clean_and_reversed() {
    streamed_roundtrip(FecScheme::Gf16, &[], false);
    streamed_roundtrip(FecScheme::Gf16, &[], true);
    streamed_roundtrip(FecScheme::Gf8, &[], true);
}

#[test]
fn streamed_roundtrip_survives_loss_and_reorder() {
    // Wire order: blk0 = 0..4 data + 4..6 rec, blk1 = 6..10 data + 10..12 rec,
    // final = 12..14 data + 14..16 rec. Both final data shards die: the floor covers it.
    streamed_roundtrip(FecScheme::Gf16, &[1, 12, 13], false);
    streamed_roundtrip(FecScheme::Gf16, &[1, 12, 13], true);
}

/// Full-K sentinels (`block_count=0`, `frame_bytes=0`), then the real totals on the final
/// block.
#[test]
fn streamed_headers_sentinel_then_final() {
    let (pkts, src) = streamed_packets(FecScheme::Gf16, &[50, 50, 50]);
    let mut saw_final = false;
    for p in &pkts {
        let h = hdr(p);
        if h.block_index < 2 {
            assert_eq!(
                h.block_count, 0,
                "non-final block must ride sentinel headers"
            );
            assert_eq!(h.frame_bytes, 0);
            assert_eq!(h.data_shards, 4, "sentinel blocks are exactly full-K");
        } else {
            saw_final = true;
            assert_eq!(h.block_count, 3, "final block carries the real block count");
            assert_eq!(h.frame_bytes as usize, src.len(), "and the real AU size");
        }
    }
    assert!(saw_final);
}

/// AU smaller than one block emits no sentinels; shape matches a legacy frame.
#[test]
fn streamed_small_frame_degenerates_to_legacy() {
    let (pkts, src) = streamed_packets(FecScheme::Gf16, &[40]);
    for p in &pkts {
        let h = hdr(p);
        assert_eq!(
            h.block_count, 1,
            "single-block streamed AU must be legacy-shaped"
        );
        assert_eq!(h.frame_bytes as usize, src.len());
    }
}

/// Drop a sentinel whose block ends past the frame ceiling or leaves no room for a final block.
#[test]
fn streamed_sentinel_firewall_bounds() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    let sentinel = |f: fn(&mut PacketHeader)| {
        let mut h = base_header();
        h.user_flags = USER_FLAG_SLICE_STREAM;
        h.block_count = 0;
        h.block_index = 1;
        h.frame_bytes = 10 * 16;
        h.data_shards = 8;
        f(&mut h);
        h
    };
    // Shards 250..258 end past the 256-shard ceiling.
    let h = sentinel(|h| h.frame_bytes = 250 * 16);
    assert!(rig.push(&packet(h)).is_none());
    // 256 / 8 + 2 = 34 blocks at most; index 33 leaves no room for a final.
    let h = sentinel(|h| h.block_index = 33);
    assert!(rig.push(&packet(h)).is_none());
    assert_eq!(rig.stats.snapshot().packets_dropped, 2);
    // Conformant sentinel accepted — rejections above are not vacuous.
    let h = sentinel(|_| {});
    assert!(rig.push(&packet(h)).is_none());
    assert_eq!(
        rig.stats.snapshot().packets_dropped,
        2,
        "conformant sentinel accepted"
    );
}

/// Final totals that put a received sentinel out of range kill the whole frame; stragglers cannot resurrect it.
#[test]
fn streamed_lying_final_totals_kill_the_frame_wholesale() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    for bi in 0..2u16 {
        let mut h = base_header();
        h.block_count = 0;
        h.frame_bytes = 0;
        h.data_shards = 8;
        h.recovery_shards = 0;
        h.block_index = bi;
        assert!(rig.push(&packet(h)).is_none());
    }
    // Final claiming one 16-byte shard is self-valid (block_count=1, K=1) but disowns both
    // sentinels.
    let mut lying = base_header();
    lying.block_count = 1;
    lying.frame_bytes = 16;
    lying.data_shards = 1;
    lying.recovery_shards = 0;
    assert!(rig.push(&packet(lying)).is_none());
    let snap = rig.stats.snapshot();
    assert_eq!(
        snap.frames_dropped, 1,
        "the lying frame must be counted lost"
    );
    let mut h = base_header();
    h.block_count = 0;
    h.frame_bytes = 0;
    h.data_shards = 8;
    h.recovery_shards = 0;
    let before = rig.stats.snapshot().packets_dropped;
    assert!(rig.push(&packet(h)).is_none());
    assert_eq!(
        rig.stats.snapshot().packets_dropped,
        before + 1,
        "straggler for a killed frame must be dropped, not re-open it"
    );
}

// ---------------------------------------------------------------------------
// Slice-granularity streamed AUs (USER_FLAG_SLICE_STREAM)
// ---------------------------------------------------------------------------

/// Block size large enough that slice cuts land inside a block (variable-K sentinels).
fn slice_config() -> Config {
    use crate::config::{FecConfig, Role};
    Config {
        role: Role::Host,
        fec: FecConfig {
            scheme: FecScheme::Gf16,
            fec_percent: 50,
            max_data_per_block: 64,
        },
        shard_payload: 16,
        max_frame_bytes: 4096,
        loopback_drop_period: 0,
    }
}

/// 1023 B → blocks (K, base-shard): (19, 0), (26, 19), (18, 45), final (1, 63).
/// Chunk 0 is an exact 20-shard multiple; a flush never drains `pending` empty.
fn slice_streamed_packets() -> (Vec<Pkt>, Vec<u8>) {
    streamed_packets_with(&slice_config(), 0, 12_345_000, true, &[320, 403, 100, 200])
}

/// Slice packets carry `USER_FLAG_SLICE_STREAM`; sentinel `frame_bytes` is the shard-aligned block base.
#[test]
fn slice_streamed_wire_shape_and_roundtrip() {
    let (pkts, src) = slice_streamed_packets();
    assert_eq!(src.len(), 1023);
    // Chunk 2 (100 B) is < MIN_STREAM_BLOCK_SHARDS and rides into block 2 with chunk 3.
    // Block 0 keeps one shard (chunk 0 is an exact multiple) into block 1.
    let expect = [(0u16, 19u16, 0u32), (1, 26, 304), (2, 18, 720)];
    for p in &pkts {
        let h = hdr(p);
        assert_ne!(
            h.user_flags & USER_FLAG_SLICE_STREAM,
            0,
            "the marker must ride EVERY packet — reorder can deliver any of them first"
        );
        if h.block_count == 0 {
            let (_, k, base) = expect[h.block_index as usize];
            assert_eq!(h.data_shards, k, "block {} K", h.block_index);
            assert_eq!(h.frame_bytes, base, "block {} base", h.block_index);
            assert_eq!(base % 16, 0, "sentinel bases are shard-aligned");
        } else {
            assert_eq!(h.block_index, 3);
            assert_eq!(h.block_count, 4);
            assert_eq!(h.frame_bytes as usize, src.len());
            assert_eq!(h.data_shards, 1);
        }
    }

    let cfg = slice_config();
    let mut rig = Rig::new(&cfg);
    let f = rig
        .push_all(&pkts)
        .expect("slice-streamed frame must complete");
    assert_eq!(f.data, src, "reassembled slice AU must be byte-identical");
    assert_ne!(f.flags & USER_FLAG_SLICE_STREAM, 0);
}

/// Reverse: final totals pin first; variable-K sentinels must still assemble.
#[test]
fn slice_streamed_survives_loss_and_reorder() {
    let (pkts, src) = slice_streamed_packets();
    // Kill data 2/5/17 of block 0 and 3/7 of block 1 — within 50% parity.
    let mut delivery = select(&pkts, |h| {
        !(h.block_count == 0
            && ((h.block_index == 0 && [2, 5, 17].contains(&h.shard_index))
                || (h.block_index == 1 && [3, 7].contains(&h.shard_index))))
    });
    delivery.reverse();
    let dup = delivery.first().cloned().unwrap();
    delivery.push(dup);

    let cfg = slice_config();
    let mut rig = Rig::new(&cfg);
    let f = rig
        .push_all(&delivery)
        .expect("slice-streamed frame must complete within the FEC budget");
    assert_eq!(f.data, src);
}

/// After pin, a sentinel whose base reaches into the final block's range is dropped; honest packets still complete.
#[test]
fn slice_streamed_post_pin_out_of_range_sentinel_dropped() {
    let (pkts, src) = slice_streamed_packets();

    let cfg = slice_config();
    let mut rig = Rig::new(&cfg);

    // Final block first — pins totals (64 data shards, final K = 1).
    let finals: Vec<Pkt> = select(&pkts, |h| h.block_count != 0);
    assert!(rig.push_all(&finals).is_none());

    // Block 0 claiming base shard 60: 60+19 > 63 overlaps the final block. Drop, do not kill
    // the frame.
    let first = pkts
        .iter()
        .find(|p| {
            let h = hdr(p);
            h.block_count == 0 && h.block_index == 0 && h.shard_index == 0
        })
        .unwrap();
    let evil = patch(first, |h| h.frame_bytes = 60 * 16);
    let before = rig.stats.snapshot().packets_dropped;
    assert!(rig.push(&evil).is_none());
    assert_eq!(rig.stats.snapshot().packets_dropped, before + 1);

    let rest: Vec<Pkt> = select(&pkts, |h| h.block_count == 0);
    let f = rig
        .push_all(&rest)
        .expect("the honest blocks must still complete the frame");
    assert_eq!(f.data, src);
}

/// Final totals that make a landed sentinel overlap the final range kill the whole frame.
#[test]
fn slice_streamed_lying_final_kills_frame() {
    let (pkts, _) = slice_streamed_packets();

    let cfg = slice_config();
    let mut rig = Rig::new(&cfg);

    let sentinels: Vec<Pkt> = select(&pkts, |h| h.block_count == 0);
    assert!(rig.push_all(&sentinels).is_none());

    // Final K=30 puts final base at shard 34; block 2 (base 45, K 18) needs base ≥ 63.
    let final_first = pkts
        .iter()
        .find(|p| {
            let h = hdr(p);
            h.block_count != 0 && h.shard_index == 0
        })
        .unwrap();
    let lying = patch(final_first, |h| h.data_shards = 30);
    assert!(rig.push(&lying).is_none());
    assert_eq!(
        rig.stats.snapshot().frames_dropped,
        1,
        "the lying frame must be counted lost"
    );

    let finals: Vec<Pkt> = select(&pkts, |h| h.block_count != 0);
    assert!(rig.push_all(&finals).is_none());
    assert_eq!(rig.stats.snapshot().frames_dropped, 1);
}

/// A sentinel base that passes range checks but breaks tiling (gap + overlap) must not
/// complete; count it lost so the client requests recovery.
#[test]
fn slice_streamed_lying_base_within_bounds_kills_frame() {
    let (pkts, _) = slice_streamed_packets();

    // Shift block 1 base from shard 19 to 20 on every packet (base is pinned by the first).
    // Still aligned, still 20+26=46 ≤ 63, but leaves a one-shard gap at 19 and overwrites
    // block 2's first shard.
    let delivery: Vec<Pkt> = pkts
        .iter()
        .map(|p| {
            patch(p, |h| {
                if h.block_count == 0 && h.block_index == 1 {
                    h.frame_bytes = 320;
                }
            })
        })
        .collect();

    let cfg = slice_config();
    let mut rig = Rig::new(&cfg);
    assert!(
        rig.push_all(&delivery).is_none(),
        "a mis-tiled frame must never be delivered"
    );
    assert_eq!(
        rig.stats.snapshot().frames_dropped,
        1,
        "the mis-tiled frame must be counted lost"
    );
    assert_eq!(
        rig.r.in_flight(),
        0,
        "the killed frame must release its budget"
    );

    assert!(rig.push_all(&delivery).is_none());
    assert_eq!(rig.stats.snapshot().frames_dropped, 1);
}

/// One slice larger than a FEC block must emit multiple blocks from a single push; the final block must not be oversized.
#[test]
fn slice_streamed_giant_slice_cuts_multiple_blocks() {
    let cfg = slice_config(); // max_data_per_block 64
    let (pkts, src) = streamed_packets_with(&cfg, 0, 1, true, &[70 * 16]);
    for p in &pkts {
        let h = hdr(p);
        if h.block_count == 0 {
            assert_eq!((h.block_index, h.data_shards, h.frame_bytes), (0, 64, 0));
        } else {
            assert_eq!((h.block_index, h.block_count, h.data_shards), (1, 2, 6));
            assert_eq!(h.frame_bytes as usize, src.len());
        }
    }
    let mut rig = Rig::new(&cfg);
    let f = rig.push_all(&pkts).expect("must complete");
    assert_eq!(f.data, src);
}

/// When `max_data_per_block` < [`MIN_STREAM_BLOCK_SHARDS`], a slice cut flushes full-K blocks.
#[test]
fn slice_streamed_small_kmax_roundtrip() {
    let cfg = e2e_config(FecScheme::Gf16, 50); // max_data_per_block 4 < 16
    let (pkts, src) = streamed_packets_with(&cfg, 0, 1, true, &[320, 403]);
    for p in &pkts {
        let h = hdr(p);
        if h.block_count == 0 {
            assert_eq!(h.data_shards, 4, "floor clamps to full-K blocks");
            assert_eq!(h.frame_bytes % (4 * 16), 0, "bases advance block-wise");
        }
    }
    let mut rig = Rig::new(&cfg);
    let f = rig.push_all(&pkts).expect("must complete");
    assert_eq!(f.data, src);
}

// ---------------------------------------------------------------------------
// Slice-progressive prefix delivery (Frame::part)
// ---------------------------------------------------------------------------

/// In-order: one part per completed block; last part is the suffix with `last` + `complete`.
#[test]
fn parts_stream_in_order() {
    let (pkts, src) = slice_streamed_packets();
    let cfg = slice_config();
    let mut rig = Rig::new(&cfg);
    rig.r.set_deliver_parts(true);
    let got = rig.push_collect(&pkts);
    assert_eq!(
        got.len(),
        4,
        "three sentinel-block parts + the final suffix"
    );
    let mut rebuilt = Vec::new();
    for (i, f) in got.iter().enumerate() {
        let part = f
            .part
            .expect("parts mode: every delivery carries part meta");
        assert_eq!(
            part.offset as usize,
            rebuilt.len(),
            "parts tile with no gaps"
        );
        assert_eq!(part.first, i == 0);
        assert_eq!(part.last, i + 1 == got.len());
        assert_eq!(
            f.complete, part.last,
            "complete rides exactly the last part"
        );
        rebuilt.extend_from_slice(&f.data);
    }
    assert_eq!(rebuilt, src, "concatenated parts must be the byte-exact AU");
    assert_eq!(
        rig.stats.snapshot().frames_completed,
        0,
        "the reassembler leaves the completion count to the session boundary"
    );
}

/// A block completing behind the prefix emits nothing; closing the gap emits one coalesced part.
#[test]
fn parts_coalesce_across_reordered_blocks() {
    let (pkts, src) = slice_streamed_packets();
    // Blocks 1 and 2 fully first, then block 0, then the final block.
    let mut delivery: Vec<Pkt> = Vec::new();
    for want in [1u16, 2, 0] {
        delivery.extend(select(&pkts, |h| {
            h.block_count == 0 && h.block_index == want
        }));
    }
    delivery.extend(select(&pkts, |h| h.block_count != 0));

    let cfg = slice_config();
    let mut rig = Rig::new(&cfg);
    rig.r.set_deliver_parts(true);
    let got = rig.push_collect(&delivery);
    assert_eq!(got.len(), 2, "one coalesced prefix part + the final suffix");
    let p0 = got[0].part.unwrap();
    assert_eq!((p0.offset, p0.first, p0.last), (0, true, false));
    assert_eq!(got[0].data.len(), 720 + 288, "blocks 0-2 in one part");
    let p1 = got[1].part.unwrap();
    assert!(p1.last && got[1].complete);
    let mut rebuilt = got[0].data.to_vec();
    rebuilt.extend_from_slice(&got[1].data);
    assert_eq!(rebuilt, src);
}

/// Loss inside a block delays its part until FEC reconstructs; the part then carries recovered bytes.
#[test]
fn parts_wait_for_fec_reconstruction() {
    let (pkts, src) = slice_streamed_packets();
    // Kill two data shards of block 0 — within the 50% parity budget.
    let delivery = select(&pkts, |h| {
        !(h.block_count == 0 && h.block_index == 0 && [1, 7].contains(&h.shard_index))
    });
    let cfg = slice_config();
    let mut rig = Rig::new(&cfg);
    rig.r.set_deliver_parts(true);
    let got = rig.push_collect(&delivery);
    let mut rebuilt = Vec::new();
    for f in &got {
        rebuilt.extend_from_slice(&f.data);
    }
    assert_eq!(
        rebuilt, src,
        "reconstructed prefix parts must be byte-exact"
    );
    assert!(got.last().unwrap().complete);
}

/// Legacy single-block frame in parts mode: one delivery with `{offset 0, first, last}`.
#[test]
fn parts_degenerate_whole_frame() {
    let cfg = e2e_config(FecScheme::Gf16, 50);
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    let src: Vec<u8> = (0..40).map(|i| i as u8).collect();
    let pkts = packetize(&mut pk, &src, 7, coder.as_ref());
    let mut rig = Rig::new(&cfg);
    rig.r.set_deliver_parts(true);
    let got = rig.push_collect(&pkts);
    assert_eq!(got.len(), 1);
    let f = &got[0];
    assert_eq!(
        f.part,
        Some(crate::session::FramePart {
            offset: 0,
            first: true,
            last: true
        })
    );
    assert!(f.complete);
    assert_eq!(f.data, src);
}

/// Parts also flow for uniform full-K (legacy streamed) sentinels; the prefix cursor is `base_shard`.
#[test]
fn parts_flow_for_legacy_streamed_frames() {
    let (pkts, src) = streamed_packets(FecScheme::Gf16, &[50, 50, 50]);
    let cfg = e2e_config(FecScheme::Gf16, 50);
    let mut rig = Rig::new(&cfg);
    rig.r.set_deliver_parts(true);
    let got = rig.push_collect(&pkts);
    assert!(got.len() > 1, "sentinel blocks must deliver early parts");
    let mut rebuilt = Vec::new();
    for f in &got {
        rebuilt.extend_from_slice(&f.data);
    }
    assert_eq!(rebuilt, src);
    assert!(got.last().unwrap().complete);
}

/// A one-datagram open commits only the buffer its own header proves; a sentinel whose
/// wire base sits near the frame ceiling is still bounded by the in-flight budget.
#[test]
fn streamed_open_commits_its_own_extent_and_stays_bounded() {
    // limits(): 16 B shards, max_data_shards 8, max_frame_bytes 4096 → budget 4×4096.
    // Modest legacy sentinels (K=8 → 128 B) must not exhaust it.
    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    for fi in 0..32u32 {
        let mut h = base_header();
        h.block_count = 0;
        h.frame_bytes = 0;
        h.data_shards = 8;
        h.recovery_shards = 0;
        h.frame_index = fi;
        assert!(rig.push(&packet(h)).is_none());
    }
    assert_eq!(
        rig.stats.snapshot().packets_dropped,
        0,
        "ordinary one-datagram opens must not exhaust the in-flight budget"
    );

    // Slice sentinel at base 3968 B + K 8 = 4096 B plus block state; first past budget refuses.
    let lim = limits();
    let budget = IN_FLIGHT_BUF_FACTOR * lim.max_frame_bytes;
    let fits = budget / (4096 + block_state_bytes(8, 0));
    let mut rig = Rig::with(lim, FecScheme::Gf8);
    for fi in 0..=fits as u32 {
        let mut h = base_header();
        h.user_flags = USER_FLAG_SLICE_STREAM;
        h.block_count = 0;
        h.frame_bytes = 4096 - 8 * 16;
        h.block_index = 1;
        h.data_shards = 8;
        h.recovery_shards = 0;
        h.frame_index = fi;
        assert!(rig.push(&packet(h)).is_none());
    }
    assert!(
        rig.r.in_flight() <= budget,
        "in-flight commitment {} must never exceed the {budget} B budget",
        rig.r.in_flight(),
    );
    assert_eq!(
        rig.stats.snapshot().packets_dropped,
        1,
        "the first ceiling-claiming open past the budget must be refused"
    );
}

/// After a final-first open, a sentinel aimed at or past the pinned slot must drop (full-K
/// write would land outside the exact-sized buffer) without corrupting the in-flight frame.
#[test]
fn streamed_out_of_range_sentinel_after_final_first_is_dropped() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    // Final opens: block_count=1, frame_bytes=32 → K=2. One shard so totals pin while still in flight.
    let mut fin = base_header();
    fin.block_count = 1;
    fin.frame_bytes = 32;
    fin.data_shards = 2;
    fin.recovery_shards = 0;
    fin.shard_index = 0;
    assert!(rig.push(&packet(fin)).is_none());
    // Sentinels at slot 0 and 1 are non-final under pinned block_count=1; never write the 32-byte buffer.
    for bi in 0..2u16 {
        let mut h = base_header();
        h.block_count = 0;
        h.frame_bytes = 0;
        h.data_shards = 8;
        h.recovery_shards = 0;
        h.block_index = bi;
        assert!(rig.push(&packet(h)).is_none());
    }
    assert_eq!(rig.stats.snapshot().packets_dropped, 2);
    let mut fin2 = fin;
    fin2.shard_index = 1;
    let got = rig
        .push(&packet(fin2))
        .expect("frame must still complete after the rejected sentinels");
    assert_eq!(got.data.len(), 32);
    assert!(got.complete);
}

/// A second final with different totals is rejected once pinned; the frame completes under the first totals.
#[test]
fn streamed_second_final_with_different_totals_is_rejected() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    let sentinel_shard = |shard_index: u16| {
        let mut h = base_header();
        h.block_count = 0;
        h.frame_bytes = 0;
        h.data_shards = 8;
        h.recovery_shards = 0;
        h.block_index = 0;
        h.shard_index = shard_index;
        h
    };
    let final_shard = |frame_bytes: u32, data_shards: u16, shard_index: u16| {
        let mut h = base_header();
        h.block_count = 2;
        h.frame_bytes = frame_bytes;
        h.data_shards = data_shards;
        h.recovery_shards = 0;
        h.block_index = 1;
        h.shard_index = shard_index;
        h
    };
    // Sentinel opens block 0, then the real final pins totals: 10 shards = 160 bytes.
    assert!(rig.push(&packet(sentinel_shard(0))).is_none());
    assert!(rig.push(&packet(final_shard(160, 2, 0))).is_none());
    // Second final claiming 144 B (K=1) is self-valid but contradicts the pin.
    let before = rig.stats.snapshot().packets_dropped;
    assert!(rig.push(&packet(final_shard(144, 1, 0))).is_none());
    assert_eq!(rig.stats.snapshot().packets_dropped, before + 1);
    // Remaining block-0 shards plus the original final tail complete under the first pin.
    let mut got = None;
    for s in 1..8u16 {
        assert!(got.is_none());
        got = rig.push(&packet(sentinel_shard(s)));
    }
    assert!(got.is_none(), "block 1 still owes a shard");
    let got = rig
        .push(&packet(final_shard(160, 2, 1)))
        .expect("frame completes under the first pinned totals");
    assert_eq!(got.data.len(), 160);
}

/// 1500-MTU shard payload and the 8 MiB floor the QUIC handshake negotiates.
fn prod_slice_config() -> Config {
    use crate::config::{FecConfig, Role};
    Config {
        role: Role::Host,
        fec: FecConfig {
            scheme: FecScheme::Gf16,
            fec_percent: 20,
            max_data_per_block: 200,
        },
        shard_payload: crate::config::mtu1500_shard_payload(),
        max_frame_bytes: 8 << 20,
        loopback_drop_period: 0,
    }
}

/// One streamed AU of `chunks` (sizes), each cut at a slice end, and the bytes it carries.
fn streamed_packets_with(
    cfg: &Config,
    frame_index: u32,
    pts_ns: u64,
    slice: bool,
    chunks: &[usize],
) -> (Vec<Pkt>, Vec<u8>) {
    let coder = coder_for(cfg.fec.scheme);
    let mut pk = Packetizer::new(cfg);
    let uf = if slice { USER_FLAG_SLICE_STREAM } else { 0 };
    let mut au = pk.begin_streamed(pts_ns, uf, Some(frame_index));
    let (mut pkts, mut src) = (Vec::new(), Vec::new());
    for (c, &n) in chunks.iter().enumerate() {
        let data: Vec<u8> = (0..n).map(|i| (c * 57 + i * 131 + 7) as u8).collect();
        src.extend_from_slice(&data);
        pk.push_streamed(&mut au, &data, true, coder.as_ref(), |h, b| {
            pkts.push(wire(h, b));
            Ok(())
        })
        .unwrap();
    }
    pk.finish_streamed(au, coder.as_ref(), |h, b| {
        pkts.push(wire(h, b));
        Ok(())
    })
    .unwrap();
    (pkts, src)
}

/// An AU whose length is an exact multiple of the shard payload must reassemble.
/// `finish_streamed` must not seal a zero-pad shard whose derived base overlaps the previous block.
#[test]
fn slice_streamed_exact_shard_multiple_completes() {
    let cfg = prod_slice_config();
    let payload = cfg.shard_payload;
    for shards in [16usize, 29, 30, 64] {
        let (pkts, src) = streamed_packets_with(&cfg, 1, 1000, true, &[shards * payload]);
        // Final block must carry real bytes, never a lone zero-pad sitting on the previous block.
        let mut rig = Rig::new(&cfg);
        let f = rig
            .push_all(&pkts)
            .unwrap_or_else(|| panic!("{shards}-shard AU (exact multiple) must complete"));
        assert_eq!(f.data, src, "{shards}-shard AU must be byte-identical");
    }
    // Off-by-one sweep around an exact multiple.
    for extra in 0..3usize {
        let n = 30 * payload + extra;
        let (pkts, src) = streamed_packets_with(&cfg, 2, 2000, true, &[n]);
        let mut rig = Rig::new(&cfg);
        let f = rig
            .push_all(&pkts)
            .unwrap_or_else(|| panic!("{n}-byte AU must complete"));
        assert_eq!(f.data, src);
    }
}

/// A slice-streamed frame must charge its own size, not `max_frame_bytes`, or the in-flight
/// budget is spent after a handful of ordinary AUs.
#[test]
fn slice_streamed_in_flight_budget_matches_legacy() {
    let cfg = prod_slice_config();
    // 40 KB AU opened but not completed — several of these sit in flight under reorder.
    for slice in [false, true] {
        let mut rig = Rig::new(&cfg);
        for i in 0..12u32 {
            let (pkts, _) = streamed_packets_with(&cfg, i, 1_000_000 * i as u64, slice, &[40_000]);
            rig.push(&pkts[0]);
        }
        assert_eq!(
            rig.stats.snapshot().packets_dropped,
            0,
            "slice={slice}: 12 ordinary AUs in flight must fit the in-flight budget"
        );
    }
}

// ---------------------------------------------------------------------------
// Per-frame shard geometry (mid-session shard-payload renegotiation).
// design/shard-payload-reneg.md
// ---------------------------------------------------------------------------

/// Shard sizes renegotiation uses: clamp floor 512, 1280-B UDP budget 1234, 1500-MTU 1408,
/// 9000-MTU jumbo 8926 (sealed 8972, inside [`MAX_DATAGRAM_BYTES`]).
const PRODUCTION_SHARDS: [usize; 4] = [512, 1234, 1408, 8926];

fn geo_config(shard_payload: usize) -> Config {
    let mut c = prod_slice_config();
    c.shard_payload = shard_payload;
    c.validate().expect("geometry config must be valid");
    c
}

fn legacy_packets_with(
    pk: &mut Packetizer,
    frame_index: u32,
    pts_ns: u64,
    len: usize,
    coder: &dyn crate::fec::ErasureCoder,
) -> (Vec<Pkt>, Vec<u8>) {
    let src: Vec<u8> = (0..len)
        .map(|i| (i * 131 + frame_index as usize * 7 + 3) as u8)
        .collect();
    let mut pkts: Vec<Pkt> = Vec::new();
    pk.packetize_each(&src, pts_ns, 0, Some(frame_index), coder, |h, b| {
        pkts.push(wire(h, b));
        Ok(())
    })
    .unwrap();
    (pkts, src)
}

/// Slice-wire suite at every production shard size: exact-multiple, lossy reverse, legacy
/// streamed, in-flight budget — each must deliver byte-identical frames.
#[test]
fn slice_wire_suite_at_production_shard_sizes() {
    for &shard in &PRODUCTION_SHARDS {
        let cfg = geo_config(shard);

        for shards in [16usize, 30, 64] {
            for extra in 0..3usize {
                let n = shards * shard + extra;
                let (pkts, src) = streamed_packets_with(&cfg, 1, 1000, true, &[n]);
                let mut rig = Rig::new(&cfg);
                let f = rig
                    .push_all(&pkts)
                    .unwrap_or_else(|| panic!("shard {shard}: {n}-byte slice AU must complete"));
                assert_eq!(
                    f.data, src,
                    "shard {shard}: {n}-byte AU must be byte-identical"
                );
                assert_eq!(
                    rig.r.in_flight(),
                    0,
                    "shard {shard}: budget must return to zero"
                );
            }
        }

        // Kill one recoverable data shard. Reverse: final totals arrive first.
        for reverse in [false, true] {
            let chunks = [20 * shard + 13, 7 * shard + 1, 17 * shard];
            let (pkts, src) = streamed_packets_with(&cfg, 2, 2000, true, &chunks);
            let killed = pkts
                .iter()
                .position(|p| {
                    let h = hdr(p);
                    h.shard_index < h.data_shards && h.recovery_shards >= 1
                })
                .expect("suite frame must have a recoverable data shard");
            let mut delivery: Vec<Pkt> = pkts
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != killed)
                .map(|(_, p)| p.clone())
                .collect();
            if reverse {
                delivery.reverse();
            }
            let mut rig = Rig::new(&cfg);
            let f = rig.push_all(&delivery).unwrap_or_else(|| {
                panic!("shard {shard} reverse={reverse}: lossy slice AU must complete")
            });
            assert_eq!(f.data, src, "shard {shard} reverse={reverse}");
            assert_eq!(rig.r.in_flight(), 0);
        }

        // Uniform full-K sentinel: AU spanning a K=200 sentinel plus a final block.
        {
            let (pkts, src) = streamed_packets_with(&cfg, 3, 3000, false, &[230 * shard]);
            let mut rig = Rig::new(&cfg);
            let f = rig
                .push_all(&pkts)
                .unwrap_or_else(|| panic!("shard {shard}: legacy-streamed AU must complete"));
            assert_eq!(f.data, src);
            assert_eq!(rig.r.in_flight(), 0);
        }

        for slice in [false, true] {
            let mut rig = Rig::new(&cfg);
            for i in 0..12u32 {
                let (pkts, _) =
                    streamed_packets_with(&cfg, i, 1_000_000 * i as u64, slice, &[40_000]);
                rig.push(&pkts[0]);
            }
            assert_eq!(
                rig.stats.snapshot().packets_dropped,
                0,
                "shard {shard} slice={slice}: 12 AUs in flight must fit the budget"
            );
        }
    }
}

/// One packetizer, one reassembler: shard payload swapped between AUs; each frame delivers
/// under its own pin and the budget returns to zero.
#[test]
fn mid_stream_shard_swap_delivers_every_frame() {
    let cfg = geo_config(1408);
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    let mut rig = Rig::new(&cfg);

    // (shard size, AU length); swap happens between AUs.
    let schedule = [
        (1408usize, 3 * 1408 + 100),
        (1408, 9 * 1408),
        (512, 5 * 512 + 17), // shrink
        (512, 512),
        (8908, 12 * 8908 + 1), // grow
        (1216, 4 * 1216 + 9),  // revert
    ];
    for (i, &(shard, len)) in schedule.iter().enumerate() {
        pk.set_shard_payload(shard);
        let pts = 1_000_000 * (i as u64 + 1);
        let (pkts, src) = legacy_packets_with(&mut pk, i as u32, pts, len, coder.as_ref());
        for p in &pkts {
            let h = hdr(p);
            assert_eq!(
                h.shard_bytes as usize, shard,
                "sender must stamp the live size"
            );
        }
        let f = rig
            .push_all(&pkts)
            .unwrap_or_else(|| panic!("frame {i} at shard {shard} must complete"));
        assert_eq!(
            f.data, src,
            "frame {i} at shard {shard} must be byte-identical"
        );
        assert!(f.complete);
    }
    assert_eq!(
        rig.r.in_flight(),
        0,
        "budget must be exact across geometry swaps"
    );
    assert_eq!(rig.stats.snapshot().frames_dropped, 0);
}

/// An old-geometry frame still in flight when new-geometry frames arrive completes under
/// its own pin; its straggler must not land in the new geometry's buffer.
#[test]
fn old_geometry_frame_completes_after_new_geometry_arrived() {
    let cfg = geo_config(1408);
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    let mut rig = Rig::new(&cfg);

    // Frame 0 at 1408: 7 data + 2 parity. Withhold three data shards so FEC cannot complete it.
    let (pkts0, src0) = legacy_packets_with(&mut pk, 0, 1_000_000, 6 * 1408 + 50, coder.as_ref());
    assert_eq!(
        pkts0.len(),
        9,
        "expected geometry changed — update the split"
    );
    let head: Vec<Pkt> = pkts0[..4].iter().chain(&pkts0[7..]).cloned().collect();
    let straggler = &pkts0[4];
    assert!(
        rig.push_all(&head).is_none(),
        "frame 0 must still be incomplete"
    );

    pk.set_shard_payload(512);
    for i in 1..=2u32 {
        let pts = 1_000_000 + 1_000_000 * i as u64;
        let (pkts, src) = legacy_packets_with(&mut pk, i, pts, 3 * 512 + 7, coder.as_ref());
        let f = rig.push_all(&pkts).expect("new-geometry frame");
        assert_eq!(f.data, src);
    }

    let f = rig
        .push(straggler)
        .expect("old-geometry frame must complete under its own pin");
    assert_eq!(f.data, src0);
    assert_eq!(f.frame_index, 0);
    assert_eq!(rig.r.in_flight(), 0);
    assert_eq!(rig.stats.snapshot().frames_dropped, 0);
}

/// A packet with a different in-bounds shard size for an already-pinned frame is dropped.
#[test]
fn cross_geometry_packet_for_a_pinned_frame_is_dropped() {
    let cfg = geo_config(1408);
    let coder = coder_for(FecScheme::Gf16);
    let mut rig = Rig::new(&cfg);

    let mut pk_a = Packetizer::new(&geo_config(1408));
    let mut pk_b = Packetizer::new(&geo_config(1216));
    let (pkts, src) = legacy_packets_with(&mut pk_a, 0, 1_000_000, 5 * 1408 + 9, coder.as_ref());
    // Same frame index at 1216: self-consistent, wrong for this frame's pin.
    let (impostor, _) = legacy_packets_with(&mut pk_b, 0, 1_000_000, 5 * 1216, coder.as_ref());

    assert!(rig.push(&pkts[0]).is_none());
    let before = rig.stats.snapshot().packets_dropped;
    assert!(rig.push(&impostor[1]).is_none());
    assert_eq!(
        rig.stats.snapshot().packets_dropped,
        before + 1,
        "cross-geometry packet must be dropped by the frame pin"
    );
    let f = rig
        .push_all(&pkts[1..])
        .expect("the pinned frame must still complete from its real packets");
    assert_eq!(f.data, src, "no impostor bytes may reach the frame");
}

/// Pinned shard size below the floor, above the ceiling, or odd is dropped before allocation; exact bounds deliver.
#[test]
fn shard_size_firewall_bounds() {
    let cfg = geo_config(1408);
    let lim = ReassemblerLimits::from_config(&cfg);
    assert_eq!(lim.min_shard_bytes, crate::config::MIN_SHARD_PAYLOAD);
    assert_eq!(lim.max_shard_bytes, crate::config::max_shard_payload());
    let mut rig = Rig::with(lim, FecScheme::Gf16);

    let single = |shard: usize, frame_index: u32| {
        let mut h = base_header();
        h.frame_index = frame_index;
        h.shard_bytes = shard as u16;
        h.frame_bytes = shard as u32;
        h
    };
    // 510 below floor (even), one even step above ceiling, 1409 odd within bounds: all dropped.
    let over = crate::config::max_shard_payload() + 2;
    for (i, shard) in [510usize, over, 1409].into_iter().enumerate() {
        let before = rig.stats.snapshot().packets_dropped;
        assert!(rig.push(&packet(single(shard, i as u32))).is_none());
        assert_eq!(
            rig.stats.snapshot().packets_dropped,
            before + 1,
            "shard {shard} must be firewalled"
        );
    }
    for (i, shard) in [
        crate::config::MIN_SHARD_PAYLOAD,
        crate::config::max_shard_payload(),
    ]
    .into_iter()
    .enumerate()
    {
        let f = rig
            .push(&packet(single(shard, 10 + i as u32)))
            .unwrap_or_else(|| panic!("boundary shard {shard} must deliver"));
        assert_eq!(f.data.len(), shard);
    }
}

/// The delay reading a lost frame would otherwise take with it: the sample is
/// taken when the frame OPENS, so a frame whose other shards never arrive is
/// still timed, and probe filler is not timed at all. It carries the frame's pts.
#[test]
fn a_frame_that_never_completes_is_still_timed() {
    let mut rig = Rig::with(limits(), FecScheme::Gf8);
    // Capture times count from a second ago, as a live session's do.
    let origin = crate::quic::wall_clock_ns() - 1_000_000_000;
    rig.r = Reassembler::new(limits(), origin);
    rig.stamp.clock_origin_ns = origin;
    // Four data shards, no parity: one shard arrives, three never do.
    let mut h = base_header();
    h.frame_bytes = 64;
    h.data_shards = 4;
    h.pts_ns = crate::quic::wall_clock_ns() - 30_000_000;
    assert!(rig.push(&packet(h)).is_none());
    // A second shard of the same frame adds nothing: one sample per frame.
    let mut h2 = h;
    h2.shard_index = 1;
    assert!(rig.push(&packet(h2)).is_none());
    let mut probe = h;
    probe.frame_index = 9;
    probe.user_flags = FLAG_PROBE as u32;
    rig.push(&packet(probe));

    let got: Vec<(u64, i64)> = rig.r.take_shard_delays().collect();
    assert_eq!(got.len(), 1, "one sample for the one frame that opened");
    let (pts_ns, delay_ns) = got[0];
    assert!(
        (25_000_000..60_000_000).contains(&delay_ns),
        "a 30 ms-old capture read {delay_ns} ns"
    );
    assert!(
        pts_ns.abs_diff(h.pts_ns) < 1_000,
        "named by the pts its host timing carries: {pts_ns} vs {}",
        h.pts_ns
    );
    assert_eq!(
        rig.r.take_shard_delays().count(),
        0,
        "a drained sample is not re-presented"
    );
}

mod geometry_proptests {
    use super::*;
    use proptest::prelude::*;

    /// Generated frame: shard size, slice-vs-legacy, size factor, kill one recoverable data shard.
    type GenFrame = (usize, bool, usize, bool);

    fn frame_strategy() -> impl Strategy<Value = GenFrame> {
        (
            proptest::sample::select(&PRODUCTION_SHARDS[..]),
            any::<bool>(),
            1usize..30,
            any::<bool>(),
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        /// Mixed shard sizes and wire shapes in one shuffled delivery with per-frame recoverable
        /// loss; every frame must deliver byte-identically and in-flight must return to zero.
        #[test]
        fn mixed_geometry_reorder_torture(
            frames in proptest::collection::vec(frame_strategy(), 2..6),
            seed in any::<u64>(),
        ) {
            let coder = coder_for(FecScheme::Gf16);
            let mut rig = Rig::new(&geo_config(1408));

            let mut all: Vec<(u64, u32, Pkt)> = Vec::new(); // (shuffle key, frame, pkt)
            let mut sources: Vec<(u32, Vec<u8>)> = Vec::new();
            for (i, &(shard, slice, factor, kill)) in frames.iter().enumerate() {
                let cfg = geo_config(shard);
                let pts = 1_000_000 * (i as u64 + 1);
                let len = factor * shard + (factor % shard.min(7));
                let (mut pkts, src) = if slice {
                    streamed_packets_with(&cfg, i as u32, pts, true, &[len.max(1)])
                } else {
                    let mut pk = Packetizer::new(&cfg);
                    legacy_packets_with(&mut pk, i as u32, pts, len.max(1), coder.as_ref())
                };
                if kill {
                    if let Some(k) = pkts.iter().position(|p| {
                        let h = hdr(p);
                        h.shard_index < h.data_shards && h.recovery_shards >= 1
                    }) {
                        pkts.remove(k);
                    }
                }
                for (j, p) in pkts.into_iter().enumerate() {
                    // Deterministic shuffle key: interleaves frames, reorders within a frame.
                    let key = (seed | 1)
                        .wrapping_mul(j as u64 + 1)
                        .wrapping_add((i as u64) << 17)
                        .rotate_left((j % 61) as u32);
                    all.push((key, i as u32, p));
                }
                sources.push((i as u32, src));
            }
            all.sort_by_key(|(k, _, _)| *k);

            let mut delivered: std::collections::HashMap<u32, Vec<u8>> =
                std::collections::HashMap::new();
            for (_, _, p) in &all {
                if let Some(f) = rig.push(p) {
                    prop_assert!(f.complete);
                    prop_assert!(delivered.insert(f.frame_index, f.data.to_vec()).is_none(),
                        "a frame must deliver exactly once");
                }
            }
            for (i, src) in &sources {
                let got = delivered.get(i);
                prop_assert!(got.is_some(), "frame {i} must be DELIVERED, not merely error-free");
                prop_assert_eq!(got.unwrap(), src, "frame {} must be byte-identical", i);
            }
            prop_assert_eq!(rig.r.in_flight(), 0, "budget must be exact after all frames terminate");
            prop_assert_eq!(rig.stats.snapshot().frames_dropped, 0u64);
        }
    }
}

/// Missing shards are counted by where in the frame they fell, once the frame leaves the
/// reorder window: a lost head is the head, parity that never came is the tail even on a
/// frame that completed clean, and a restored shard that arrived late is no loss at all.
#[test]
fn loss_is_counted_by_its_place_in_the_frame() {
    let cfg = e2e_config(FecScheme::Gf16, 50);
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    let mut rig = Rig::new(&cfg);
    // 640 B / 16 B = 40 data shards in ten blocks of 4 + 2: data 0..40, then parity 40..60.
    let src = vec![7u8; 640];
    let mut frame = |pts| packetize(&mut pk, &src, pts, coder.as_ref());

    let a = frame(1_000_000);
    assert_eq!(a.len(), 60);
    rig.push_all(&a[2..])
        .expect("two head shards are within parity");
    let b = frame(2_000_000);
    rig.push_all(&b[..58])
        .expect("a frame short its last parity is whole");
    let mut c = frame(3_000_000);
    let late = c.remove(20);
    c.push(late);
    rig.push_all(&c)
        .expect("a reordered shard is restored first");

    for i in 0..70u64 {
        rig.push_all(&frame(4_000_000 + i * 1_000_000)).unwrap();
    }
    let s = rig.stats.snapshot();
    let p = rig.r.take_loss_positions();
    assert_eq!((p.head, p.mid, p.tail), (2, 0, 2));
    assert_eq!(
        rig.r.take_loss_positions(),
        LossPositions::default(),
        "drained"
    );
    assert_eq!(s.fec_recovered_shards - s.fec_late_shards, 2);
}

/// A frame that dies with one block repaired and one past its parity: each missing data
/// shard is loss once, the repair in `fec_recovered_shards`, the dead block's three holes
/// in `dead_shards_lost`.
#[test]
fn a_dead_frame_counts_its_holes_once() {
    let cfg = e2e_config(FecScheme::Gf16, 50);
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    let mut rig = Rig::new(&cfg);
    // 640 B / 16 B = 40 data shards in ten blocks of 4 + 2: data 0..40, then parity 40..60.
    let src = vec![7u8; 640];
    let a = packetize(&mut pk, &src, 1_000_000, coder.as_ref());
    let kept: Vec<_> = a
        .iter()
        .enumerate()
        .filter(|(i, _)| ![1, 2, 3, 4].contains(i))
        .map(|(_, p)| p.clone())
        .collect();
    assert!(rig.push_all(&kept).is_none(), "block 0 is past its parity");
    let b = packetize(
        &mut pk,
        &src,
        1_000_000 + LOSS_WINDOW_NS + 1_000,
        coder.as_ref(),
    );
    rig.push_all(&b).expect("the next frame is whole");
    let s = rig.stats.snapshot();
    assert_eq!((s.frames_dropped, s.fec_recovered_shards), (1, 1));
    assert_eq!((s.partial_shards_lost, s.dead_shards_lost), (0, 3));
    let received = (kept.len() + b.len()) as u64;
    assert_eq!(
        crate::quic::window_loss_ppm(1, 0, s.dead_shards_lost, received),
        4 * 1_000_000 / 120
    );
}

/// What a frame still lacks: its data shards by AU index, then its parity numbered after
/// all the data, capped; nothing for a frame that completed or was never seen.
#[test]
fn missing_shards_lists_data_then_parity() {
    let cfg = e2e_config(FecScheme::Gf16, 50);
    let coder = coder_for(FecScheme::Gf16);
    let mut pk = Packetizer::new(&cfg);
    let mut rig = Rig::new(&cfg);
    // 640 B / 16 B = 40 data shards in ten blocks of 4 + 2: data 0..40 on the wire, then
    // parity 40..60, block 0's at 40 and 41.
    let a = packetize(&mut pk, &vec![7u8; 640], 1_000_000, coder.as_ref());
    let kept: Vec<_> = a
        .iter()
        .enumerate()
        .filter(|(i, _)| ![1, 2, 3, 41].contains(i))
        .map(|(_, p)| p.clone())
        .collect();
    assert!(rig.push_all(&kept).is_none());
    // Block 0 lacks data 1, 2, 3 and parity 1 (AU parity index 40 + 1).
    assert_eq!(rig.r.missing_shards(0, 16), Some(vec![1, 2, 3, 41]));
    assert_eq!(rig.r.missing_shards(0, 2), Some(vec![1, 2]));
    assert_eq!(rig.r.missing_shards(9, 16), None);
    assert!(rig.push_all(&[a[1].clone(), a[2].clone()]).is_some());
    assert_eq!(rig.r.missing_shards(0, 16), None, "complete");
}

/// A frame too small for a middle names no place: its lost data counts as the middle, so
/// random loss at a low rate never reads as a waking receiver.
#[test]
fn a_frame_without_a_middle_counts_its_loss_as_the_middle() {
    use super::reassemble::loss_position;
    assert!((0..24).all(|i| loss_position(i, 24) == 1));
    assert_eq!([0, 11, 12, 13].map(|i| loss_position(i, 25)), [0, 0, 1, 2]);
}

// ---------------------------------------------------------------------------
// Arrivals (the frame report)
// ---------------------------------------------------------------------------

/// Pushes the packets of frames sent one after the other, each out of a socket read: read `n`
/// returned at `n` ms, and every datagram is 100 bytes.
struct Reads {
    rig: Rig,
    sent: Vec<Pkt>,
}

impl Reads {
    fn new(cfg: &Config, frames: &[Vec<Pkt>]) -> Reads {
        let mut rig = Rig::new(cfg);
        rig.r.set_note_arrivals(true);
        Reads {
            rig,
            sent: frames.concat(),
        }
    }

    /// Packet `i` of those sent, under packet number `number`, out of read `read`.
    fn push_as(&mut self, i: usize, number: usize, read: u16) {
        self.rig.r.arriving(Received {
            read: crate::packet_log::ReadStamp {
                ns: u64::from(read) * 1_000_000,
                number: read,
            },
            bytes: 100,
            number: number as u32,
        });
        let p = self.sent[i].clone();
        self.rig.push(&p);
    }

    fn push(&mut self, packets: impl IntoIterator<Item = usize>, read: u16) {
        packets.into_iter().for_each(|i| self.push_as(i, i, read));
    }

    fn take(&mut self) -> Vec<Arrival> {
        self.rig.r.take_arrivals()
    }
}

/// `n` frames of 16 packets: ten data shards in blocks of 4, 4 and 2, then two parity each.
fn sixteens(n: usize) -> Reads {
    let cfg = e2e_config(FecScheme::Gf8, 50);
    let (mut pk, coder) = (Packetizer::new(&cfg), coder_for(FecScheme::Gf8));
    let frames: Vec<_> = (0..n)
        .map(|_| packetize(&mut pk, &[7; 160], 0, coder.as_ref()))
        .collect();
    assert!(frames.iter().all(|f| f.len() == 16));
    Reads::new(&cfg, &frames)
}

/// All sixteen packets out of read 1.
const WHOLE: Arrival = Arrival {
    index: 0,
    first_read_us: Some(1_000),
    span_us: Some(0),
    later_bytes: Some(0),
    longest_gap_us: None,
    packets: Some(16),
    last_quarter: Some(4),
};

#[test]
fn a_whole_frame_is_reported_with_its_last_packet() {
    let mut r = sixteens(2);
    r.push(0..15, 1);
    assert_eq!(r.take(), [], "the last parity is still out");
    r.push(15..16, 1);
    assert_eq!(r.take(), [WHOLE]);

    // The next frame over three reads, the last one late.
    r.push(16..20, 2);
    r.push(20..24, 3);
    r.push(24..32, 6);
    let spread = Arrival {
        index: 1,
        first_read_us: Some(2_000),
        span_us: Some(4_000),
        later_bytes: Some(1_200),
        longest_gap_us: Some(3_000),
        ..WHOLE
    };
    assert_eq!(r.take(), [spread]);
}

#[test]
fn a_frame_short_of_its_tail_is_reported_by_the_next_frame() {
    let mut r = sixteens(2);
    r.push(0..13, 1);
    assert_eq!(r.take(), []);
    r.push(16..17, 2);
    let short = Arrival {
        packets: Some(13),
        last_quarter: Some(1),
        ..WHOLE
    };
    assert_eq!(
        r.take(),
        [short],
        "the next frame's read is not this frame's"
    );
}

#[test]
fn a_packet_overtaken_by_the_next_frame_is_in_neither() {
    let mut r = sixteens(2);
    r.push(0..15, 1);
    r.push([16, 15], 2);
    r.push(17..32, 2);
    let first = Arrival {
        packets: Some(15),
        last_quarter: Some(3),
        ..WHOLE
    };
    let second = Arrival {
        index: 1,
        first_read_us: Some(2_000),
        ..WHOLE
    };
    assert_eq!(r.take(), [first, second]);

    // Within a frame, order does not matter.
    let mut r = sixteens(1);
    r.push((0..16).rev(), 1);
    assert_eq!(r.take(), [WHOLE]);
}

#[test]
fn a_repeated_or_resent_packet_is_not_an_arrival() {
    let mut r = sixteens(2);
    r.push(0..8, 1);
    r.push(0..8, 2);
    r.push(8..16, 1);
    assert_eq!(r.take(), [WHOLE], "duplicates");

    // Packet 3 is lost, and its shard comes back behind the frame under a number of its own.
    let mut r = sixteens(2);
    r.push((0..16).filter(|&i| i != 3), 1);
    r.push_as(3, 16, 5);
    r.push_as(16, 17, 6);
    let short = Arrival {
        packets: Some(15),
        ..WHOLE
    };
    assert_eq!(r.take(), [short]);
}

/// A train whose tail is lost is reported 100 ms after its first packet, also when video has
/// started by then.
#[test]
fn a_train_short_of_its_tail_is_reported_after_a_wait() {
    let mut r = sixteens(2);
    r.rig.r.set_measure_train(true);
    for p in &mut r.sent[..16] {
        p.0.user_flags |= u32::from(FLAG_PROBE) | FLAG_TRAIN;
    }
    r.push(0..8, 1);
    r.push(8..13, 4);
    r.push(16..32, 5);
    assert_eq!(r.rig.r.take_train(100_999), None);
    let short = Arrival {
        span_us: Some(3_000),
        later_bytes: Some(500),
        longest_gap_us: Some(3_000),
        packets: Some(13),
        last_quarter: Some(1),
        ..WHOLE
    };
    assert_eq!(r.rig.r.take_train(101_000), Some(short));
    r.push(13..16, 200);
    assert_eq!(r.rig.r.take_train(900_000), None, "reported once");
}

/// A sliced frame that lost its whole last block never said how many packets it had: the number
/// the next frame starts at does, unless something else was sent in between.
#[test]
fn a_lost_last_block_is_counted_from_the_next_frame() {
    let (first, _) = slice_streamed_packets();
    let next: Vec<Pkt> = first
        .iter()
        .map(|p| patch(p, |h| h.frame_index = 1))
        .collect();
    let sent = first.len();
    let lost = select(&first, |h| h.block_count != 0).len();
    assert!(lost > 0 && lost < sent.div_ceil(4));
    for interrupted in [false, true] {
        let mut r = Reads::new(&slice_config(), &[first.clone(), next.clone()]);
        r.push(0..sent - lost, 1);
        if interrupted {
            r.sent[0].0.user_flags |= u32::from(FLAG_PROBE);
            r.push([0], 1);
        }
        r.push([sent], 2);
        let [a] = r.take()[..] else {
            panic!("one frame closed")
        };
        assert_eq!(a.packets, Some((sent - lost) as u16));
        let tail = (sent.div_ceil(4) - lost) as u16;
        assert_eq!(a.last_quarter, (!interrupted).then_some(tail));
    }
}

/// What a flush threw away was not lost on the link, so the frames it may have torn are not
/// reported.
#[test]
fn a_flush_reports_no_torn_frame() {
    let mut r = sixteens(4);
    r.push(0..8, 1);
    r.rig.r.reset();
    r.push(8..16, 1);
    r.push(20..32, 1);
    r.push(32..33, 1);
    assert_eq!(r.take(), []);
    r.push(33..48, 1);
    assert_eq!(r.take(), [Arrival { index: 2, ..WHOLE }]);
}
