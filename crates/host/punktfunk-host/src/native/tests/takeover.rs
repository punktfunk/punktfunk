//! A device takes over a profile that another device streams, through the box and by a dial of
//! the seat's own host.

use super::pad::pad_dial;
use super::*;
use crate::seats::placement::plane_fake;
use crate::session_status::pads;
use crate::test_support::in_scratch_child_with;
use crate::vdisplay::policy::{ClientOverlay, DisplayPolicy, ModeConflict};
use punktfunk_core::quic::v2::features::FeatureSet;
use punktfunk_core::quic::v2::registry::FEATURE_TAKEN_OVER;
use punktfunk_core::quic::v2::{io as v2io, msg};
use punktfunk_core::reject::RejectReason::{ProfileLocked, SeatOccupied};
use serde_json::json;

/// The seat of the box [`dial_box`] opens on `port`: a TV streams there until the seat's host is
/// asked to end its sessions, and a phone is a controller there throughout. The count is of
/// those asks.
fn in_use(port: u16) -> (plane_fake::ArmedPlane, Arc<AtomicU32>) {
    in_use_on(&format!("{port:032x}"))
}

/// [`in_use`] for the seat with id `seat`.
pub(super) fn in_use_on(seat: &str) -> (plane_fake::ArmedPlane, Arc<AtomicU32>) {
    let asks = Arc::new(AtomicU32::new(0));
    let ended = asks.clone();
    let armed = plane_fake::arm_host(seat, move |call| {
        if call.method == "DELETE" {
            let by = call.target.strip_prefix("/api/v1/session?reason=taken&by=");
            assert_eq!(
                by.map(str::len),
                Some(64),
                "names the device: {}",
                call.target
            );
            ended.fetch_add(1, Ordering::SeqCst);
        }
        let mut streams = vec![json!({"client": "aabbccddeeff", "client_name": "TV"})];
        streams.retain(|_| ended.load(Ordering::SeqCst) == 0);
        let pads = [json!({"client": "112233445566", "client_name": "Phone"})];
        Some(json!({"sessions": streams, "controllers": pads}))
    });
    (armed, asks)
}

/// One device's `sends` for the kid's profile on a box whose seat [`in_use`] occupies: what it
/// hears, and how often the seat's host was asked to end the TV's stream.
fn through_the_box(port: u16, locks: serde_json::Value, sends: Sends) -> (Heard, u32) {
    let (_seat, asks) = in_use(port);
    let (heard, _) = dial_box(port, |_| locks, vec![(KID_PROFILE, offers(true), sends)]);
    let [heard] = <[Heard; 1]>::try_from(heard).unwrap();
    (heard, asks.load(Ordering::SeqCst))
}

pub(super) fn asking(sends: Sends) -> Sends {
    Sends::TakingOver(Box::new(sends))
}

/// Sets the box's **A second device connects**.
pub(super) fn box_rule(rule: ModeConflict) {
    let policy = DisplayPolicy {
        mode_conflict: rule,
        ..DisplayPolicy::default()
    };
    crate::vdisplay::policy::prefs().set(policy).unwrap();
}

pub(super) fn occupied() -> Heard {
    Heard::Closed(SeatOccupied, SeatOccupied.to_string(), None)
}

