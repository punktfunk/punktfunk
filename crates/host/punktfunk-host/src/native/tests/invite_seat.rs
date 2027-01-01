//! A friend's device that came through an invite, and whose profile plays on a seat: what the
//! box's real listener asks the seat's host, and where it sends the device. The last test runs
//! the app's connect, the box's host and the seat's host together.

use super::takeover::{asking as taking_over, box_rule, in_use_on, occupied};
use super::*;
use crate::invites::knock_tests::{ask, asking};
use crate::invites::tests::{
    displays, eventually, in_an_hour, knows_server, seat_refusal, FakeServer,
};
use crate::invites::{Grant, InviteState, Invites, LinkHost};
use crate::native::unlock::fake::{self, Fake};
use crate::seats::placement::plane_fake;
use punktfunk_core::client::{ConnectParams, Invite, NativeClient, PqPin, PqTrust};
use std::net::SocketAddr;

/// The invite server's address. Nothing answers there: the tests hand in the knocks themselves.
const SERVER: &str = "127.0.0.1:9";

type Identity = (String, String);

/// The profiles in `dir` of the box on `port`, whose kid plays on a made seat, and that seat's row:
/// its host is on `port + 1000`.
fn kid_on_a_seat(
    dir: &std::path::Path,
    port: u16,
) -> (Arc<crate::profiles::Profiles>, pf_seats::Seat) {
    let id = format!("{port:032x}");
    let mut seat = fake::person(&id, port + 1000);
    seat.kind = pf_seats::model::RowKind::made();
    let file = serde_json::json!({"version": 1, "profiles": [
        {"id": OWNER_PROFILE, "display_name": "Enrico", "os_account": {"kind": "operator"}},
        {"id": KID_PROFILE, "display_name": "Kid", "os_account": {"kind": "seat", "seat": id}},
    ]});
    let path = dir.join("profiles.json");
    std::fs::write(&path, file.to_string()).unwrap();
    let profiles = crate::profiles::Profiles::load_with(Some(path), None);
    (Arc::new(profiles), seat)
}

/// A box whose kid plays on a made seat, serving `sessions` connects: the kid's paired device,
/// and a friend's device that the operator approved at an invite.
struct SeatedBox {
    port: u16,
    seat: String,
    np: Arc<NativePairing>,
    invites: Arc<Invites>,
    friend: (Identity, String),
    kid: (Identity, String),
    host: std::thread::JoinHandle<Result<()>>,
    rt: tokio::runtime::Runtime,
    _armed: [fake::Armed; 2],
}

impl SeatedBox {
    fn new(port: u16, sessions: u32) -> SeatedBox {
        SeatedBox::granting(Grant::DEFAULT, port, sessions)
    }

    /// The invite gives the friend's device `grant`.
    fn granting(grant: Grant, port: u16, sessions: u32) -> SeatedBox {
        let dir = crate::test_support::scratch();
        let (profiles, seat) = kid_on_a_seat(&dir, port);
        let id = seat.id.as_str().to_owned();
        let np = NativePairing::load_with(Some(dir.join("paired.json")), None, false);
        let np = Arc::new(np.unwrap());
        let device = || {
            let identity = endpoint::generate_identity_mldsa87().unwrap();
            let fp = endpoint::fingerprint_of_pem(&identity.0).unwrap();
            (identity, fp)
        };
        let ((friend, friend_fp), (kid, kid_fp)) = (device(), device());
        np.add_with_access("Kid's tablet", &hex::encode(kid_fp), None)
            .unwrap();
        let invites = Arc::new(Invites::open(
            dir.join("invites.json"),
            || SERVER.into(),
            || None,
            LinkHost { pq: "", name: "PC" },
            np.clone(),
            displays(),
        ));
        let invite = invites.create(in_an_hour(), grant).unwrap();
        ask(&invites, &invite, friend_fp);
        let knock = asking(&invites, &invite).remove(0);
        assert!(invites.approve(&invite.id, &knock));

        let sup = Arc::new(Fake::new(vec![seat], |_| {
            Ok(pf_seats::ipc::CommandResult::Left)
        }));
        let [friend_fp, kid_fp] = [friend_fp, kid_fp].map(hex::encode);
        let armed = [&friend_fp, &kid_fp].map(|fp| fake::arm(fp, sup.clone()));
        let (identity, on) = (crate::identity::ephemeral().unwrap(), Some(invites.clone()));
        let host = spawn_logged_host(port, sessions, np.clone(), profiles, None, on, identity);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let known = || knows_server(&invites);
        rt.block_on(eventually("the invite server is known", known));
        SeatedBox {
            port,
            seat: id,
            np,
            invites,
            friend: (friend, friend_fp),
            kid: (kid, kid_fp),
            host: up(port, host),
            rt,
            _armed: armed,
        }
    }

