//! The box's seats as its own host sees them: the supervisor's ledger over its pipe, who plays
//! on each seat host, and [`placement`], which host a profile's connect goes to.
//!
//! Windows runs the supervisor in the service (`windows/service/seats.rs`); Linux runs it as the
//! root `punktfunk-seats` daemon behind a Unix socket, which only the door (`serve --door`) can
//! reach: a user's own host never lists seats. Elsewhere there is none, every call answers so,
//! and no connect is placed.

pub(crate) mod events;
pub(crate) mod hosts;
mod install;
#[cfg(any(windows, target_os = "linux"))]
pub(crate) mod lifecycle;
pub(crate) mod placement;
pub(crate) mod sent;
#[cfg(target_os = "linux")]
pub(crate) mod session_switch;
pub(crate) mod wake;

use crate::profiles::OsAccount;
use hosts::{Answer, Forwarded, Target};
use pf_seats::ipc::{ApiError, Command, CommandResult, ErrorCode};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// One request to the seat supervisor. Blocking: call it off the async workers.
pub(crate) fn call(command: Command) -> Result<CommandResult, ApiError> {
    #[cfg(windows)]
    {
        pf_seats::windows::pipe::request(pf_seats::ipc::PIPE_NAME, command)
    }
    #[cfg(target_os = "linux")]
    {
        pf_seats::linux::socket::request(
            std::path::Path::new(pf_seats::linux::SOCKET_PATH),
            command,
        )
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = command;
        Err(ApiError::new(
            ErrorCode::Backend,
            "seats run on a Windows Server or Linux host",
        ))
    }
}