/// The box ends the other device's stream for one that asked, once, with a controller still on
/// the seat. A locked profile's PIN comes first: without it, or with a wrong one, nobody's
/// stream ends. An app that can't ask is refused, unless its device's rule takes over unasked.
/// A device that shares the screen joins whatever it asks.
#[test]
fn the_box_ends_a_stream_only_for_a_device_that_asked_and_proved() {
    const TEST: &str = "the_box_ends_a_stream_only_for_a_device_that_asked_and_proved";
    if !in_scratch_child_with(module_path!(), TEST, &[]) {
        return;
    }
    let pin = serde_json::to_value(pf_seats::profile_locks::PinHash::new("2468").unwrap()).unwrap();
    let locked = json!({"version": 1, "profiles": {KID_PROFILE: {"locked": true, "pin": pin}}});
    let typed = |pin: &str| asking(Sends::Unlock(password(pin, false, None)));

    let (heard, asks) = through_the_box(20101, locked.clone(), asking(Sends::Nothing));
    assert_eq!(heard, Heard::Closed(ProfileLocked, String::new(), None));
    assert_eq!(asks, 0, "no PIN");
    let (heard, asks) = through_the_box(20102, locked.clone(), typed("1357"));
    assert!(
        matches!(heard, Heard::Closed(ProfileLocked, ..)),
        "{heard:?}"
    );
    assert_eq!(asks, 0, "a wrong PIN");
    let (heard, asks) = through_the_box(20103, locked, typed("2468"));
    assert_eq!((heard, asks), (kid_seat(20103), 1));

    let open = serde_json::Value::Null;
    let (heard, asks) = through_the_box(20104, open.clone(), Sends::Nothing);
    assert_eq!((heard, asks), (occupied(), 0), "an app that can't ask");

    box_rule(ModeConflict::Steal);
    let (heard, asks) = through_the_box(20105, open.clone(), Sends::Nothing);
    assert_eq!(
        (heard, asks),
        (kid_seat(20105), 1),
        "Takes over needs no ask"
    );

    box_rule(ModeConflict::Join);
    let (heard, asks) = through_the_box(20110, open, asking(Sends::Nothing));
    assert_eq!((heard, asks), (kid_seat(20110), 0), "it joins");
}

/// A person's own account opens on the supervisor's word before the other stream ends: a refused
/// proof ends nobody's.
#[test]
fn a_person_s_own_account_opens_before_the_other_stream_ends() {
    use crate::native::unlock::fake::{self, refused, Fake};
    use pf_seats::ipc::CommandResult;
    const TEST: &str = "a_person_s_own_account_opens_before_the_other_stream_ends";
    const PORT: u16 = 20111;
    if !in_scratch_child_with(module_path!(), TEST, &[]) {
        return;
    }
    let np = crate::test_support::scratch().join("paired.json");
    let np = Arc::new(NativePairing::load_with(Some(np), None, false).unwrap());
    let phone = paired(&np, "Jane's phone");
    let mut seat = fake::person(PERSON_SEAT, 9780);
    seat.pq_fingerprint = Some("cd".repeat(32));
    let (row, answers) = (seat.clone(), AtomicU32::new(0));
    let sup = Fake::new(vec![seat], move |_| {
        if answers.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(refused("credential_wrong", "That isn't jdoe's password."));
        }
        Ok(CommandResult::Unlocked {
            seat: row.clone(),
            started: false,
        })
    });
    let _armed = fake::arm(&phone.fp, Arc::new(sup));
    let (_seat, asks) = in_use_on(PERSON_SEAT);
    let spawned = spawn_profile_host(PORT, 2, np, person_profiles("takeover"));
    let host = up(PORT, spawned);
    run(async {
        for (code, ends) in [(Some(ProfileLocked), 0), (None, 1)] {
            let sends = asking(Sends::Unlock(password("pw", false, None)));
            let identity = (phone.identity.0.as_str(), phone.identity.1.as_str());
            let dialled = dial_person(PORT, identity, (PERSON, None), offers(true), sends);
            let refused_as = match dialled.await.1 {
                Heard::Closed(reason, ..) => Some(reason),
                Heard::Redirect { port: 9780, .. } => None,
                other => panic!("{other:?}"),
            };
            assert_eq!((refused_as, asks.load(Ordering::SeqCst)), (code, ends));
        }
    });
    host.join().unwrap().unwrap();
}

/// With **Allow profile takeover** off the box ends nobody's stream, whatever the device asks and
/// whatever its rule.
#[test]
fn with_takeover_off_the_box_refuses_a_seat_in_use() {
    const TEST: &str = "with_takeover_off_the_box_refuses_a_seat_in_use";
    let off = [("PUNKTFUNK_SEAT_TAKEOVER", "0")];
    if !in_scratch_child_with(module_path!(), TEST, &off) {
        return;
    }
    let open = serde_json::Value::Null;
    let (heard, asks) = through_the_box(20106, open.clone(), asking(Sends::Nothing));
    assert_eq!((heard, asks), (occupied(), 0));
    box_rule(ModeConflict::Steal);
    let (heard, asks) = through_the_box(20107, open, Sends::Nothing);
    assert_eq!((heard, asks), (occupied(), 0));
}

