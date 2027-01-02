//! What a device hears between its admission and its seat: the refusals of admission, the
//! profile, its lock, a person's unlock and placement, and what ends a session there.

use super::*;
use crate::native::unlock::fake::{self, Fake};
use crate::seats::hosts::{Answer, Forwarded, Seats, Target};
use crate::seats::placement::plane_fake;
use crate::seats::Snapshot;
use pf_seats::ipc::{ApiError, Command, CommandResult};
use punktfunk_core::quic::v2::features::FeatureSet;
use punktfunk_core::quic::v2::registry::FEATURE_UNLOCK_FOLLOWS;
use punktfunk_core::quic::v2::{io as v2io, msg};
use punktfunk_core::reject::RejectReason::{self, *};
use serde_json::{json, Value};

const OTHER_SEAT: &str = "0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e";

/// A box with one paired device and the profiles a test names.
struct Rig {
    port: u16,
    dir: std::path::PathBuf,
    np: Arc<NativePairing>,
    profiles: Arc<crate::profiles::Profiles>,
    identity: (String, String),
    fp: String,
}

/// A box on `port` listing `profiles`, its lock file `locks`, `null` for none.
fn rig(port: u16, profiles: Vec<Value>, locks: Value) -> Rig {
    let dir = crate::test_support::scratch();
    let file = json!({"version": 1, "profiles": profiles});
    std::fs::write(dir.join("profiles.json"), file.to_string()).unwrap();
    if !locks.is_null() {
        let path = dir.join(pf_seats::profile_locks::FILE);
        std::fs::write(path, locks.to_string()).unwrap();
    }
    let np = NativePairing::load_with(Some(dir.join("punktfunk1-paired.json")), None, false);
    let np = Arc::new(np.unwrap());
    let identity = endpoint::generate_identity_mldsa87().unwrap();
    let fp = hex::encode(endpoint::fingerprint_of_pem(&identity.0).unwrap());
    np.add_with_access("Kid's tablet", &fp, None).unwrap();
    let profiles = crate::profiles::Profiles::load_with(Some(dir.join("profiles.json")), None);
    Rig {
        port,
        dir,
        np,
        profiles: Arc::new(profiles),
        identity,
        fp,
    }
}

impl Rig {
    fn host(&self, sessions: u32) -> std::thread::JoinHandle<Result<()>> {
        let (np, profiles) = (self.np.clone(), self.profiles.clone());
        let host = spawn_profile_host(self.port, sessions, np, profiles);
        up(self.port, host)
    }

    fn identity(&self) -> (&str, &str) {
        (&self.identity.0, &self.identity.1)
    }

