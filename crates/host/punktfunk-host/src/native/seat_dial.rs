//! A dial to a seat profile: placement, the waits for the seat and its host, and the hold
//! on a redirected device while it plays there.

use super::*;

/// A seat profile plays on its seat's host: send the client there, or say why not. A person's
/// own Linux account goes there only once the supervisor unlocked it for this device, and the
/// device's claim on it goes to [`unlock::watch_left`]. A made seat starts for a dial that
/// announced an unlock ([`start_for_dial`]) when `unlocked` (that unlock opened the profile's
/// lock) or when a wake would start it for this device ([`crate::seats::wake::may_wake`]). A
/// device that may start the seat has a silent host of it restarted ([`restart_for_dial`]). A
/// browser waits for its seat's browser plane ([`await_browser_plane`]), and a relayed one is
/// refused at a person's own Linux account. A device that came through a friend invite waits for
/// its seat's host to open a path to it ([`path_ask`]). A `pad` session starts no seat. Another
/// device's stream there ends only here at the last step, once the profile is open to this one.
/// `Some` when the session ended in a redirect, with the redirect record made once the redirect
/// left (none for a device with no fingerprint); `None` when it plays here.
pub(crate) async fn place_profile(
    conn: &link::SessionLink,
    (send, recv): (&mut link::CtlSend, &mut link::CtlReader),
    fp: Option<String>,
    first: &ClientHello,
    (resolved, unlocked): (&crate::profiles::Resolved, bool),
    host: &SessionHost,
    pad: bool,
) -> Result<Option<Option<crate::seats::sent::Sent>>> {
    use crate::seats::placement::{here, place, place_taking_over, Asker, Placement};
    if here(&resolved.os_account) {
        unlock::refuse_relayed_browser_here(conn).await?;
        return Ok(None);
    }
    let seats = unlock::seats_for(fp.as_deref());
    let asked = Arc::clone(&seats);
    let mut snap = tokio::task::spawn_blocking(move || asked.ledger())
        .await
        .context("seat ledger task")?;
    let mut seat_started = false;
    let claim = match snap.person_row(&resolved.os_account).cloned() {
        Some(row) => {
            let device = fp.as_deref().map(|fp| {
                let label = host
                    .np
                    .list()
                    .into_iter()
                    .find(|c| c.fingerprint.eq_ignore_ascii_case(fp))
                    .map(|c| c.name);
                unlock::device(fp, label.as_deref())
            });
            let (seat, claim, started) =
                unlock::unlock(conn, send, recv, first, &row, device, &seats).await?;
            seat_started = started;
            if let Some(at) = snap.seats.iter().position(|s| s.id == seat.id) {
                snap.seats[at] = seat;
            }
            Some(claim)
        }
        None => None,
    };
    let pq = conn.on_mldsa87();
    let may_start = claim.is_none()
        && !pad
        && (unlocked
            || crate::seats::wake::may_wake(
                Some(&host.np),
                &host.profiles,
                &resolved.id,
                fp.as_deref(),
            ));
    let to_open = path_ask(
        host,
        conn.is_web(),
        conn.presented_fingerprint(),
        conn.remote_address(),
    );
    let by_invite = to_open.is_some();
    // A dial with an announced unlock starts its stopped seat when that unlock opened the
    // lock, or as a wake would. So does an invited device's, which can send no wake: it reaches
    // the host on the stream's port alone.
    if may_start && (first.unlock_follows() || by_invite) {
        let (next, started) =
            start_for_dial(conn, send, &seats, snap, &resolved.os_account, pq).await?;
        snap = next;
        seat_started |= started;
    }
    let follows = first
        .features
        .has(punktfunk_core::quic::v2::registry::FEATURE_PROFILES);
    let browser = conn.is_web();
    let running = snap
        .row_of(&resolved.os_account)
        .and_then(|id| snap.seat(id))
        .filter(|(s, _)| s.runtime.state == pf_seats::RuntimeState::Running);
    // Before placement, which would send the device to a host that doesn't answer. The Windows
    // supervisor starts nothing for a seat that runs.
    if let Some((seat, _)) = running
        && may_start
        && !seat_started
        && !cfg!(windows)
    {
        seat_started = restart_for_dial(conn, send, &seats, seat).await?;
    }
    let wait = if seat_started {
        STARTED_PLANE_WAIT
    } else {
        RUNNING_PLANE_WAIT
    };
    // Before `place`, which holds the seat for the device it redirects.
    let answered = match (running, to_open) {
        (Some((seat, _)), _) if browser => await_browser_plane(conn, send, seat.clone(), wait)
            .await
            .map(|plane| (plane, None)),
        (Some((seat, _)), Some(of)) => await_path(conn, send, seat.clone(), wait, of)
            .await
            .map(|path| (None, path)),
        _ => Ok((None, None)),
    };
    let (plane, path) = match answered {
        Ok(answered) => answered,
        Err(e) => {
            if let Some(claim) = claim {
                unlock::watch_left(seats, claim, false);
            }
            return Err(e);
        }
    };
    let asked = first.take_over;
    let who = resolved.clone();
    // The row `place` redirects to, and the device it redirects.
    let row = snap.row_of(&resolved.os_account).map(str::to_owned);
    let device = fp.clone();
    let placed = tokio::task::spawn_blocking(move || {
        let second = crate::vdisplay::policy::prefs().seat_rule(fp.as_deref(), asked);
        let asker = Asker {
            fp: fp.as_deref(),
            follows_redirects: follows,
            second,
            browser,
            pq,
            by_invite,
            pad,
        };
        if second == crate::vdisplay::policy::ModeConflict::Steal {
            place_taking_over(&who, &asker, &snap, plane, path)
        } else {
            place(&who, &asker, &snap, plane, path)
        }
    })
    .await
    .context("placement task")?;
    match placed {
        Placement::Redirect(to) => {
            tracing::info!(profile = %resolved.id, seat = %to.seat_name, port = to.port,
                "redirected to the profile's seat");
            let sent = redirect(conn, send, &to).await;
            if let Some(claim) = claim {
                unlock::watch_left(seats, claim, sent.is_ok());
            }
            sent?;
            let record = device
                .zip(row)
                .map(|(fp, row)| crate::seats::sent::record(&fp, &row));
            Ok(Some(record))
        }
        Placement::Refuse(reason) => {
            if let Some(claim) = claim {
                unlock::watch_left(seats, claim, false);
            }
            use punktfunk_core::reject::RejectReason;
            let refusal = match reason {
                RejectReason::NoSeat => Refusal::NoSeat,
                RejectReason::SeatOccupied => Refusal::SeatOccupied,
                RejectReason::SeatUnavailable => Refusal::SeatUnavailable,
                // Any other reason panics a debug build. A release build sends seat unavailable.
                other => {
                    debug_assert!(false, "placement refused with {other:?}");
                    Refusal::SeatUnavailable
                }
            };
            let why = format!("seat refused: {reason}");
            return Err(refuse(conn, refusal).await.because(why));
        }
    }
}

