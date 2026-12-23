//! What keeps seats up and what lets them go: the seats of recent players start with the host,
//! and a seat nobody plays on stops after **Stop an idle seat after** (`seat_idle_stop`). A
//! Linux row on a person's own account does neither ([`managed`]).
//!
//! The Windows service holds the supervisor in-process; the door on Linux reaches it over its
//! socket. Both run this through [`Supervisor`].

use crate::profiles::Profile;
use pf_seats::ipc::{ApiError, Command};
use pf_seats::{RuntimeState, Seat, SeatId};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A profile played within this long gets its seat started at boot.
const WARM_WITHIN_SECS: u64 = 14 * 24 * 3600;
const IDLE_CHECK: Duration = Duration::from_secs(300);

/// How long a seat may sit with nobody on it before it is stopped: it holds a display slot, a
/// GPU context and a session for no one. `None` never stops one.
fn idle_stop() -> Option<Duration> {
    match pf_host_config::config().seat_idle_stop_min {
        0 => None,
        min => Some(Duration::from_secs(u64::from(min) * 60)),
    }
}

/// A seat supervisor as keep-warm and the idle stop see it.
pub(crate) trait Supervisor {
    /// The ledger.
    fn seats(&self) -> Vec<Seat>;
    /// Whether seats are on.
    fn seats_on(&self) -> bool;
    fn start(&self, id: SeatId) -> Result<(), ApiError>;
    fn stop(&self, id: SeatId) -> Result<(), ApiError>;
}

#[cfg(windows)]
impl Supervisor for pf_seats::SeatService<pf_seats::WindowsBackend> {
    fn seats(&self) -> Vec<Seat> {
        self.ledger().seats
    }

    fn seats_on(&self) -> bool {
        pf_seats::windows::seats_enabled()
    }

    fn start(&self, id: SeatId) -> Result<(), ApiError> {
        self.dispatch(Command::Start { id }).map(drop)
    }

    fn stop(&self, id: SeatId) -> Result<(), ApiError> {
        self.dispatch(Command::Stop { id }).map(drop)
    }
}

/// The supervisor's socket, from the door.
#[cfg(target_os = "linux")]
pub(crate) struct Socket;

#[cfg(target_os = "linux")]
impl Supervisor for Socket {
    fn seats(&self) -> Vec<Seat> {
        super::list().unwrap_or_default()
    }

    fn seats_on(&self) -> bool {
        super::enabled()
    }

    fn start(&self, id: SeatId) -> Result<(), ApiError> {
        super::call(Command::Start { id }).map(drop)
    }

    fn stop(&self, id: SeatId) -> Result<(), ApiError> {
        super::call(Command::Stop { id }).map(drop)
    }
}

/// Whether keep-warm may start the row and the idle stop may end it. Not the owner's row, the
/// box's host, and not a Linux row on a person's own account: its desktop may hold unsaved work,
/// and it never starts without its person. A Windows row on an existing account is managed.
fn managed(seat: &Seat) -> bool {
    seat.kind.upkeep()
}

/// The rows of the `wanted` most recent players, newest first, once each, but no row on a
/// person's own Linux account. `now` is unix seconds.
fn warm_rows(
    profiles: &[Profile],
    ledger: &[Seat],
    door: bool,
    now: u64,
    wanted: usize,
) -> Vec<String> {
    let owner = ledger.iter().find(|s| s.kind.is_owner());
    let person = |row: &str| {
        ledger
            .iter()
            .any(|s| s.id.as_str() == row && s.kind.starts_on_proof())
    };
    let mut recent: Vec<(u64, &str)> = profiles
        .iter()
        .filter(|p| p.last_used_unix > 0 && now.saturating_sub(p.last_used_unix) < WARM_WITHIN_SECS)
        .filter_map(|p| Some((p.last_used_unix, super::row_in(&p.os_account, owner, door)?)))
        .filter(|(_, row)| !person(row))
        .collect();
    recent.sort_by_key(|r| std::cmp::Reverse(r.0));
    let mut rows: Vec<String> = Vec::new();
    for (_, row) in recent {
        if !rows.iter().any(|r| r == row) {
            rows.push(row.to_string());
        }
    }
    rows.truncate(wanted);
    rows
}

