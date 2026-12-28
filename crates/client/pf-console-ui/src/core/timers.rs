//! The deadlines the shell waits for. A wait is armed once, with the time it ends at; whoever arms
//! it again moves it. [`Timers::tick`] says which has come, and is what a wait's length is measured
//! by: nothing else in the shell's logic compares a time with the clock.

/// What is waited for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Timer {
    /// The search for controllers is renewed.
    ScanBeat,
    /// OK has been down on a remote for as long as a hold takes.
    OkHold,
    /// B has been down in the input test for as long as leaving it takes.
    TestLeave,
    /// The pad list has had time to report the change of order this console started.
    OwnOrder,
    /// The shelf may read the host's status again.
    StatusPoll,
    /// The host has had time to close what the last stream played.
    StatusEnd,
    /// A list of profiles this slow puts the connect card up.
    AskCard,
    /// A connect waits no longer for the list of profiles.
    AskLimit,
    /// The host may be asked after a launched title again.
    LaunchPoll,
    /// The last answer about it is lost.
    LaunchStall,
    /// The host should have listed the title by now.
    LaunchNoLease,
    /// The title should be up by now.
    LaunchLimit,
    /// A launcher the host listed has held for as long as its cover needs.
    LauncherShown,
    /// The host has listed the title no more for long enough.
    LaunchGone,
    /// The profiles are read again for a seat that comes up.
    SeatPoll,
    /// The toast in front has been up for as long as one is.
    Toast,
}

/// The waits that run, each with the time it ends at.
#[derive(Default)]
pub(crate) struct Timers(Vec<(Timer, f64)>);

impl Timers {
    pub(crate) fn arm(&mut self, timer: Timer, at: f64) {
        self.clear(timer);
        self.0.push((timer, at));
    }

    pub(crate) fn clear(&mut self, timer: Timer) {
        self.0.retain(|(t, _)| *t != timer);
    }

    pub(crate) fn armed(&self, timer: Timer) -> bool {
        self.0.iter().any(|(t, _)| *t == timer)
    }

    /// The wait that ended first of those over at the time `t`, once. One at a time, so that what
    /// it leads to can still stop or move the next one.
    pub(crate) fn tick(&mut self, t: f64) -> Option<Timer> {
        let over = (self.0.iter().enumerate()).filter(|(_, (_, at))| *at <= t);
        let (first, _) = over.min_by(|(_, (_, a)), (_, (_, b))| a.total_cmp(b))?;
        Some(self.0.remove(first).0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every wait ends once, at its own time and not before, the earliest first.
    #[test]
    fn a_wait_ends_once_and_at_its_time() {
        use Timer::{OkHold, OwnOrder, ScanBeat, TestLeave};
        let mut timers = Timers::default();
        timers.arm(ScanBeat, 12.0);
        timers.arm(OkHold, 10.5);
        timers.arm(OwnOrder, 11.0);
        timers.arm(TestLeave, 11.0);
        assert!(timers.armed(OwnOrder));
        assert_eq!(timers.tick(10.4), None, "nothing is over yet");
        assert_eq!(timers.tick(11.0), Some(OkHold), "the earliest first");
        assert_eq!(timers.tick(11.0), Some(OwnOrder), "then as they were armed");
        timers.clear(TestLeave);
        assert_eq!(timers.tick(11.0), None, "one that was stopped never ends");
        timers.arm(ScanBeat, 13.0);
        assert_eq!(timers.tick(12.5), None, "one armed again ends later");
        assert_eq!(timers.tick(99.0), Some(ScanBeat));
        assert_eq!(timers.tick(99.0), None);
    }
}
