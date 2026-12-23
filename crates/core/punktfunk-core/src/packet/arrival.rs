//! When each video frame's packets left the socket: the frame report's arrival entries.
//!
//! One frame is open at a time. It closes when every packet the host sent for it is here, or
//! when a packet of a later frame arrives first: the host sends frames one after the other, so
//! what is still missing then was lost or overtaken. The open frame's packets are told apart by
//! packet number, which counts them in the order they were sent.
//!
//! The session's opening train is measured the same way, by an [`Arrivals`] of its own.

use crate::packet_log::ReadStamp;
use crate::quic::v2::report::Arrival;

/// Packet numbers one frame can span, half of them before the first packet seen.
const SPAN: u32 = 1 << 16;
/// Closed frames held between drains. The pump drains after every frame, so this bounds only a
/// consumer that stopped reading.
const KEPT: usize = 64;
/// How long after its first packet the opening train is reported with what has arrived. The host
/// waits 250 ms for the report.
const TRAIN_WAIT_US: u64 = 100_000;

/// How one datagram came in, set before its packet is pushed.
#[derive(Clone, Copy, Default)]
pub(crate) struct Received {
    pub read: ReadStamp,
    /// UDP payload.
    pub bytes: u32,
    /// The low half of the packet number.
    pub number: u32,
}

/// One packet of the first video stream, as [`Arrivals::packet`] takes it.
pub(super) struct Packet {
    pub received: Received,
    pub frame: u32,
    pub block: u16,
    pub last_block: bool,
    pub shard: u32,
    pub data_shards: u32,
    /// Data and parity shards of the block.
    pub shards: u32,
}

impl Packet {
    /// The packet number of the frame's first packet, where this one shows it: block 0 goes
    /// out first, its data in order, and its parity right behind only when it is the only block.
    fn frame_start(&self) -> Option<u32> {
        let in_order = self.block == 0 && (self.last_block || self.shard < self.data_shards);
        in_order.then(|| self.received.number.wrapping_sub(self.shard))
    }
}

struct Open {
    index: u32,
    /// Its first packets may have been thrown away here, so what is missing is no loss.
    torn: bool,
    /// The packet number of bit 0 of [`Arrivals::seen`].
    origin: u32,
    start: Option<u32>,
    first: ReadStamp,
    last: ReadStamp,
    longest_gap_us: Option<u64>,
    later_bytes: u64,
    packets: u32,
    /// Packets the host sent in the blocks seen so far.
    sent: u32,
    blocks_seen: u32,
    /// Known once a packet of the last block is here.
    block_count: Option<u32>,
    /// A packet of something else came while it was open, so the next frame's first packet
    /// number does not show where this frame ended.
    interrupted: bool,
}

impl Open {
    /// How many packets the host sent for the frame, once every block has shown itself.
    fn total(&self) -> Option<u32> {
        (self.block_count == Some(self.blocks_seen)).then_some(self.sent)
    }
}

pub(super) struct Arrivals {
    open: Option<Open>,
    /// The newest frame closed. A packet of it, or of an older one, is no longer reported.
    closed: Option<u32>,
    torn: bool,
    seen: Vec<u64>,
    blocks: Vec<u64>,
    pub(super) done: Vec<Arrival>,
}

fn newer(a: u32, b: u32) -> bool {
    a.wrapping_sub(b) as i32 > 0
}

/// Set bit `at`; `false` when it was set.
fn set(bits: &mut [u64], at: usize) -> bool {
    let (word, bit) = (&mut bits[at / 64], 1 << (at % 64));
    let new = *word & bit == 0;
    *word |= bit;
    new
}

impl Arrivals {
    pub(super) fn new() -> Arrivals {
        Arrivals {
            open: None,
            closed: None,
            torn: false,
            seen: vec![0; SPAN as usize / 64],
            blocks: vec![0; (1 << 16) / 64],
            done: Vec::new(),
        }
    }