/// A paired device: its certificate and that certificate's fingerprint.
struct Device {
    identity: (String, String),
    fp: String,
}

fn paired(np: &NativePairing, name: &str) -> Device {
    let identity = endpoint::generate_identity_mldsa87().unwrap();
    let fp = hex::encode(endpoint::fingerprint_of_pem(&identity.0).unwrap());
    np.add_with_access(name, &fp, None).unwrap();
    Device { identity, fp }
}

/// A connect the host let in. It streams until this drops.
struct Playing {
    conn: quinn::Connection,
    /// The size the host's Welcome gave it.
    size: (u32, u32),
    _control: (
        quinn::SendStream,
        v2io::FrameReader<quinn::RecvStream>,
        punktfunk_core::transport::shared::ClientMedia,
    ),
}

/// The host's close, as its code and its reason bytes.
type Close = (u32, String);

async fn close_of(conn: &quinn::Connection) -> Close {
    let closed = tokio::time::timeout(HANG, conn.closed());
    match closed.await.expect("the host closes the connection") {
        quinn::ConnectionError::ApplicationClosed(ac) => {
            let code = u32::try_from(u64::from(ac.error_code)).unwrap();
            (code, String::from_utf8(ac.reason.to_vec()).unwrap())
        }
        other => panic!("expected the host's close, got {other:?}"),
    }
}

/// `of` dials `port` and names no profile. `Err` is the host's refusal.
async fn dial(
    port: u16,
    of: &Device,
    features: FeatureSet,
    take_over: bool,
) -> Result<Playing, Close> {
    let hello = ClientHello {
        take_over,
        ..plain_hello(None, features)
    };
    dial_as(port, of, hello).await
}

/// [`dial`] with a hello of the caller's own.
async fn dial_as(port: u16, of: &Device, hello: ClientHello) -> Result<Playing, Close> {
    let identity = (of.identity.0.as_str(), of.identity.1.as_str());
    let (conn, mut send, mut recv, media) = raw_dial(port, identity).await;
    v2io::send(&mut send, &hello).await.expect("ClientHello");
    let mode = loop {
        match tokio::time::timeout(HANG, recv.read_frame())
            .await
            .expect("an answer")
        {
            Ok((ty, _)) if ty == msg::Pending::TYPE => {}
            Ok((ty, body)) => {
                let answer = msg::decode::<ServerHello>(ty, &body).expect("ServerHello");
                break answer.welcome.mode;
            }
            Err(_) => return Err(close_of(&conn).await),
        }
    };
    v2io::send(&mut send, &Ready {}).await.expect("Ready");
    Ok(Playing {
        conn,
        size: (mode.width, mode.height),
        _control: (send, recv, media),
    })
}

/// A host on `port` for `sessions` connects, three at once, whose sessions are listed as a real
/// one's are.
fn serving(
    port: u16,
    sessions: u32,
    np: Arc<NativePairing>,
    profiles: crate::profiles::Profiles,
) -> std::thread::JoinHandle<Result<()>> {
    let bringup = std::time::Duration::from_millis(50);
    serving_after(port, sessions, np, profiles, bringup)
}