    /// Each dial in turn, against a host that serves exactly these.
    fn dials(&self, dials: Vec<Dial<'_>>) -> Vec<Heard> {
        let host = self.host(dials.len() as u32);
        let rt = runtime();
        let heard = dials.into_iter().map(|(profile, features, sends)| {
            let asked = (profile, None);
            rt.block_on(dial_person(
                self.port,
                self.identity(),
                asked,
                features,
                sends,
            ))
            .1
        });
        let heard = heard.collect();
        host.join().unwrap().unwrap();
        heard
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn owner() -> Value {
    json!({"id": OWNER_PROFILE, "display_name": "Enrico", "os_account": {"kind": "operator"}})
}

fn kid(seat: &str) -> Value {
    json!({"id": KID_PROFILE, "display_name": "Kid",
        "os_account": {"kind": "seat", "seat": seat}})
}

/// A made seat, running, on the port `rig_port + 1000`.
fn made(id: &str, rig_port: u16) -> pf_seats::Seat {
    let mut seat = fake::person(id, rig_port + 1000);
    seat.kind = pf_seats::model::RowKind::made();
    seat
}

/// A seat host that answers and lists nobody.
fn empty_host(id: &str) -> plane_fake::ArmedPlane {
    plane_fake::arm_host(id, |_| Some(json!({"sessions": [], "controllers": []})))
}

fn supervisor(seats: Vec<pf_seats::Seat>) -> Arc<Fake> {
    Arc::new(Fake::new(seats, |_| Ok(CommandResult::Left)))
}

/// A refusal in the words of its reason alone.
fn plain(reason: RejectReason) -> Heard {
    Heard::Closed(reason, reason.to_string(), None)
}

fn worded(reason: RejectReason, id: &str, sentence: &str) -> Heard {
    Heard::Closed(reason, sentence.into(), Some(id.into()))
}

/// The host's close: its code, its sentence and the id of the `Refused` frame before it.
async fn ended(conn: &quinn::Connection) -> (u32, String, Option<String>) {
    let closed = tokio::time::timeout(HANG, conn.closed()).await;
    let quinn::ConnectionError::ApplicationClosed(ac) = closed.expect("the host closes") else {
        panic!("the host closes the connection itself");
    };
    let code = u32::try_from(u64::from(ac.error_code)).unwrap();
    let id = refusal_frame(conn).await.map(|frame| frame.reason_id);
    (code, String::from_utf8(ac.reason.to_vec()).unwrap(), id)
}

/// What [`ended`] reads for a refusal in the words of its reason alone.
fn ended_by(reason: RejectReason) -> (u32, String, Option<String>) {
    (reason.close_code(), reason.to_string(), None)
}

fn pin_lock(devices: Vec<Value>) -> Value {
    let pin = serde_json::to_value(pf_seats::profile_locks::PinHash::new("2468").unwrap()).unwrap();
    json!({"version": 1, "profiles": {KID_PROFILE: {"locked": true, "pin": pin, "devices": devices}}})
}

/// A seat host plays its own seat's profile alone; any other is unknown to the device.
#[test]
fn a_seat_host_calls_another_seats_profile_unknown() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dials = vec![(SHARER_PROFILE, offers(true), Sends::Nothing)];
    let (heard, _) = dial_host(21200, true, |_| Value::Null, dials);
    assert_eq!(heard, [plain(ProfileUnknown)]);
}

/// A take-turns profile whose account is not on the console is unavailable, not played under
/// the account that is.
#[test]
fn a_take_turns_profile_off_the_console_is_unavailable() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let turns = json!({"id": KID_PROFILE, "display_name": "Kid", "os_account":
        {"kind": "windows", "account_name": "pf-nobody", "credential": {"source": "none"}}});
    let rig = rig(21201, vec![owner(), turns], Value::Null);
    let heard = rig.dials(vec![(KID_PROFILE, offers(true), Sends::Nothing)]);
    assert_eq!(heard, [plain(SeatUnavailable)]);
}

/// A door streams nothing itself: with no owner row, the owner's profile has nowhere to play.
#[cfg(target_os = "linux")]
#[test]
fn a_door_with_no_owner_row_refuses_the_owners_profile() {
    use crate::test_support::in_scratch_child_with;
    const TEST: &str = "a_door_with_no_owner_row_refuses_the_owners_profile";
    if !in_scratch_child_with(module_path!(), TEST, &[]) {
        return;
    }
    pf_paths::seat::resolve(true);
    let rig = rig(21202, vec![owner()], Value::Null);
    let _armed = fake::arm(&rig.fp, supervisor(Vec::new()));
    let heard = rig.dials(vec![(OWNER_PROFILE, offers(true), Sends::Nothing)]);
    assert_eq!(heard, [plain(SeatUnavailable)]);
}

/// A supervisor with seats turned off.
struct SeatsOff(pf_seats::Seat);

impl Seats for SeatsOff {
    fn snapshot(&self) -> Arc<Snapshot> {
        Arc::new(self.ledger())
    }
    fn call(&self, _: &Target, _: Forwarded, _: &crate::seats::Turn) -> Answer {
        Answer::Down
    }
    fn ledger(&self) -> Snapshot {
        Snapshot {
            seats: vec![self.0.clone()],
            ..Snapshot::default()
        }
    }
    fn ask(&self, _: Command) -> Result<CommandResult, ApiError> {
        Ok(CommandResult::Left)
    }
    fn sent_to(&self, _: &str) -> Vec<crate::seats::sent::Sent> {
        Vec::new()
    }
}