/// What the seat's host is asked for a device that proved `proven` and dialed from `from`, when it
/// came through a friend invite. A browser never did.
pub(super) fn path_ask(
    host: &SessionHost,
    browser: bool,
    proven: Option<[u8; 32]>,
    from: std::net::SocketAddr,
) -> Option<crate::invites::knocks::PathAsk> {
    let invites = host.invites.as_deref().filter(|_| !browser)?;
    invites.path_ask(&proven?, from)
}

/// How long a browser waits for the browser plane of the seat its own dial started. The seat runs
/// once its management port is up, and the plane binds after that: at the seat host's next look at
/// the box's switch (1 s), or 5 s later when the port was still held. 15 s covers two such retries.
/// A device that came through a friend invite waits as long for its path.
const STARTED_PLANE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// The same wait on a seat this dial didn't start: 8 s covers one retry. A seat whose plane stays
/// down costs every browser this long before its refusal.
pub(super) const RUNNING_PLANE_WAIT: std::time::Duration = std::time::Duration::from_secs(8);

/// `seat`'s browser plane, asked for at once and then every 500 ms until it answers on the seat's
/// browser port, with `Pending` to the client every [`PENDING_EVERY`] meanwhile. `None` when it
/// didn't answer within `wait`, and placement refuses. Errs once the client is gone.
async fn await_browser_plane(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seat: pf_seats::Seat,
    wait: std::time::Duration,
) -> Result<Option<serde_json::Value>> {
    let plane = crate::seats::placement::browser_plane;
    await_browser_plane_with(conn, send, seat, wait, SEAT_ASK_EVERY, PENDING_EVERY, plane).await
}