    /// `device` dials for the kid's profile.
    fn dial(&self, device: &(Identity, String)) -> Heard {
        self.dial_sending(device, Sends::Nothing)
    }

    fn dial_sending(&self, device: &(Identity, String), sends: Sends) -> Heard {
        let identity = (&*device.0 .0, &*device.0 .1);
        let profile = (KID_PROFILE, None);
        let dialled = dial_person(self.port, identity, profile, offers(false), sends);
        self.rt.block_on(dialled).1
    }
}

/// The seat's host is asked for a path to the friend's device alone, with the address its dial
/// came from, and the friend is sent to the address that host answers with. The friend's session
/// counts on the box for as long as it plays on the seat.
#[test]
fn a_friend_is_sent_to_the_seat_s_address_on_the_internet() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let on = SeatedBox::new(19838, 2);
    let (heard, asked) = std::sync::mpsc::channel();
    let _path = plane_fake::arm_call(&on.seat, move |_, call| {
        let body: serde_json::Value = serde_json::from_slice(&call.body).unwrap();
        heard.send((call.clone(), body)).unwrap();
        Some(serde_json::json!({ "addr": "31.0.0.2:9779" }))
    });
    let outside = || Heard::Redirect {
        addr: "31.0.0.2".into(),
        port: 9779,
        pin: crate::native::unlock::fake::SEAT_PIN.into(),
    };
    assert_eq!(on.dial(&on.friend), outside());
    let (call, body) = asked.try_recv().expect("the seat's host is asked");
    assert_eq!((&*call.method, &*call.target), ("POST", "invites/path"));
    assert_eq!(call.content_type.as_deref(), Some("application/json"));
    assert_eq!(body["server"], SERVER);
    let device: SocketAddr = body["device"].as_str().unwrap().parse().unwrap();
    assert!(device.ip() == LOOPBACK && device.port() != 0);
    assert_eq!(body["tag"].as_str().unwrap().len(), 16);
    assert!(asked.try_recv().is_err(), "asked once");

    std::thread::sleep(crate::native_pairing::RECONNECT_GRACE * 3);
    assert!(on.np.in_session(&on.friend.1), "it plays on the seat");
    assert_eq!(on.dial(&on.friend), outside(), "it comes back");

    // A browser lands on its seat's browser plane, whatever knocked with its key.
    let mut host = SessionHost::for_tests(on.np.clone(), test_profiles());
    host.invites = Some(on.invites.clone());
    let friend = punktfunk_core::fp::parse_hex32(&on.friend.1);
    let from = "9.9.9.9:5000".parse().unwrap();
    let is_asked = |browser| path_ask(&host, browser, friend, from).is_some();
    assert!(is_asked(false) && !is_asked(true));
    on.host.join().unwrap().unwrap();
}

/// A seat's host that opens no path leaves the friend refused, as a browser without its plane is,
/// and the seat free. A device that came through no invite gets the seat's own port and asks for
/// no path.
#[test]
fn a_friend_without_a_path_is_refused_and_holds_no_seat() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let on = SeatedBox::new(19839, 2);
    let asked = Arc::new(AtomicU32::new(0));
    let count = asked.clone();
    let _path = plane_fake::arm_call(&on.seat, move |_, _| {
        count.fetch_add(1, Ordering::Relaxed);
        None
    });
    let unavailable = punktfunk_core::reject::RejectReason::SeatUnavailable;
    let start = std::time::Instant::now();
    let refused = on.dial(&on.friend);
    assert!(
        matches!(refused, Heard::Closed(reason, ..) if reason == unavailable),
        "{refused:?}"
    );
    assert!(start.elapsed() >= RUNNING_PLANE_WAIT);
    let asks = asked.load(Ordering::Relaxed);
    assert!((10..=17).contains(&asks), "each 500 ms: {asks}");

    assert_eq!(on.dial(&on.kid), kid_seat(on.port));
    assert_eq!(asked.load(Ordering::Relaxed), asks);
    on.host.join().unwrap().unwrap();
}