/// With seats off no profile is sent to a seat, whatever the ledger still lists.
#[test]
fn a_seat_profile_is_unavailable_while_seats_are_off() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let seat_id = "21".repeat(16);
    let rig = rig(21203, vec![owner(), kid(&seat_id)], Value::Null);
    let _host = empty_host(&seat_id);
    let _armed = fake::arm(&rig.fp, Arc::new(SeatsOff(made(&seat_id, rig.port))));
    let heard = rig.dials(vec![(KID_PROFILE, offers(true), Sends::Nothing)]);
    assert_eq!(heard, [plain(SeatUnavailable)]);
}

/// A device that can't follow a redirect reaches no seat.
#[test]
fn a_device_that_follows_no_redirect_gets_no_seat_profile() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let seat_id = "22".repeat(16);
    let rig = rig(21204, vec![owner(), kid(&seat_id)], Value::Null);
    let _host = empty_host(&seat_id);
    let _armed = fake::arm(&rig.fp, supervisor(vec![made(&seat_id, rig.port)]));
    let heard = rig.dials(vec![(KID_PROFILE, FeatureSet::default(), Sends::Nothing)]);
    assert_eq!(heard, [plain(NoSeat)]);
}

/// A profile whose seat the ledger doesn't list is unavailable.
#[test]
fn a_profile_whose_seat_is_not_listed_is_unavailable() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let seat_id = "23".repeat(16);
    let rig = rig(21205, vec![owner(), kid(&seat_id)], Value::Null);
    let _armed = fake::arm(&rig.fp, supervisor(vec![made(OTHER_SEAT, rig.port)]));
    let heard = rig.dials(vec![(KID_PROFILE, offers(true), Sends::Nothing)]);
    assert_eq!(heard, [plain(SeatUnavailable)]);
}

/// A take-over the seat's host never took leaves the seat occupied, even once that host lists
/// nobody.
#[test]
fn a_take_over_the_seat_host_does_not_take_is_refused() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let seat_id = "24".repeat(16);
    let rig = rig(21206, vec![owner(), kid(&seat_id)], Value::Null);
    let asked = Arc::new(AtomicU32::new(0));
    let stops = asked.clone();
    let _host = plane_fake::arm_host(&seat_id, move |call| {
        if call.method == "DELETE" {
            stops.fetch_add(1, Ordering::SeqCst);
            return None;
        }
        let mut streams = vec![json!({"client": "aabbccddeeff", "client_name": "TV"})];
        streams.retain(|_| stops.load(Ordering::SeqCst) == 0);
        Some(json!({"sessions": streams, "controllers": []}))
    });
    let _armed = fake::arm(&rig.fp, supervisor(vec![made(&seat_id, rig.port)]));
    let sends = Sends::TakingOver(Box::new(Sends::Nothing));
    let heard = rig.dials(vec![(KID_PROFILE, offers(true), sends)]);
    assert_eq!(heard, [plain(SeatOccupied)]);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

/// An unlock the hello announced that arrives as something else, or not at all, is unreadable.
#[test]
fn an_announced_pin_that_does_not_arrive_is_unreadable() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let announced = offers(true).with(FEATURE_UNLOCK_FOLLOWS);
    let dials = vec![
        (KID_PROFILE, offers(true), Sends::Garbled),
        (KID_PROFILE, announced, Sends::Nothing),
    ];
    let (heard, _) = dial_host(21207, false, |_| pin_lock(Vec::new()), dials);
    let unreadable = || {
        worded(
            ProfileLocked,
            "close_lock_pin_unreadable",
            "Couldn't read the PIN this device sent. Try again.",
        )
    };
    assert_eq!(heard, [unreadable(), unreadable()]);
}

