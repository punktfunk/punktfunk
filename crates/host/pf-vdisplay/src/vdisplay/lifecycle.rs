//! Per-display lifecycle: earned refcount, linger, and pin.
//!
//! Pure: no I/O, no OS types. [`State`] reports [`Acquire`] / [`Release`];
//! the owner of the backend resource applies those: [`super::registry`] on
//! Linux, the Windows manager's slots on Windows.
//!
//! Contract: `Idle → Active{refs} → Lingering{until} | Pinned → Idle`.
//! `Pinned` never expires here; [`State::force_release`] drops it. One left to its game turns
//! into `Lingering` when that game is over, and back when it returns ([`State::follow_game`]).
//!
//! Pin with the property test below. Design: `design/display-management.md`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::policy::Linger;

/// A session's deliberate-quit flag, with whether a raised quit is sure to be a stop. Each lease
/// of the session holds a clone and reads both when it drops.
#[derive(Clone, Debug)]
pub struct QuitFlag {
    quit: Arc<AtomicBool>,
    sure: Arc<AtomicBool>,
    access: Access,
}

/// Whether a session's device may still play on this host. A display keeps it with the game the
/// session leaves in it, and closes both once it answers no. The default always answers yes.
#[derive(Clone, Default)]
pub struct Access(Option<Arc<dyn Fn() -> bool + Send + Sync>>);

impl Access {
    pub fn new(open: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(open)))
    }

    /// Asks the host's stores: never under a lock they take.
    pub fn open(&self) -> bool {
        self.0.as_ref().is_none_or(|open| open())
    }
}

impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Access(asks)"
        } else {
            "Access(open)"
        })
    }
}

impl QuitFlag {
    /// `quit` is raised when the session ends on purpose. `sure` is raised once that end can't
    /// be a failed connect: the session sent a frame, or the host ended it.
    pub fn new(quit: Arc<AtomicBool>, sure: Arc<AtomicBool>) -> Self {
        let access = Access::default();
        Self { quit, sure, access }
    }

    /// This flag for a session whose device plays while `access` is open.
    pub fn with_access(self, access: Access) -> Self {
        Self { access, ..self }
    }

    pub fn access(&self) -> &Access {
        &self.access
    }

    /// A flag that is sure whenever it is raised: only a person's stop raises it.
    pub fn always(quit: Arc<AtomicBool>) -> Self {
        Self::new(quit, Arc::new(AtomicBool::new(true)))
    }

    /// Whether the session's end stops, for good, a display or a game it holds. `took_over`
    /// says the session did not make it: it was kept for a reconnect, or it is another
    /// session's. A client closes a failed connect with the quit code too, so a quit that is
    /// not sure stops only what the session made.
    pub fn stops(&self, took_over: bool) -> bool {
        self.quit.load(Ordering::SeqCst) && (!took_over || self.sure.load(Ordering::SeqCst))
    }
}