/// [`serving`] with sessions that take `bringup` to start, and are listed only then.
fn serving_after(
    port: u16,
    sessions: u32,
    np: Arc<NativePairing>,
    profiles: crate::profiles::Profiles,
    bringup: std::time::Duration,
) -> std::thread::JoinHandle<Result<()>> {
    let spawned = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let opts = Punktfunk1Options {
            port,
            source: Punktfunk1Source::SyntheticAbr(SynthAbrShape {
                content: Content::Steady { fill_pct: 100 },
                recovery: std::time::Duration::ZERO,
                answer: KeyframeAnswer::Idr,
                idr_pct: 200,
                bringup,
                serve_ramp: false,
            }),
            seconds: 0,
            frames: u32::MAX,
            max_sessions: sessions,
            max_concurrent: 3,
            require_pairing: true,
            allow_pairing: false,
            pairing_pin: None,
            paired_store: None,
            idle_timeout: None,
            mdns: false,
            ipv6: Ipv6::Off,
        };
        let stats = StatsRecorder::new(crate::test_support::scratch());
        let identity = crate::identity::ephemeral().unwrap();
        let slots = crate::session_slots::pool(3);
        let profiles = Arc::new(profiles);
        rt.block_on(serve(
            opts, slots, 0, np, profiles, stats, identity, None, None,
        ))
    });
    up(port, spawned)
}

/// Runs `body` to its end on a runtime of its own.
fn run(body: impl Future<Output = ()>) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(body);
}