/// A PIN removed while the device was sending it opens nothing: the device is back at the
/// prompt with no sentence.
#[test]
fn a_pin_removed_while_it_is_sent_shows_the_prompt_again() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let seat_id = "25".repeat(16);
    let rig = rig(21208, vec![owner(), kid(&seat_id)], pin_lock(Vec::new()));
    let host = rig.host(1);
    let heard = runtime().block_on(async {
        let (conn, mut send, _recv, _media) = raw_dial(rig.port, rig.identity()).await;
        let announced = offers(true).with(FEATURE_UNLOCK_FOLLOWS);
        let hello = plain_hello(Some(KID_PROFILE), announced);
        v2io::send(&mut send, &hello).await.unwrap();
        // The host says nothing before it reads the unlock, so give it time to look at the lock.
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let removed = rig.profiles.locks().edit(KID_PROFILE, |lock, _| {
            lock.pin = None;
        });
        removed.unwrap();
        let unlock = password("2468", false, None).encode();
        v2io::write_frame(&mut send, &unlock).await.unwrap();
        ended(&conn).await
    });
    host.join().unwrap().unwrap();
    assert_eq!(heard, (ProfileLocked.close_code(), String::new(), None));
}

/// A right PIN on a profile whose list is full adds no device.
#[test]
fn a_right_pin_on_a_full_list_is_refused() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let full = (0..pf_seats::unlock::MAX_DEVICES as u8)
        .map(|n| listed(&format!("{n:02x}").repeat(32)))
        .collect();
    let sends = Sends::Unlock(password("2468", true, None));
    let dials = vec![(KID_PROFILE, offers(true), sends)];
    let (heard, _) = dial_host(21209, false, |_| pin_lock(full), dials);
    let full = worded(
        ProfileLocked,
        "close_lock_full",
        "This profile has all the devices it can take. Ask the host's owner to sign one out.",
    );
    assert_eq!(heard, [full]);
}

/// A lock file that can't be written lets no device in.
#[test]
fn a_pin_that_cannot_be_saved_is_refused() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let seat_id = "26".repeat(16);
    let rig = rig(21210, vec![owner(), kid(&seat_id)], pin_lock(Vec::new()));
    let file = rig.dir.join(pf_seats::profile_locks::FILE);
    // A directory where the file was: the host holds the lock it read and can't replace it.
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let sends = Sends::Unlock(password("2468", true, None));
    let heard = rig.dials(vec![(KID_PROFILE, offers(true), sends)]);
    let unsaved = worded(
        SeatUnavailable,
        "close_lock_not_saved",
        "Couldn't sign this device in to this profile. Try again in a moment.",
    );
    assert_eq!(heard, [unsaved]);
}

/// A client with no password prompt whose unlock doesn't arrive is told to update, and the
/// supervisor is asked nothing.
#[test]
fn an_app_with_no_prompt_and_a_broken_unlock_is_told_to_update() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let person = json!({"id": PERSON, "display_name": "Jane", "os_account":
        {"kind": "seat", "seat": PERSON_SEAT}});
    let rig = rig(21211, vec![owner(), person], Value::Null);
    let sup = supervisor(person_ledger());
    let _armed = fake::arm(&rig.fp, sup.clone());
    let heard = rig.dials(vec![(PERSON, offers(false), Sends::Garbled)]);
    let update = worded(
        SeatUnavailable,
        "close_unlock_update_app",
        "This profile needs its account password, and this version of Punktfunk can't send it. Update Punktfunk on this device.",
    );
    assert_eq!(heard, [update]);
    assert_eq!(sup.asked(), []);
}

/// A dial starts a stopped made seat only when it announced an unlock and is no pad session.
#[test]
fn only_an_announced_stream_dial_starts_a_stopped_seat() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let seat_id = "27".repeat(16);
    let rig = rig(21212, vec![owner(), kid(&seat_id)], Value::Null);
    let mut stopped = made(&seat_id, rig.port);
    stopped.fingerprint = None;
    stopped.runtime.state = pf_seats::RuntimeState::Stopped;
    let _armed = fake::arm(&rig.fp, supervisor(vec![stopped]));
    let host = rig.host(3);
    let rt = runtime();
    let announced = || offers(true).with(FEATURE_UNLOCK_FOLLOWS);
    let stream = |features| {
        let asked = (KID_PROFILE, None);
        let dial = dial_until_held(rig.port, rig.identity(), asked, features, Sends::Nothing);
        rt.block_on(async { tokio::time::timeout(HANG, dial).await })
            .expect("the host answers")
    };
    assert_eq!(
        stream(offers(true)),
        (0, plain(SeatUnavailable)),
        "unannounced"
    );
    let pad = rt.block_on(async {
        let (conn, mut send, mut recv, _media) = raw_dial(rig.port, rig.identity()).await;
        let hello = PadHello(plain_hello(Some(KID_PROFILE), announced()));
        v2io::send(&mut send, &hello).await.unwrap();
        let mut frames = Vec::new();
        while let Ok((ty, _)) = recv.read_frame().await {
            frames.push(ty);
            if ty == msg::Pending::TYPE {
                break;
            }
        }
        assert!(frames.is_empty(), "a pad session is not told to wait");
        ended(&conn).await
    });
    assert_eq!(pad, ended_by(SeatUnavailable), "a pad session");
    assert_eq!(stream(announced()), (1, Heard::Held), "announced");
    rt.block_on(async { tokio::time::sleep(std::time::Duration::from_millis(200)).await });
    host.join().unwrap().unwrap();
}