/// Whether seats are on: on Windows the operator's marker, on Linux a supervisor that answers.
pub(crate) fn enabled() -> bool {
    #[cfg(windows)]
    {
        pf_seats::windows::seats_enabled()
    }
    #[cfg(target_os = "linux")]
    {
        // The ledger is the cheap question; `Seating` also runs the prerequisite checks.
        list().is_ok()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

fn single_session() -> bool {
    #[cfg(windows)]
    {
        pf_seats::windows::server_edition() == Some(false) && !pf_seats::windows::session_wrapper()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// The ledger: every seat, its ports and whether its host runs.
pub(crate) fn list() -> Result<Vec<pf_seats::Seat>, ApiError> {
    match call(Command::List)? {
        CommandResult::List { seats } => Ok(seats),
        other => Err(ApiError::new(
            ErrorCode::Transport,
            format!("seats list answered {other:?}"),
        )),
    }
}

/// The ledger and who plays on each running seat. A profile list reads every seat at once, and
/// reads within [`FRESH`] of the last one share it.
#[derive(Clone, Default)]
pub(crate) struct Snapshot {
    /// The operator turned seats on. Linux seats are on whenever the supervisor answers.
    pub on: bool,
    /// A desktop edition of Windows with no Remote Desktop wrapper: one session, so no seat.
    pub single_session: bool,
    pub seats: Vec<pf_seats::Seat>,
    /// Seat id → who streams there, for each running seat whose host answered.
    pub occupants: BTreeMap<String, Vec<Occupant>>,
    /// Seat id → its host's `/status` as it answered, for the same seats.
    pub statuses: BTreeMap<String, serde_json::Value>,
    /// The seats that failed within [`FAILURE_SHOWS`].
    pub failed_lately: BTreeSet<String>,
}

impl Snapshot {
    /// A seat's row and its number, counted from 1 in ledger order.
    pub(crate) fn seat(&self, id: &str) -> Option<(&pf_seats::Seat, u8)> {
        let at = self.seats.iter().position(|s| s.id.as_str() == id)?;
        Some((&self.seats[at], at as u8 + 1))
    }

    /// Whether somebody may play on a seat now. A running seat that doesn't answer may have a
    /// player, so it counts as a yes.
    pub(crate) fn may_play(&self) -> bool {
        let running = |s: &&pf_seats::Seat| s.runtime.state == pf_seats::RuntimeState::Running;
        let nobody = |s: &pf_seats::Seat| {
            let who = self.occupants.get(s.id.as_str());
            who.is_some_and(Vec::is_empty)
        };
        !self.seats.iter().filter(running).all(nobody)
    }

    /// The box owner's row, on a door. A Linux supervisor that didn't answer lists no rows at
    /// all, so its silence is [`Silent`], never `None`.
    pub(crate) fn owner(&self) -> Result<Option<&pf_seats::Seat>, Silent> {
        if !(cfg!(windows) || self.on) {
            return Err(Silent);
        }
        Ok(self.seats.iter().find(|s| s.kind.is_owner()))
    }

    /// The ledger row a profile plays on. A full seat names its own. On a door the owner and a
    /// profile that shares the owner's desktop play in the owner's host, so on the owner's row.
    /// Anywhere else the rest play on the host that was asked.
    pub(crate) fn row_of<'a>(&'a self, account: &'a OsAccount) -> Option<&'a str> {
        row_in(
            account,
            self.owner().ok().flatten(),
            pf_paths::seat::role().is_door(),
        )
    }

    /// The row `account` plays on when it is a person's own Linux account. Only the
    /// supervisor's unlock lets a device onto it or starts it.
    pub(crate) fn person_row(&self, account: &OsAccount) -> Option<&pf_seats::Seat> {
        let (seat, _) = self.seat(self.row_of(account)?)?;
        seat.kind.starts_on_proof().then_some(seat)
    }
}

/// The profile that plays on `seat`: its own, or on the owner's row the first that shares the
/// owner's desktop. The console reaches the seat's host through that profile's proxy.
pub(crate) fn profile_on(
    seat: &pf_seats::Seat,
    profiles: &[crate::profiles::Profile],
) -> Option<String> {
    profiles
        .iter()
        .find(|p| match &p.os_account {
            OsAccount::Seat { seat: Some(id) } => id == seat.id.as_str(),
            OsAccount::Operator => seat.kind.is_owner(),
            _ => false,
        })
        .map(|p| p.id.to_string())
}

/// Whether the door advertises VR, as [`keep_vr_offer`] last left it.
pub(crate) static VR_OFFER: LazyLock<Arc<AtomicBool>> = LazyLock::new(Arc::default);

/// Keeps the door's `offer` of VR: yes while the host of any running seat offers VR. A VR connect
/// lands on the seat of the profile its card picked, and one advert speaks for every card: where
/// that seat has no VR, its own host answers the connect. A status without `vr` is a no.
///
/// It turns to no only once every running seat answered. A seat host that misses its time, as under
/// load or in a restart, and a supervisor that doesn't answer leave it as it is.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn keep_vr_offer(snap: &Snapshot, offer: &AtomicBool) {
    let yes = snap.statuses.values().any(|status| status["vr"] == true);
    let all_answered = snap
        .seats
        .iter()
        .filter(|s| s.runtime.state == pf_seats::RuntimeState::Running)
        .all(|s| snap.statuses.contains_key(s.id.as_str()));
    if snap.on && (yes || all_answered) {
        offer.store(yes, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The seat supervisor didn't list the seats: which rows exist is unknown.
#[derive(Debug)]
pub(crate) struct Silent;

/// [`Snapshot::row_of`] against a ledger's owner row and whether this is a door.
pub(crate) fn row_in<'a>(
    account: &'a OsAccount,
    owner: Option<&'a pf_seats::Seat>,
    door: bool,
) -> Option<&'a str> {
    match account {
        OsAccount::Seat { seat: Some(id) } => Some(id),
        OsAccount::Operator if door => owner.map(|s| s.id.as_str()),
        _ => None,
    }
}

/// Whether the seat supervisor is this host's to ask: Windows, or a Linux door.
pub(crate) fn has_supervisor() -> bool {
    cfg!(windows) || pf_paths::seat::role().is_door()
}

/// How long a snapshot answers for the box: a picker polls every 2 s.
const FRESH: Duration = Duration::from_secs(2);

struct Cache {
    /// Bumped by [`invalidate`]: a read that began before it is not kept.
    epoch: u64,
    last: Option<(Instant, Arc<Snapshot>)>,
}

static LAST: Mutex<Cache> = Mutex::new(Cache {
    epoch: 0,
    last: None,
});

/// Held while one caller reads the seats afresh.
static READING: Mutex<()> = Mutex::new(());

/// How long a failed seat lists as one that can't play. An app that waits for the seat reads the
/// list every 2 s and ends its wait on that line. After it the seat lists as stopped, so the next
/// pick starts it again.
const FAILURE_SHOWS: Duration = Duration::from_secs(30);

/// Seat id → when [`ledger`] first read it as failed. The seat events thread reads the ledger
/// every 3 s, so this is close to when the seat failed.
static FAILED: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());

/// The failed ones of `seats` whose failure is younger than [`FAILURE_SHOWS`] at `now`. `since`
/// gains the newly failed and loses every other seat.
fn failed_lately(
    since: &mut BTreeMap<String, Instant>,
    seats: &[pf_seats::Seat],
    now: Instant,
) -> BTreeSet<String> {
    let failed: BTreeMap<String, Instant> = seats
        .iter()
        .filter(|s| s.runtime.state == pf_seats::RuntimeState::Failed)
        .map(|s| {
            let id = s.id.as_str();
            (id.to_string(), since.get(id).copied().unwrap_or(now))
        })
        .collect();
    *since = failed;
    since
        .iter()
        .filter(|(_, at)| now.saturating_duration_since(**at) < FAILURE_SHOWS)
        .map(|(id, _)| id.clone())
        .collect()
}

/// A start of `id` returned: if it failed again, that failure is a new one. Called after the
/// start, never before: a start can queue behind another seat's for a minute, and the seat still
/// reads as failed meanwhile.
pub(crate) fn start_returned(id: &str) {
    FAILED.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    invalidate();
}

/// Rows a test has the supervisor list, until its `ConfigDirOverride` drops. On Windows a
/// person's change asks the ledger for its seat, and no supervisor runs under a test.
#[cfg(test)]
pub(crate) static LISTED: std::sync::Mutex<Vec<pf_seats::Seat>> = std::sync::Mutex::new(Vec::new());

/// The ledger and whether seats are on, with no seat host asked who plays there.
pub(crate) fn ledger() -> Snapshot {
    if !has_supervisor() {
        return Snapshot::default();
    }
    let listed = list();
    // Linux seats are on whenever the supervisor answers.
    let on = if cfg!(windows) {
        enabled()
    } else {
        listed.is_ok()
    };
    let seats = listed.unwrap_or_else(|e| {
        tracing::debug!(code = ?e.code, "seats ledger did not load: {}", e.message);
        Vec::new()
    });
    #[cfg(test)]
    let seats = [seats, LISTED.lock().unwrap().clone()].concat();
    let failed_lately = failed_lately(
        &mut FAILED.lock().unwrap_or_else(|e| e.into_inner()),
        &seats,
        Instant::now(),
    );
    Snapshot {
        on,
        single_session: single_session(),
        seats,
        occupants: BTreeMap::new(),
        statuses: BTreeMap::new(),
        failed_lately,
    }
}

/// The seats as they are now, at most [`FRESH`] old. Blocking: call it off the async workers.
pub(crate) fn snapshot() -> Arc<Snapshot> {
    if !has_supervisor() {
        return Arc::default();
    }
    shared(&LAST, &READING, || {
        let mut snap = ledger();
        snap.statuses = ask_hosts(&snap.seats)
            .into_iter()
            .filter_map(|(id, status)| Some((id, status?)))
            .collect();
        snap.occupants = snap
            .statuses
            .iter()
            .map(|(id, status)| (id.clone(), occupants_in(status)))
            .collect();
        snap
    })
}

/// `cache` while it is fresh, else one `read` that every stale caller waiting meanwhile shares.
/// A page's burst of requests asks the supervisor once, not once each over its connection limit.
/// A read that began before an [`invalidate`] is answered but not kept.
fn shared(
    cache: &Mutex<Cache>,
    reading: &Mutex<()>,
    read: impl FnOnce() -> Snapshot,
) -> Arc<Snapshot> {
    let fresh = || {
        let cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = cache.last.as_ref().filter(|(at, _)| at.elapsed() < FRESH);
        (fresh.map(|(_, snap)| Arc::clone(snap)), cache.epoch)
    };
    if let (Some(snap), _) = fresh() {
        return snap;
    }
    let _reading = reading.lock().unwrap_or_else(|e| e.into_inner());
    let (cached, epoch) = fresh();
    if let Some(snap) = cached {
        return snap;
    }
    let snap = Arc::new(read());
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.epoch == epoch {
        cache.last = Some((Instant::now(), Arc::clone(&snap)));
    }
    snap
}

/// The last [`recent_ledger`] read.
static LEDGER: Mutex<Cache> = Mutex::new(Cache {
    epoch: 0,
    last: None,
});

/// Held while one caller reads the ledger afresh.
static LISTING: Mutex<()> = Mutex::new(());

/// The ledger, at most [`FRESH`] old, with no seat host asked: which host a call goes to. A
/// burst shares one supervisor read, so it never meets the supervisor's connection limit.
/// Blocking.
pub(crate) fn recent_ledger() -> Arc<Snapshot> {
    if !has_supervisor() {
        return Arc::default();
    }
    shared(&LEDGER, &LISTING, ledger)
}

/// The next [`snapshot`] and [`recent_ledger`] read afresh: a seat was just started or stopped.
pub(crate) fn invalidate() {
    for cache in [&LAST, &LEDGER] {
        let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.epoch += 1;
        cache.last = None;
    }
}

/// Each running seat's `/status`, `None` where its host didn't answer. The hosts are asked at
/// once: a hung one costs one timeout, not one per seat.
fn ask_hosts(seats: &[pf_seats::Seat]) -> BTreeMap<String, Option<serde_json::Value>> {
    std::thread::scope(|scope| {
        let asked: Vec<_> = seats
            .iter()
            .filter(|s| s.runtime.state == pf_seats::RuntimeState::Running)
            .map(|s| (s.id.as_str().to_string(), scope.spawn(move || status_of(s))))
            .collect();
        asked
            .into_iter()
            .map(|(id, asked)| (id, asked.join().ok().flatten()))
            .collect()
    })
}

/// [`ask_hosts`] read as who plays where.
fn ask_who(seats: &[pf_seats::Seat]) -> BTreeMap<String, Option<Vec<Occupant>>> {
    ask_hosts(seats)
        .into_iter()
        .map(|(id, status)| (id, status.as_ref().map(occupants_in)))
        .collect()
}

/// Whether this host has seats to ask: a Linux door, or Windows with seats turned on.
fn in_play() -> bool {
    pf_paths::seat::role().is_door() || (cfg!(windows) && enabled())
}

/// Whether any device `holds` plays on a seat; `None` when a seat host or the ledger can't say.
/// Blocking, as [`snapshot`].
fn any_on_a_seat(holds: impl Fn(&Occupant) -> bool) -> Option<bool> {
    if !in_play() {
        return Some(false);
    }
    seen_on(&ask_who(&list().ok()?), holds)
}

/// A device seen on an answering seat is a yes. Otherwise a seat that didn't answer leaves it
/// open: it may be playing there.
fn seen_on(
    heard: &BTreeMap<String, Option<Vec<Occupant>>>,
    holds: impl Fn(&Occupant) -> bool,
) -> Option<bool> {
    if heard.values().flatten().flatten().any(holds) {
        Some(true)
    } else if heard.values().any(Option::is_none) {
        None
    } else {
        Some(false)
    }
}

/// Whether a device other than `fp_hex` streams on any seat: the host-power busy check for a
/// box whose sessions run on seat hosts. A guess would cut a live stream, so a seat that can't
/// say counts as a yes. Blocking, as [`snapshot`].
pub(crate) fn other_client_on_a_seat(fp_hex: &str) -> bool {
    any_on_a_seat(|o| !crate::session_status::is_client(&o.client, fp_hex)).unwrap_or(true)
}

/// Whether `fp_hex` streams on the seat `seat_id`, the one the door sent it to, or is a
/// controller there; `None` when that seat's host or the ledger can't say. No other seat is
/// asked: the player on a seat controls that seat's host, and so what it lists. Blocking, as
/// [`snapshot`].
pub(crate) fn plays_on(seat_id: &str, fp_hex: &str) -> Option<bool> {
    if !in_play() {
        return Some(false);
    }
    on_seat(&list().ok()?, seat_id, fp_hex, devices_on)
}

/// Whether `ask` lists `fp_hex` on the seat `seat_id` of `seats`. A seat that is gone or not
/// running has nobody on it.
fn on_seat(
    seats: &[pf_seats::Seat],
    seat_id: &str,
    fp_hex: &str,
    ask: impl FnOnce(&pf_seats::Seat) -> Option<Vec<Occupant>>,
) -> Option<bool> {
    let running = seats
        .iter()
        .find(|s| s.id.as_str() == seat_id && s.runtime.state == pf_seats::RuntimeState::Running);
    let Some(seat) = running else {
        return Some(false);
    };
    let who = ask(seat)?;
    Some(
        who.iter()
            .any(|o| crate::session_status::is_client(&o.client, fp_hex)),
    )
}

/// The running seat whose host lists `fp_hex`, every seat asked; `None` when no seat that
/// answered does. Only the startup sweep asks this, on a door with no redirect record file yet.
/// Blocking, as [`snapshot`].
fn listing_seat(fp_hex: &str) -> Option<String> {
    ask_who(&list().ok()?).into_iter().find_map(|(id, who)| {
        who?.iter()
            .any(|o| crate::session_status::is_client(&o.client, fp_hex))
            .then_some(id)
    })
}

/// `ask`'s answer, `None` once `deadline` has passed. A supervisor that accepts and never
/// answers would hold a caller for minutes, and the startup sweep is one.
fn by<T: Send + 'static>(
    deadline: Instant,
    ask: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(ask());
    });
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()
        .flatten()
}

