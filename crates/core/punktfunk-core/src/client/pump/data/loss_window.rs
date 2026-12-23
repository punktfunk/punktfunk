//! The report window of a session whose host decides the rate: the loss facts its `Feedback`
//! carries, and the loss-free windows the standing-latency ladder waits for. It judges nothing
//! and asks for nothing.

use crate::abr::feed::Inputs;
use crate::abr::probe::PROBE_TIMEOUT;
use crate::abr::{Action, ClosedWindow, Tick, WindowAccumulator};
use std::time::{Duration, Instant};

pub(super) struct LossWindow {
    window: WindowAccumulator,
    /// While the user's speed test runs: when to stop waiting for the host's answer.
    burst_until: Option<Instant>,
}

impl LossWindow {
    /// The delivered rate is the only figure the two unset facts go into, and nothing reads it.
    pub(super) fn new(now: Instant) -> LossWindow {
        LossWindow {
            window: WindowAccumulator::new(0, false, now),
            burst_until: None,
        }
    }

    /// Take what the pump read since the last tick. The only actions are the window's report and
    /// giving up a speed test nobody answered. A window over a burst or a host rebuild closes
    /// discarded and reports nothing: neither describes the link.
    pub(super) fn tick(&mut self, i: Inputs) -> Tick {
        let now = Instant::now();
        let mut actions = Vec::new();
        if i.gap_ms.is_some() {
            self.window.discard();
        }
        self.window.on_stats(&i.stats);
        self.window.on_loss_positions(i.loss_positions);
        if let Some(total) = i.sock_drops {
            self.window.on_sock_drops(total);
        }
        if i.probe_active {
            let burst = Duration::from_millis(u64::from(i.probe_duration_ms));
            let until = self.burst_until.get_or_insert(now + burst + PROBE_TIMEOUT);
            if now >= *until {
                actions.push(Action::AbandonProbe);
            }
        } else if self.burst_until.take().is_some() {
            self.window.rebase(now);
        }
        if !self.window.due(now, i.probe_active) {
            return Tick {
                actions,
                window: None,
            };
        }
        let closed = self.window.close(now);
        let w = closed.sample;
        if !closed.discarded {
            actions.push(Action::Report {
                loss_ppm: w.loss_ppm,
                dead_ppm: closed.dead_ppm,
                packets_received: closed.packets_received,
                head: w.head,
                mid: w.mid,
                tail: w.tail,
                sock_drops: w.sock_drops,
            });
        }
        Tick {
            actions,
            window: Some(ClosedWindow {
                sample: w,
                discarded: closed.discarded,
                loss_free: !closed.discarded && w.loss_ppm == 0 && w.dropped == 0,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A speed test holds the window open and its tail is dropped with it. One nobody answers is
    /// given up.
    #[test]
    fn a_speed_test_is_no_report_and_an_unanswered_one_ends() {
        let mut w = LossWindow::new(Instant::now() - Duration::from_secs(2));
        let burst = || Inputs {
            probe_active: true,
            ..Default::default()
        };
        let t = w.tick(burst());
        assert!(t.actions.is_empty() && t.window.is_none());
        w.burst_until = Some(Instant::now());
        assert_eq!(w.tick(burst()).actions, [Action::AbandonProbe]);
        assert!(
            w.tick(Inputs::default()).window.is_none(),
            "the next one starts over"
        );
        std::thread::sleep(crate::abr::WINDOW);
        let t = w.tick(Inputs::default());
        assert!(t.actions.is_empty() && t.window.is_some_and(|w| w.discarded));
        std::thread::sleep(crate::abr::WINDOW);
        let t = w.tick(Inputs::default());
        assert!(matches!(
            t.actions[..],
            [Action::Report { loss_ppm: 0, .. }]
        ));
        assert!(t.window.is_some_and(|w| w.loss_free));
    }
}