/// A friend with a screen of their own is told that someone plays on the seat, whatever the box's
/// rule and whether or not their app asks to take over, and nobody's stream ends. Where the rule
/// shares the screen they join. A paired device that asks still takes the seat over.
#[test]
fn a_friend_never_ends_another_device_s_stream() {
    use crate::test_support::in_scratch_child_with;
    use crate::vdisplay::policy::ModeConflict::{Join, Reject, Separate, Steal};
    const TEST: &str = "a_friend_never_ends_another_device_s_stream";
    if !in_scratch_child_with(module_path!(), TEST, &[]) {
        return;
    }
    let own_screen_for_a_week = Grant {
        secs: Some(7 * 86_400),
        with_invite: false,
        shares_screen: false,
        ..Grant::DEFAULT
    };
    let on = SeatedBox::granting(own_screen_for_a_week, 20112, 9);
    let (_seat, asks) = in_use_on(&on.seat);
    let path = serde_json::json!({ "addr": "31.0.0.2:9779" });
    let _path = plane_fake::arm_call(&on.seat, move |_, _| Some(path.clone()));
    for rule in [Separate, Steal, Reject] {
        box_rule(rule);
        for sends in [Sends::Nothing, taking_over(Sends::Nothing)] {
            assert_eq!(on.dial_sending(&on.friend, sends), occupied(), "{rule:?}");
        }
    }
    box_rule(Join);
    let joined = on.dial_sending(&on.friend, taking_over(Sends::Nothing));
    assert!(matches!(joined, Heard::Redirect { .. }), "{joined:?}");
    assert_eq!(asks.load(Ordering::SeqCst), 0, "nobody's stream ends");

    box_rule(Separate);
    assert_eq!(on.dial(&on.kid), occupied());
    let kid = on.dial_sending(&on.kid, taking_over(Sends::Nothing));
    assert_eq!((kid, asks.load(Ordering::SeqCst)), (kid_seat(on.port), 1));
    on.host.join().unwrap().unwrap();
}

/// The addresses of the devices that connected to the host that logs to `lines`, in order.
fn connected(lines: &Lines) -> Vec<SocketAddr> {
    let said = lines.text();
    let peers = said
        .lines()
        .filter_map(|l| l.split_once("client connected peer="));
    peers.map(|(_, peer)| peer.parse().unwrap()).collect()
}