/// Ends every session on every running seat, ahead of a power action that takes the box down:
/// a seat host doesn't hear the door's own. Blocking, as [`snapshot`].
pub(crate) fn end_all_sessions() {
    if !in_play() {
        return;
    }
    let Ok(seats) = list() else { return };
    std::thread::scope(|scope| {
        for seat in &seats {
            if seat.runtime.state == pf_seats::RuntimeState::Running {
                scope.spawn(move || {
                    if !end_sessions_for_power(seat) {
                        tracing::warn!(seat = %seat.name, "seat sessions did not end before a power action");
                    }
                });
            }
        }
    });
}

/// One folder per seat, named by its id. On Windows it is the seat host's config dir, which only
/// SYSTEM and administrators write. On Linux it holds that host's management token alone.
pub(crate) fn hosts_dir() -> PathBuf {
    pf_seats::persistence::default_root().join("hosts")
}

/// `seat`'s folder in [`hosts_dir`], where this host finds the seat host's management token.
fn host_dir(seat: &pf_seats::Seat) -> PathBuf {
    hosts_dir().join(seat.id.as_str())
}

/// The management token `seat`'s host was started with, as the supervisor left it for the door.
#[cfg(target_os = "linux")]
pub(crate) fn token_of(seat: &pf_seats::Seat) -> Option<String> {
    crate::mgmt_token::read_persisted(&host_dir(seat))
}

