//! What quantizer the encoder spent a minute at: each frame's average, as the encoder reports
//! it, gathered by the stream thread and logged by the control task beside the link health
//! line. A thin link shows here as a quantizer pinned high: the frames keep their size and lose
//! their detail. All screens of a session count together.

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};

/// The largest quantizer a codec reports: AV1's index. H.264 and HEVC quantizers stop at 51.
const QP_MAX: usize = 255;

/// Lock-free per-minute quantizer histogram on [`crate::session_status::SessionCounters`]:
/// relaxed atomics bumped on the encode thread and drained by the control task. Tagged with the
/// codec wire bit so a mid-minute codec switch resets the counts rather than mixing scales.
pub struct QpCounters {
    codec: AtomicU8,
    counts: [AtomicU32; QP_MAX + 1],
}

impl Default for QpCounters {
    fn default() -> Self {
        Self {
            codec: AtomicU8::new(0),
            counts: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }
}

/// A window's quantizers: mean, 90th percentile, and max over `frames`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct QpSummary {
    pub frames: u32,
    pub mean: u32,
    pub p90: u32,
    pub max: u32,
}

impl QpCounters {
    /// Record one frame's `qp` produced under `codec_bit`. Switching codecs mid-minute clears
    /// earlier buckets so 0–51 and 0–255 scales never mix. A value with the sign bit set counts
    /// as 0, not as [`QP_MAX`]. Returns what it counted as.
    pub(crate) fn add(&self, codec_bit: u8, qp: u32) -> u8 {
        let prev = self.codec.swap(codec_bit, Ordering::Relaxed);
        if prev != 0 && prev != codec_bit {
            for c in &self.counts {
                c.store(0, Ordering::Relaxed);
            }
        }
        let q = (qp as i32).clamp(0, QP_MAX as i32) as u8;
        self.counts[usize::from(q)].fetch_add(1, Ordering::Relaxed);
        q
    }

    /// Clear all buckets and the codec tag.
    #[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
    pub(crate) fn reset(&self) {
        self.codec.store(0, Ordering::Relaxed);
        for c in &self.counts {
            c.store(0, Ordering::Relaxed);
        }
    }

    /// Drain the window so far as `(codec_bit, summary)`; `None` when no frame reported a QP.
    pub(crate) fn take(&self) -> Option<(u8, QpSummary)> {
        let mut counts = [0u32; QP_MAX + 1];
        let mut frames = 0u64;
        for (slot, c) in counts.iter_mut().zip(&self.counts) {
            let n = c.swap(0, Ordering::Relaxed);
            *slot = n;
            frames += u64::from(n);
        }
        if frames == 0 {
            return None;
        }
        let codec_bit = self.codec.load(Ordering::Relaxed);
        let sum: u64 = counts
            .iter()
            .enumerate()
            .map(|(q, &c)| q as u64 * u64::from(c))
            .sum();
        let (mut seen, mut p90) = (0u64, 0);
        for (q, &c) in counts.iter().enumerate() {
            seen += u64::from(c);
            if seen * 10 >= frames * 9 {
                p90 = q as u32;
                break;
            }
        }
        let max = counts.iter().rposition(|&c| c > 0).unwrap_or(0) as u32;
        Some((
            codec_bit,
            QpSummary {
                frames: frames.min(u64::from(u32::MAX)) as u32,
                mean: (sum / frames) as u32,
                p90,
                max,
            },
        ))
    }
}

/// Emit the minute's quantizer line beside the link health line.
pub(crate) fn emit(session_id: u64, codec: impl std::fmt::Debug, q: &QpSummary) {
    tracing::info!(
        session = session_id,
        codec = ?codec,
        frames = q.frames,
        qp_mean = q.mean,
        qp_p90 = q.p90,
        qp_max = q.max,
        "encoder qp"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::Codec;

    #[test]
    fn a_window_sums_up_and_empties() {
        let w = QpCounters::default();
        assert_eq!(w.take(), None, "no frame, no line");
        for _ in 0..9 {
            w.add(Codec::H265.bit(), 20);
        }
        w.add(Codec::H265.bit(), 50);
        assert_eq!(
            w.take(),
            Some((
                Codec::H265.bit(),
                QpSummary {
                    frames: 10,
                    mean: 23,
                    p90: 20,
                    max: 50,
                }
            ))
        );
        assert_eq!(w.take(), None);
        assert_eq!(w.add(Codec::Av1.bit(), 300), 255);
        assert_eq!(
            w.take().map(|(bit, q)| (bit, q.max)),
            Some((Codec::Av1.bit(), 255)),
            "positive overflow clamps to the top of the scale"
        );
        assert_eq!(w.add(Codec::H265.bit(), (-6_i32) as u32), 0);
        assert_eq!(
            w.take().map(|(bit, q)| (bit, q.mean, q.max)),
            Some((Codec::H265.bit(), 0, 0)),
            "a negative value counts as 0, not 255"
        );
    }

    #[test]
    fn a_codec_change_resets_the_window() {
        let w = QpCounters::default();
        w.add(Codec::Av1.bit(), 180);
        w.add(Codec::Av1.bit(), 200);
        w.add(Codec::H265.bit(), 24);
        w.add(Codec::H265.bit(), 26);
        assert_eq!(
            w.take(),
            Some((
                Codec::H265.bit(),
                QpSummary {
                    frames: 2,
                    mean: 25,
                    p90: 26,
                    max: 26,
                }
            ))
        );
    }
}
