//! A device dials a profile whose seat runs and whose host doesn't answer the box.

use super::*;
use crate::native::unlock::fake::{self, refused, Fake};
use crate::native_pairing::Access;
use crate::seats::placement::plane_fake;
use pf_seats::ipc::{ApiError, Command, CommandResult};
use punktfunk_core::quic::{GRANT_GAMEPAD, GRANT_LAUNCH};
use punktfunk_core::reject::RejectReason::SeatUnavailable;
use serde_json::json;
use std::sync::atomic::AtomicBool;

/// What a supervisor's `Start` does to the seat's host. Either takes a moment.
#[derive(Clone, Copy)]
enum Start {
    /// The next host answers shortly after the supervisor does.
    Restarts,
    /// The old one stays, and the supervisor says so.
    Fails,
    /// The supervisor refuses, and the old one answers again by then.
    FailsAndAnswers,
}

/// A box on `port` with the kid's profile on a running seat of its own, and one paired device.
struct Rig {
    port: u16,
    seat: String,
    np: Arc<NativePairing>,
    profiles: Arc<crate::profiles::Profiles>,
    identity: (String, String),
    sup: Arc<Fake>,
    /// What the seat's host was told besides `/status`.
    told: Arc<std::sync::Mutex<Vec<String>>>,
    _armed: (fake::Armed, plane_fake::ArmedPlane),
}

/// The box whose seat's host `answers`, or is silent until a [`Start`]. The device holds
/// `grants`.
fn rig(port: u16, answers: bool, start: Start, grants: u32) -> Rig {
    rig_on(
        pf_seats::model::RowKind::made(),
        port,
        answers,
        start,
        grants,
    )
}

/// [`rig`] with the kid's seat a row of `kind`.
fn rig_on(
    kind: pf_seats::model::RowKind,
    port: u16,
    answers: bool,
    start: Start,
    grants: u32,
) -> Rig {
    let dir = crate::test_support::scratch();
    let seat_id = format!("{port:032x}");
    let mut seat = fake::person(&seat_id, port + 1000);
    seat.kind = kind;
    let answers = Arc::new(AtomicBool::new(answers));
    let told = Arc::new(std::sync::Mutex::new(Vec::new()));
    let host = {
        let (answers, told) = (answers.clone(), told.clone());
        plane_fake::arm_host(&seat_id, move |call| {
            if call.method != "GET" {
                told.lock().unwrap().push(call.target.clone());
            }
            let there = answers.load(Ordering::SeqCst);
            there.then(|| json!({"sessions": [], "controllers": []}))
        })
    };
    let row = seat.clone();
    let sup = Fake::new(vec![seat], move |command| {
        if matches!(command, Command::Unlock { .. }) {
            let (seat, started) = (row.clone(), false);
            return Ok(CommandResult::Unlocked { seat, started });
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        if !matches!(start, Start::Restarts) {
            answers.store(matches!(start, Start::FailsAndAnswers), Ordering::SeqCst);
            return Err(refused("start_timeout", "the seat's host did not end"));
        }
        let answers = answers.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            answers.store(true, Ordering::SeqCst);
        });
        Ok(CommandResult::Started { seat: row.clone() })
    });
    let sup = Arc::new(sup);
    let file = json!({"version": 1, "profiles": [
        {"id": OWNER_PROFILE, "display_name": "Enrico", "os_account": {"kind": "operator"}},
        {"id": KID_PROFILE, "display_name": "Kid", "os_account": {"kind": "seat", "seat": seat_id}},
    ]});
    std::fs::write(dir.join("profiles.json"), file.to_string()).unwrap();
    let profiles = crate::profiles::Profiles::load_with(Some(dir.join("profiles.json")), None);
    let np = NativePairing::load_with(Some(dir.join("punktfunk1-paired.json")), None, false);
    let np = Arc::new(np.unwrap());
    let identity = endpoint::generate_identity_mldsa87().unwrap();
    let fp = hex::encode(endpoint::fingerprint_of_pem(&identity.0).unwrap());
    let access = Access {
        grants,
        expires_unix: None,
        until_disconnect: false,
    };
    np.add_with_access("Kid's tablet", &fp, Some(access))
        .unwrap();
    let armed = (fake::arm(&fp, sup.clone()), host);
    Rig {
        port,
        seat: seat_id,
        np,
        profiles: Arc::new(profiles),
        identity,
        sup,
        told,
        _armed: armed,
    }
}

const MAY_START: u32 = GRANT_GAMEPAD | GRANT_LAUNCH;

impl Rig {
    /// The device dials the kid's profile once for each of `sends`: the `Pending`s it heard each
    /// time, and how the box answered.
    fn dial(&self, sends: Vec<Sends>) -> Vec<(usize, Heard)> {
        let (np, profiles) = (self.np.clone(), self.profiles.clone());
        let host = spawn_profile_host(self.port, sends.len() as u32, np, profiles);
        let host = up(self.port, host);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let identity = (self.identity.0.as_str(), self.identity.1.as_str());
        let dials = sends.into_iter().map(|sends| {
            let profile = (KID_PROFILE, None);
            rt.block_on(dial_person(
                self.port,
                identity,
                profile,
                offers(true),
                sends,
            ))
        });
        let heard = dials.collect();
        host.join().unwrap().unwrap();
        heard
    }

    fn starts(&self) -> usize {
        let asked = self.sup.asked();
        let of_seat = |c: &&Command| matches!(c, Command::Start { id } if id.as_str() == self.seat);
        let starts = asked.iter().filter(of_seat).count();
        assert_eq!(starts, asked.len(), "nothing else is asked: {asked:?}");
        starts
    }
}

