//! The door's events and the seats': one bus for the console. The seats' hosts stream, so
//! their sessions, games, library and plugin changes happen there; the door pairs and places,
//! so knocks, grants and power happen here. Each side's events reach the other's bus: the
//! seats' into the door's, for the console; the door's into the owner's host, whose hooks run
//! in the owner's session. The two kind sets are disjoint, so nothing comes back around.
//!
//! A seat's `game.*` also reaches the host with the plugins: the owner's on Linux, the box host
//! itself on Windows, which tails its seats' games, downloads and library changes alone. A held
//! launch is released on the seat once those plugins are done, and a title a launch waits for is
//! downloaded by them ([`super::install`]). An event that already names a seat is one a
//! host relayed and is never taken back. A seat's own titles go to the library's writer when its
//! tail starts and on each `library.changed` it sends ([`publish_own_titles`]).
//!
//! The door lists the box's copy of the owner's library, which the supervisor writes on a tick.
//! The owner's `library.changed` goes out once that copy has the change ([`sync_library`]),
//! so a client that re-reads on the event reads the change. The door adds a seat-less one of its
//! own whenever the copy moves ([`announce_copy`]): that one reaches paired devices.

use crate::events::{EventKind, HostEvent};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Event kinds the door hands to the owner's host: what happens on the door alone.
const RELAYED: &[&str] = &[
    "pairing.*",
    "access.*",
    "invite.*",
    "host.*",
    "action.*",
    "update.*",
];

/// Whether `kind` is the door's own, handed to the owner's host. A `packaged` install updates
/// through the owner's host (`mgmt::update`), so there `update.*` is the owner's row's.
fn relayed(kind: &str, packaged: bool) -> bool {
    !(packaged && crate::events::kind_matches("update.*", kind))
        && RELAYED
            .iter()
            .any(|pattern| crate::events::kind_matches(pattern, kind))
}

/// Whether the owner's host applies this box's updates: an install the root helper updates.
fn packaged() -> bool {
    crate::update::helper_kind(crate::update::detect::detect().0)
}

/// How often the door looks for a running seat it has no tail on.
const TICK: Duration = Duration::from_secs(3);

/// Tails every running seat's events into this host's bus, for the host's lifetime. `kinds` is
/// the stream's `&kinds=` filter, empty for all of them. Windows asks the service only while
/// seats are on. On Linux each tick also announces a moved library copy ([`announce_copy`]).
pub(crate) fn fan_in(kinds: &'static str) {
    std::thread::Builder::new()
        .name("seat-events".into())
        .spawn(move || {
            let cursors: Arc<Mutex<HashMap<String, u64>>> = Arc::default();
            let mut tails: HashMap<String, std::thread::JoinHandle<()>> = HashMap::new();
            loop {
                tails.retain(|_, tail| !tail.is_finished());
                if cfg!(target_os = "linux") {
                    announce_copy();
                }
                if cfg!(windows) && !super::enabled() {
                    std::thread::sleep(TICK);
                    continue;
                }
                // The ledger alone: asking each seat host would poll them all every tick.
                let ledger = super::ledger();
                for seat in &ledger.seats {
                    let id = seat.id.as_str().to_string();
                    if seat.runtime.state != pf_seats::RuntimeState::Running {
                        // All it says from its next start is new. A launch held there waits on
                        // this tail, which can connect ticks after the client does.
                        let mut cursors = cursors.lock().unwrap_or_else(|e| e.into_inner());
                        cursors.insert(id, 0);
                        continue;
                    }
                    if tails.contains_key(&id) {
                        continue;
                    }
                    let Some(profile) = profile_of(seat) else {
                        continue;
                    };
                    let seat = seat.clone();
                    let cursors = Arc::clone(&cursors);
                    let tail = std::thread::Builder::new()
                        .name(format!("seat-events-{id}"))
                        .spawn(move || tail(&seat, profile, &cursors, kinds));
                    if let Ok(tail) = tail {
                        tails.insert(id, tail);
                    }
                }
                std::thread::sleep(TICK);
            }
        })
        .ok();
}