/// The path `seat`'s host opens as `of` asks, waited for as a browser's plane is.
async fn await_path(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seat: pf_seats::Seat,
    wait: std::time::Duration,
    of: crate::invites::knocks::PathAsk,
) -> Result<Option<std::net::SocketAddrV4>> {
    let path = move |seat: &pf_seats::Seat| crate::seats::placement::path(seat, &of);
    await_seat_host(conn, send, seat, wait, SEAT_ASK_EVERY, PENDING_EVERY, path).await
}

/// [`await_browser_plane`] with its timings and its fetch, which a test sets.
pub(crate) async fn await_browser_plane_with<F>(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seat: pf_seats::Seat,
    wait_budget: std::time::Duration,
    poll_every: std::time::Duration,
    pending_every: std::time::Duration,
    fetch: F,
) -> Result<Option<serde_json::Value>>
where
    F: Fn(&pf_seats::Seat) -> Option<serde_json::Value> + Send + Sync + 'static,
{
    if seat.browser_port().is_none() {
        return Ok(None);
    }
    let plane = move |seat: &pf_seats::Seat| {
        fetch(seat).filter(|plane| crate::seats::placement::browser_plane_matches(plane, seat))
    };
    await_seat_host(
        conn,
        send,
        seat,
        wait_budget,
        poll_every,
        pending_every,
        plane,
    )
    .await
}

/// How often a dial asks its seat's host again for what it waits for.
const SEAT_ASK_EVERY: std::time::Duration = std::time::Duration::from_millis(500);

/// What `fetch` finds at `seat`'s host, asked at once and then every `poll_every`, with `Pending`
/// to the client every `pending_every` meanwhile. `None` when it found nothing within
/// `wait_budget`. Errs once the client is gone.
async fn await_seat_host<T, F>(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seat: pf_seats::Seat,
    wait_budget: std::time::Duration,
    poll_every: std::time::Duration,
    pending_every: std::time::Duration,
    fetch: F,
) -> Result<Option<T>>
where
    T: Send + 'static,
    F: Fn(&pf_seats::Seat) -> Option<T> + Send + Sync + 'static,
{
    let fetch = Arc::new(fetch);
    let deadline = tokio::time::Instant::now() + wait_budget;
    let mut pending = tokio::time::interval(pending_every);
    pending.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    pending.reset();
    let mut poll = tokio::time::interval(poll_every);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = conn.closed() => anyhow::bail!("client left while waiting for its seat's host"),
            _ = pending.tick() => {
                // Bounded: a peer that stops reading would hold the other arms with this one.
                let sent = punktfunk_core::quic::v2::io::send(&mut *send, &v2msg::Pending { device: None });
                if !matches!(tokio::time::timeout(pending_every, sent).await, Ok(Ok(_))) {
                    anyhow::bail!("client stopped reading while waiting for its seat's host");
                }
            }
            _ = poll.tick() => {
                let s = seat.clone();
                let fetch = Arc::clone(&fetch);
                let found = tokio::task::spawn_blocking(move || fetch(&s))
                    .await
                    .context("seat host poll task")?;
                if found.is_some() {
                    return Ok(found);
                }
                if tokio::time::Instant::now() >= deadline {
                    return Ok(None);
                }
            }
        }
    }
}

/// How long a dial waits for the seat it started. A first logon takes tens of seconds.
const SEAT_START_WAIT: std::time::Duration = std::time::Duration::from_secs(180);

