//! The search heartbeat and the adapter state, as pure functions of what the worker read.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use crate::Adapter;
use std::time::{Duration, Instant};

/// A search ends this long after its last renewal.
const RENEW_WITHIN: Duration = Duration::from_secs(5);
/// A search ends this long after it started, renewed or not: searching costs the connected
/// controllers latency.
const LONGEST: Duration = Duration::from_secs(60);

/// The search the board keeps alive with renewals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Search {
    Idle,
    On {
        since: Instant,
        last: Instant,
    },
    /// Ended by [`LONGEST`] while the renewals go on. Back to idle 5 s after the last one.
    Capped {
        last: Instant,
    },
}

impl Search {
    pub fn renew(self, now: Instant) -> Search {
        match self.tick(now) {
            Search::Idle => Search::On {
                since: now,
                last: now,
            },
            Search::On { since, .. } => Search::On { since, last: now },
            Search::Capped { .. } => Search::Capped { last: now },
        }
    }

    pub fn tick(self, now: Instant) -> Search {
        let after = |t: Instant| now.saturating_duration_since(t);
        match self {
            Search::On { last, .. } | Search::Capped { last } if after(last) >= RENEW_WITHIN => {
                Search::Idle
            }
            Search::On { since, last } if after(since) >= LONGEST => Search::Capped { last },
            s => s,
        }
    }

    pub fn searching(self) -> bool {
        matches!(self, Search::On { .. })
    }

    /// Whether the worker must wake to end this search.
    pub fn ticks(self) -> bool {
        self != Search::Idle
    }
}

/// What the worker's last read of BlueZ found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Read {
    /// The system bus or BlueZ did not answer.
    NoBus {
        sandbox_lacks_name: bool,
    },
    NoAdapter,
    Adapter {
        powered: bool,
    },
}

pub(crate) fn adapter_state(read: Read, searching: bool) -> Adapter {
    match read {
        Read::NoBus {
            sandbox_lacks_name: true,
        } => Adapter::NoSandboxName,
        Read::NoBus { .. } | Read::NoAdapter => Adapter::NoAdapter,
        Read::Adapter { powered: false } => Adapter::Off,
        Read::Adapter { powered: true } if searching => Adapter::Searching,
        Read::Adapter { powered: true } => Adapter::On,
    }
}

/// Whether a Flatpak sandbox, described by its `/.flatpak-info`, withholds BlueZ. Outside a
/// sandbox there is no such file and nothing is withheld.
pub(crate) fn sandbox_lacks_name(flatpak_info: Option<&str>) -> bool {
    flatpak_info.is_some_and(|info| !info.lines().any(|l| l.trim().starts_with("org.bluez=")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, secs: u64) -> Instant {
        start + Duration::from_secs(secs)
    }

    #[test]
    fn a_search_ends_five_seconds_after_the_last_renewal() {
        let t0 = Instant::now();
        let s = Search::Idle.renew(t0).renew(at(t0, 2)).renew(at(t0, 4));
        assert!(s.tick(at(t0, 8)).searching());
        assert_eq!(s.tick(at(t0, 9)), Search::Idle);
    }

    #[test]
    fn a_search_ends_after_sixty_seconds_however_often_it_is_renewed() {
        let t0 = Instant::now();
        let mut s = Search::Idle.renew(t0);
        for secs in (2..60).step_by(2) {
            s = s.renew(at(t0, secs));
            assert!(s.searching(), "{secs} s");
        }
        s = s.renew(at(t0, 60));
        assert!(!s.searching() && s.ticks());
        // Renewals go on and change nothing; a quiet 5 s lets the next renewal start afresh.
        s = s.renew(at(t0, 62)).renew(at(t0, 64));
        assert!(!s.searching());
        assert_eq!(s.tick(at(t0, 69)), Search::Idle);
        assert!(s.renew(at(t0, 69)).searching());
    }

    #[test]
    fn a_renewal_after_the_end_starts_a_new_search() {
        let t0 = Instant::now();
        let s = Search::Idle.renew(t0).renew(at(t0, 30));
        assert_eq!(
            s,
            Search::On {
                since: at(t0, 30),
                last: at(t0, 30)
            }
        );
    }

    #[test]
    fn each_adapter_state() {
        let no_name = Read::NoBus {
            sandbox_lacks_name: true,
        };
        let no_bus = Read::NoBus {
            sandbox_lacks_name: false,
        };
        let off = Read::Adapter { powered: false };
        let on = Read::Adapter { powered: true };
        for (read, searching, want) in [
            (no_name, false, Adapter::NoSandboxName),
            (no_name, true, Adapter::NoSandboxName),
            (no_bus, false, Adapter::NoAdapter),
            (Read::NoAdapter, true, Adapter::NoAdapter),
            (off, false, Adapter::Off),
            (off, true, Adapter::Off),
            (on, false, Adapter::On),
            (on, true, Adapter::Searching),
        ] {
            assert_eq!(adapter_state(read, searching), want, "{read:?} {searching}");
        }
    }

    #[test]
    fn only_a_sandbox_without_the_bluez_grant_lacks_the_name() {
        let granted =
            "[Application]\nname=io.unom.punktfunk\n\n[System Bus Policy]\norg.bluez=talk\n";
        let withheld = "[Application]\nname=io.unom.punktfunk\n";
        assert!(!sandbox_lacks_name(None));
        assert!(!sandbox_lacks_name(Some(granted)));
        assert!(sandbox_lacks_name(Some(withheld)));
    }
}