/// A seat host whose binary an update replaced restarts once nobody plays on it: its runner
/// starts the new one. The door and a user host are restarted by their own units.
#[cfg(target_os = "linux")]
pub(crate) fn restart_when_replaced() {
    let spawned = std::thread::Builder::new()
        .name("seat-exe-watch".into())
        .spawn(|| loop {
            std::thread::sleep(Duration::from_secs(60));
            let idle = crate::session_status::snapshot().is_empty()
                && crate::session_status::games().is_empty();
            if pf_paths::exe_replaced() && idle {
                tracing::info!("host binary replaced by an update: restarting while idle");
                let _ = crate::native::stop_self();
                return;
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "seat binary watch did not start");
    }
}

/// The seat host's certificate pin from the ledger, `None` until the supervisor learned it.
fn seat_pin(seat: &pf_seats::Seat) -> Option<[u8; 32]> {
    punktfunk_core::fp::parse_hex32(seat.fingerprint.as_deref()?)
}

/// A device streaming on a seat host, as its `/status` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Occupant {
    /// Fingerprint prefix, or the peer address of an anonymous client.
    pub client: String,
    pub name: Option<String>,
}

/// Loopback is local: a seat that does not answer in this long is not serving.
const STATUS_TIMEOUT: Duration = Duration::from_secs(1);