/// Starts the seats of the most recent players, up to **Seats kept warm**, one at a time: a
/// first logon is heavy, and several at once starve each other.
pub(crate) fn keep_warm(sup: &dyn Supervisor) {
    let wanted = pf_host_config::config().steam_prewarm as usize;
    if wanted == 0 || !sup.seats_on() {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let profiles = crate::profiles::Profiles::load_with(None, None).list();
    let ledger = sup.seats();
    let door = pf_paths::seat::role().is_door();
    for row in warm_rows(&profiles, &ledger, door, now, wanted) {
        let Ok(id) = SeatId::parse(row) else { continue };
        let running = ledger
            .iter()
            .any(|s| s.id == id && s.runtime.state == RuntimeState::Running);
        if running {
            continue;
        }
        if let Err(error) = sup.start(id) {
            tracing::warn!(code = ?error.code, "kept-warm seat did not start: {}", error.message);
        }
    }
}

/// When a seat's idle clock starts: now if someone is on it, else no earlier than the last
/// device the door sent there, who may land and leave between two checks.
fn idle_since(since: Instant, now: Instant, busy: bool, placed: Option<Instant>) -> Instant {
    if busy {
        return now;
    }
    placed.map_or(since, |placed| since.max(placed))
}

/// Wakes every [`wait_stop`] once [`wake_stopped`] runs.
static STOP_WAKE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Sleeps for `period`, or until `stop` is raised and [`wake_stopped`] runs. True when stopped.
/// A flag nothing raises sleeps the whole period.
pub(crate) fn wait_stop(stop: &AtomicBool, period: Duration) -> bool {
    let (lock, wake) = &STOP_WAKE;
    let held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    drop(wake.wait_timeout_while(held, period, |()| !stop.load(Ordering::SeqCst)));
    stop.load(Ordering::SeqCst)
}

/// Wakes every [`wait_stop`]. Call it after raising a stop flag. Taking the lock first means a
/// waiter between its flag check and its wait still hears this. The Linux door raises none.
#[cfg(any(windows, test))]
pub(crate) fn wake_stopped() {
    let (lock, wake) = &STOP_WAKE;
    drop(lock.lock().unwrap_or_else(PoisonError::into_inner));
    wake.notify_all();
}

/// Stops a running seat once nobody has played on it for [`idle_stop`]. A seat whose host
/// doesn't answer counts as busy: stopping it would be a guess. Only a [`managed`] row idles
/// out: the owner's runs the plugins and keeps the library. It checks every [`IDLE_CHECK`] and
/// returns once `stop` is raised.
pub(crate) fn stop_idle(sup: &dyn Supervisor, stop: &AtomicBool) {
    let Some(limit) = idle_stop() else { return };
    let mut busy_at: HashMap<String, Instant> = HashMap::new();
    while !wait_stop(stop, IDLE_CHECK) {
        let now = Instant::now();
        for seat in sup.seats().into_iter().filter(managed) {
            let id = seat.id.as_str().to_string();
            if seat.runtime.state != RuntimeState::Running {
                busy_at.remove(&id);
                continue;
            }
            let busy = super::occupants(&seat).is_none_or(|o| !o.is_empty());
            let since = busy_at.entry(id.clone()).or_insert(now);
            *since = idle_since(*since, now, busy, super::placement::last_placed(&id));
            if !busy && now.duration_since(*since) >= limit {
                tracing::info!(seat = %id, name = %seat.name, idle_min = limit.as_secs() / 60, "idle seat stopped");
                if let Err(error) = sup.stop(seat.id) {
                    tracing::warn!(code = ?error.code, "idle seat did not stop: {}", error.message);
                }
                busy_at.remove(&id);
            }
        }
    }
}

/// How long a new stream on a seat can stand before the box's hold does, and a seat's changed
/// offer of VR before the door's.
#[cfg(target_os = "linux")]
const SEATS_CHECK: Duration = Duration::from_secs(10);

/// Whether anyone plays on a running seat. A seat whose host doesn't answer counts, as in
/// [`stop_idle`]. The owner's row at the desk doesn't: that host is the desktop whose idle timer
/// runs, so it keeps the box awake as any host does, and a Sleep there still goes through.
#[cfg(target_os = "linux")]
fn played(snap: &super::Snapshot, at_desk: impl Fn(&Seat) -> bool) -> bool {
    snap.seats
        .iter()
        .filter(|s| s.runtime.state == RuntimeState::Running)
        .filter(|s| {
            snap.occupants
                .get(s.id.as_str())
                .is_none_or(|o| !o.is_empty())
        })
        .any(|s| !(s.kind.is_owner() && at_desk(s)))
}

/// Follows what the seats' hosts say: holds the box awake while anyone plays on a seat
/// ([`crate::sleep_inhibit`]), and keeps [`super::VR_OFFER`]. A supervisor that doesn't answer,
/// as in an update, says nothing about the seats, so both stand.
#[cfg(target_os = "linux")]
fn watch_seats(profiles: &crate::profiles::Profiles) {
    let mut hold = None;
    loop {
        std::thread::sleep(SEATS_CHECK);
        let snap = super::snapshot();
        if !snap.on {
            continue;
        }
        let played = played(&snap, |s| pf_seats::linux::owner_at_desk(&s.account));
        if played != hold.is_some() {
            hold = played.then(crate::sleep_inhibit::hold);
        }
        super::VR_OFFER.store(super::offers_vr(&snap, profiles), Ordering::Relaxed);
    }
}

/// The door's share: waits for the supervisor, warms the seats, then watches for idle ones, holds
/// the box awake under anyone playing and keeps the door's offer of VR. It ends with the process.
#[cfg(target_os = "linux")]
pub(crate) fn run_door(profiles: std::sync::Arc<crate::profiles::Profiles>) {
    let spawned = std::thread::Builder::new()
        .name("seats-door".into())
        .spawn(|| {
            // The door starts beside the supervisor, which opens its socket a moment later.
            for _ in 0..60 {
                if Socket.seats_on() {
                    break;
                }
                std::thread::sleep(Duration::from_secs(2));
            }
            keep_warm(&Socket);
            stop_idle(&Socket, &AtomicBool::new(false));
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "door seat upkeep did not start");
    }
    let spawned = std::thread::Builder::new()
        .name("seats-watch".into())
        .spawn(move || watch_seats(&profiles));
    if let Err(error) = spawned {
        tracing::warn!(%error, "door seat watch did not start");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::OsAccount;
    use pf_seats::model::RowKind;

    fn seat(id: &str, owner: bool) -> Seat {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": "n", "account": "a", "display_slot": 12,
            "native_port": 9778, "mgmt_port": 47995, "owner": owner,
        }))
        .unwrap()
    }

    fn profile(id: &str, account: OsAccount, last_used: u64) -> Profile {
        let mut p: Profile = serde_json::from_value(serde_json::json!({
            "id": id, "display_name": id, "os_account": {"kind": "operator"},
        }))
        .unwrap();
        p.os_account = account;
        p.last_used_unix = last_used;
        p
    }

    /// Someone on a seat, or a seat that doesn't answer, holds the box. An empty seat, a
    /// stopped one and the owner's row at the desk don't.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_played_seat_holds_the_box_but_the_desk_does_not() {
        use crate::seats::{Occupant, Snapshot};
        let running = |id: &str, owner| {
            let mut s = seat(id, owner);
            s.runtime = pf_seats::RuntimeStatus::running();
            s
        };
        let on_it = || {
            vec![Occupant {
                client: "aa".into(),
                name: None,
            }]
        };
        let snap = |seats: Vec<Seat>, on: Vec<(&str, Vec<Occupant>)>| Snapshot {
            seats,
            occupants: on.into_iter().map(|(id, o)| (id.to_string(), o)).collect(),
            ..Snapshot::default()
        };
        let (kid, owner) = ("a".repeat(32), "b".repeat(32));
        let away = |_: &Seat| false;
        let desk = |_: &Seat| true;

        let guest = snap(vec![running(&kid, false)], vec![(&kid, on_it())]);
        assert!(
            played(&guest, desk),
            "a guest holds even with the owner home"
        );
        let empty = snap(vec![running(&kid, false)], vec![(&kid, vec![])]);
        assert!(!played(&empty, away), "nobody on it");
        assert!(
            played(&snap(vec![running(&kid, false)], vec![]), away),
            "no answer"
        );
        let stopped = snap(vec![seat(&kid, false)], vec![(&kid, on_it())]);
        assert!(!played(&stopped, away), "a stopped seat");

        let row = snap(vec![running(&owner, true)], vec![(&owner, on_it())]);
        assert!(played(&row, away), "the owner's headless row");
        assert!(!played(&row, desk), "the owner's row at the desk");
    }

    /// A device redirected since the last check keeps the seat from stopping at once, even
    /// when it has already left; one placed long ago changes nothing.
    #[test]
    fn a_fresh_placement_restarts_the_idle_clock() {
        let start = Instant::now();
        let now = start + Duration::from_secs(4 * 3600);
        let limit = Duration::from_secs(3600);
        let idle = |placed| now.duration_since(idle_since(start, now, false, placed)) >= limit;
        assert!(idle(None), "nobody came: stop");
        assert!(idle(Some(start)), "an old placement");
        assert!(
            !idle(Some(now - Duration::from_secs(60))),
            "a device just placed"
        );
        assert_eq!(idle_since(start, now, true, None), now, "busy restarts it");
    }

    const OWNER: &str = "0123456789abcdef0123456789abcdef";
    const KID: &str = "fedcba9876543210fedcba9876543210";

    fn full(id: &str) -> OsAccount {
        OsAccount::Seat {
            seat: Some(id.into()),
        }
    }

    /// On a door the owner and a desktop sharer warm the owner's row, a full seat its own; the
    /// newest first, each row once, nothing older than two weeks, and no more than asked.
    #[test]
    fn the_most_recent_players_rows_warm_once_each() {
        let owner = [seat(OWNER, true)];
        let now = 10_000_000;
        let profiles = [
            profile("owner", OsAccount::Operator, now - 300),
            profile("sharer", OsAccount::Operator, now - 100),
            profile("kid", full(KID), now - 200),
            profile("old", full("ff".repeat(16).as_str()), now - 15 * 24 * 3600),
            profile("never", full(KID), 0),
        ];
        assert_eq!(
            warm_rows(&profiles, &owner, true, now, 8),
            vec![OWNER.to_string(), KID.to_string()]
        );
        assert_eq!(warm_rows(&profiles, &owner, true, now, 1), vec![OWNER]);
        // Off a door only a full seat has a row, and with no owner row there is none to warm.
        assert_eq!(warm_rows(&profiles, &[], false, now, 8), vec![KID]);
        assert!(warm_rows(&profiles[..2], &[], true, now, 8).is_empty());
    }

    const PERSON: &str = "00112233445566778899aabbccddeeff";
    const WINDOWS: &str = "ffeeddccbbaa99887766554433221100";

    /// Keep-warm never starts a Linux row on a person's own account and gives its place to the
    /// next player; a Windows row on an existing account still warms.
    #[test]
    fn a_person_s_own_linux_account_never_warms() {
        let mut person = seat(PERSON, false);
        person.kind = RowKind::linux_person(1500);
        let mut windows = seat(WINDOWS, false);
        windows.kind = RowKind::windows_person("S-1-5-21-1-2-3-1001".into());
        let ledger = [seat(OWNER, true), person, windows];
        let now = 10_000_000;
        let profiles = [
            profile("jane", full(PERSON), now - 100),
            profile("sam", full(WINDOWS), now - 200),
            profile("kid", full(KID), now - 300),
        ];
        assert_eq!(
            warm_rows(&profiles, &ledger, true, now, 2),
            vec![WINDOWS, KID]
        );
    }

    /// The idle stop ends only a managed row: never the owner's or a person's own Linux
    /// account, while a Windows row on an existing account still idles out.
    #[test]
    fn the_idle_stop_spares_the_owner_and_a_person_s_own_linux_account() {
        let mut person = seat(PERSON, false);
        person.kind = RowKind::linux_person(1500);
        let mut windows = seat(WINDOWS, false);
        windows.kind = RowKind::windows_person("S-1-5-21-1-2-3-1001".into());
        assert!(managed(&seat(KID, false)));
        assert!(managed(&windows));
        assert!(!managed(&person));
        assert!(!managed(&seat(OWNER, true)));
    }

    /// A raised stop ends a long wait at once; an unraised one sleeps the period out.
    #[test]
    fn a_raised_stop_ends_the_wait() {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let raiser = std::sync::Arc::clone(&stop);
        let started = Instant::now();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            raiser.store(true, Ordering::SeqCst);
            wake_stopped();
        });
        assert!(wait_stop(&stop, Duration::from_secs(60)));
        assert!(started.elapsed() < Duration::from_secs(30));
        thread.join().unwrap();
        assert!(!wait_stop(
            &AtomicBool::new(false),
            Duration::from_millis(10)
        ));
    }
}
