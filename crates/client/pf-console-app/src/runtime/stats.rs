//! What the stats over the stream show: core's own panel (`hud::panel`), refreshed once a second,
//! and a line of the presenter's in its foot. Core samples for the whole session, so every tenth
//! second's window also goes to the log, whether the stats show or not.

use std::time::{Duration, Instant};

use punktfunk_core::hud::{self, History, HudLine, Role, StatsSnapshot, StatsVerbosity};

const REFRESH: Duration = Duration::from_secs(1);
const LOG_EVERY: Duration = Duration::from_secs(10);

pub(super) struct Stats {
    pub tier: StatsVerbosity,
    advanced: bool,
    /// The last window and the minute up to it.
    last: Option<(StatsSnapshot, History)>,
    /// The presenter's line.
    says: String,
    /// `last` at `tier`. `None` while that is off.
    panel: Option<hud::Panel>,
    taken: Option<Instant>,
    logged: Instant,
}

impl Stats {
    pub fn new(tier: StatsVerbosity, advanced: bool) -> Self {
        Self {
            tier,
            advanced,
            last: None,
            says: String::new(),
            panel: None,
            taken: None,
            logged: Instant::now(),
        }
    }

    /// Steps to the next tier, which shows the last window. A new one now would last less than a
    /// second and stand in the charts as if it had.
    pub fn cycle(&mut self) {
        self.tier = self.tier.next();
        self.lay();
    }

    /// Whether this frame takes a new window ([`Self::take`]).
    pub fn due(&self) -> bool {
        self.taken.is_none_or(|t| t.elapsed() >= REFRESH)
    }

    /// Takes a new window and the minute up to it. Every [`LOG_EVERY`] it returns that window's
    /// lines at the detailed tier, joined, for the log.
    pub fn take(&mut self, snap: StatsSnapshot, minute: History) -> Option<String> {
        self.taken = Some(Instant::now());
        let (snap, _) = self.last.insert((snap, minute));
        let logs = self.logged.elapsed() >= LOG_EVERY;
        let lines = logs.then(|| hud::format(snap, StatsVerbosity::Detailed, true));
        self.lay();
        let lines = lines?;
        self.logged = Instant::now();
        let lines: Vec<String> = lines.into_iter().map(|l| l.text).collect();
        Some(lines.join(" | "))
    }

    /// The presenter's line, in the place of its last one. The capsule at Compact has no foot for
    /// it.
    pub fn say(&mut self, text: String) {
        if self.says != text {
            self.says = text;
            self.lay();
        }
    }

    /// Lays the last window out at the tier.
    fn lay(&mut self) {
        let (tier, advanced) = (self.tier, self.advanced);
        let last = self.last.as_ref();
        self.panel = last.and_then(|(snap, minute)| hud::panel(snap, minute, tier, advanced));
        if let Some(hud::Panel::Grid(grid)) = &mut self.panel {
            let line = || HudLine::new(Role::Muted, self.says.clone());
            grid.foot.extend((!self.says.is_empty()).then(line));
        }
    }

    /// What to show. `None`: the player has the stats off.
    pub fn shown(&self) -> Option<&hud::Panel> {
        self.panel.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Turned on or up a tier, the stats show the window they had, and take no other for it. The
    /// presenter's line is the last one of the foot, once.
    #[test]
    fn another_tier_shows_the_same_window() {
        let mut stats = Stats::new(StatsVerbosity::Off, false);
        stats.say("frames 1".into());
        assert!(stats.due() && stats.shown().is_none());
        let snap = StatsSnapshot {
            window_ms: 1000,
            received: 118,
            ..StatsSnapshot::default()
        };
        assert!(stats.take(snap.clone(), History::default()).is_none());
        stats.say("frames 2".into());
        assert!(stats.shown().is_none(), "off");
        for _ in 0..3 {
            stats.cycle();
            let core = hud::panel(&snap, &History::default(), stats.tier, false).expect("on");
            match (stats.shown().expect("on"), core) {
                (hud::Panel::Grid(shown), hud::Panel::Grid(core)) => {
                    let (last, foot) = shown.foot.split_last().expect("a foot");
                    assert_eq!((last.text.as_str(), foot), ("frames 2", &core.foot[..]));
                    assert_eq!(shown.columns, core.columns);
                }
                (shown, core) => assert_eq!(*shown, core),
            }
            assert!(!stats.due(), "{:?}", stats.tier);
        }
        stats.cycle();
        assert!(stats.tier == StatsVerbosity::Off && stats.shown().is_none());
    }
}