/// When placement itself fails, the unlock's claim is dropped and the supervisor is never told
/// the device left.
#[test]
fn a_failed_placement_sends_no_left() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let seat_id = "28".repeat(16);
    let rig = rig(21213, vec![owner(), kid(&seat_id)], Value::Null);
    let seat = fake::person(&seat_id, rig.port + 1000);
    let row = seat.clone();
    let sup = Arc::new(Fake::new(vec![seat], move |command| {
        Ok(match command {
            Command::Unlock { .. } => CommandResult::Unlocked {
                seat: row.clone(),
                started: false,
            },
            _ => CommandResult::Left,
        })
    }));
    let _armed = fake::arm(&rig.fp, sup.clone());
    let looked = AtomicU32::new(0);
    let _host = plane_fake::arm_host(&seat_id, move |_| {
        assert!(
            looked.fetch_add(1, Ordering::SeqCst) > 0,
            "placement fails here"
        );
        Some(json!({"sessions": [], "controllers": []}))
    });
    // A second connect keeps the host, and any watch it spawned, alive through the wait.
    let host = rig.host(2);
    let rt = runtime();
    let code = rt.block_on(async {
        let (conn, mut send, _recv, _media) = raw_dial(rig.port, rig.identity()).await;
        let hello = plain_hello(Some(KID_PROFILE), offers(true));
        v2io::send(&mut send, &hello).await.unwrap();
        let (code, ..) = ended(&conn).await;
        // Longer than two looks of a seat watch, which would send one.
        tokio::time::sleep(crate::native::SEAT_POLL * 2 + std::time::Duration::from_secs(2)).await;
        let (conn, mut send, _recv, _media) = raw_dial(rig.port, rig.identity()).await;
        let hello = plain_hello(Some(&"0".repeat(32)), offers(true));
        v2io::send(&mut send, &hello).await.unwrap();
        ended(&conn).await;
        code
    });
    assert_eq!(code, punktfunk_core::reject::SETUP_FAILED_CLOSE_CODE);
    let asked = sup.asked();
    assert!(matches!(asked[..], [Command::Unlock { .. }]), "{asked:?}");
    host.join().unwrap().unwrap();
}

/// A profile locked while the handshake runs ends the connect with the signed-out sentence.
#[test]
fn a_lock_set_during_the_handshake_ends_it() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let rig = rig(21214, vec![owner()], Value::Null);
    let host = rig.host(1);
    let heard = runtime().block_on(async {
        let (conn, mut send, mut recv, _media) = raw_dial(rig.port, rig.identity()).await;
        let hello = plain_hello(None, Default::default());
        v2io::send(&mut send, &hello).await.unwrap();
        let (ty, _) = recv.read_frame().await.expect("the host's answer");
        assert_eq!(ty, ServerHello::TYPE);
        let locked = rig.profiles.locks().edit(OWNER_PROFILE, |lock, _| {
            lock.locked = true;
        });
        locked.unwrap();
        ended(&conn).await
    });
    host.join().unwrap().unwrap();
    assert_eq!(
        heard,
        (
            SeatUnavailable.close_code(),
            "This device was signed out of this profile.".into(),
            Some("close_lock_signed_out".into())
        )
    );
}