/// A bare flag is one that [always](QuitFlag::always) counts.
impl From<Arc<AtomicBool>> for QuitFlag {
    fn from(quit: Arc<AtomicBool>) -> Self {
        Self::always(quit)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Idle,
    Active {
        refs: u32,
    },
    Lingering {
        until: Instant,
    },
    Pinned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acquire {
    Create,
    Join,
    Reuse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    Decref,
    Linger,
    Pin,
    Teardown,
    Noop,
}

/// Linger applied on release. A deliberate quit (`force_immediate`) turns a
/// linger window into Immediate. `Forever` outranks quit: the screen stays
/// until `/display/release`.
pub fn effective_linger(force_immediate: bool, policy: Linger) -> Linger {
    match (force_immediate, policy) {
        (true, Linger::Forever) => Linger::Forever,
        (true, _) => Linger::Immediate,
        (false, l) => l,
    }
}

/// What a wake leaves of any window, so the client that woke the box finds its session.
const WAKE_GRACE: Duration = Duration::from_secs(5);

/// What `slept` of real time leaves of a window with `left` to run. A window shorter than the
/// grace is not stretched.
pub fn left_after_sleep(left: Duration, slept: Duration) -> Duration {
    left.saturating_sub(slept).max(WAKE_GRACE.min(left))
}

/// A linger for a session the box slept under: its client left when the box went down, so the
/// window started then. `Immediate` and `Forever` have no window to shorten.
pub fn after_sleep(linger: Linger, slept: Duration) -> Linger {
    match linger {
        Linger::For(window) => Linger::For(left_after_sleep(window, slept)),
        other => other,
    }
}

impl State {
    // Tests pin the resource-alive invariant; not production API.
    #[allow(dead_code)]
    pub fn has_display(self) -> bool {
        !matches!(self, State::Idle)
    }

    /// Live holds: the `/display/state` session count.
    pub fn refs(self) -> u32 {
        match self {
            State::Active { refs } => refs,
            _ => 0,
        }
    }

    /// The `/display/state` wire name. Idle is never listed.
    pub fn label(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Active { .. } => "active",
            State::Lingering { .. } => "lingering",
            State::Pinned => "pinned",
        }
    }

    pub fn acquire(&mut self) -> Acquire {
        match *self {
            State::Idle => {
                *self = State::Active { refs: 1 };
                Acquire::Create
            }
            State::Active { refs } => {
                *self = State::Active { refs: refs + 1 };
                Acquire::Join
            }
            State::Lingering { .. } | State::Pinned => {
                *self = State::Active { refs: 1 };
                Acquire::Reuse
            }
        }
    }

    pub fn release(&mut self, now: Instant, linger: Linger) -> Release {
        match *self {
            State::Active { refs } if refs > 1 => {
                *self = State::Active { refs: refs - 1 };
                Release::Decref
            }
            State::Active { .. } => match linger {
                Linger::Immediate => {
                    *self = State::Idle;
                    Release::Teardown
                }
                Linger::For(d) => {
                    *self = State::Lingering { until: now + d };
                    Release::Linger
                }
                Linger::Forever => {
                    *self = State::Pinned;
                    Release::Pin
                }
            },
            // Gen-stamped leases already no-op a stale drop; this is the backstop.
            State::Idle | State::Lingering { .. } | State::Pinned => Release::Noop,
        }
    }

    /// A kept display left to its game: pinned while the game `runs`, else lingering until
    /// `until`. A window that already runs keeps its deadline.
    pub fn follow_game(&mut self, runs: bool, until: Instant) {
        match (*self, runs) {
            (State::Pinned, false) => *self = State::Lingering { until },
            (State::Lingering { .. }, true) => *self = State::Pinned,
            _ => {}
        }
    }

    /// `Pinned` has no deadline; only Lingering expires.
    pub fn poll_expiry(&mut self, now: Instant) -> bool {
        match *self {
            State::Lingering { until } if now >= until => {
                *self = State::Idle;
                true
            }
            _ => false,
        }
    }

    /// `missed` of real time passed that `now` did not count. A linger window counts it.
    pub fn age(&mut self, now: Instant, missed: Duration) {
        if let State::Lingering { until } = self {
            *until = now + left_after_sleep(until.saturating_duration_since(now), missed);
        }
    }

    /// Active is refused: live sessions are not display-managed.
    pub fn force_release(&mut self) -> bool {
        match *self {
            State::Lingering { .. } | State::Pinned => {
                *self = State::Idle;
                true
            }
            State::Active { .. } | State::Idle => false,
        }
    }
}

/// Whether releasing a whole group of displays lights a monitor again for `device`. The group
/// `turned_off` that monitor, and each member (its state, the device it is kept for) is kept for
/// `device` with no session on it. One other member would keep the monitor off.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn frees_monitor(
    turned_off: bool,
    members: &[(State, Option<String>)],
    device: Option<&str>,
) -> bool {
    let kept = |s: &State| matches!(s, State::Lingering { .. } | State::Pinned);
    turned_off
        && !members.is_empty()
        && (members.iter()).all(|(state, of)| kept(state) && of.as_deref() == device)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A quit stops what the session made, sure or not. What the session took over outlives
    /// a quit that is not sure.
    #[test]
    fn a_quit_that_is_not_sure_stops_only_what_the_session_made() {
        let flag = |on| Arc::new(AtomicBool::new(on));
        for (quit, sure, took_over, stops) in [
            (false, true, false, false),
            (false, true, true, false),
            (true, false, false, true),
            (true, false, true, false),
            (true, true, false, true),
            (true, true, true, true),
        ] {
            let q = QuitFlag::new(flag(quit), flag(sure));
            assert_eq!(q.stops(took_over), stops, "{quit} {sure} {took_over}");
        }
        let (quit, sure) = (flag(false), flag(false));
        let q = QuitFlag::new(quit.clone(), sure.clone());
        quit.store(true, Ordering::SeqCst);
        assert!(!q.stops(true), "a clone reads the session's flags");
        sure.store(true, Ordering::SeqCst);
        assert!(q.stops(true));
        assert!(QuitFlag::always(flag(true)).stops(true));
        assert!(!QuitFlag::always(flag(false)).stops(false));
    }

    /// A device gets its monitor back from its own kept displays alone: not while a session uses
    /// one, not from another device's, and not where the group found the monitor already off.
    #[test]
    fn only_a_devices_own_kept_displays_free_its_monitor() {
        let until = Instant::now();
        let of = |state, device: &str| (state, Some(device.to_string()));
        let (me, live) = (Some("aa"), State::Active { refs: 1 });
        let kept = || {
            vec![
                of(State::Lingering { until }, "aa"),
                of(State::Pinned, "aa"),
            ]
        };
        let with = |member| [kept(), vec![member]].concat();
        let unnamed = vec![(State::Pinned, None)];
        assert!(frees_monitor(true, &kept(), me));
        assert!(frees_monitor(true, &unnamed, None), "GameStream");
        assert!(!frees_monitor(false, &kept(), me), "already off");
        for members in [
            with(of(live, "bb")),
            with(of(live, "aa")),
            with(of(State::Pinned, "bb")),
            unnamed,
            Vec::new(),
        ] {
            assert!(!frees_monitor(true, &members, me), "{members:?}");
        }
    }

    /// A sleep shorter than the window leaves the rest. A longer one leaves the grace, so a
    /// client that woke the box still finds its display; a shorter window is not stretched.
    #[test]
    fn a_window_counts_a_sleep_down_to_the_grace() {
        let secs = Duration::from_secs;
        assert_eq!(left_after_sleep(secs(600), Duration::ZERO), secs(600));
        assert_eq!(left_after_sleep(secs(600), secs(60)), secs(540));
        assert_eq!(left_after_sleep(secs(600), secs(3600)), WAKE_GRACE);
        assert_eq!(left_after_sleep(secs(3), secs(3600)), secs(3));
        assert_eq!(left_after_sleep(Duration::ZERO, secs(3600)), Duration::ZERO);
    }

    /// `Keep until released` is not a window: sleep is not a release.
    #[test]
    fn a_sleep_shortens_only_a_timed_linger() {
        let slept = Duration::from_secs(3600);
        assert_eq!(after_sleep(Linger::Forever, slept), Linger::Forever);
        assert_eq!(after_sleep(Linger::Immediate, slept), Linger::Immediate);
        assert_eq!(
            after_sleep(Linger::For(Duration::from_secs(600)), slept),
            Linger::For(WAKE_GRACE)
        );
    }

    /// Only a running window ages. The rest of the state machine has no deadline to move.
    #[test]
    fn a_suspend_ages_only_a_lingering_display() {
        let now = Instant::now();
        let mut s = State::Lingering {
            until: now + Duration::from_secs(600),
        };
        s.age(now, Duration::from_secs(60));
        assert_eq!(
            s,
            State::Lingering {
                until: now + Duration::from_secs(540)
            }
        );
        s.age(now, Duration::from_secs(3600));
        assert!(!s.poll_expiry(now), "the grace holds it past the wake");
        assert!(s.poll_expiry(now + WAKE_GRACE));
        for mut other in [State::Idle, State::Active { refs: 1 }, State::Pinned] {
            let before = other;
            other.age(now, Duration::from_secs(3600));
            assert_eq!(other, before);
        }
    }

    #[test]
    fn create_join_reuse_and_teardown() {
        let mut s = State::default();
        assert_eq!(s.acquire(), Acquire::Create);
        assert_eq!(s, State::Active { refs: 1 });
        assert_eq!(s.acquire(), Acquire::Join);
        assert_eq!(s.refs(), 2);
        let now = Instant::now();
        assert_eq!(s.release(now, Linger::Immediate), Release::Decref);
        assert_eq!(s.refs(), 1);
        assert_eq!(s.release(now, Linger::Immediate), Release::Teardown);
        assert_eq!(s, State::Idle);
        assert!(!s.has_display());
    }

    #[test]
    fn linger_then_reuse_within_window() {
        let mut s = State::default();
        let t0 = Instant::now();
        s.acquire();
        assert_eq!(
            s.release(t0, Linger::For(Duration::from_secs(10))),
            Release::Linger
        );
        assert!(s.has_display());
        assert!(!s.poll_expiry(t0 + Duration::from_secs(5)));
        assert_eq!(s.acquire(), Acquire::Reuse);
        assert_eq!(s, State::Active { refs: 1 });
    }

    #[test]
    fn linger_expires_to_teardown() {
        let mut s = State::default();
        let t0 = Instant::now();
        s.acquire();
        s.release(t0, Linger::For(Duration::from_secs(10)));
        assert!(s.poll_expiry(t0 + Duration::from_secs(11)));
        assert_eq!(s, State::Idle);
        assert!(!s.poll_expiry(t0 + Duration::from_secs(12)));
    }

    #[test]
    fn pinned_never_expires_but_force_releases() {
        let mut s = State::default();
        let t0 = Instant::now();
        s.acquire();
        assert_eq!(s.release(t0, Linger::Forever), Release::Pin);
        assert_eq!(s, State::Pinned);
        assert!(!s.poll_expiry(t0 + Duration::from_secs(86_400)));
        assert!(s.has_display());
        assert!(s.force_release());
        assert_eq!(s, State::Idle);
    }

    #[test]
    fn force_release_refuses_active() {
        let mut s = State::default();
        s.acquire();
        assert!(
            !s.force_release(),
            "an active display can't be force-released"
        );
        assert_eq!(s.refs(), 1);
        let mut idle = State::default();
        assert!(!idle.force_release());
    }

    #[test]
    fn deliberate_quit_skips_the_linger_window_but_never_a_pin() {
        let ten = Linger::For(Duration::from_secs(10));
        assert_eq!(effective_linger(true, ten), Linger::Immediate);
        assert_eq!(effective_linger(true, Linger::Immediate), Linger::Immediate);
        assert_eq!(effective_linger(true, Linger::Forever), Linger::Forever);
        assert_eq!(effective_linger(false, ten), ten);
        assert_eq!(effective_linger(false, Linger::Forever), Linger::Forever);
    }

    /// `/display/state` clients match on these strings on both OSes.
    #[test]
    fn labels_are_the_display_state_wire_names() {
        let now = Instant::now();
        assert_eq!(State::Active { refs: 2 }.label(), "active");
        assert_eq!(State::Lingering { until: now }.label(), "lingering");
        assert_eq!(State::Pinned.label(), "pinned");
        assert_eq!(State::Idle.label(), "idle");
    }

    #[test]
    fn stale_release_is_noop() {
        let mut s = State::default();
        assert_eq!(s.release(Instant::now(), Linger::Immediate), Release::Noop);
        assert_eq!(s, State::Idle);
    }

    /// Seeded walk of acquire / release / tick / force-release.
    ///
    /// `has_display()` matches a shadow resource flag (no leak, no double-free).
    /// `refs()` matches live holds (no underflow). Expiry and force-release
    /// never tear down a held display.
    #[test]
    fn property_no_leaks_no_double_free_no_underflow() {
        // Knuth MMIX LCG. Seeded walk; no extra crate.
        let mut rng: u64 = 0x1234_5678_9abc_def0;
        let mut next = || {
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (rng >> 33) as u32
        };

        let base = Instant::now();
        let mut logical_ms: u64 = 0;
        let mut s = State::default();
        let mut resource_alive = false;
        let mut live_holds: u32 = 0;

        for _ in 0..200_000 {
            // 0..=1999 ms so a For(linger) can expire mid-walk.
            logical_ms += (next() % 2000) as u64;
            let now = base + Duration::from_millis(logical_ms);

            match next() % 5 {
                0 => {
                    let before_alive = resource_alive;
                    let a = s.acquire();
                    match a {
                        Acquire::Create => {
                            assert!(!before_alive, "Create while a resource was alive")
                        }
                        Acquire::Join | Acquire::Reuse => {
                            assert!(before_alive, "Join/Reuse with no live resource")
                        }
                    }
                    resource_alive = true;
                    live_holds += 1;
                }
                1 | 2 => {
                    // Weighted 2/5 so refs drain.
                    let linger = match next() % 3 {
                        0 => Linger::Immediate,
                        1 => Linger::For(Duration::from_millis((next() % 3000) as u64 + 1)),
                        _ => Linger::Forever,
                    };
                    let held_before = live_holds;
                    let r = s.release(now, linger);
                    match r {
                        Release::Noop => assert_eq!(held_before, 0, "Noop only with no live hold"),
                        Release::Decref => {
                            assert!(held_before >= 2, "Decref must leave the display held");
                            live_holds -= 1;
                        }
                        Release::Teardown => {
                            assert_eq!(held_before, 1, "Teardown only on the last hold");
                            live_holds = 0;
                            resource_alive = false;
                        }
                        Release::Linger | Release::Pin => {
                            assert_eq!(held_before, 1, "Linger/Pin only on the last hold");
                            live_holds = 0;
                            // Resource stays; only the hold count goes to 0.
                        }
                    }
                }
                3 => {
                    if s.poll_expiry(now) {
                        assert_eq!(live_holds, 0, "expiry tore down a held display");
                        resource_alive = false;
                    }
                }
                _ => {
                    if s.force_release() {
                        assert_eq!(live_holds, 0, "force-release tore down a held display");
                        resource_alive = false;
                    }
                }
            }

            assert_eq!(
                s.has_display(),
                resource_alive,
                "has_display drifted from the shadow model"
            );
            assert_eq!(
                s.refs(),
                live_holds,
                "refs drifted from the live-hold count"
            );
        }
    }
}
