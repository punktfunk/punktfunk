//! What the pump and the connector keep about the reference invalidations (RFIs) a client
//! sends: how many went out in the last minute, for the stats overlay, and what the frames they
//! name still lacked, for the log line. The asks themselves come from
//! [`RecoveryDriver`](super::RecoveryDriver).

use std::time::{Duration, Instant};

/// One minute, the span of the host's `link health … rfi=` line.
const RECENT_SPAN: Duration = Duration::from_secs(60);

/// When each RFI in the last [`RECENT_SPAN`] went out, for the overlay.
#[derive(Default)]
pub(crate) struct RecentRfis(std::collections::VecDeque<Instant>);

impl RecentRfis {
    pub(crate) fn note(&mut self, now: Instant) {
        self.count(now);
        self.0.push_back(now);
    }

    /// RFIs sent in the minute before `now`. Ages out the older ones.
    pub(crate) fn count(&mut self, now: Instant) -> u32 {
        while self
            .0
            .front()
            .is_some_and(|&t| now.duration_since(t) >= RECENT_SPAN)
        {
            self.0.pop_front();
        }
        self.0.len() as u32
    }
}

/// Short frames remembered for the RFI log line. One stays until 16 newer short frames push
/// it out; a gap gone by then logs without its shard counts.
const SHORT_FRAMES: usize = 16;

/// Frames the pump saw short, each with `(missing, recovery)` from
/// [`crate::session::Session::missing_beyond_parity`]. The pump writes on a short tail
/// or a forward gap; [`NativeClient::request_rfi`] reads the first frame of its range.
/// Both are rare, so a lock is fine.
///
/// [`NativeClient::request_rfi`]: super::NativeClient::request_rfi
#[derive(Default)]
pub(crate) struct ShortFrames(std::collections::VecDeque<(u32, u32, u32)>);

impl ShortFrames {
    pub(crate) fn note(&mut self, frame_index: u32, missing: u32, recovery: u32) {
        if self.0.len() == SHORT_FRAMES {
            self.0.pop_front();
        }
        self.0.push_back((frame_index, missing, recovery));
    }

    /// `(missing, recovery)` for `frame_index`, if the pump saw it short.
    pub(crate) fn get(&self, frame_index: u32) -> Option<(u32, u32)> {
        self.0
            .iter()
            .rev()
            .find(|e| e.0 == frame_index)
            .map(|&(_, missing, recovery)| (missing, recovery))
    }
}

/// Moves `last` to `idx` when `idx` is newer and returns the first index the jump
/// skipped. A repeat (a later part of the same AU) and a straggler leave `last`.
pub(crate) fn first_skipped(last: &mut Option<u32>, idx: u32) -> Option<u32> {
    let prev = last.replace(idx)?;
    let ahead = idx.wrapping_sub(prev);
    if ahead == 0 || ahead >= u32::MAX / 2 {
        *last = Some(prev);
        return None;
    }
    (ahead > 1).then(|| prev.wrapping_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_jump_names_its_first_skipped_frame_and_parts_or_stragglers_do_not() {
        let mut last = None;
        assert_eq!(first_skipped(&mut last, 100), None);
        assert_eq!(first_skipped(&mut last, 101), None);
        assert_eq!(first_skipped(&mut last, 101), None, "a later part");
        assert_eq!(first_skipped(&mut last, 104), Some(102));
        assert_eq!(first_skipped(&mut last, 102), None, "a straggler");
        assert_eq!(last, Some(104));
        let mut last = Some(u32::MAX);
        assert_eq!(first_skipped(&mut last, 1), Some(0));
    }

    #[test]
    fn short_frames_keep_the_newest_and_forget_the_oldest() {
        let mut s = ShortFrames::default();
        for i in 0..=SHORT_FRAMES as u32 {
            s.note(i, i + 1, 2);
        }
        assert_eq!(s.get(0), None, "evicted");
        assert_eq!(s.get(1), Some((2, 2)));
        assert_eq!(s.get(SHORT_FRAMES as u32 + 1), None, "never short");
    }

    #[test]
    fn recent_rfis_age_out_after_a_minute() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut r = RecentRfis::default();
        assert_eq!(r.count(t0), 0);
        r.note(t0);
        r.note(at(30));
        assert_eq!(r.count(at(59)), 2);
        assert_eq!(r.count(at(60)), 1);
        r.note(at(61));
        assert_eq!(r.count(at(89)), 2);
        assert_eq!(r.count(at(121)), 0);
    }
}