/// A session ends once the profile it plays as is removed.
#[test]
fn removing_a_profile_ends_its_session() {
    use crate::test_support::in_scratch_child_with;
    const TEST: &str = "removing_a_profile_ends_its_session";
    if !in_scratch_child_with(module_path!(), TEST, &[]) {
        return;
    }
    let guest = json!({"id": SHARER_PROFILE, "display_name": "Guest",
        "os_account": {"kind": "operator"}});
    let dir = crate::test_support::scratch();
    let mut rig = rig(21215, vec![owner()], Value::Null);
    let file = json!({"version": 1, "default_profile_id": SHARER_PROFILE,
        "profiles": [owner(), guest]});
    std::fs::write(dir.join("profiles.json"), file.to_string()).unwrap();
    let profiles = crate::profiles::Profiles::load_with(Some(dir.join("profiles.json")), None);
    rig.profiles = Arc::new(profiles);
    let host = rig.host(1);
    let heard = runtime().block_on(async {
        let (conn, _send, _recv, _welcome, _media) = raw_session(rig.port, rig.identity()).await;
        rig.profiles.delete(SHARER_PROFILE, false).expect("removed");
        ended(&conn).await
    });
    host.join().unwrap().unwrap();
    assert_eq!(
        heard,
        (
            SeatUnavailable.close_code(),
            "Your profile was removed by the host's owner.".into(),
            Some("close_profile_removed".into())
        )
    );
}