/// The profile whose host `seat` runs: its own, or the owner's for the owner's row.
fn profile_of(seat: &pf_seats::Seat) -> Option<String> {
    super::profile_on(
        seat,
        &crate::profiles::Profiles::load_with(None, None).list(),
    )
}

/// Reads `seat`'s events from where this host last saw them, into this host's bus as
/// `profile`'s, until the connection ends. The next tick starts it over. A seat's games also
/// go to [`hand_on`], in order, on a thread of their own. Once the seat answers, and on each of
/// its library changes, its own titles go to the library's writer; when the owner's host comes
/// up, every running seat's do.
fn tail(
    seat: &pf_seats::Seat,
    profile: String,
    cursors: &Mutex<HashMap<String, u64>>,
    kinds: &str,
) {
    let id = seat.id.as_str().to_string();
    // A seat already running when this host came up: only what happens from now on, never a
    // replay.
    let since = cursors
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .copied()
        .unwrap_or(u64::MAX);
    let Some(body) = super::tail(seat, &format!("events?since={since}{kinds}")) else {
        return;
    };
    if seat.kind.is_owner() {
        // Off this tail: a seat that never answers must not hold the owner's events.
        std::thread::spawn(publish_every_seat_s_own_titles);
    } else {
        publish_own_titles(seat, &profile);
    }
    let games = (!seat.kind.is_owner())
        .then(|| games_of(seat.clone()))
        .flatten();
    for frame in punktfunk_core::sse::frames(std::io::BufReader::new(body)) {
        if frame.event == "dropped" || frame.event == "live" {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<HostEvent>(&frame.data) else {
            continue;
        };
        cursors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), ev.seq);
        if publishes(&ev, seat.kind.is_owner()) {
            publish_own_titles(seat, &profile);
        }
        let what = take(&ev, seat.kind.is_owner(), packaged());
        if let (Take::Install, EventKind::DownloadsChanged { app, .. }) = (what, &ev.kind) {
            super::install::follow(seat.clone(), app.clone());
            continue;
        }
        // The Windows box's bus carries its seats' games alone.
        if what == Take::Skip || (cfg!(windows) && what == Take::Emit) {
            continue;
        }
        if cfg!(target_os = "linux") && levels(&ev, seat.kind.is_owner()) {
            sync_library();
            announce_copy();
        }
        let ev = crate::events::bus().emit_from(ev.kind, Some(profile.clone()));
        if let (Take::HandOn, Some(games)) = (what, &games)
            && games.try_send(ev).is_err()
        {
            tracing::debug!(seat = %seat.name, "seat's game event not handed on: queue full");
        }
    }
}

/// What a host does with one event off a seat's stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Take {
    Skip,
    Emit,
    /// Emit, and hand it to the host with the plugins.
    HandOn,
    /// A launch on the seat waits for this title: the host with the plugins downloads it.
    Install,
}

/// One that names a seat already was relayed there, and the door's own kinds start here: both
/// skipped. An update is taken from the owner's row alone. A game goes on to the plugins, and so
/// does the title a seat wants.
fn take(ev: &HostEvent, from_owner: bool, packaged: bool) -> Take {
    let kind = ev.kind.name();
    let update = crate::events::kind_matches("update.*", kind);
    let wanted = matches!(&ev.kind, EventKind::DownloadsChanged { state, .. }
        if state == crate::library::downloads::WANTED);
    if ev.seat.is_some() || relayed(kind, packaged) || (update && !from_owner) {
        Take::Skip
    } else if wanted {
        match from_owner {
            true => Take::Skip,
            false => Take::Install,
        }
    } else if crate::events::kind_matches("game.*", kind) {
        Take::HandOn
    } else {
        Take::Emit
    }
}

/// Whether `ev` off a seat's stream changes what that seat lists of its own: its own library
/// change, never one relayed there, and never the owner's row, which writes the box's.
fn publishes(ev: &HostEvent, from_owner: bool) -> bool {
    !from_owner && ev.seat.is_none() && matches!(ev.kind, EventKind::LibraryChanged { .. })
}