/// The ledger once `account`'s made seat is up, started for this dial when it was down, with
/// `Pending` to the client every [`PENDING_EVERY`] meanwhile. A seat already up, a person's own
/// account, one that went down again and one still down after [`SEAT_START_WAIT`] come back as
/// they stand, and placement answers for them. The flag is whether this dial had to wait for the
/// seat. `pq` is whether the dial is on ML-DSA-87.
async fn start_for_dial(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seats: &Arc<dyn crate::seats::hosts::Seats>,
    snap: crate::seats::Snapshot,
    account: &crate::profiles::OsAccount,
    pq: bool,
) -> Result<(crate::seats::Snapshot, bool)> {
    let Some(id) = snap.row_of(account).map(str::to_string) else {
        return Ok((snap, false));
    };
    let mut moved = false;
    match snap.seat(&id) {
        Some((s, _)) if !s.kind.starts_on_proof() && !start_settled(Some(s), pq, &mut moved) => {}
        _ => return Ok((snap, false)),
    }
    tracing::info!(seat = %id, "starting the seat for a dial");
    crate::seats::wake::start_seat(&id);
    let deadline = tokio::time::Instant::now() + SEAT_START_WAIT;
    let mut pending = tokio::time::interval(PENDING_EVERY);
    let mut poll = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = conn.closed() => anyhow::bail!("client left while its seat started"),
            _ = pending.tick() => {
                // Bounded: a peer that stops reading would hold the other arms with this one.
                let sent = punktfunk_core::quic::v2::io::send(&mut *send, &v2msg::Pending { device: None });
                if !matches!(tokio::time::timeout(PENDING_EVERY, sent).await, Ok(Ok(_))) {
                    anyhow::bail!("client stopped reading while its seat started");
                }
            }
            _ = poll.tick() => {
                let asked = Arc::clone(seats);
                let now = tokio::task::spawn_blocking(move || asked.ledger())
                    .await
                    .context("seat ledger task")?;
                let settled = start_settled(now.seat(&id).map(|(s, _)| s), pq, &mut moved);
                if settled || tokio::time::Instant::now() >= deadline {
                    return Ok((now, true));
                }
            }
        }
    }
}

/// How long a dial waits for the first answer of a host that was just restarted, which listens by
/// then and answers within a second. A host that answers the supervisor and never the door costs
/// each dial this long before it is placed, inside the 15 s a client gives a connect.
const RESTARTED_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Has `seat`'s host restarted for this dial when it doesn't answer `/status`
/// ([`crate::seats::wake::restart_silent`]), with `Pending` to the client at once and every
/// [`PENDING_EVERY`] until the next host answers. `false` when the host answers: nothing is asked
/// of the supervisor and nothing sent. A host that didn't restart refuses the dial.
async fn restart_for_dial(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seats: &Arc<dyn crate::seats::hosts::Seats>,
    seat: &pf_seats::Seat,
) -> Result<bool> {
    let of = seat.clone();
    let there = tokio::task::spawn_blocking(move || crate::seats::occupants(&of))
        .await
        .context("seat host check task")?;
    if there.is_some() {
        return Ok(false);
    }
    tracing::info!(seat = %seat.id, "restarting a silent seat host for a dial");
    let (asked, of) = (Arc::clone(seats), seat.clone());
    let mut restart = tokio::task::spawn_blocking(move || {
        crate::seats::wake::restart_silent(asked.as_ref(), &of)
    });
    let mut pending = tokio::time::interval(PENDING_EVERY);
    let restarted = loop {
        tokio::select! {
            done = &mut restart => break done.context("seat restart task")?,
            _ = conn.closed() => anyhow::bail!("client left while its seat's host restarted"),
            _ = pending.tick() => {
                // Bounded: a peer that stops reading would hold the other arms with this one.
                let sent = punktfunk_core::quic::v2::io::send(&mut *send, &v2msg::Pending { device: None });
                if !matches!(tokio::time::timeout(PENDING_EVERY, sent).await, Ok(Ok(_))) {
                    anyhow::bail!("client stopped reading while its seat's host restarted");
                }
            }
        }
    };
    if let Err(error) = restarted {
        let why = format!("the seat's silent host did not restart: {}", error.message);
        return Err(refuse(conn, Refusal::SeatUnavailable).await.because(why));
    }
    let (seat, answers) = (seat.clone(), crate::seats::occupants);
    let (wait, ask, tell) = (RESTARTED_WAIT, SEAT_ASK_EVERY, PENDING_EVERY);
    await_seat_host(conn, send, seat, wait, ask, tell, answers).await?;
    Ok(true)
}