/// `seat`'s host's loopback `/status`. `None` when the seat host does not answer.
fn status_of(seat: &pf_seats::Seat) -> Option<serde_json::Value> {
    #[cfg(test)]
    if let Some(answer) = placement::plane_fake::host(seat, "GET", "/api/v1/status") {
        return answer;
    }
    let client = crate::ctl::client::Client::seat(
        seat_pin(seat)?,
        &host_dir(seat),
        seat.mgmt_port,
        Some(STATUS_TIMEOUT),
    )
    .ok()?;
    client.get("/api/v1/status").ok()
}

/// Who streams on a seat, as its `/status` lists them.
pub(crate) fn occupants_in(status: &serde_json::Value) -> Vec<Occupant> {
    devices_in(status, "sessions")
}

/// The devices of one list of a seat's `/status`: `sessions`, or `controllers` for its pad
/// sessions.
fn devices_in(status: &serde_json::Value, list: &str) -> Vec<Occupant> {
    status
        .get(list)
        .and_then(|rows| rows.as_array())
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some(Occupant {
                client: row.get("client")?.as_str()?.to_string(),
                name: row
                    .get("client_name")
                    .and_then(|n| n.as_str())
                    .map(str::to_string),
            })
        })
        .collect()
}

/// Who streams on `seat` right now. `None` when the seat host does not answer.
pub(crate) fn occupants(seat: &pf_seats::Seat) -> Option<Vec<Occupant>> {
    status_of(seat).as_ref().map(occupants_in)
}

/// Who streams on `seat` or is a controller there. `None` when the seat host does not answer.
fn devices_on(seat: &pf_seats::Seat) -> Option<Vec<Occupant>> {
    status_of(seat).as_ref().map(devices_of)
}

/// The devices a seat's `/status` lists, pad sessions among them. A device that is only a
/// controller holds its session count and its redirect record as one that streams does, and
/// is no occupant.
fn devices_of(status: &serde_json::Value) -> Vec<Occupant> {
    let mut who = occupants_in(status);
    who.extend(devices_in(status, "controllers"));
    who
}

/// Ends every session on `seat` through its host's loopback API. `false` when it didn't answer.
pub(crate) fn end_sessions(seat: &pf_seats::Seat) -> bool {
    stop_on(seat, "/api/v1/session")
}

/// [`end_sessions`] for a take-over by the device with fingerprint `by`: the seat host ends each
/// session as stolen, so the desktop and its game stay for that device, and names it to the ones
/// that lose their stream. A seat host that predates the reason ends them plainly.
pub(crate) fn take_sessions(seat: &pf_seats::Seat, by: Option<&str>) -> bool {
    let by = by.map(|fp| format!("&by={fp}")).unwrap_or_default();
    stop_on(seat, &format!("/api/v1/session?reason=taken{by}"))
}

/// [`end_sessions`] for a power action: the seat host closes each session as the door's own
/// close, so its clients read that the box is going down. A seat host that predates the
/// reason ends them plainly.
fn end_sessions_for_power(seat: &pf_seats::Seat) -> bool {
    stop_on(seat, "/api/v1/session?reason=power")
}

fn stop_on(seat: &pf_seats::Seat, path: &str) -> bool {
    #[cfg(test)]
    if let Some(answer) = placement::plane_fake::host(seat, "DELETE", path) {
        return answer.is_some();
    }
    let Some(pin) = seat_pin(seat) else {
        return false;
    };
    crate::ctl::client::Client::seat(pin, &host_dir(seat), seat.mgmt_port, Some(STATUS_TIMEOUT))
        .and_then(|client| client.delete(path))
        .is_ok()
}

/// Calls one caller has on one seat host at once, each on a blocking thread.
const TURNS: usize = 4;

