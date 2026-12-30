//! Per-session access: the expiry clock, the T−5 m / T−1 m warnings, and the pairing watch that
//! re-points the live grant mask or closes the session.

use super::{close_rejected, link};
use punktfunk_core::quic::{AccessUpdate, GRANT_CLIPBOARD};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Remaining lifetime on the wire: saturating whole seconds, floor 1. `0` means *permanent*,
/// so a deadline due this second still advertises as expiring.
pub(super) fn remaining_secs_wire(deadline: Option<i64>, now: i64) -> u32 {
    deadline
        .map(|d| u32::try_from((d - now).max(1)).unwrap_or(u32::MAX))
        .unwrap_or(0)
}

/// Seconds before the deadline for best-effort toasts (T−5 m, T−1 m). Older clients miss them.
const ACCESS_WARN_SECS: [i64; 2] = [300, 60];

/// Thresholds already behind the deadline at `now` are spent, not fired — at admission
/// (Welcome just advertised remaining) and after an edit (`AccessUpdate` just did). A
/// threshold only fires by being crossed live.
fn spent_warnings(deadline: Option<i64>, now: i64) -> [bool; 2] {
    match deadline {
        None => [true, true],
        Some(d) => [
            d - now <= ACCESS_WARN_SECS[0],
            d - now <= ACCESS_WARN_SECS[1],
        ],
    }
}

/// Sleep until the next unfired boundary, re-derived from `deadline − now` each lap and
/// capped at 30 s so an NTP step moves the deadline within one cap interval.
fn access_sleep(deadline: Option<i64>, warned: &[bool; 2], now: i64) -> std::time::Duration {
    let Some(d) = deadline else {
        // Permanent: park; the watch/close arms wake.
        return std::time::Duration::from_secs(3600);
    };
    let mut next = d;
    for (i, w) in ACCESS_WARN_SECS.iter().enumerate() {
        if !warned[i] {
            next = next.min(d - w);
        }
    }
    std::time::Duration::from_secs((next - now).clamp(1, 30) as u64)
}

/// Whether a session's device may still play here, asked for as long as a game it left runs. The
/// answer follows what ends a live session: unpaired, its time up, or its profile removed or
/// closed to it. `governed` says the trust record let it in; any other device has none to lose.
pub(super) fn device_access(
    (np, profiles): (
        &Arc<crate::native_pairing::NativePairing>,
        &Arc<crate::profiles::Profiles>,
    ),
    fp: Option<String>,
    profile: String,
    governed: bool,
) -> crate::vdisplay::Access {
    let (np, profiles) = (Arc::clone(np), Arc::clone(profiles));
    crate::vdisplay::Access::new(move || {
        let fp = fp.as_deref();
        fp.is_none_or(|fp| !governed || np.still_admits(fp))
            && !profiles.is_gone(&profile)
            && super::lock::still_opens(&profiles, &profile, fp)
    })
}