/// A friend's join onto a seat with nothing faked between the parts: the app's connect, the
/// invite server's rules, the box's listener, and the seat's listener, which opens the path as its
/// management route does. The friend plays on the seat from the socket that joined, and comes back
/// there without the operator.
#[test]
fn a_friend_joins_onto_a_seat_and_comes_back() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let soon = |what: &str, holds: &dyn Fn() -> bool| rt.block_on(eventually(what, holds));
    let (port, seat_port) = (19840, 20840);
    let server = FakeServer::start(true);
    server.put_behind_a_router((LOOPBACK, port).into());
    let dir = crate::test_support::scratch();
    let np = NativePairing::load_with(Some(dir.join("paired.json")), None, false);
    let np = Arc::new(np.unwrap());

    // Two hosts, each with its own certificates and invites. The seat's host makes no invites, and
    // its file still holds one from a time without seats.
    let host = |name: &str, seat: bool| {
        let identity = crate::identity::ephemeral().unwrap();
        let pin = endpoint::fingerprint_of_pem(&identity.mldsa_cert_pem).unwrap();
        let addr = server.addr.to_string();
        let invites = Arc::new(Invites::open(
            dir.join(format!("invites of {name}.json")),
            move || addr.clone(),
            move || seat.then(seat_refusal),
            LinkHost {
                pq: &hex::encode(pin),
                name,
            },
            np.clone(),
            displays(),
        ));
        let invite = invites.create(in_an_hour(), Grant::DEFAULT).unwrap();
        (identity, pin, invites, invite)
    };
    let (box_identity, box_pin, invites, invite) = host("Tom's PC", false);
    let (seat_identity, seat_pin, on_seat, _) = host("Kid's seat", true);

    // The seat's host knows the friend from the box's pairing store. A host with a seat's role
    // plays its own seat's profile. This process has no such role, so the profile names no seat
    // in the file the seat's host reads.
    let (profiles, mut seat) = kid_on_a_seat(&dir, port);
    seat.pq_fingerprint = Some(hex::encode(seat_pin));
    let file = serde_json::json!({"version": 1, "profiles": [
        {"id": KID_PROFILE, "display_name": "Kid", "os_account": {"kind": "seat"}},
    ]});
    let path = dir.join("profiles of the seat.json");
    std::fs::write(&path, file.to_string()).unwrap();
    let seat_profiles = Arc::new(crate::profiles::Profiles::load_with(Some(path), None));
    let (box_log, seat_log) = (Lines::default(), Lines::default());
    let start = |port, profiles, lines: &Lines, invites: &Arc<Invites>, identity| {
        let (logs, on) = (lines.logger(tracing::Level::INFO), invites.clone());
        let host = spawn_logged_host(
            port,
            2,
            np.clone(),
            profiles,
            Some(logs),
            Some(on),
            identity,
        );
        up(port, host)
    };
    let seat_host = start(seat_port, seat_profiles, &seat_log, &on_seat, seat_identity);
    let box_host = start(port, profiles, &box_log, &invites, box_identity);

    // The box's ask goes to the route of the seat's host.
    let (heard, asked) = std::sync::mpsc::channel();
    let _path = plane_fake::arm_call(seat.id.as_str(), move |_, call| {
        assert_eq!((&*call.method, &*call.target), ("POST", "invites/path"));
        let answer = tokio::runtime::Handle::current().block_on(on_seat.answer_path(&call.body));
        let body: serde_json::Value = serde_json::from_slice(&call.body).unwrap();
        heard.send(body).unwrap();
        answer
    });
    let friend = endpoint::generate_identity_mldsa87().unwrap();
    let friend_fp = hex::encode(endpoint::fingerprint_of_pem(&friend.0).unwrap());
    let sup = Fake::new(vec![seat], |_| Ok(pf_seats::ipc::CommandResult::Left));
    let _armed = fake::arm(&friend_fp, Arc::new(sup));

    let registered = || invites.list()[0].state() == InviteState::Registered;
    soon("the invite is registered", &registered);
    let link = invites.links(&invite).0;
    let code = link.strip_prefix("punktfunk://invite/").unwrap();
    let code = code.split('?').next().unwrap();
    let waits = Arc::new(AtomicU32::new(0));
    let join = |rejoin| {
        let told = waits.clone();
        let mode = punktfunk_core::Mode::exact(1280, 720, 60_000);
        let params = ConnectParams {
            pq: Some(PqTrust {
                identity: friend.clone(),
                host_pin: Some(PqPin::Pending(box_pin)),
            }),
            invite: Invite::from_link(&server.addr.to_string(), code, rejoin),
            profile: Some(KID_PROFILE.into()),
            video_codecs: punktfunk_core::quic::CODEC_H264,
            on_pending: Some(Arc::new(move |_| {
                told.fetch_add(1, Ordering::Relaxed);
            })),
            ..ConnectParams::new("", 0, mode, HANG)
        };
        std::thread::spawn(move || NativeClient::connect(params))
    };
    // The `nth` connect of the friend plays on the seat. The connect reports the box as its host.
    let lands = |join: std::thread::JoinHandle<punktfunk_core::error::Result<_>>, nth: usize| {
        let client: NativeClient = join.join().unwrap().expect("the friend lands");
        assert!(client.next_frame(HANG).is_ok());
        assert_eq!(client.host_fingerprint, box_pin);
        let joined = client.joined.clone().expect("a join leaves a token");
        assert_eq!(joined.host_name, "Tom's PC");

        // One socket: the device the seat's host opened the path to, the device the box's host
        // redirected, and the device the seat's host serves.
        let body = asked.try_iter().last().expect("the seat's host is asked");
        assert_eq!(body["server"], server.addr.to_string());
        let device: SocketAddr = body["device"].as_str().unwrap().parse().unwrap();
        let (at_box, at_seat) = (connected(&box_log), connected(&seat_log));
        assert_eq!((at_box.len(), at_seat.len()), (nth, nth));
        assert_eq!(at_box.last(), Some(&device));
        assert_eq!(at_seat.last(), Some(&device));
        (client, joined.rejoin)
    };

    let joining = join(None);
    soon("the friend asks", &|| !asking(&invites, &invite).is_empty());
    let told = || waits.load(Ordering::Relaxed) == 1;
    soon("the friend is told to wait", &told);
    assert!(connected(&box_log).is_empty() && connected(&seat_log).is_empty());
    assert!(invites.approve(&invite.id, &asking(&invites, &invite)[0]));
    let (client, rejoin) = lands(joining, 1);
    drop(client);
    let (client, _) = lands(join(Some(rejoin)), 2);
    assert!(told() && asking(&invites, &invite).is_empty(), "no new ask");
    drop(client);

    assert!(server.got_from(port).contains(&"Register"));
    let got = server.got_from(seat_port);
    assert!(
        !got.is_empty() && got.iter().all(|kind| *kind == "Hello"),
        "{got:?}"
    );
    box_host.join().unwrap().unwrap();
    seat_host.join().unwrap().unwrap();
}