/// Who calls a seat host. Each caller has its own [`TURNS`] on each host.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Caller {
    /// The operator's console, and the door's own calls for it.
    Admin,
    /// A paired device, by fingerprint.
    Device(String),
    /// A person session, by profile.
    Person(String),
    /// A plugin's own token by plugin id, `""` for the runner's shared token.
    Plugin(String),
    /// The box checking a person session's token on its seat host, by profile.
    SessionCheck(String),
}

/// Each (host, caller)'s turns, kept while one is held or awaited.
type Gates = BTreeMap<(Target, Caller), Arc<tokio::sync::Semaphore>>;
static GATES: Mutex<Gates> = Mutex::new(BTreeMap::new());

/// One caller's place in one seat host's [`TURNS`]. The blocking closure that makes the call
/// owns it, so a request that ends early frees no turn while its call still runs.
pub(crate) struct Turn {
    host: Target,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

/// A turn for `caller` on `host`, after the calls ahead of it. `None` when every turn stays
/// taken for [`PROXY_TIMEOUT`]: that host isn't answering. A call may wait that long for its
/// turn, then as long again for its answer.
pub(crate) async fn turn(host: Target, caller: Caller) -> Option<Turn> {
    turn_within(host, caller, PROXY_TIMEOUT).await
}

async fn turn_within(host: Target, caller: Caller, wait: Duration) -> Option<Turn> {
    let gate = {
        let mut gates = GATES.lock().unwrap_or_else(|e| e.into_inner());
        // A gate only the map holds has no turn taken and no caller waiting.
        gates.retain(|_, gate| Arc::strong_count(gate) > 1);
        let gate = gates
            .entry((host.clone(), caller))
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(TURNS)));
        Arc::clone(gate)
    };
    let permit = tokio::time::timeout(wait, gate.acquire_owned())
        .await
        .ok()?
        .ok()?;
    Some(Turn {
        host,
        _permit: permit,
    })
}

/// `call` on `seat`'s host's API, its answer read up to `limit` bytes: the door's and the
/// console's calls. `None` when the seat host doesn't answer, or `seat` isn't `turn`'s host.
pub(crate) fn forward_in(
    seat: &pf_seats::Seat,
    call: Forwarded,
    turn: &Turn,
    limit: u64,
) -> Option<Answer> {
    let holds = match &turn.host {
        Target::Owner => seat.kind.is_owner(),
        Target::Seat(id) => seat.id.as_str() == id,
    };
    if !holds {
        return None;
    }
    send_to(seat, call, PROXY_TIMEOUT, limit)
}

/// [`forward_in`] with no turn, answered within `timeout`: for this module's own threads, one
/// call at a time each, and for a placement's short question.
fn forward_within(seat: &pf_seats::Seat, call: Forwarded, timeout: Duration) -> Option<Answer> {
    send_to(seat, call, timeout, crate::ctl::client::RAW_BODY_LIMIT)
}

/// [`forward_within`], answered within [`PROXY_TIMEOUT`].
fn forward(seat: &pf_seats::Seat, call: Forwarded) -> Option<Answer> {
    forward_within(seat, call, PROXY_TIMEOUT)
}

/// `call` on `seat`'s host. A tail's answer starts within the seat client's head deadline and
/// then has none: it ends when the caller lets go.
fn send_to(
    seat: &pf_seats::Seat,
    call: Forwarded,
    timeout: Duration,
    limit: u64,
) -> Option<Answer> {
    let stream = call.stream;
    let timeout = (!stream).then_some(timeout);
    let client =
        crate::ctl::client::Client::seat(seat_pin(seat)?, &host_dir(seat), seat.mgmt_port, timeout)
            .ok()?;
    let (status, content_type, body) = client.send(call).ok()?;
    if stream {
        return Some(Answer::Stream(status, content_type, tail_body(body)));
    }
    let bytes = crate::ctl::client::read_capped(body, limit).ok()?;
    Some(Answer::Reply(status, content_type, bytes))
}

/// `path` (under `/api/v1/`) on `seat`'s host as it arrives, for as long as both sides keep
/// it. `None` when the seat host doesn't answer, or answers with anything but a `200`.
pub(crate) fn tail(seat: &pf_seats::Seat, path: &str) -> Option<Box<dyn std::io::Read + Send>> {
    let client =
        crate::ctl::client::Client::seat(seat_pin(seat)?, &host_dir(seat), seat.mgmt_port, None)
            .ok()?;
    let (status, _, body) = client.send(Forwarded::get(path.to_string())).ok()?;
    (status == 200).then_some(body)
}

/// A proxied library page with art can take a while on a cold seat.
const PROXY_TIMEOUT: Duration = Duration::from_secs(30);