/// Whether a dial stops waiting on `seat`: up with the pin of its host this dial is sent with
/// (the ML-DSA-87 one for a `pq` dial), gone, or down again once `moved` saw it starting. A
/// seat host mints its ML-DSA-87 certificate after its P-256 one.
pub(super) fn start_settled(seat: Option<&pf_seats::Seat>, pq: bool, moved: &mut bool) -> bool {
    use pf_seats::RuntimeState::{Failed, Running, Starting, Stopped};
    let Some(seat) = seat else {
        return true;
    };
    let pin = match pq {
        true => &seat.pq_fingerprint,
        false => &seat.fingerprint,
    };
    match seat.runtime.state {
        Running if pin.is_some() => true,
        Starting | Running => {
            *moved = true;
            false
        }
        Failed | Stopped => *moved,
        _ => false,
    }
}

/// How often a redirected guest's seat is asked whether it still plays there.
pub(super) const SEAT_POLL: std::time::Duration = std::time::Duration::from_secs(5);

/// How long a redirected guest has to show up on its seat: it dials, then the seat brings the
/// picture up before it lists the session.
pub(super) const SEAT_LANDING: std::time::Duration = std::time::Duration::from_secs(120);

/// How long the seats may stay silent before they no longer hold a guest: a seat host that
/// hangs is not serving anyone.
pub(super) const SEAT_SILENCE: std::time::Duration = std::time::Duration::from_secs(60);

/// The longest the door holds a redirected device, whatever its seat says: 24 hours, the cap a
/// person's presence on their own account has. The player on a seat controls what it lists.
pub(super) const SEAT_HOLD_CAP: std::time::Duration =
    std::time::Duration::from_secs(pf_seats::unlock::CAP_SECS.unsigned_abs());

/// Resumes the hold of each redirect record, as the records stood before this host restarted,
/// timed from the record. A "this session" guest the startup sweep kept holds
/// its grant's count again. Spawns tasks, so it runs inside the runtime.
pub(crate) fn hold_guests_kept_at_start(np: &Arc<NativePairing>) {
    let kept: std::collections::HashMap<String, bool> = np
        .take_kept_at_start()
        .into_iter()
        .map(|(fp, landed)| (fp.to_ascii_lowercase(), landed))
        .collect();
    for (fp, sent) in crate::seats::sent::all() {
        let landed = kept.get(&fp).copied();
        let count = landed.map(|_| np.session_started(&fp));
        hold_while_on_seat(count, fp, sent, landed.unwrap_or(false));
    }
}

/// A redirected device plays on its seat after the redirect ended the door's own session. Holds
/// `session`, the session count of a "this session" grant or of an invited device, or a place on
/// a locked profile's list, while the device plays on the seat `sent` names, so either outlasts
/// the play and not the redirect. Only that seat is asked, never past [`SEAT_HOLD_CAP`] from
/// `sent`'s start, and the redirect record ends with the hold. The grace after is the usual one.
/// `landed` is true for a device already seen there.
pub(super) fn hold_while_on_seat(
    session: impl Send + 'static,
    fp: String,
    sent: crate::seats::sent::Sent,
    mut landed: bool,
) {
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let mut heard = started;
        loop {
            tokio::time::sleep(SEAT_POLL).await;
            let (seat, who) = (sent.seat.clone(), fp.clone());
            let asked = tokio::task::spawn_blocking(move || crate::seats::plays_on(&seat, &who));
            let here = tokio::time::timeout(SEAT_SILENCE, asked)
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
            if let Some(here) = here {
                heard = std::time::Instant::now();
                landed |= here;
            }
            let held = crate::clock::unix_secs().saturating_sub(sent.since_unix);
            let held = std::time::Duration::from_secs(u64::try_from(held).unwrap_or(0));
            if hold_over(here, landed, started.elapsed(), heard.elapsed(), held) {
                break;
            }
        }
        crate::seats::sent::forget(&fp, &sent);
        drop(session);
    });
}

/// A redirected device's hold ends once it is off its seat after playing there, or never came,
/// or its seat has said nothing for [`SEAT_SILENCE`], and [`SEAT_HOLD_CAP`] after it began
/// whatever the seat says. `here` is `None` when the seat can't say.
pub(super) fn hold_over(
    here: Option<bool>,
    landed: bool,
    waited: std::time::Duration,
    silent: std::time::Duration,
    held: std::time::Duration,
) -> bool {
    held >= SEAT_HOLD_CAP
        || match here {
            Some(here) => !here && (landed || waited > SEAT_LANDING),
            None => silent > SEAT_SILENCE,
        }
}