/// Whether `ev` off a seat's stream changes the library the door lists: the owner's row's own
/// change, which writes the library the box copies.
fn levels(ev: &HostEvent, from_owner: bool) -> bool {
    from_owner && ev.seat.is_none() && matches!(ev.kind, EventKind::LibraryChanged { .. })
}

/// Has the supervisor copy the owner's library to the box now. One that doesn't answer in time
/// copies it on its next tick, and the change goes out ahead of it.
pub(super) fn sync_library() {
    if let Err(error) = super::call(pf_seats::ipc::Command::SyncLibrary) {
        tracing::debug!(code = ?error.code, error = %error.message, "box library not synced ahead of its change");
    }
}

/// The stamp of the box's library copy the door last looked at.
static ANNOUNCED: Mutex<Option<crate::library::Stamps>> = Mutex::new(None);

/// A seat-less `library.changed` once the box's copy moved. The supervisor also rewrites it on
/// a tick of its own, with no event, and a device hears of the door's library from these alone.
fn announce_copy() {
    let now = crate::library::copy_stamp(&pf_paths::seat::library_dir());
    if moved(&ANNOUNCED, now) {
        crate::events::emit(EventKind::LibraryChanged {
            source: "box".into(),
        });
    }
}

/// Whether `now` differs from the stamp `last` holds, which then holds `now`. The first stamp
/// moves nothing: a list fetched before this host started is another bus's.
fn moved(last: &Mutex<Option<crate::library::Stamps>>, now: crate::library::Stamps) -> bool {
    let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
    let moved = last.as_ref().is_some_and(|was| *was != now);
    *last = Some(now);
    moved
}

/// What `seat`'s host lists of its own, to the library's writer as `profile`'s: this host on
/// Windows, else the owner's host while it runs. A seat or a writer that doesn't answer leaves
/// the stored titles as they were; the writer logs an answer it refuses.
fn publish_own_titles(seat: &pf_seats::Seat, profile: &str) {
    use super::hosts::{Answer, Forwarded};
    let asked = super::forward(seat, Forwarded::get("library/own".into()));
    let Some(body) = asked.and_then(Answer::ok_body) else {
        tracing::debug!(seat = %seat.name, "seat's own titles not fetched");
        return;
    };
    if cfg!(windows) {
        let stored = crate::library::checked_own_titles(profile, &body)
            .map(|titles| crate::library::store_own_titles(profile, titles));
        if let Ok(Err(error)) = stored {
            tracing::warn!(seat = %seat.name, error = %format!("{error:#}"), "seat's own titles not stored");
        }
        return;
    }
    let ledger = super::ledger();
    let Ok(Some(owner)) = ledger.owner() else {
        return;
    };
    if owner.runtime.state != pf_seats::RuntimeState::Running {
        tracing::debug!(seat = %seat.name, "seat's own titles wait for the owner's host");
        return;
    }
    let call = Forwarded {
        method: "PUT".into(),
        target: format!("library/own?as={profile}"),
        content_type: Some("application/json".into()),
        body,
        device: None,
        person: None,
        local: false,
        stream: false,
        start: false,
    };
    if !matches!(super::forward(owner, call), Some(Answer::Reply(204, ..))) {
        tracing::debug!(seat = %seat.name, "seat's own titles not stored by the owner's host");
    }
}

/// Every running seat's own titles, as [`publish_own_titles`]: the owner's host just came up.
fn publish_every_seat_s_own_titles() {
    let ledger = super::ledger();
    let running = ledger
        .seats
        .iter()
        .filter(|s| !s.kind.is_owner() && s.runtime.state == pf_seats::RuntimeState::Running);
    for seat in running {
        if let Some(profile) = profile_of(seat) {
            publish_own_titles(seat, &profile);
        }
    }
}

/// How many of a seat's game events wait for [`hand_on`]. One launch is a handful; past this a
/// seat is flooding, and the rest are dropped.
const GAMES_QUEUE: usize = 32;