/// A host that powers down ends each session with the power close.
#[test]
fn a_host_powering_down_ends_a_session_as_such() {
    use crate::test_support::in_scratch_child_with;
    const TEST: &str = "a_host_powering_down_ends_a_session_as_such";
    // The flag is process-wide, so the host runs in a process of its own.
    if !in_scratch_child_with(module_path!(), TEST, &[]) {
        return;
    }
    let rig = rig(21216, vec![owner()], Value::Null);
    let host = rig.host(1);
    let heard = runtime().block_on(async {
        let (conn, _send, _recv, _welcome, _media) = raw_session(rig.port, rig.identity()).await;
        let told = async {
            loop {
                // Again until the session's access task listens.
                crate::power::set_closing(true);
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        };
        tokio::select! {
            heard = ended(&conn) => heard,
            () = told => unreachable!(),
        }
    });
    host.join().unwrap().unwrap();
    assert_eq!(heard, ended_by(HostPower));
}

/// A pad session at a person's desk, with the profile it names.
#[cfg(target_os = "linux")]
async fn pad_at_desk(
    port: u16,
    identity: &(String, String),
    profile: Option<&str>,
) -> (u32, String, Option<String>) {
    let (conn, mut send, _recv, _media) = raw_dial(port, (&identity.0, &identity.1)).await;
    let hello = PadHello(plain_hello(profile, Default::default()));
    v2io::send(&mut send, &hello).await.expect("PadHello");
    ended(&conn).await
}

/// A pad session's desk check comes before its admission: a device that admission would refuse
/// hears the desk first, and admission's refusal only once the desk lets it by.
#[cfg(target_os = "linux")]
#[test]
fn a_pad_session_hears_the_desk_before_admission() {
    const TEST: &str = "admit::a_pad_session_hears_the_desk_before_admission";
    const PORT: u16 = 21217;
    let Some((folder, identity, _)) = desk_host(TEST, PORT) else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dial = || rt.block_on(pad_at_desk(PORT, &identity, Some("ffffffffffff")));
    set_login(&folder, OPEN);
    let (code, _, id) = dial();
    assert_eq!((u64::from(code), id.unwrap_or_default()), at_desk());
    set_login(&folder, LOCKED);
    assert_eq!(dial(), ended_by(ProfileUnknown));
}

/// Access that runs out after the pairing gate let the device in is closed as expired.
#[cfg(target_os = "linux")]
#[test]
fn access_that_runs_out_after_the_gate_closes_as_expired() {
    const TEST: &str = "admit::access_that_runs_out_after_the_gate_closes_as_expired";
    const PORT: u16 = 21218;
    let Some((folder, identity, np)) = desk_host(TEST, PORT) else {
        return;
    };
    // A slow logind holds the pad session between the gate and admission.
    let loginctl = folder.join("loginctl");
    let script = std::fs::read_to_string(&loginctl).unwrap();
    let slow = script.replacen("|| exit 1\n", "|| exit 1\nsleep 4\n", 1);
    assert_ne!(slow, script);
    std::fs::write(&loginctl, slow).unwrap();
    set_login(&folder, LOCKED);
    let fp = hex::encode(endpoint::fingerprint_of_pem(&identity.0).unwrap());
    let until = crate::native_pairing::Access {
        grants: GRANT_ALL,
        expires_unix: Some(crate::clock::unix_secs() + 3),
        until_disconnect: false,
    };
    np.set_access(&fp, until).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let heard = rt.block_on(pad_at_desk(PORT, &identity, None));
    assert_eq!(heard, ended_by(AccessExpired));
}

/// A handshake that fails after the desk's lock screen was lifted puts the lock back.
#[cfg(target_os = "linux")]
#[test]
fn a_failed_handshake_puts_the_desk_lock_back() {
    const TEST: &str = "admit::a_failed_handshake_puts_the_desk_lock_back";
    const PORT: u16 = 21219;
    let Some((folder, identity, _)) = desk_host(TEST, PORT) else {
        return;
    };
    set_login(&folder, LOCKED);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let code = rt.block_on(async {
        let device = (identity.0.as_str(), identity.1.as_str());
        let (conn, mut send, mut recv, _media) = raw_dial(PORT, device).await;
        let hello = plain_hello(None, Default::default());
        v2io::send(&mut send, &hello).await.unwrap();
        let (ty, _) = recv.read_frame().await.expect("the host's answer");
        assert_eq!(ty, ServerHello::TYPE);
        v2io::send(&mut send, &ClockProbe { t1_ns: 1 })
            .await
            .unwrap();
        ended(&conn).await.0
    });
    assert_eq!(code, punktfunk_core::reject::SETUP_FAILED_CLOSE_CODE);
    let asked = || std::fs::read_to_string(folder.join("asked")).unwrap_or_default();
    assert!(
        wait_for(|| asked() == "unlock-session 7\nlock-session 7\n"),
        "{}",
        asked()
    );
}

/// [`Rig::host`] that logs to `lines`.
fn logged(rig: &Rig, sessions: u32, lines: &Lines) -> std::thread::JoinHandle<Result<()>> {
    let (np, profiles) = (rig.np.clone(), rig.profiles.clone());
    let logs = Some(lines.logger(tracing::Level::WARN));
    let identity = crate::identity::ephemeral().unwrap();
    let host = spawn_logged_host(rig.port, sessions, np, profiles, logs, None, identity);
    up(rig.port, host)
}

/// A supervisor that holds its answer to each command until the test sends, or 30 s pass.
fn held(
    seat: pf_seats::Seat,
    answer: impl Fn(&Command) -> CommandResult + Send + Sync + 'static,
) -> (Arc<Fake>, std::sync::mpsc::Sender<()>) {
    let (release, held) = std::sync::mpsc::channel();
    let held = std::sync::Mutex::new(held);
    let sup = Fake::new(vec![seat], move |command| {
        let _ = held
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(30));
        Ok(answer(command))
    });
    (Arc::new(sup), release)
}

/// The kid's profile dialled and left at the host's first `Pending`.
fn leaves_while_held(rig: &Rig, sends: Sends) {
    let rt = runtime();
    let dialled = dial_until_held(
        rig.port,
        rig.identity(),
        (KID_PROFILE, None),
        offers(true),
        sends,
    );
    let heard = rt.block_on(async { tokio::time::timeout(HANG, dialled).await });
    assert_eq!(heard.expect("the host answers the dial"), (1, Heard::Held));
}