/// Per-session access: expiry deadline + watch. Best-effort `AccessUpdate` at T−5 m / T−1 m
/// and on every grant edit; folds the live mask within one event; typed-close at deadline,
/// "expire now", unpair or a power action. Closes only this connection — the owner's stream is
/// untouched. Each close ends `life` as an operator stop first, or the connection watcher reads
/// the host's own close back as `lost` and the display lingers for a client that cannot return.
/// The close that says who is at the desk ends `life` last: its words wait for the client's
/// acknowledgement, and a session that ended would close the link under them.
///
/// A pairing edit wins over a console per-session re-point: this task rewrites both the live
/// mask and the ceiling the route clamps to.
pub(super) async fn access_lifecycle(
    conn: link::SessionLink,
    mut watch_rx: tokio::sync::watch::Receiver<crate::native_pairing::AccessState>,
    controls: crate::session_status::SessionControls,
    clip_enabled: Arc<AtomicBool>,
    access_tx: tokio::sync::mpsc::UnboundedSender<AccessUpdate>,
    device: crate::events::DeviceRef,
    life: crate::lifecycle::Lifecycle,
) {
    let operator = crate::events::SessionEndReason::StoppedByOperator;
    // The admission's access, its deadline as the per-session routes read it (0 is none).
    let mut access = crate::native_pairing::AccessState {
        grants: controls.grants.load(Ordering::Relaxed),
        deadline_unix: Some(controls.deadline_unix.load(Ordering::Relaxed)).filter(|&d| d != 0),
        revoked: false,
    };
    let mut warned = spent_warnings(access.deadline_unix, crate::clock::unix_secs());
    // `power.*` ending every session: typed close so the client does not see a transport error.
    let mut power_rx = crate::power::closing_rx();
    loop {
        // Wall clock each lap: `d − now` is recomputed, so an NTP step moves the deadline.
        let now = crate::clock::unix_secs();
        if access.run_out(now) {
            tracing::info!(
                device = %device.name,
                fingerprint = %device.fingerprint,
                "temporary access expired — closing this device's session"
            );
            crate::events::emit(crate::events::EventKind::AccessExpired { device });
            life.end(operator);
            close_rejected(&conn, punktfunk_core::reject::RejectReason::AccessExpired).await;
            return;
        }
        if let Some(d) = access.deadline_unix {
            let remaining = d - now;
            for (i, w) in ACCESS_WARN_SECS.iter().enumerate() {
                if !warned[i] && remaining <= *w {
                    warned[i] = true;
                    let _ = access_tx.send(AccessUpdate {
                        grants: controls.grants.load(Ordering::Relaxed),
                        remaining_secs: u32::try_from(remaining).unwrap_or(u32::MAX),
                    });
                }
            }
        }
        let wait = access_sleep(access.deadline_unix, &warned, crate::clock::unix_secs());
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            changed = watch_rx.changed() => {
                if changed.is_err() {
                    return; // registry gone — host shutting down
                }
                let st = *watch_rx.borrow_and_update();
                if st.revoked {
                    // Unpair is terminal: end the session, do not merely mute it.
                    tracing::info!(
                        device = %device.name,
                        fingerprint = %device.fingerprint,
                        "device unpaired — closing its live session"
                    );
                    life.end(operator);
                    close_rejected(&conn, punktfunk_core::reject::RejectReason::AccessExpired).await;
                    return;
                }
                // Live mask updates now; the datagram filter reads it on the next event, and the
                // input thread lets go of what a withdrawn grant covered within one poll.
                // Clipboard has a flag of its own: clear it, stop forwarding copies.
                controls.grants.store(st.grants, Ordering::Relaxed);
                controls.ceiling.store(st.grants, Ordering::Relaxed);
                if st.grants & GRANT_CLIPBOARD == 0 {
                    clip_enabled.store(false, Ordering::SeqCst);
                }
                access = st;
                controls
                    .deadline_unix
                    .store(st.deadline_unix.unwrap_or(0), Ordering::Relaxed);
                let now = crate::clock::unix_secs();
                warned = spent_warnings(st.deadline_unix, now);
                // Skip an "expire now" (deadline already past) so we do not advertise a phantom second.
                if !st.run_out(now) {
                    let _ = access_tx.send(AccessUpdate {
                        grants: st.grants,
                        remaining_secs: remaining_secs_wire(st.deadline_unix, now),
                    });
                }
            }
            changed = power_rx.changed() => {
                if changed.is_ok() && *power_rx.borrow_and_update() {
                    #[cfg(target_os = "linux")]
                    if let Some(words) = crate::hostsys::desk_lock::signed_in().await {
                        // No input gets through while the words are on their way.
                        controls.grants.store(0, Ordering::Relaxed);
                        let reason = punktfunk_core::reject::RejectReason::SeatUnavailable;
                        conn.refuse_said(reason.close_code(), &words).await;
                        life.end(operator);
                        return;
                    }
                    life.end(operator);
                    close_rejected(&conn, punktfunk_core::reject::RejectReason::HostPower).await;
                    return;
                }
            }
            _ = conn.closed() => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Access clock and threshold arithmetic. The session tests run the timed task itself.
    #[test]
    fn access_deadline_math() {
        let now = 1_700_000_000i64;
        // Wire: 0 = permanent; a due/past deadline still reads as expiring (floor 1).
        assert_eq!(remaining_secs_wire(None, now), 0);
        assert_eq!(remaining_secs_wire(Some(now + 90), now), 90);
        assert_eq!(remaining_secs_wire(Some(now), now), 1);
        assert_eq!(remaining_secs_wire(Some(now - 50), now), 1);

        // Thresholds already behind the deadline are spent, not fired.
        assert_eq!(spent_warnings(None, now), [true, true]);
        assert_eq!(spent_warnings(Some(now + 400), now), [false, false]);
        assert_eq!(spent_warnings(Some(now + 120), now), [true, false]);
        assert_eq!(spent_warnings(Some(now + 30), now), [true, true]);

        // Sleep toward the next unfired boundary, 1..=30 s; permanent parks long.
        assert_eq!(
            access_sleep(None, &[true, true], now),
            std::time::Duration::from_secs(3600)
        );
        // 400 s out, T−5 m unfired → 100 s away, capped at the 30 s NTP-staleness bound.
        assert_eq!(
            access_sleep(Some(now + 400), &[false, false], now),
            std::time::Duration::from_secs(30)
        );
        // 90 s out, only T−1 m left → 30 s away.
        assert_eq!(
            access_sleep(Some(now + 90), &[true, false], now),
            std::time::Duration::from_secs(30)
        );
        // 10 s out, all warned → the deadline itself.
        assert_eq!(
            access_sleep(Some(now + 10), &[true, true], now),
            std::time::Duration::from_secs(10)
        );
        // Due now → 1 s floor (never a busy-spin zero sleep).
        assert_eq!(
            access_sleep(Some(now), &[true, true], now),
            std::time::Duration::from_secs(1)
        );
    }

    /// What a device's game may outlive: nothing that would end its live session. A device no
    /// record governs has none to lose, and one whose access is only narrowed still plays.
    #[test]
    fn a_left_game_asks_for_its_devices_access() {
        use crate::native_pairing::{Access, NativePairing};
        use crate::profiles::{OsAccount, ProfileCreate, Profiles};
        let dir = crate::test_support::scratch();
        let np = NativePairing::load_with(Some(dir.join("left-game.json")), None, false).unwrap();
        let profiles = Profiles::load_with(Some(dir.join("profiles.json")), None);
        profiles.ensure_owner("box").unwrap();
        let kid: ProfileCreate =
            serde_json::from_value(serde_json::json!({"display_name": "Kid"})).unwrap();
        let kid = profiles.create(kid, OsAccount::Operator).unwrap().id;
        let (np, profiles) = (Arc::new(np), Arc::new(profiles));
        let fp = "ab".repeat(32);
        let may = |profile: &str, governed| {
            device_access((&np, &profiles), Some(fp.clone()), profile.into(), governed)
        };
        let owner = profiles.owner_id().unwrap();
        let until = |expires_unix| Access {
            grants: 0,
            expires_unix,
            until_disconnect: false,
        };
        let now = crate::clock::unix_secs();
        np.add_with_access("Guest", &fp, Some(until(None))).unwrap();
        let (left, open) = (may(&owner, true), may(&owner, false));
        assert!(left.open(), "view only, and paired");
        np.set_access(&fp, until(Some(now - 1))).unwrap();
        assert!(!left.open(), "its time is up");
        np.set_access(&fp, until(Some(now + 3600))).unwrap();
        assert!(left.open());
        np.remove(&fp).unwrap();
        assert!(!left.open() && open.open(), "unpaired");

        let (theirs, stand_in) = (may(&kid, false), may("operator", false));
        assert!(theirs.open());
        profiles.delete(&kid, false).unwrap();
        assert!(!theirs.open() && stand_in.open(), "the profile is removed");
        let locked = profiles.locks().edit(&owner, |lock, _| lock.locked = true);
        locked.unwrap();
        assert!(!open.open(), "locked to it");
    }

    /// One session's access task on a loopback link, and what a test reads back from it.
    struct Live {
        watch: tokio::sync::watch::Sender<crate::native_pairing::AccessState>,
        controls: crate::session_status::SessionControls,
        clip: Arc<AtomicBool>,
        told: tokio::sync::mpsc::UnboundedReceiver<AccessUpdate>,
        life: crate::lifecycle::Lifecycle,
        task: tokio::task::JoinHandle<()>,
        client: quinn::Connection,
    }

    /// A session admitted with full, permanent access.
    async fn live() -> Live {
        use punktfunk_core::quic::{endpoint, GRANT_ALL};
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let client = endpoint::client_insecure().unwrap();
        let (host_conn, client) = tokio::join!(
            async { server.accept().await.expect("incoming").await.unwrap() },
            async { client.connect(addr, "punktfunk").unwrap().await.unwrap() },
        );
        let conn = link::SessionLink::QuicV2(
            host_conn.clone(),
            Arc::new(link::V2Link::new(
                host_conn,
                Arc::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap()),
            )),
        );
        let (watch, watch_rx) = tokio::sync::watch::channel(crate::native_pairing::AccessState {
            grants: GRANT_ALL,
            deadline_unix: None,
            revoked: false,
        });
        let controls = crate::session_status::SessionControls::open();
        let clip = Arc::new(AtomicBool::new(true));
        let (access_tx, told) = tokio::sync::mpsc::unbounded_channel();
        let life = crate::lifecycle::Lifecycle::new();
        let device = crate::events::DeviceRef {
            name: "Deck".into(),
            fingerprint: "ab12".into(),
            plane: crate::events::Plane::Native,
        };
        let task = tokio::spawn(access_lifecycle(
            conn,
            watch_rx,
            controls.clone(),
            clip.clone(),
            access_tx,
            device,
            life.clone(),
        ));
        Live {
            watch,
            controls,
            clip,
            told,
            life,
            task,
            client,
        }
    }

    /// The task has ended the session as an operator stop, closed the link typed, and told the
    /// client nothing before the close. It ends at once: 800 ms is under the task's 1 s lap, so
    /// an end that waits for the next lap fails.
    async fn ended_typed(live: &mut Live) {
        let sent = std::time::Instant::now();
        while live.life.reason().is_none() {
            assert!(
                sent.elapsed() < std::time::Duration::from_millis(800),
                "ended late"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let hang = std::time::Duration::from_secs(5);
        tokio::time::timeout(hang, &mut live.task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            live.life.reason(),
            Some(crate::events::SessionEndReason::StoppedByOperator)
        );
        let code = match tokio::time::timeout(hang, live.client.closed())
            .await
            .unwrap()
        {
            quinn::ConnectionError::ApplicationClosed(ac) => u64::from(ac.error_code),
            other => panic!("expected an application close, got {other:?}"),
        };
        assert_eq!(
            code,
            u64::from(punktfunk_core::reject::ACCESS_EXPIRED_CLOSE_CODE)
        );
        assert!(
            live.told.try_recv().is_err(),
            "nothing told before the close"
        );
    }

    /// A grant edit stores the mask as the live mask and the ceiling, and the deadline the
    /// routes read; the clipboard stops with its bit. An unpair then ends the session.
    #[tokio::test]
    async fn an_edit_is_stored_and_an_unpair_ends_the_session() {
        use crate::native_pairing::AccessState;
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let mut live = live().await;
        let deadline = crate::clock::unix_secs() + 600;
        let edit = AccessState {
            grants: GRANT_GAMEPAD,
            deadline_unix: Some(deadline),
            revoked: false,
        };
        live.watch.send(edit).unwrap();
        let hang = std::time::Duration::from_secs(5);
        let told = tokio::time::timeout(hang, live.told.recv()).await.unwrap();
        assert_eq!(told.map(|u| u.grants), Some(GRANT_GAMEPAD));
        let c = &live.controls;
        assert_eq!(
            (
                c.grants.load(Ordering::Relaxed),
                c.ceiling.load(Ordering::Relaxed),
                c.deadline_unix.load(Ordering::Relaxed)
            ),
            (GRANT_GAMEPAD, GRANT_GAMEPAD, deadline)
        );
        assert!(!live.clip.load(Ordering::SeqCst));
        assert_eq!(live.life.reason(), None, "an edit ends nothing");
        let unpaired = AccessState {
            grants: 0,
            deadline_unix: None,
            revoked: true,
        };
        live.watch.send(unpaired).unwrap();
        ended_typed(&mut live).await;
    }

    /// A deadline edited to the current second ends the session: that second is expired.
    #[tokio::test]
    async fn a_deadline_at_this_second_ends_the_session() {
        use crate::native_pairing::AccessState;
        use punktfunk_core::quic::GRANT_ALL;
        let mut live = live().await;
        let now = crate::clock::unix_secs();
        live.watch
            .send(AccessState {
                grants: GRANT_ALL,
                deadline_unix: Some(now),
                revoked: false,
            })
            .unwrap();
        ended_typed(&mut live).await;
    }
}