/// The thread that hands `seat`'s games on, in order. It ends with the sender.
fn games_of(seat: pf_seats::Seat) -> Option<std::sync::mpsc::SyncSender<HostEvent>> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<HostEvent>(GAMES_QUEUE);
    std::thread::Builder::new()
        .name(format!("seat-games-{}", seat.id.as_str()))
        .spawn(move || {
            for ev in rx {
                hand_on(&seat, &ev);
            }
        })
        .ok()?;
    Some(tx)
}

/// One of `seat`'s games to the host with the plugins: this one on Windows, which only runs a
/// held launch's plugins, else the owner's. A held launch is then released on the seat, whatever
/// the plugins answered; when nothing answers, the seat's own deadline ends the wait.
fn hand_on(seat: &pf_seats::Seat, ev: &HostEvent) {
    let hold = match &ev.kind {
        EventKind::GameLaunching { hold, .. } => hold.as_deref().filter(|t| is_token(t)),
        _ => None,
    };
    if cfg!(windows) {
        if hold.is_some() {
            crate::holds::plugins(ev);
        }
    } else {
        to_owner(ev, hold.is_some());
    }
    let Some(token) = hold else {
        return;
    };
    use super::hosts::{Answer, Forwarded};
    let call = Forwarded {
        method: "POST".into(),
        target: format!("game/holds/{token}/release"),
        content_type: None,
        body: Vec::new(),
        device: None,
        person: None,
        local: false,
        stream: false,
        start: false,
    };
    match super::forward(seat, call) {
        Some(Answer::Reply(204, ..)) => {}
        Some(Answer::Reply(404, ..)) => {
            tracing::debug!(seat = %seat.name, "seat's launch hold already gone");
        }
        Some(Answer::Reply(status, ..)) => {
            tracing::warn!(seat = %seat.name, status, "seat did not release its launch hold");
        }
        _ => {
            tracing::debug!(seat = %seat.name, "seat's launch hold not released");
        }
    }
}

