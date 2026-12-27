//! The last minute of the overlay as plain numbers, for charts.
//!
//! [`Stats::drain`](super::Stats::drain) takes one [`Sample`] of every window it closes, and
//! [`History`] keeps the newest [`History::LEN`]. A client closes a window about once a second.

use super::{
    advanced_stages, headline, standard_stages, Battery, HostLoad, Stages, StatsSnapshot, Summary,
};
use std::collections::VecDeque;

/// One closed window. `None` is a figure the session does not measure, or did not in this window.
///
/// `e2e_us` and `advanced` still hold the OS floor, like the snapshot's summaries: a platform
/// that sets [`StatsSnapshot::shave_os_floor`] takes `os_floor_us` off `e2e_us` and off
/// `advanced.display_us` before it shows them.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Sample {
    pub received_fps: f32,
    pub decoded_fps: Option<f32>,
    pub presented_fps: Option<f32>,
    /// The mode's rate. `0` = unknown.
    pub refresh_hz: f32,
    pub mbps: f32,
    pub target_mbps: Option<f32>,
    /// Frames given up on in this window.
    pub lost: u32,
    /// The Standard view's stages, as means.
    pub standard: Stages,
    /// The Advanced view's headline, p50 and p95.
    pub e2e_us: Option<(u32, u32)>,
    /// The Advanced view's stages, as p50s.
    pub advanced: Stages,
    pub os_floor_us: Option<u32>,
    pub host_load: HostLoad,
    pub battery: Option<Battery>,
}

impl Sample {
    /// `s` as the drain returns it: the caller's facts, `shave_os_floor` among them, come later.
    pub(super) fn of(s: &StatsSnapshot, refresh_mhz: u32) -> Sample {
        let head = headline(s);
        Sample {
            received_fps: s.received_fps() as f32,
            decoded_fps: s.decoded_fps().map(|v| v as f32),
            presented_fps: s.presented_fps().map(|v| v as f32),
            refresh_hz: refresh_mhz as f32 / 1000.0,
            mbps: s.mbps() as f32,
            target_mbps: (s.target_kbps > 0).then_some(s.target_kbps as f32 / 1000.0),
            lost: s.lost,
            standard: standard_stages(s),
            e2e_us: head.map(|(p50, p95, _)| (p50, p95)),
            advanced: head.map_or_else(Stages::default, |(_, _, ep)| advanced_stages(s, ep)),
            os_floor_us: Some(&s.os_floor)
                .filter(|f| f.is_measured())
                .map(|f: &Summary| f.p50_us),
            host_load: s.host_load,
            battery: s.battery,
        }
    }
}

/// The newest [`Self::LEN`] samples.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct History(VecDeque<Sample>);

impl History {
    pub const LEN: usize = 60;

    pub fn push(&mut self, sample: Sample) {
        if self.0.len() == Self::LEN {
            self.0.pop_front();
        }
        self.0.push_back(sample);
    }

    /// Oldest first.
    pub fn samples(&self) -> impl ExactSizeIterator<Item = &Sample> + '_ {
        self.0.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Counters, Stats};
    use super::*;
    use std::sync::atomic::AtomicI64;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const S: u64 = 1_000_000_000;

    /// `n` windows of a second each, the k-th losing k frames.
    fn drained(n: u64) -> Stats {
        let st = Stats::new(Arc::new(AtomicI64::new(0)));
        let mut lost = 0;
        for k in 0..n {
            lost += k;
            let c = Counters {
                frames_dropped: lost,
                ..Counters::default()
            };
            st.drain_at(&c, Instant::now() + Duration::from_secs(k));
        }
        st
    }

    #[test]
    fn the_history_keeps_the_newest_minute_oldest_first() {
        let kept: Vec<u32> = drained(75).history().samples().map(|x| x.lost).collect();
        assert_eq!(kept, (15..75).collect::<Vec<u32>>());
        assert_eq!(drained(3).history().samples().len(), 3);
    }

    /// Time with the overlay off is in no window, so the samples before it are not the last minute.
    #[test]
    fn a_reopened_overlay_starts_an_empty_history() {
        let st = drained(5);
        st.set_enabled(true, &Counters::default());
        assert_eq!(st.history().samples().len(), 5, "it was on already");
        st.set_enabled(false, &Counters::default());
        st.set_enabled(true, &Counters::default());
        assert_eq!(st.history().samples().len(), 0);
    }

    /// Each view's stages are the ones its text shows: means of Moonlight's spans for Standard,
    /// p50s of the full spans for Advanced.
    #[test]
    fn a_sample_holds_the_figures_of_both_views() {
        let st = Stats::new(Arc::new(AtomicI64::new(0)));
        let t0 = Instant::now();
        let at = |us: u64| 100 * S + us * 1000;
        st.note_received(100 * S, at(3000), 125_000, true);
        st.note_host_timing(&crate::quic::HostTiming {
            pts_ns: 100 * S,
            host_us: 1000,
            stages: None,
            ready_us: Some(800),
        });
        st.note_decoded(100 * S, at(5000));
        st.note_decode_us(2000, false);
        st.note_displayed(100 * S, at(5000), at(6000), at(9000));
        st.note_moonlight_render(at(4500), at(5500), at(7000));
        let c = Counters {
            target_kbps: 50_000,
            refresh_mhz: 59_940,
            ..Counters::default()
        };
        st.drain_at(&c, t0 + Duration::from_millis(1000));
        let got = *st.history().samples().next().unwrap();
        assert_eq!(
            got.standard,
            Stages {
                host_us: Some(800),
                decode_us: Some(2000),
                display_us: Some(2500),
                ..Stages::default()
            }
        );
        assert_eq!(got.e2e_us, Some((9000, 9000)));
        assert_eq!(
            got.advanced,
            Stages {
                host_us: Some(1000),
                network_us: Some(2000),
                decode_us: Some(2000),
                display_us: Some(4000),
                ..Stages::default()
            }
        );
        assert_eq!((got.refresh_hz, got.target_mbps), (59.94, Some(50.0)));
        assert_eq!(got.presented_fps.map(f32::round), Some(1.0));
        assert_eq!((got.host_load, got.battery), (HostLoad::default(), None));
    }
}