/// Waits until `n` sessions are listed: an accepted connect is listed once its stream starts.
async fn listed_streams(n: usize) {
    let all = async {
        while crate::session_status::snapshot().len() != n {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let all = tokio::time::timeout(HANG, all).await;
    all.unwrap_or_else(|_| panic!("{n} sessions are listed"));
}

/// A device that dials the seat's own host gets what the box would answer it. A device the
/// locked profile doesn't know takes nothing over, nor does one that a friend invite let in, and no
/// takeover ends a controller's session.
/// The device that loses its stream reads who took the profile over, or, on an app without
/// [`FEATURE_TAKEN_OVER`], the plain end of a stream.
#[test]
fn a_seat_s_host_answers_a_direct_dial_as_the_box_does() {
    const TEST: &str = "a_seat_s_host_answers_a_direct_dial_as_the_box_does";
    const PORT: u16 = 20108;
    let trust = tempfile::tempdir().unwrap();
    let on_a_seat = [
        ("PUNKTFUNK_SEAT_SESSION", "1"),
        ("PUNKTFUNK_TRUST_DIR", trust.path().to_str().unwrap()),
    ];
    if !in_scratch_child_with(module_path!(), TEST, &on_a_seat) {
        return;
    }
    let trust = pf_paths::seat::trust_dir().expect("a seat's host has one");
    let write = |name: &str, body: serde_json::Value| {
        std::fs::write(trust.join(name), body.to_string()).unwrap();
    };
    let np =
        Arc::new(NativePairing::load_with(Some(trust.join("paired.json")), None, false).unwrap());
    let tv = paired(&np, "Living room TV");
    let tablet = paired(&np, "Tablet");
    let desk = paired(&np, "Desk PC");
    let phone = paired(&np, "Phone");
    let stranger = paired(&np, "Stranger");
    let (friend, guest) = (paired(&np, "Friend"), paired(&np, "Guest"));
    np.admit_a_friend(&friend.fp);
    np.admit_a_friend(&guest.fp);

    let seat = "5ea7".repeat(8);
    write(
        "profiles.json",
        json!({"version": 1, "profiles": [
            {"id": OWNER_PROFILE, "display_name": "Enrico", "os_account": {"kind": "operator"}},
            {"id": KID_PROFILE, "display_name": "Kid", "os_account": {"kind": "seat", "seat": seat}},
        ]}),
    );
    let known = [&tv, &tablet, &desk, &phone, &friend, &guest].map(|d| listed(&d.fp));
    write(
        pf_seats::profile_locks::FILE,
        json!({"version": 1, "profiles": {KID_PROFILE: {"locked": true, "devices": known}}}),
    );
    let mut boxed = DisplayPolicy::default();
    let mut steals = ClientOverlay::default();
    steals.mode_conflict = Some(ModeConflict::Steal);
    boxed.clients.insert(desk.fp.clone(), steals.clone());
    boxed.clients.insert(guest.fp.clone(), steals);
    write(
        "display-settings.json",
        serde_json::to_value(boxed).unwrap(),
    );
    write("seat-defaults.json", json!({"takeover": false}));
    let profiles = crate::profiles::Profiles::load_box(trust.join("profiles.json"), Some(seat));
    let host = serving(PORT, 11, np, profiles);
    let old = FeatureSet::default();
    let busy = (REJECT_BUSY_CODE, String::new());

    run(async {
        let new = FeatureSet::default().with(FEATURE_TAKEN_OVER);
        let on_tv = dial(PORT, &tv, new, false).await.expect("a free seat");
        listed_streams(1).await;
        let ((pad, mut send, _recv, _media), _) = pad_dial(PORT, &phone.identity, &[]).await;
        v2io::send(&mut send, &Ready {}).await.expect("Ready");

        let refused = dial(PORT, &tablet, old, true).await.err();
        assert_eq!(refused, Some(busy.clone()), "takeover is off");
        let refused = dial(PORT, &desk, old, false).await.err();
        assert_eq!(refused, Some(busy.clone()), "takeover is off");

        write("seat-defaults.json", json!({"takeover": true}));
        let refused = dial(PORT, &tablet, old, false).await.err();
        assert_eq!(refused, Some(busy.clone()), "an app that can't ask");
        for (by_invite, asks) in [(&friend, true), (&guest, false), (&guest, true)] {
            let refused = dial(PORT, by_invite, old, asks).await.err();
            assert_eq!(refused, Some(busy.clone()), "by invite, asks: {asks}");
        }
        let refused = dial(PORT, &stranger, old, true).await.err();
        let locked = punktfunk_core::reject::RejectReason::SeatUnavailable;
        assert_eq!(refused.map(|(code, _)| code), Some(locked.close_code()));
        assert!(on_tv.conn.close_reason().is_none(), "the TV plays on");

        let on_tablet = dial(PORT, &tablet, old, true).await.expect("it asked");
        let by_name = "Tablet took over this profile.".to_string();
        assert_eq!(close_of(&on_tv.conn).await, (0x77, by_name));
        let said = refusal_frame(&on_tv.conn).await.expect("the close's words");
        assert_eq!(said.reason_id, "close_taken_over_by");
        let device = ("device".to_string(), "Tablet".to_string());
        assert_eq!(said.reason_params, [device]);
        listed_streams(1).await;
        let on_desk = dial(PORT, &desk, old, false).await.expect("Takes over");
        assert_eq!(close_of(&on_tablet.conn).await, (0, "done".to_string()));
        assert!(refusal_frame(&on_tablet.conn).await.is_none());
        assert_eq!(pads::count(), 1, "the controller stays");
        assert!(pad.close_reason().is_none(), "the controller stays");
        pad.close(QUIT_CODE.into(), b"");
        on_desk.conn.close(QUIT_CODE.into(), b"");
    });
    host.join().unwrap().unwrap();
}

/// The owner's host has a second screen to give, so *Gets its own screen* gives one there: the
/// ask to take over ends nobody's stream.
#[test]
fn the_owner_s_host_gives_a_second_screen_to_a_device_that_asks_to_take_over() {
    const TEST: &str = "the_owner_s_host_gives_a_second_screen_to_a_device_that_asks_to_take_over";
    const PORT: u16 = 20109;
    let trust = tempfile::tempdir().unwrap();
    let on_the_owner_s = [
        ("PUNKTFUNK_SEAT_SESSION", "1"),
        ("PUNKTFUNK_SEAT_OWNER", "1"),
        ("PUNKTFUNK_TRUST_DIR", trust.path().to_str().unwrap()),
    ];
    if !in_scratch_child_with(module_path!(), TEST, &on_the_owner_s) {
        return;
    }
    let trust = pf_paths::seat::trust_dir().expect("a seat's host has one");
    let np =
        Arc::new(NativePairing::load_with(Some(trust.join("paired.json")), None, false).unwrap());
    let (tv, tablet) = (paired(&np, "Living room TV"), paired(&np, "Tablet"));
    let profiles = crate::profiles::Profiles::load_with(Some(trust.join("profiles.json")), None);
    assert!(pf_host_config::seat_defaults::takeover());
    let host = serving(PORT, 2, np, profiles);
    run(async {
        let on_tv = dial(PORT, &tv, FeatureSet::default(), false).await;
        let on_tv = on_tv.expect("a free host");
        listed_streams(1).await;
        let on_tablet = dial(PORT, &tablet, FeatureSet::default(), true).await;
        let on_tablet = on_tablet.expect("a second screen");
        listed_streams(2).await;
        assert!(on_tv.conn.close_reason().is_none(), "the TV plays on");
        on_tablet.conn.close(QUIT_CODE.into(), b"");
        on_tv.conn.close(QUIT_CODE.into(), b"");
    });
    host.join().unwrap().unwrap();
}

/// The host of the kid's seat in `trust`, which a second device joins and the device `takes`
/// takes over.
fn kid_s_seat(trust: &std::path::Path, takes: &str) -> crate::profiles::Profiles {
    let write = |name: &str, body: serde_json::Value| {
        std::fs::write(trust.join(name), body.to_string()).unwrap();
    };
    let seat = "5ea7".repeat(8);
    write(
        "profiles.json",
        json!({"version": 1, "profiles": [
            {"id": OWNER_PROFILE, "display_name": "Enrico", "os_account": {"kind": "operator"}},
            {"id": KID_PROFILE, "display_name": "Kid", "os_account": {"kind": "seat", "seat": seat}},
        ]}),
    );
    let mut boxed = DisplayPolicy {
        mode_conflict: ModeConflict::Join,
        ..DisplayPolicy::default()
    };
    let mut steals = ClientOverlay::default();
    steals.mode_conflict = Some(ModeConflict::Steal);
    boxed.clients.insert(takes.to_string(), steals);
    write(
        "display-settings.json",
        serde_json::to_value(boxed).unwrap(),
    );
    crate::profiles::Profiles::load_box(trust.join("profiles.json"), Some(seat))
}

/// A device that joined the shared screen loses it with its owner: both read who took the
/// profile over.
#[test]
fn a_take_over_ends_the_device_that_joined_as_well_as_the_owner() {
    const TEST: &str = "a_take_over_ends_the_device_that_joined_as_well_as_the_owner";
    const PORT: u16 = 21300;
    let trust = tempfile::tempdir().unwrap();
    let on_a_seat = [
        ("PUNKTFUNK_SEAT_SESSION", "1"),
        ("PUNKTFUNK_TRUST_DIR", trust.path().to_str().unwrap()),
    ];
    if !in_scratch_child_with(module_path!(), TEST, &on_a_seat) {
        return;
    }
    let trust = pf_paths::seat::trust_dir().expect("a seat's host has one");
    let np =
        Arc::new(NativePairing::load_with(Some(trust.join("paired.json")), None, false).unwrap());
    let tv = paired(&np, "Living room TV");
    let phone = paired(&np, "Phone");
    let desk = paired(&np, "Desk PC");
    let profiles = kid_s_seat(&trust, &desk.fp);
    let host = serving(PORT, 3, np, profiles);
    run(async {
        let new = FeatureSet::default().with(FEATURE_TAKEN_OVER);
        let on_tv = dial(PORT, &tv, new, false).await.expect("a free seat");
        listed_streams(1).await;
        let mut bigger = plain_hello(None, new);
        (bigger.hello.mode.width, bigger.hello.mode.height) = (1920, 1080);
        let on_phone = dial_as(PORT, &phone, bigger).await.expect("it joins");
        assert_eq!(on_phone.size, (1280, 720), "the TV's screen, not its own");
        listed_streams(2).await;
        let on_desk = dial(PORT, &desk, new, false).await.expect("Takes over");
        for lost in [&on_tv, &on_phone] {
            let by_name = "Desk PC took over this profile.".to_string();
            assert_eq!(close_of(&lost.conn).await, (0x77, by_name));
            let said = refusal_frame(&lost.conn).await.expect("the close's words");
            assert_eq!(said.reason_id, "close_taken_over_by");
            let device = ("device".to_string(), "Desk PC".to_string());
            assert_eq!(said.reason_params, [device]);
        }
        on_desk.conn.close(QUIT_CODE.into(), b"");
    });
    host.join().unwrap().unwrap();
}

/// A session that is still starting is not listed yet. Another device takes its display, and
/// it reads the plain end of a stream: no name and no words.
#[test]
fn a_device_taken_over_while_it_starts_is_not_told_who_took_over() {
    const TEST: &str = "a_device_taken_over_while_it_starts_is_not_told_who_took_over";
    const PORT: u16 = 21310;
    let trust = tempfile::tempdir().unwrap();
    let on_a_seat = [
        ("PUNKTFUNK_SEAT_SESSION", "1"),
        ("PUNKTFUNK_TRUST_DIR", trust.path().to_str().unwrap()),
    ];
    if !in_scratch_child_with(module_path!(), TEST, &on_a_seat) {
        return;
    }
    let trust = pf_paths::seat::trust_dir().expect("a seat's host has one");
    let np =
        Arc::new(NativePairing::load_with(Some(trust.join("paired.json")), None, false).unwrap());
    let (tv, desk) = (paired(&np, "Living room TV"), paired(&np, "Desk PC"));
    let profiles = kid_s_seat(&trust, &desk.fp);
    // Longer than the test waits for anything, and a stop cuts it short.
    let host = serving_after(PORT, 2, np, profiles, HANG * 2);
    run(async {
        let new = FeatureSet::default().with(FEATURE_TAKEN_OVER);
        let on_tv = dial(PORT, &tv, new, false).await.expect("a free seat");
        assert!(crate::session_status::snapshot().is_empty(), "starting");
        let on_desk = dial(PORT, &desk, new, false).await.expect("Takes over");
        assert_eq!(close_of(&on_tv.conn).await, (0, "done".to_string()));
        assert!(refusal_frame(&on_tv.conn).await.is_none());
        on_desk.conn.close(QUIT_CODE.into(), b"");
    });
    host.join().unwrap().unwrap();
}

/// A game asked for on a screen that is the owner's game is refused in words, and the device
/// streams on. The owner is a row in the admission table: a test source starts no gamescope.
#[test]
fn a_game_asked_for_on_a_shared_screen_is_refused_in_words() {
    const TEST: &str = "a_game_asked_for_on_a_shared_screen_is_refused_in_words";
    const PORT: u16 = 21320;
    if !in_scratch_child_with(module_path!(), TEST, &[]) {
        return;
    }
    box_rule(ModeConflict::Join);
    let np = crate::test_support::scratch().join("paired.json");
    let np = Arc::new(NativePairing::load_with(Some(np), None, false).unwrap());
    let phone = paired(&np, "Phone");
    let game_mode = crate::vdisplay::admission::LiveDisplay {
        compositor: Some(crate::vdisplay::Compositor::Gamescope),
        ..Default::default()
    };
    let _owner = crate::vdisplay::admission::register(
        Some([7; 32]),
        (1280, 720, 60),
        Default::default(),
        "owner".into(),
        game_mode,
        None,
    );
    let profiles = crate::profiles::Profiles::load_with(None, None);
    let host = serving(PORT, 1, np, profiles);
    run(async {
        let mut hello = plain_hello(None, FeatureSet::default());
        hello.hello.launch = Some("pf-test:a-game".into());
        let mut on_phone = dial_as(PORT, &phone, hello).await.expect("it joins");
        let reader = &mut on_phone._control.1;
        let said = async {
            loop {
                let (ty, body) = reader.read_frame().await.expect("the control stream");
                if ty == punktfunk_core::quic::LaunchOutcome::TYPE {
                    break msg::decode::<punktfunk_core::quic::LaunchOutcome>(ty, &body).unwrap();
                }
            }
        };
        let said = tokio::time::timeout(HANG, said).await;
        let said = said.expect("the launch's verdict");
        assert_eq!(said.kind, punktfunk_core::quic::LaunchOutcomeKind::Refused);
        assert_eq!(said.message_id, "launch_shared_screen");
        assert!(said.message.contains("this screen is shared"), "{said:?}");
        assert!(on_phone.conn.close_reason().is_none(), "it streams on");
        on_phone.conn.close(QUIT_CODE.into(), b"");
    });
    host.join().unwrap().unwrap();
}