    /// A packet of the first video stream.
    pub(super) fn packet(&mut self, p: &Packet) {
        let open = self.open.as_ref().map(|o| o.index);
        if self.closed.is_some_and(|c| !newer(p.frame, c))
            || open.is_some_and(|o| newer(o, p.frame))
        {
            return self.interrupt();
        }
        if open.is_some_and(|o| o != p.frame) {
            self.close(Some(p));
        }
        let Received {
            read,
            bytes,
            number,
        } = p.received;
        let (seen, blocks, torn) = (&mut self.seen, &mut self.blocks, &mut self.torn);
        let o = self.open.get_or_insert_with(|| {
            seen.fill(0);
            blocks.fill(0);
            Open {
                index: p.frame,
                torn: std::mem::take(torn),
                origin: number.wrapping_sub(SPAN / 2),
                start: None,
                first: read,
                last: read,
                longest_gap_us: None,
                later_bytes: 0,
                packets: 0,
                sent: 0,
                blocks_seen: 0,
                block_count: None,
                interrupted: false,
            }
        });
        if set(blocks, usize::from(p.block)) {
            o.sent += p.shards;
            o.blocks_seen += 1;
        }
        if p.last_block {
            o.block_count = Some(u32::from(p.block) + 1);
        }
        o.start = o.start.or_else(|| p.frame_start());
        // A shard the host sent again carries a number past the frame's own packets.
        let resent = o.start.zip(o.total());
        let resent = resent.is_some_and(|(start, total)| number.wrapping_sub(start) >= total);
        let at = number.wrapping_sub(o.origin);
        if resent || at >= SPAN || !set(seen, at as usize) {
            return;
        }
        if read.number != o.last.number {
            let gap = read.us().saturating_sub(o.last.us());
            o.longest_gap_us = o.longest_gap_us.max(Some(gap));
            o.last = read;
        }
        if read.number != o.first.number {
            o.later_bytes += u64::from(bytes);
        }
        o.packets += 1;
        if o.total() == Some(o.packets) {
            self.close(None);
        }
    }

    /// Whether a packet has come in.
    pub(super) fn begun(&self) -> bool {
        self.open.is_some() || !self.done.is_empty()
    }

    /// Report the open train once [`TRAIN_WAIT_US`] is over: no later frame comes to close it.
    pub(super) fn close_overdue(&mut self, now_us: u64) {
        let due = |o: &Open| now_us.saturating_sub(o.first.us()) >= TRAIN_WAIT_US;
        if self.open.as_ref().is_some_and(due) {
            self.close(None);
        }
    }

    /// A packet that is none of the open frame's.
    pub(super) fn interrupt(&mut self) {
        if let Some(o) = &mut self.open {
            o.interrupted = true;
        }
    }

    /// The backlog was thrown away here: the open frame, and the next one, may lack packets that
    /// did arrive.
    pub(super) fn flushed(&mut self) {
        if let Some(o) = self.open.take() {
            self.closed = Some(o.index);
        }
        self.torn = true;
    }

    /// Report the open frame. `next` is the later frame's packet that closes it.
    fn close(&mut self, next: Option<&Packet>) {
        let Some(o) = self.open.take() else {
            return;
        };
        self.closed = Some(o.index);
        if o.torn || self.done.len() == KEPT {
            return;
        }
        // A frame whose last block never showed itself ends where the next frame begins.
        let until_next = || {
            let next = next.filter(|p| !o.interrupted && p.frame == o.index.wrapping_add(1))?;
            Some(next.frame_start()?.wrapping_sub(o.start?))
        };
        let total = o.total().or_else(until_next).filter(|&n| n <= SPAN / 2);
        let last_quarter = o.start.zip(total).map(|(start, total)| {
            let has = |n: u32| {
                let at = start.wrapping_add(n).wrapping_sub(o.origin) as usize;
                self.seen
                    .get(at / 64)
                    .is_some_and(|w| w & 1 << (at % 64) != 0)
            };
            (total - total.div_ceil(4)..total)
                .filter(|&n| has(n))
                .count() as u16
        });
        let (first, last) = (o.first.us(), o.last.us());
        self.done.push(Arrival {
            index: o.index,
            first_read_us: Some(first),
            span_us: u32::try_from(last.saturating_sub(first)).ok(),
            later_bytes: u32::try_from(o.later_bytes).ok(),
            longest_gap_us: o.longest_gap_us.and_then(|us| us.try_into().ok()),
            packets: o.packets.try_into().ok(),
            last_quarter,
        });
    }
}