/// A hold token as a seat host makes it: hex, short enough for a path segment.
fn is_token(token: &str) -> bool {
    (1..=128).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A seat's game to the owner's host, when it runs. `held` waits out its plugins' hold.
fn to_owner(ev: &HostEvent, held: bool) {
    let ledger = super::ledger();
    let Ok(Some(owner)) = ledger.owner() else {
        return;
    };
    if owner.runtime.state != pf_seats::RuntimeState::Running {
        return;
    }
    let timeout = if held {
        crate::holds::RELAYED_HOLD
    } else {
        super::PROXY_TIMEOUT
    };
    if !post_relay(owner, &serde_json::json!({ "event": ev }), timeout) {
        tracing::debug!(
            kind = ev.kind.name(),
            "seat's game not relayed to the owner's host"
        );
    }
}

/// `body` to the owner's host's `POST /events/relay`, answered within `timeout`. `false` when it
/// wasn't.
fn post_relay(owner: &pf_seats::Seat, body: &serde_json::Value, timeout: Duration) -> bool {
    let Ok(body) = serde_json::to_vec(body) else {
        return false;
    };
    let call = super::hosts::Forwarded {
        method: "POST".into(),
        target: "events/relay".into(),
        content_type: Some("application/json".into()),
        body,
        device: None,
        person: None,
        local: false,
        stream: false,
        start: false,
    };
    super::forward_within(owner, call, timeout).is_some()
}

/// Tells the owner's host every [`TICK`] how many devices wait at this door's friend invites, and
/// once more when none does. The owner's status icon asks that host alone. A stopped one isn't
/// started for it: its icon is gone too.
pub(crate) async fn tell_owner_who_waits(invites: Arc<crate::invites::Invites>) {
    let mut told = 0;
    loop {
        tokio::time::sleep(TICK).await;
        let count = invites.asking_count();
        if count == 0 && told == 0 {
            continue;
        }
        let sent = tokio::task::spawn_blocking(move || {
            let ledger = super::ledger();
            let owner = ledger.owner().ok().flatten();
            let running = owner.filter(|o| o.runtime.state == pf_seats::RuntimeState::Running);
            let body = serde_json::json!({ "invite_knocks": count });
            running.is_some_and(|owner| post_relay(owner, &body, super::PROXY_TIMEOUT))
        });
        if !sent.await.unwrap_or(false) {
            tracing::debug!(count, "waiting devices not told to the owner's host");
        }
        told = count;
    }
}

/// How long a knock waits for the owner's host to come up before its hooks are skipped.
const WAKE_WAIT: Duration = Duration::from_secs(120);

/// Knocks relayed at once, each on a blocking thread for up to [`WAKE_WAIT`]. Past them, and
/// while one for the same fingerprint is relayed, a knock's hooks are skipped.
const KNOCKS: usize = 8;

/// The fingerprints whose knock is being relayed.
static KNOCKING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// A knock's place among [`KNOCKS`], given back when its relay ends.
struct Knock {
    set: &'static Mutex<BTreeSet<String>>,
    fingerprint: String,
}

impl Drop for Knock {
    fn drop(&mut self) {
        let mut set = self.set.lock().unwrap_or_else(|e| e.into_inner());
        set.remove(&self.fingerprint);
    }
}

/// A place in `set` for `fingerprint`'s knock: none while [`KNOCKS`] hold one, or while one
/// for that fingerprint does.
fn knock(set: &'static Mutex<BTreeSet<String>>, fingerprint: &str) -> Option<Knock> {
    let mut held = set.lock().unwrap_or_else(|e| e.into_inner());
    if held.len() >= KNOCKS || !held.insert(fingerprint.to_owned()) {
        return None;
    }
    Some(Knock {
        set,
        fingerprint: fingerprint.to_owned(),
    })
}

/// Hands each of this door's own events to the owner's host, for the owner's hooks. A knock
/// (`pairing.pending`) wakes a stopped owner's session and waits for its host, and for a
/// supervisor that isn't answering, when it gets a place ([`knock`]); any other event a stopped
/// or silent host misses.
pub(crate) async fn relay_to_owner() {
    let mut rx = crate::events::bus().subscribe_live();
    loop {
        let ev = match rx.recv().await {
            Ok(ev) => ev,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        };
        if ev.seat.is_some() || !relayed(ev.kind.name(), packaged()) {
            continue;
        }
        let place = match &ev.kind {
            EventKind::PairingPending { device } => match knock(&KNOCKING, &device.fingerprint) {
                Some(place) => Some(place),
                None => {
                    let fingerprint = &device.fingerprint;
                    tracing::debug!(%fingerprint, "knock not relayed while others wait");
                    continue;
                }
            },
            _ => None,
        };
        let wakes = place.is_some();
        tokio::task::spawn_blocking(move || {
            let _place = place;
            let deadline = std::time::Instant::now() + WAKE_WAIT;
            let mut asked = false;
            loop {
                let ledger = super::ledger();
                let waiting = wakes && std::time::Instant::now() < deadline;
                let owner = match ledger.owner() {
                    Ok(Some(owner)) => owner,
                    Err(_) if waiting => {
                        std::thread::sleep(Duration::from_secs(5));
                        continue;
                    }
                    _ => return,
                };
                if owner.runtime.state == pf_seats::RuntimeState::Running {
                    let body = serde_json::json!({ "event": ev });
                    if !post_relay(owner, &body, super::PROXY_TIMEOUT) {
                        tracing::debug!(
                            kind = ev.kind.name(),
                            "event not relayed to the owner's host"
                        );
                    }
                    return;
                }
                if !waiting {
                    return;
                }
                if !asked {
                    asked = true;
                    let started = super::call(pf_seats::ipc::Command::Start {
                        id: owner.id.clone(),
                    });
                    if let Err(error) = started {
                        tracing::warn!(code = ?error.code, "owner's session did not start for a knock: {}", error.message);
                        return;
                    }
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy the supervisor wrote alone moves the stamp once; the next look at the same copy,
    /// after a confirmed sync or on the following tick, moves nothing.
    #[test]
    fn a_rewritten_library_copy_is_announced_once() {
        let dir = crate::test_support::scratch();
        let write = |name: &str, body: &str| {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        write("library.json", "[]");
        let last = Mutex::new(None);
        let look = || moved(&last, crate::library::copy_stamp(&dir));
        assert!(!look(), "the first look records");
        assert!(!look(), "nothing written");
        write("library.json", "[{\"id\":\"custom:a\"}]");
        assert!(look(), "the supervisor's copy");
        assert!(!look(), "the same copy, looked at again");
        write("profiles.json", "{}");
        assert!(!look(), "not a library file");
        write("library-metadata/steam.json", "{}");
        assert!(look(), "the metadata folder is the library's");
        write(pf_paths::seat::PLAY_STATS, "{}");
        write(
            "seat-stats/0123456789abcdef0123456789abcdef/library-stats.json",
            "{}",
        );
        assert!(!look(), "play stats move once a minute");
    }

    /// What the door originates goes to the owner; what a seat originates comes to the door.
    /// A kind in both would come back around for good.
    #[test]
    fn the_two_kind_sets_are_disjoint() {
        for kind in [
            "pairing.pending",
            "access.granted",
            "invite.knock",
            "host.started",
            "update.applied",
        ] {
            assert!(relayed(kind, false), "{kind}");
        }
        for kind in [
            "session.started",
            "stream.started",
            "game.exited",
            "library.changed",
            "plugins.changed",
            "settings.changed",
            "display.created",
        ] {
            assert!(!relayed(kind, false), "{kind}");
        }
    }

    /// A packaged install updates through the owner's host, so the door takes the owner's row's
    /// `update.*` and keeps its own. A Deck build updates on the door, and the reverse holds.
    #[test]
    fn a_packaged_box_takes_its_updates_from_the_owner_s_row() {
        let applied: HostEvent = serde_json::from_value(serde_json::json!({"seq": 1, "ts_ms": 1,
            "schema": 1, "kind": "update.applied", "from": "0.46.0", "to": "0.47.0"}))
        .unwrap();
        assert_eq!(take(&applied, true, true), Take::Emit);
        assert_eq!(take(&applied, false, true), Take::Skip, "another seat's");
        assert!(!relayed("update.applied", true));
        assert!(relayed("pairing.pending", true));
        assert_eq!(take(&applied, true, false), Take::Skip, "a Deck build");
        assert!(relayed("update.applied", false));
    }

    /// Only a seat's own ask makes the box download a title, and it is no news on this bus. A
    /// person's own account runs plugins of its own: their downloads are.
    #[test]
    fn a_title_a_seat_wants_is_downloaded_by_the_box() {
        let ev = |state: &str, seat: Option<&str>| {
            let mut ev: HostEvent =
                serde_json::from_value(serde_json::json!({"seq": 1, "ts_ms": 1,
                "schema": 1, "kind": "downloads.changed", "app": "epic:quail", "title": "Quail",
                "state": state}))
                .unwrap();
            ev.seat = seat.map(str::to_string);
            ev
        };
        assert_eq!(take(&ev("wanted", None), false, true), Take::Install);
        assert_eq!(take(&ev("wanted", Some("kid")), false, true), Take::Skip);
        assert_eq!(take(&ev("wanted", None), true, true), Take::Skip);
        assert_eq!(take(&ev("downloading", None), false, true), Take::Emit);
    }

    /// A seat's games go on to the plugins; anything already tagged with a seat came from a
    /// relay and goes nowhere, so the owner's host's copy never comes back to the door.
    #[test]
    fn only_a_seat_s_own_games_are_handed_on() {
        let ev = |kind: serde_json::Value, seat: Option<&str>| {
            let mut ev: HostEvent = serde_json::from_value(kind).unwrap();
            ev.seat = seat.map(str::to_string);
            ev
        };
        let game = |kind: &str| {
            serde_json::json!({"seq": 1, "ts_ms": 1, "schema": 1, "kind": kind,
                "game": {"title": "Dota 2", "client": "deck", "plane": "native"},
                "reason": "exited", "hold": "ab12"})
        };
        let library = serde_json::json!({"seq": 1, "ts_ms": 1, "schema": 1,
            "kind": "library.changed", "source": "manual"});
        let knock = serde_json::json!({"seq": 1, "ts_ms": 1, "schema": 1,
            "kind": "pairing.pending",
            "device": {"name": "Deck", "fingerprint": "ab", "plane": "native"}});
        let take = |ev: &HostEvent| super::take(ev, false, false);
        assert_eq!(take(&ev(game("game.launching"), None)), Take::HandOn);
        assert_eq!(take(&ev(game("game.exited"), None)), Take::HandOn);
        assert_eq!(take(&ev(library.clone(), None)), Take::Emit);
        assert_eq!(take(&ev(knock, None)), Take::Skip);
        assert_eq!(take(&ev(game("game.exited"), Some("9a3f"))), Take::Skip);
        assert_eq!(take(&ev(library, Some("9a3f"))), Take::Skip);
    }

    /// A seat's own library change sends its own titles to the writer; a relayed one, another
    /// kind and anything off the owner's row, which writes the box's library, send nothing.
    #[test]
    fn only_a_seat_s_own_library_change_publishes_its_titles() {
        let ev = |kind: serde_json::Value, seat: Option<&str>| {
            let mut ev: HostEvent = serde_json::from_value(kind).unwrap();
            ev.seat = seat.map(str::to_string);
            ev
        };
        let library = serde_json::json!({"seq": 1, "ts_ms": 1, "schema": 1,
            "kind": "library.changed", "source": "manual"});
        let host = serde_json::json!({"seq": 1, "ts_ms": 1, "schema": 1,
            "kind": "host.started", "version": "0.47.0", "gamestream": false});
        assert!(publishes(&ev(library.clone(), None), false));
        assert!(
            !publishes(&ev(library.clone(), None), true),
            "the owner's row"
        );
        assert!(!publishes(&ev(library, Some("9a3f")), false), "relayed");
        assert!(!publishes(&ev(host, None), false));
    }

    /// The owner's own library change waits for the box's copy; a seat's own, a relayed one and
    /// any other kind change nothing the door lists.
    #[test]
    fn only_the_owner_s_library_change_levels_the_box_s_copy() {
        let ev = |kind: serde_json::Value, seat: Option<&str>| {
            let mut ev: HostEvent = serde_json::from_value(kind).unwrap();
            ev.seat = seat.map(str::to_string);
            ev
        };
        let library = serde_json::json!({"seq": 1, "ts_ms": 1, "schema": 1,
            "kind": "library.changed", "source": "manual"});
        let host = serde_json::json!({"seq": 1, "ts_ms": 1, "schema": 1,
            "kind": "host.started", "version": "0.47.0", "gamestream": false});
        assert!(levels(&ev(library.clone(), None), true));
        assert!(!levels(&ev(library.clone(), None), false), "a seat's own");
        assert!(!levels(&ev(library, Some("9a3f")), true), "relayed");
        assert!(!levels(&ev(host, None), true));
    }

    /// Eight knocks are relayed at once, one per fingerprint; the rest are dropped until a
    /// relay ends.
    #[test]
    fn knocks_past_the_cap_or_a_fingerprint_s_second_are_dropped() {
        static SET: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
        let mut held: Vec<Knock> = (0..KNOCKS)
            .map(|n| knock(&SET, &format!("fp{n}")).expect("a place"))
            .collect();
        assert!(knock(&SET, "fp-new").is_none(), "past the cap");
        drop(held.pop());
        assert!(knock(&SET, "fp0").is_none(), "its fingerprint's is relayed");
        let freed = knock(&SET, "fp-new");
        assert!(freed.is_some(), "a place given back");
        drop((held, freed));
        assert!(SET.lock().unwrap().is_empty());
    }

    #[test]
    fn a_hold_token_is_hex_for_one_path_segment() {
        assert!(is_token(&crate::mgmt_token::random_token()));
        for bad in ["", "../status", "ab/cd", "ab?x=1", &"a".repeat(129)] {
            assert!(!is_token(bad), "{bad}");
        }
    }
}