/// A silent host is restarted before the device is placed: it hears `Pending`, then goes to the
/// seat as usual. The next dial finds a host that answers, so nothing is asked and nothing
/// waited for.
#[test]
fn a_dial_restarts_a_silent_seat_host_then_lands_there() {
    let rig = rig(20120, false, Start::Restarts, MAY_START);
    let heard = rig.dial(vec![Sends::Nothing, Sends::Nothing]);
    assert_eq!(heard, [(1, kid_seat(20120)), (0, kid_seat(20120))]);
    assert_eq!(rig.starts(), 1);
}

/// A device that asks to take the profile over finds the restarted seat empty: nobody's session
/// is ended.
#[test]
fn a_take_over_of_a_silent_seat_host_restarts_it_first() {
    let rig = rig(20121, false, Start::Restarts, MAY_START);
    let heard = rig.dial(vec![Sends::TakingOver(Box::new(Sends::Nothing))]);
    assert_eq!(heard, [(1, kid_seat(20121))]);
    assert_eq!(rig.starts(), 1);
    assert_eq!(*rig.told.lock().unwrap(), Vec::<String>::new());
}

/// A seat host that answers is never restarted, whoever dials and however often.
#[test]
fn a_seat_host_that_answers_is_never_restarted() {
    let rig = rig(20122, true, Start::Restarts, MAY_START);
    let sends = vec![
        Sends::Nothing,
        Sends::TakingOver(Box::new(Sends::Nothing)),
        Sends::Nothing,
    ];
    for heard in rig.dial(sends) {
        assert_eq!(heard, (0, kid_seat(20122)));
    }
    assert_eq!(rig.starts(), 0);
}

/// A device that may not start the seat has nothing asked of the supervisor. It is placed as
/// before.
#[test]
fn a_device_that_may_not_start_the_seat_restarts_nothing() {
    let rig = rig(20123, false, Start::Restarts, GRANT_GAMEPAD);
    let heard = rig.dial(vec![Sends::Nothing]);
    assert_eq!(heard, [(0, kid_seat(20123))]);
    assert_eq!(rig.starts(), 0);
}

/// A controller-only session starts no seat, so it restarts no host either.
#[test]
fn a_pad_session_restarts_nothing() {
    use punktfunk_core::quic::v2::{hello::PadHello, io as v2io, msg};
    let rig = rig(20126, false, Start::Restarts, MAY_START);
    let host = spawn_profile_host(rig.port, 1, rig.np.clone(), rig.profiles.clone());
    let host = up(rig.port, host);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let identity = (rig.identity.0.as_str(), rig.identity.1.as_str());
        let (_conn, mut send, mut recv, _media) = raw_dial(rig.port, identity).await;
        let hello = PadHello(plain_hello(Some(KID_PROFILE), offers(false)));
        v2io::send(&mut send, &hello).await.unwrap();
        let (ty, _) = recv.read_frame().await.unwrap();
        assert_eq!(ty, msg::Redirect::TYPE);
    });
    drop(rt);
    host.join().unwrap().unwrap();
    assert_eq!(rig.starts(), 0);
}

/// A person's own account opens on the supervisor's word alone, which refuses it a plain start:
/// the box asks only for the unlock.
#[test]
fn a_person_s_own_account_gets_no_start_from_the_box() {
    let kind = pf_seats::model::RowKind::linux_person(1500);
    let rig = rig_on(kind, 20127, false, Start::Restarts, MAY_START);
    let heard = rig.dial(vec![Sends::Nothing]);
    // The device may be told to wait while the supervisor unlocks.
    let [(_, landed)] = heard.as_slice() else {
        panic!("{heard:?}");
    };
    assert_eq!(*landed, kid_seat(20127));
    let asked = rig.sup.asked();
    let start = |c: &Command| matches!(c, Command::Start { .. });
    assert!(!asked.is_empty() && !asked.iter().any(start), "{asked:?}");
}

/// A host the supervisor could not restart refuses the dial: no device is sent to it.
#[test]
fn a_silent_seat_host_that_stays_refuses_the_dial() {
    let rig = rig(20124, false, Start::Fails, MAY_START);
    let heard = rig.dial(vec![Sends::Nothing]);
    let [(1, Heard::Closed(SeatUnavailable, ..))] = heard.as_slice() else {
        panic!("{heard:?}");
    };
    assert_eq!(rig.starts(), 1);
}

/// A host that was only slow is dialed as usual, whatever the supervisor said.
#[test]
fn a_seat_host_that_answers_again_is_dialed_after_a_failed_start() {
    let rig = rig(20128, false, Start::FailsAndAnswers, MAY_START);
    let heard = rig.dial(vec![Sends::Nothing]);
    assert_eq!(heard, [(1, kid_seat(20128))]);
    assert_eq!(rig.starts(), 1);
}

/// Dials to one seat take turns at its restart. The second finds the next host answering and asks
/// nothing.
#[test]
fn two_dials_at_once_restart_a_silent_seat_host_once() {
    let rig = rig(20125, false, Start::Restarts, MAY_START);
    let seat = rig.sup.seats[0].clone();
    let restart =
        || -> Result<(), ApiError> { crate::seats::wake::restart_silent(rig.sup.as_ref(), &seat) };
    std::thread::scope(|scope| {
        let both = [scope.spawn(restart), scope.spawn(restart)];
        for one in both {
            one.join().unwrap().unwrap();
        }
    });
    assert_eq!(rig.starts(), 1);
}
