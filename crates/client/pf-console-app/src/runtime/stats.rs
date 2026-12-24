//! What the stats over the stream say: core's own lines (`hud::format`), refreshed once a second,
//! and one of the presenter's under them. Core samples for the whole session, so every tenth
//! second's window also goes to the log, whether the stats show or not.

use std::time::{Duration, Instant};

use punktfunk_core::hud::{self, HudLine, Role, StatsSnapshot, StatsVerbosity};

const REFRESH: Duration = Duration::from_secs(1);
const LOG_EVERY: Duration = Duration::from_secs(10);

pub(super) struct Stats {
    pub tier: StatsVerbosity,
    advanced: bool,
    /// Core's, then the presenter's own.
    lines: Vec<HudLine>,
    /// How many of them are core's.
    core: usize,
    taken: Option<Instant>,
    logged: Instant,
}

impl Stats {
    pub fn new(tier: StatsVerbosity, advanced: bool) -> Self {
        Self {
            tier,
            advanced,
            lines: Vec::new(),
            core: 0,
            taken: None,
            logged: Instant::now(),
        }
    }

    /// Steps to the next tier.
    pub fn cycle(&mut self) {
        self.tier = self.tier.next();
        self.taken = None;
    }

    /// Whether this frame takes a new window ([`Self::take`]).
    pub fn due(&self) -> bool {
        self.taken.is_none_or(|t| t.elapsed() >= REFRESH)
    }

    /// Takes a new window. Every [`LOG_EVERY`] it returns that window's lines at the detailed tier,
    /// joined, for the log.
    pub fn take(&mut self, snap: &StatsSnapshot) -> Option<String> {
        self.taken = Some(Instant::now());
        self.lines = hud::format(snap, self.tier, self.advanced);
        self.core = self.lines.len();
        if self.logged.elapsed() < LOG_EVERY {
            return None;
        }
        self.logged = Instant::now();
        let lines = hud::format(snap, StatsVerbosity::Detailed, true);
        let lines: Vec<String> = lines.into_iter().map(|l| l.text).collect();
        Some(lines.join(" | "))
    }

    /// The presenter's line, in the place of its last one.
    pub fn say(&mut self, text: String) {
        self.lines.truncate(self.core);
        self.lines.push(HudLine::new(Role::Muted, text));
    }

    /// The lines to show. `None`: the player has the stats off.
    pub fn shown(&self) -> Option<&[HudLine]> {
        (self.tier != StatsVerbosity::Off).then_some(&self.lines[..])
    }
}