/// `body` as it arrives, on a thread of its own: a reader that blocks must not hold a worker.
/// Dropping the body ends the read, and with it the connection.
fn tail_body(mut body: Box<dyn std::io::Read + Send>) -> axum::body::Body {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<axum::body::Bytes, std::io::Error>>(8);
    std::thread::Builder::new()
        .name("seat-tail".into())
        .spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                let sent = match body.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => tx.blocking_send(Ok(axum::body::Bytes::copy_from_slice(&buf[..n]))),
                    Err(e) => {
                        let _ = tx.blocking_send(Err(e));
                        break;
                    }
                };
                if sent.is_err() {
                    break;
                }
            }
        })
        .ok();
    axum::body::Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async {
        rx.recv().await.map(|chunk| (chunk, rx))
    }))
}

#[cfg(test)]
mod tests {
    use super::{seen_on, Occupant};
    use std::collections::BTreeMap;

    /// A failure shows for [`super::FAILURE_SHOWS`] from when it was first read. A seat that
    /// leaves the failed state and fails again starts anew.
    #[test]
    fn a_failure_shows_for_a_while_and_anew_after_a_retry() {
        use super::{failed_lately, FAILURE_SHOWS};
        let seat = |state: &str| -> Vec<pf_seats::Seat> {
            let row = serde_json::json!({
                "id": "a".repeat(32), "name": "Kid", "account": "a", "display_slot": 12,
                "native_port": 9778, "mgmt_port": 47992, "runtime": { "state": state },
            });
            vec![serde_json::from_value(row).unwrap()]
        };
        let (mut since, start) = (BTreeMap::new(), std::time::Instant::now());
        let mut shows = |state: &str, at| !failed_lately(&mut since, &seat(state), at).is_empty();
        assert!(!shows("stopped", start));
        assert!(shows("failed", start));
        assert!(shows("failed", start + FAILURE_SHOWS / 2));
        let old = start + FAILURE_SHOWS;
        assert!(!shows("failed", old));
        assert!(!shows("starting", old));
        assert!(shows("failed", old), "the retry failed too");
    }

    /// A yes from any seat's host, the owner's or another, is the door's at once. A no needs an
    /// answer of every running seat: one that is silent, and seats that are off, change nothing.
    #[test]
    fn the_door_offers_vr_while_a_seat_does() {
        use super::AtomicBool;
        let vr = |vr: serde_json::Value| serde_json::json!({ "vr": vr, "sessions": [] });
        let [yes, no, text] = [true.into(), false.into(), "2".into()].map(vr);
        let old = serde_json::json!({ "sessions": [] });
        // The offer after a look at the owner's seat and the child's, from yes and from no. A seat
        // is `None` when it is down, `Some(None)` when it runs and its host is silent.
        let look = |on: bool, seats: [Option<Option<&serde_json::Value>>; 2]| {
            let mut snap = super::Snapshot {
                on,
                ..Default::default()
            };
            for (id, status) in ["a".repeat(32), "b".repeat(32)].into_iter().zip(seats) {
                let state = if status.is_some() {
                    "running"
                } else {
                    "stopped"
                };
                let row = serde_json::json!({
                    "id": id, "name": id, "account": "a", "display_slot": 12, "native_port": 9778,
                    "mgmt_port": 47992, "owner": id.starts_with('a'), "runtime": { "state": state },
                });
                snap.seats.push(serde_json::from_value(row).unwrap());
                snap.statuses
                    .extend(status.flatten().map(|s| (id, s.clone())));
            }
            [true, false].map(|before| {
                let offer = AtomicBool::new(before);
                super::keep_vr_offer(&snap, &offer);
                offer.into_inner()
            })
        };
        let (set, cleared, left) = ([true; 2], [false; 2], [true, false]);
        for seats in [
            [Some(Some(&old)), Some(Some(&yes))],
            [Some(Some(&yes)), Some(Some(&old))],
            [Some(None), Some(Some(&yes))],
            [None, Some(Some(&yes))],
        ] {
            assert_eq!(look(true, seats), set, "{seats:?}");
        }
        for answer in [&old, &no, &text] {
            assert_eq!(look(true, [Some(Some(&no)), Some(Some(answer))]), cleared);
            assert_eq!(look(true, [Some(Some(answer)), None]), cleared, "one down");
            assert_eq!(look(true, [Some(Some(answer)), Some(None)]), left);
        }
        assert_eq!(look(true, [None, None]), cleared);
        assert_eq!(look(false, [None, None]), left);
    }

