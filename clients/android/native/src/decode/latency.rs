//! Decode-latency bookkeeping: realtime clock + decoded-pts stat recording.

use crate::codec_format::take_by_pts;
use punktfunk_core::client::NativeClient;
use punktfunk_core::session::Frame;
use std::collections::VecDeque;
use std::time::Duration;

pub(crate) use punktfunk_core::client::now_realtime_ns;

/// The hand-back point for one dequeued output frame, keyed by the echoed `presentationTimeUs`:
/// take its receipt stamp from `in_flight` and give the overlay's Standard `decode` the received →
/// hand-back span. Entries older than the pts are evicted (decode order == input order here —
/// low-latency, no B-frames — so anything before it was dropped inside the codec or stamped
/// before a flush). Returns the receipt stamp, for [`note_decode_done`] and the feed/codec split.
pub(super) fn note_handed_back(
    stats: &crate::stats::VideoStats,
    in_flight: &mut VecDeque<(u64, i128)>,
    pts_us: u64,
    handed_back_ns: i128,
) -> Option<i128> {
    let received_ns = take_by_pts(in_flight, pts_us);
    if let Some(r) = received_ns.filter(|_| stats.enabled()) {
        stats.note_handed_back_us(((handed_back_ns - r).max(0) / 1000) as u64);
    }
    received_ns
}

/// One frame's pixels are written at `done_ns` (`CLOCK_REALTIME`). Received → done is the
/// `decode` stage: adaptive bitrate's decoder-backlog signal and the overlay's Advanced figure;
/// capture → done is the overlay's `decoded` point. A decoder that hands a frame back before its
/// pixels are written is timed to its fence, never to the hand-back.
pub(super) fn note_decode_done(
    client: &NativeClient,
    measure_decode: bool,
    stats: &crate::stats::VideoStats,
    pts_us: u64,
    received_ns: Option<i128>,
    done_ns: i128,
) {
    let decode_us = received_ns.map(|r| ((done_ns - r).max(0) / 1000) as u64);
    if measure_decode {
        if let Some(us) = decode_us {
            client.report_decode_us(us.min(u32::MAX as u64) as u32);
        }
    }
    // `pts_us` is the truncated capture pts we queued: ×1000 is within 1 µs of it.
    if stats.enabled() {
        stats.note_decoded(pts_us * 1000, done_ns, decode_us);
    }
}

/// Report a picture's `done_ns` to the host, whatever the overlay and Automatic read. The codec
/// gives back only the capture time, so core finds the frame by it.
pub(super) fn report_picture_out(client: &NativeClient, pts_us: u64, done_ns: i128) {
    client.report_picture_out_by_pts(pts_us * 1000, u64::try_from(done_ns).unwrap_or(0));
}

/// The `received` point for one arriving AU: the core's reassembly stamp, which keys the
/// in-flight map the decode stage pairs against. The connector already noted receipt for the
/// overlay; draining the timings here matches each 0xCF to its frame.
pub(crate) fn note_received_frame(client: &NativeClient, frame: &Frame) -> i128 {
    // Reassembly completion, NOT the pull instant: stamping at the pull would fold the hand-off
    // queue wait into the network figure. 0 = unstamped (`Frame::received_ns`).
    let received_ns = if frame.received_ns > 0 {
        frame.received_ns as i128
    } else {
        now_realtime_ns()
    };
    while client.next_host_timing(Duration::ZERO).is_ok() {}
    received_ns
}
