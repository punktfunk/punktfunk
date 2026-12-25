//! A friend's device that came through an invite, and whose profile plays on a seat: what the
//! box's real listener asks the seat's host, and where it sends the device.

use super::*;
use crate::invites::knock_tests::{ask, asking};
use crate::invites::tests::{displays, eventually, in_an_hour, knows_server};
use crate::invites::{Grant, Invites, LinkHost};
use crate::seats::placement::plane_fake;

/// The invite server's address. Nothing answers there: the tests hand in the knocks themselves.
const SERVER: &str = "127.0.0.1:9";

type Identity = (String, String);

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
    _armed: [crate::native::unlock::fake::Armed; 2],
}

impl SeatedBox {
    fn new(port: u16, sessions: u32) -> SeatedBox {
        use crate::native::unlock::fake::{self, Fake};
        let dir = crate::test_support::scratch();
        let id = format!("{port:032x}");
        let mut seat = fake::person(&id, port + 1000);
        seat.kind = pf_seats::model::RowKind::made();
        let file = serde_json::json!({"version": 1, "profiles": [
            {"id": OWNER_PROFILE, "display_name": "Enrico", "os_account": {"kind": "operator"}},
            {"id": KID_PROFILE, "display_name": "Kid", "os_account": {"kind": "seat", "seat": id}},
        ]});
        std::fs::write(dir.join("profiles.json"), file.to_string()).unwrap();
        let profiles = crate::profiles::Profiles::load_with(Some(dir.join("profiles.json")), None);
        let np = NativePairing::load_with(Some(dir.join("paired.json")), None, false);
        let np = Arc::new(np.unwrap());
        let device = || {
            let identity = endpoint::generate_identity().unwrap();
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
        let invite = invites.create(in_an_hour(), Grant::DEFAULT).unwrap();
        ask(&invites, &invite, friend_fp);
        let knock = asking(&invites, &invite).remove(0);
        assert!(invites.approve(&invite.id, &knock));

        let sup = Arc::new(Fake::new(vec![seat], |_| {
            Ok(pf_seats::ipc::CommandResult::Left)
        }));
        let [friend_fp, kid_fp] = [friend_fp, kid_fp].map(hex::encode);
        let armed = [&friend_fp, &kid_fp].map(|fp| fake::arm(fp, sup.clone()));
        let (identity, on) = (crate::identity::ephemeral().unwrap(), Some(invites.clone()));
        let profiles = Arc::new(profiles);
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
        let identity = (&*device.0 .0, &*device.0 .1);
        let profile = (KID_PROFILE, None);
        let dialled = dial_person(self.port, identity, profile, offers(false), Sends::Nothing);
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
        pin: "5eed".repeat(16),
    };
    assert_eq!(on.dial(&on.friend), outside());
    let (call, body) = asked.try_recv().expect("the seat's host is asked");
    assert_eq!((&*call.method, &*call.target), ("POST", "invites/path"));
    assert_eq!(call.content_type.as_deref(), Some("application/json"));
    assert_eq!(body["server"], SERVER);
    let device: std::net::SocketAddr = body["device"].as_str().unwrap().parse().unwrap();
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