    /// Callers that find the snapshot stale at once share one read of the seats.
    #[test]
    fn a_burst_of_stale_readers_reads_the_seats_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;
        let cache = Mutex::new(super::Cache {
            epoch: 0,
            last: None,
        });
        let (reading, reads) = (Mutex::new(()), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..16 {
                scope.spawn(|| {
                    super::shared(&cache, &reading, || {
                        reads.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        super::Snapshot::default()
                    })
                });
            }
        });
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    /// A caller's calls to one host take four turns at most. The next waits and is refused while
    /// all four stay taken. Another caller and another host have turns of their own, and a turn
    /// handed back is free again.
    #[tokio::test]
    async fn a_caller_s_calls_past_its_turns_wait_and_are_refused() {
        use super::{turn_within, Caller, Target, TURNS};
        let host = || Target::Seat("c0ffee0c0ffee0c0ffee0c0ffee0c0ff".into());
        let me = || Caller::Device("c0ffee".into());
        let wait = std::time::Duration::from_millis(20);
        let mut held = Vec::new();
        for _ in 0..TURNS {
            held.push(turn_within(host(), me(), wait).await.expect("a free turn"));
        }
        assert!(turn_within(host(), me(), wait).await.is_none(), "all taken");
        let admin = turn_within(host(), Caller::Admin, wait).await;
        assert!(admin.is_some(), "another caller");
        let owner = turn_within(Target::Owner, me(), wait).await;
        assert!(owner.is_some(), "another host");
        held.pop();
        assert!(
            turn_within(host(), me(), wait).await.is_some(),
            "handed back"
        );
    }

    #[test]
    fn only_the_callers_own_seat_sessions_leave_the_box_free() {
        let fp = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
        let on = |client: &str| {
            Some(vec![Occupant {
                client: client.into(),
                name: None,
            }])
        };
        let other = |seats: &BTreeMap<String, Option<Vec<Occupant>>>| {
            seen_on(seats, |o| !crate::session_status::is_client(&o.client, fp)).unwrap_or(true)
        };
        let mut seats = BTreeMap::new();
        seats.insert("owner".to_string(), on(&fp[..12]));
        seats.insert("seat-1".to_string(), Some(vec![]));
        assert!(!other(&seats), "the caller's own stream");
        seats.insert("seat-2".to_string(), on("112233445566"));
        assert!(other(&seats), "another device on a seat");
        seats.insert("seat-2".to_string(), on("192.168.1.50"));
        assert!(other(&seats), "an anonymous client is always someone else");
        seats.insert("seat-2".to_string(), None);
        assert!(other(&seats), "a seat host that doesn't answer is busy");
    }

    /// A guest seen on one seat is there whatever the others say; one nobody saw is unknown
    /// while a seat is silent, and gone once every seat has answered.
    #[test]
    fn a_silent_seat_leaves_a_guest_open_unless_it_was_seen() {
        let fp = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
        let mine = |o: &Occupant| crate::session_status::is_client(&o.client, fp);
        let on = Some(vec![Occupant {
            client: fp[..12].into(),
            name: None,
        }]);
        let mut seats = BTreeMap::new();
        seats.insert("seat-1".to_string(), Some(vec![]));
        assert_eq!(seen_on(&seats, mine), Some(false), "every seat answered");
        seats.insert("seat-2".to_string(), None);
        assert_eq!(seen_on(&seats, mine), None, "seat-2 may have it");
        seats.insert("seat-1".to_string(), on);
        assert_eq!(seen_on(&seats, mine), Some(true), "seen on seat-1");
    }

    /// A device that is a controller on a seat is one of the seat's devices, and no occupant.
    #[test]
    fn a_controller_on_a_seat_is_a_device_and_no_occupant() {
        let status = serde_json::json!({
            "sessions": [{"client": "112233445566"}],
            "controllers": [{"client": "aabbccddeeff", "client_name": "Phone"}],
        });
        let occupants = super::occupants_in(&status);
        assert_eq!(occupants.len(), 1);
        assert_eq!(occupants[0].client, "112233445566");
        let devices = super::devices_of(&status);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[1].name.as_deref(), Some("Phone"));
    }

    /// Only the seat the door sent a device to holds it. Another seat that lists the device is
    /// never asked, and a sent seat that stopped has nobody.
    #[test]
    fn a_seat_the_device_was_not_sent_to_never_holds_it() {
        let fp = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
        let (sent, other) = (
            "0123456789abcdef0123456789abcdef",
            "fedcba9876543210fedcba9876543210",
        );
        let row = |id: &str, state: &str| -> pf_seats::Seat {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": "Kid", "account": "pf_seat", "display_slot": 12,
                "native_port": 9778, "mgmt_port": 47992, "runtime": { "state": state },
            }))
            .unwrap()
        };
        let lists = |seat: &pf_seats::Seat| {
            let client = if seat.id.as_str() == other {
                &fp[..12]
            } else {
                "112233445566"
            };
            Some(vec![Occupant {
                client: client.into(),
                name: None,
            }])
        };
        let seats = [row(sent, "running"), row(other, "running")];
        assert_eq!(super::on_seat(&seats, sent, fp, lists), Some(false));
        assert_eq!(super::on_seat(&seats, other, fp, lists), Some(true));
        assert_eq!(super::on_seat(&seats, sent, fp, |_| None), None, "silent");
        let stopped = [row(sent, "stopped"), row(other, "running")];
        assert_eq!(super::on_seat(&stopped, sent, fp, lists), Some(false));
    }
}