/// Waits `within` seconds for `done`, and fails with `what` otherwise.
fn waited(within: u64, what: &str, done: impl Fn() -> bool) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(within);
    while !done() {
        assert!(std::time::Instant::now() < until, "{what}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Under the next `Pending`, which is 10 s away: only the arm that hears the close is that fast.
const NOTICED: u64 = 5;

/// The start itself goes through the host's own wake, so the connect's supervisor hears nothing.
#[test]
fn a_device_that_leaves_while_its_seat_starts_is_not_waited_for() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let seat_id = "29".repeat(16);
    let rig = rig(21220, vec![owner(), kid(&seat_id)], pin_lock(vec![]));
    let mut seat = made(&seat_id, rig.port);
    seat.fingerprint = None;
    seat.runtime.state = pf_seats::RuntimeState::Stopped;
    let sup = supervisor(vec![seat]);
    let _armed = fake::arm(&rig.fp, sup.clone());
    let lines = Lines::default();
    let host = logged(&rig, 1, &lines);
    leaves_while_held(&rig, Sends::Unlock(password("2468", false, None)));
    waited(
        NOTICED,
        "the host still waits for the seat to start",
        || lines.text().contains("client left while its seat started"),
    );
    waited(10, "the host did not end", || host.is_finished());
    host.join().unwrap().unwrap();
    assert!(sup.asked().is_empty(), "{:?}", sup.asked());
}

/// The restart already asked for runs on. No `Left` follows.
#[cfg(not(windows))]
#[test]
fn a_device_that_leaves_while_its_seat_restarts_is_not_waited_for() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let seat_id = "2a".repeat(16);
    let rig = rig(21221, vec![owner(), kid(&seat_id)], Value::Null);
    let seat = made(&seat_id, rig.port);
    let row = seat.clone();
    let (sup, release) = held(seat, move |_| CommandResult::Started { seat: row.clone() });
    let _armed = fake::arm(&rig.fp, sup.clone());
    let _host = plane_fake::arm_host(&seat_id, |_| None);
    let lines = Lines::default();
    let host = logged(&rig, 1, &lines);
    leaves_while_held(&rig, Sends::Nothing);
    waited(NOTICED, "the host still waits for the restart", || {
        lines
            .text()
            .contains("client left while its seat's host restarted")
    });
    release.send(()).unwrap();
    waited(10, "the host did not end", || host.is_finished());
    host.join().unwrap().unwrap();
    let asked = sup.asked();
    assert!(matches!(asked[..], [Command::Start { .. }]), "{asked:?}");
}

/// The unlock runs on, and the seat it opens is watched: a `Left` follows for the gone device.
#[test]
fn a_device_that_leaves_while_its_unlock_runs_is_reported_left() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let seat_id = "2b".repeat(16);
    let rig = rig(21222, vec![owner(), kid(&seat_id)], Value::Null);
    let seat = fake::person(&seat_id, rig.port + 1000);
    let row = seat.clone();
    let (sup, release) = held(seat, move |command| match command {
        Command::Unlock { .. } => CommandResult::Unlocked {
            seat: row.clone(),
            started: false,
        },
        _ => CommandResult::Left,
    });
    let _armed = fake::arm(&rig.fp, sup.clone());
    let _host = empty_host(&seat_id);
    let lines = Lines::default();
    // A second connect keeps the host, and the seat watch it spawns, alive.
    let host = logged(&rig, 2, &lines);
    leaves_while_held(&rig, Sends::Nothing);
    waited(NOTICED, "the host still waits for the unlock", || {
        lines
            .text()
            .contains("client left while its profile unlocked")
    });
    // One send for the unlock, one for the `Left`.
    release.send(()).unwrap();
    release.send(()).unwrap();
    waited(30, "no `Left` followed the unlock", || {
        sup.asked().len() > 1
    });
    let asked = sup.asked();
    assert!(
        matches!(asked[..], [Command::Unlock { .. }, Command::Left { .. }]),
        "{asked:?}"
    );
    rig_ends(&rig, host);
}

/// The host's last connect: a profile it doesn't have.
fn rig_ends(rig: &Rig, host: std::thread::JoinHandle<Result<()>>) {
    let rt = runtime();
    rt.block_on(async {
        let (conn, mut send, _recv, _media) = raw_dial(rig.port, rig.identity()).await;
        let hello = plain_hello(Some(&"0".repeat(32)), offers(true));
        v2io::send(&mut send, &hello).await.unwrap();
        ended(&conn).await;
        conn.close(0u32.into(), b"");
    });
    waited(10, "the host did not end", || host.is_finished());
    host.join().unwrap().unwrap();
}
