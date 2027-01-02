//! What the pairing gate tells a device it does not let in, over the real listener on loopback.

use super::*;
use punktfunk_core::quic::v2::features::FeatureSet;
use punktfunk_core::quic::v2::{io as v2io, msg, registry};
use punktfunk_core::quic::{pake, PairChallenge, PairProof, PairResult};
use punktfunk_core::reject::RejectReason;

/// The host's close: its code, its reason bytes and the message id of its refusal frame.
type Close = (u32, String, String);

async fn host_close(conn: &quinn::Connection) -> Close {
    let closed = tokio::time::timeout(HANG, conn.closed());
    let quinn::ConnectionError::ApplicationClosed(ac) =
        closed.await.expect("the host closes the connection")
    else {
        panic!("the host's close");
    };
    let code = u32::try_from(u64::from(ac.error_code)).unwrap();
    let text = String::from_utf8(ac.reason.to_vec()).unwrap();
    let said = refusal_frame(conn).await.unwrap_or_default();
    (code, text, said.reason_id)
}

/// A refusal whose code says it all: no frame of words follows it.
fn plain(reason: RejectReason) -> Close {
    (reason.close_code(), reason.to_string(), String::new())
}

struct Device {
    cert: String,
    key: String,
    fp: [u8; 32],
}

impl Device {
    fn new() -> Self {
        let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
        let fp = endpoint::fingerprint_of_pem(&cert).unwrap();
        Device { cert, key, fp }
    }

    fn hex(&self) -> String {
        hex::encode(self.fp)
    }

    fn identity(&self) -> (&str, &str) {
        (&self.cert, &self.key)
    }
}

/// A dial that shows no client certificate.
async fn anonymous_dial(port: u16) -> RawDial {
    let (ep, _observed) = endpoint::client_shared(None, None, &[registry::ALPN], LOOPBACK, false);
    let (ep, media) = ep.expect("client endpoint");
    let conn = ep
        .connect(format!("127.0.0.1:{port}").parse().unwrap(), "punktfunk")
        .expect("connect")
        .await
        .expect("QUIC handshake");
    let (mut send, recv) = conn.open_bi().await.expect("control stream");
    v2io::write_stream_type(&mut send, registry::STREAM_CONTROL)
        .await
        .expect("stream type");
    (conn, send, v2io::FrameReader::new(recv), media)
}

/// Sends a `PairRequest` with `pin` for the device `client_fp`.
async fn ask_to_pair(
    (conn, send, ..): &mut RawDial,
    client_fp: &[u8; 32],
    pin: &str,
) -> pake::PairingPake {
    let host_fp = endpoint::peer_fingerprint(conn).expect("the host's certificate");
    let (spake, spake_a) = pake::start(true, pin, client_fp, &host_fp);
    let req = PairRequest {
        name: "gate device".into(),
        spake_a,
        device_key: Vec::new(),
        rollover: None,
        device_sig: Vec::new(),
    };
    v2io::send(send, &req).await.expect("PairRequest");
    spake
}

/// A PIN attempt the host answers with a close.
async fn pin_refused(port: u16, device: &Device, pin: &str) -> Close {
    let mut dial = raw_dial(port, device.identity()).await;
    ask_to_pair(&mut dial, &device.fp, pin).await;
    host_close(&dial.0).await
}

/// The whole ceremony, whatever `pin` it is run with: the host's result and its close.
async fn ceremony(port: u16, device: &Device, pin: &str) -> (PairResult, Close) {
    let mut dial = raw_dial(port, device.identity()).await;
    let spake = ask_to_pair(&mut dial, &device.fp, pin).await;
    let (conn, mut send, mut recv, _media) = dial;
    let (ty, body) = recv.read_frame().await.expect("the challenge");
    let challenge = msg::decode::<PairChallenge>(ty, &body).expect("PairChallenge");
    let confirm = spake.finish(&challenge.spake_b).expect("spake").client;
    v2io::send(&mut send, &PairProof { confirm })
        .await
        .expect("PairProof");
    let (ty, body) = recv.read_frame().await.expect("the result");
    let result = msg::decode::<PairResult>(ty, &body).expect("PairResult");
    (result, host_close(&conn).await)
}

fn pairing_done() -> Close {
    (0, "pairing done".into(), String::new())
}

/// A hello of an app that can show a device code, as an unpaired one needs to be parked.
fn knock_hello() -> ClientHello {
    let features = FeatureSet::default().with(registry::FEATURE_DEVICE_CODE);
    plain_hello(None, features)
}

/// An unpaired device that the host holds for its operator.
async fn knock(port: u16, device: &Device) -> RawDial {
    let mut dial = raw_dial(port, device.identity()).await;
    v2io::send(&mut dial.1, &knock_hello())
        .await
        .expect("ClientHello");
    let (ty, _) = tokio::time::timeout(HANG, dial.2.read_frame())
        .await
        .expect("an answer")
        .expect("a frame");
    assert_eq!(ty, msg::Pending::TYPE);
    dial
}

fn store(tag: &str) -> (Arc<NativePairing>, std::path::PathBuf) {
    let path = access_store_path(tag);
    let _ = std::fs::remove_file(&path);
    let np = NativePairing::load_with(Some(path.clone()), None, false).unwrap();
    (Arc::new(np), path)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().unwrap()
}

/// Runs a row's device side. The caller keeps `rt` until [`ended`] returns, so its workers still
/// send what the devices closed.
fn run<T>(rt: &tokio::runtime::Runtime, row: impl Future<Output = T>) -> T {
    rt.block_on(async { tokio::time::timeout(HANG, row).await })
        .expect("the row's devices are answered in time")
}

/// The host served every connection the row counted and returned.
fn ended(host: std::thread::JoinHandle<Result<()>>) {
    let by = std::time::Instant::now() + HANG;
    while !host.is_finished() {
        assert!(
            std::time::Instant::now() < by,
            "the host still waits for a connection the row should have ended"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    host.join().unwrap().unwrap();
}

/// A gate-on host on `port` that ends after `sessions` connections.
fn gated(port: u16, sessions: u32, np: &Arc<NativePairing>) -> std::thread::JoinHandle<Result<()>> {
    up(port, spawn_access_host(port, sessions, np.clone()))
}

/// A host with the gate off, whose sessions are listed as a real one's are.
fn open_host(
    port: u16,
    sessions: u32,
    np: Arc<NativePairing>,
    profiles: Arc<crate::profiles::Profiles>,
) -> std::thread::JoinHandle<Result<()>> {
    let spawned = std::thread::spawn(move || {
        let opts = Punktfunk1Options {
            port,
            source: Punktfunk1Source::SyntheticAbr(SynthAbrShape {
                content: Content::Steady { fill_pct: 100 },
                recovery: std::time::Duration::ZERO,
                answer: KeyframeAnswer::Idr,
                idr_pct: 200,
                bringup: std::time::Duration::from_millis(50),
                serve_ramp: false,
            }),
            seconds: 0,
            frames: u32::MAX,
            max_sessions: sessions,
            max_concurrent: 3,
            require_pairing: false,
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
        runtime().block_on(serve(
            opts, slots, 0, np, profiles, stats, identity, None, None,
        ))
    });
    up(port, spawned)
}

/// The first answer to an address that has not proved it can receive is a Retry.
#[test]
fn an_unproven_address_gets_a_retry_first() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-retry");
    let host = gated(21100, 1, &np);
    let rt = runtime();
    run(&rt, async {
        use tokio::net::UdpSocket;
        let relay = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let upstream = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (ep, _observed) =
            endpoint::client_pinned_offering(None, None, &[registry::ALPN], LOOPBACK);
        let ep = ep.expect("client endpoint");
        let dialling = ep
            .connect(relay.local_addr().unwrap(), "punktfunk")
            .unwrap();
        let dialling = tokio::spawn(dialling);
        let (mut first, mut answer) = ([0u8; 2048], [0u8; 2048]);
        let (n, _) = relay.recv_from(&mut first).await.unwrap();
        upstream
            .send_to(&first[..n], "127.0.0.1:21100")
            .await
            .unwrap();
        tokio::time::timeout(HANG, upstream.recv_from(&mut answer))
            .await
            .expect("an answer")
            .unwrap();
        // A long header (0x80) of type 3 (0x30) is a Retry.
        assert_eq!(answer[0] & 0xB0, 0xB0, "first byte {:#x}", answer[0]);
        dialling.abort();
        // The host's answer shows it counted this connection, its one.
        let mut dial = raw_dial(21100, Device::new().identity()).await;
        v2io::send(&mut dial.1, &knock_hello()).await.unwrap();
        let (ty, _) = dial.2.read_frame().await.expect("a frame");
        assert_eq!(ty, msg::Pending::TYPE);
        dial.0.close(0u32.into(), b"");
    });
    ended(host);
}

/// A PIN attempt inside the cooldown is refused, and leaves an open window to its owner.
#[test]
fn a_pin_attempt_inside_the_cooldown_is_refused_and_keeps_the_window() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-cooldown");
    let host = gated(21101, 2, &np);
    let device = Device::new();
    let rt = runtime();
    run(&rt, async {
        // No window yet, and the attempt still costs the clock.
        let first = pin_refused(21101, &device, "0000").await;
        assert_eq!(first, plain(RejectReason::PairingNotArmed));
        let pin = np.arm(std::time::Duration::from_secs(60));
        let second = pin_refused(21101, &device, &pin).await;
        assert_eq!(second, plain(RejectReason::PairingRateLimited));
        assert_eq!(np.current_pin(), Some(pin), "the window is open");
    });
    ended(host);
}

#[test]
fn a_pairing_request_without_a_certificate_is_refused() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-pair-anonymous");
    let pin = np.arm(std::time::Duration::from_secs(60));
    let host = gated(21102, 1, &np);
    let rt = runtime();
    run(&rt, async {
        let mut dial = anonymous_dial(21102).await;
        ask_to_pair(&mut dial, &[0; 32], &pin).await;
        let close = host_close(&dial.0).await;
        assert_eq!(close, plain(RejectReason::IdentityRequired));
        assert_eq!(np.current_pin(), Some(pin), "the window is open");
    });
    ended(host);
}

#[test]
fn a_session_dial_without_a_certificate_is_refused() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-anonymous");
    let host = gated(21103, 1, &np);
    let rt = runtime();
    run(&rt, async {
        let mut dial = anonymous_dial(21103).await;
        v2io::send(&mut dial.1, &knock_hello()).await.unwrap();
        let close = host_close(&dial.0).await;
        assert_eq!(close, plain(RejectReason::IdentityRequired));
        assert!(np.pending().is_empty(), "nobody to approve");
    });
    ended(host);
}

#[test]
fn a_pin_attempt_with_no_window_open_is_refused() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-disarmed");
    let host = gated(21104, 1, &np);
    let rt = runtime();
    let close = run(&rt, pin_refused(21104, &Device::new(), "1234"));
    assert_eq!(close, plain(RejectReason::PairingNotArmed));
    ended(host);
}

#[test]
fn a_pin_made_for_another_device_is_refused_and_keeps_the_window() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-bound");
    let owner = Device::new();
    let ttl = std::time::Duration::from_secs(60);
    let pin = np.arm_for(ttl, Some(owner.hex()), None);
    let host = gated(21105, 1, &np);
    let rt = runtime();
    let close = run(&rt, pin_refused(21105, &Device::new(), &pin));
    assert_eq!(close, plain(RejectReason::PairingBoundToOtherDevice));
    assert_eq!(np.current_pin(), Some(pin), "the window is the owner's");
    ended(host);
}

/// A wrong PIN hears that it failed, stores nothing and spends the window.
#[test]
fn a_wrong_pin_is_refused_and_stores_nothing() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-wrong-pin");
    let pin = np.arm(std::time::Duration::from_secs(60));
    let wrong = if pin == "0000" { "1111" } else { "0000" };
    let host = gated(21106, 1, &np);
    let rt = runtime();
    let (result, close) = run(&rt, ceremony(21106, &Device::new(), wrong));
    assert!(!result.ok);
    assert_eq!((result.name, result.prove), (None, None));
    assert_eq!(close, pairing_done());
    assert!(np.list().is_empty());
    assert_eq!(np.current_pin(), None, "one guess");
    ended(host);
}

/// A record the store could not write is no pairing.
#[test]
fn a_pairing_that_is_not_saved_is_answered_as_failed() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("paired.json");
    let np = Arc::new(NativePairing::load_with(Some(path.clone()), None, false).unwrap());
    // A folder where the file goes: the store's write fails.
    std::fs::create_dir(&path).unwrap();
    let pin = np.arm(std::time::Duration::from_secs(60));
    let host = gated(21107, 1, &np);
    let rt = runtime();
    let (result, close) = run(&rt, ceremony(21107, &Device::new(), &pin));
    assert!(!result.ok);
    assert_eq!(result.name, None);
    assert_eq!(close, pairing_done());
    assert!(np.list().is_empty(), "nothing is trusted");
    ended(host);
}

#[test]
fn a_pin_serves_one_ceremony() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-one-pin");
    let pin = np.arm(std::time::Duration::from_secs(60));
    let host = gated(21108, 2, &np);
    let second = Device::new();
    let rt = runtime();
    run(&rt, async {
        let (result, _) = ceremony(21108, &Device::new(), &pin).await;
        assert!(result.ok);
        tokio::time::sleep(PAIRING_COOLDOWN + std::time::Duration::from_millis(200)).await;
        let close = pin_refused(21108, &second, &pin).await;
        assert_eq!(close, plain(RejectReason::PairingNotArmed));
    });
    assert_eq!(np.list().len(), 1);
    assert!(!np.listed(&second.hex()));
    ended(host);
}

/// With every streaming slot taken, an unpaired app waits for one before the operator hears of
/// it.
#[test]
fn an_unpaired_app_is_not_listed_while_it_waits_for_a_slot() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-full");
    let tv = Device::new();
    np.add_with_access("TV", &tv.hex(), None).unwrap();
    let host = gated(21109, 2, &np);
    let stranger = Device::new();
    let rt = runtime();
    run(&rt, async {
        let (stream, _send, _recv, _welcome, _media) = raw_session(21109, tv.identity()).await;
        let mut dial = raw_dial(21109, stranger.identity()).await;
        v2io::send(&mut dial.1, &knock_hello()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert!(np.pending().is_empty(), "not listed yet");
        assert!(dial.0.close_reason().is_none(), "and not refused");

        stream.close(QUIT_CODE.into(), b"");
        let (ty, _) = tokio::time::timeout(HANG, dial.2.read_frame())
            .await
            .expect("an answer once a slot is free")
            .expect("a frame");
        assert_eq!(ty, msg::Pending::TYPE);
        assert!(np.pending_contains(&stranger.hex()));
        dial.0.close(0u32.into(), b"");
    });
    ended(host);
}

/// A parked device that leaves ends its wait on the host at once.
#[test]
fn a_parked_device_that_leaves_is_not_waited_for() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-left");
    let host = gated(21110, 1, &np);
    let rt = runtime();
    run(&rt, async {
        let dial = knock(21110, &Device::new()).await;
        dial.0.close(0u32.into(), b"");
    });
    let left = std::time::Instant::now();
    ended(host);
    // Well under the ten seconds to the next `Pending`, which would also notice.
    assert!(left.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_newer_request_from_a_device_supersedes_its_parked_one() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-superseded");
    let host = gated(21111, 2, &np);
    let device = Device::new();
    let rt = runtime();
    run(&rt, async {
        let first = knock(21111, &device).await;
        let second = knock(21111, &device).await;
        let close = host_close(&first.0).await;
        assert_eq!(close, plain(RejectReason::Superseded));
        assert!(second.0.close_reason().is_none(), "the newer one waits");
        second.0.close(0u32.into(), b"");
    });
    ended(host);
}

/// One address parks four requests. A fifth times the oldest out.
#[test]
fn a_request_crowded_out_of_the_list_times_out() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-crowded");
    let host = gated(21112, 5, &np);
    let rt = runtime();
    run(&rt, async {
        let mut parked = Vec::new();
        for _ in 0..5 {
            parked.push(knock(21112, &Device::new()).await);
        }
        let close = host_close(&parked[0].0).await;
        assert_eq!(close, plain(RejectReason::ApprovalTimeout));
        for dial in &parked[1..] {
            assert!(dial.0.close_reason().is_none());
            dial.0.close(0u32.into(), b"");
        }
    });
    ended(host);
}

/// A seat's host parks nothing: a device the box never paired is refused.
#[test]
fn a_seat_refuses_an_unpaired_device_without_listing_it() {
    use crate::test_support::in_scratch_child_with;
    const TEST: &str = "a_seat_refuses_an_unpaired_device_without_listing_it";
    let trust = tempfile::tempdir().unwrap();
    let on_a_seat = [
        ("PUNKTFUNK_SEAT_SESSION", "1"),
        ("PUNKTFUNK_TRUST_DIR", trust.path().to_str().unwrap()),
    ];
    if !in_scratch_child_with(module_path!(), TEST, &on_a_seat) {
        return;
    }
    let trust = pf_paths::seat::trust_dir().expect("a seat's host has one");
    let path = trust.join("paired.json");
    let np = Arc::new(NativePairing::load_with(Some(path), None, false).unwrap());
    let host = gated(21113, 1, &np);
    let rt = runtime();
    let close = run(&rt, async {
        let mut dial = raw_dial(21113, Device::new().identity()).await;
        v2io::send(&mut dial.1, &knock_hello()).await.unwrap();
        let close = tokio::time::timeout(std::time::Duration::from_secs(30), host_close(&dial.0));
        close.await.expect("a seat answers without its operator")
    });
    assert_eq!(close, plain(RejectReason::PairingNotArmed));
    assert!(np.pending().is_empty());
    ended(host);
}

/// A paired record whose access ran out an hour ago.
fn ran_out(np: &NativePairing) -> Device {
    let device = Device::new();
    let access = crate::native_pairing::Access {
        grants: punktfunk_core::quic::GRANT_PRESET_VIEW_ONLY,
        expires_unix: Some(crate::clock::unix_secs() - 3600),
        until_disconnect: false,
    };
    np.add_with_access("Old phone", &device.hex(), Some(access))
        .unwrap();
    device
}

#[test]
fn with_the_gate_off_an_expired_device_gets_every_grant() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-off-expired");
    let device = ran_out(&np);
    let host = open_host(21114, 1, np, test_profiles());
    let rt = runtime();
    run(&rt, async {
        let (conn, _send, _recv, welcome, _media) = raw_session(21114, device.identity()).await;
        assert_eq!(welcome.grants, GRANT_ALL);
        conn.close(QUIT_CODE.into(), b"");
    });
    ended(host);
}

#[test]
fn with_the_gate_off_an_access_request_is_answered_granted() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let (np, _) = store("gate-off-access");
    let device = ran_out(&np);
    let host = open_host(21115, 1, np, test_profiles());
    let rt = runtime();
    let close = run(&rt, async {
        let mut dial = raw_dial(21115, device.identity()).await;
        let hello = ClientHello {
            access_only: true,
            ..knock_hello()
        };
        v2io::send(&mut dial.1, &hello).await.unwrap();
        host_close(&dial.0).await
    });
    let code = punktfunk_core::reject::ACCESS_GRANTED_CLOSE_CODE;
    assert_eq!(close, (code, "access granted".into(), String::new()));
    ended(host);
}

/// A dial that asks to take over. `Err` is the host's close.
async fn asking_to_take_over(port: u16, device: &Device) -> Result<RawDial, Close> {
    let mut dial = raw_dial(port, device.identity()).await;
    let hello = ClientHello {
        take_over: true,
        ..plain_hello(None, Default::default())
    };
    v2io::send(&mut dial.1, &hello).await.expect("ClientHello");
    loop {
        match tokio::time::timeout(HANG, dial.2.read_frame())
            .await
            .expect("an answer")
        {
            Ok((ty, _)) if ty == msg::Pending::TYPE => {}
            Ok((ty, _)) => {
                assert_eq!(ty, ServerHello::TYPE);
                break;
            }
            Err(_) => return Err(host_close(&dial.0).await),
        }
    }
    v2io::send(&mut dial.1, &Ready {}).await.expect("Ready");
    Ok(dial)
}

/// With the gate off, only a listed device's ask to take over counts: a stranger's ends nobody's
/// stream on a seat.
#[test]
fn with_the_gate_off_a_stranger_takes_no_stream_over() {
    use crate::test_support::in_scratch_child_with;
    const TEST: &str = "with_the_gate_off_a_stranger_takes_no_stream_over";
    let trust = tempfile::tempdir().unwrap();
    let on_a_seat = [
        ("PUNKTFUNK_SEAT_SESSION", "1"),
        ("PUNKTFUNK_TRUST_DIR", trust.path().to_str().unwrap()),
    ];
    if !in_scratch_child_with(module_path!(), TEST, &on_a_seat) {
        return;
    }
    let trust = pf_paths::seat::trust_dir().expect("a seat's host has one");
    let path = trust.join("paired.json");
    let np = Arc::new(NativePairing::load_with(Some(path), None, false).unwrap());
    let (tv, tablet, stranger) = (Device::new(), Device::new(), Device::new());
    np.add_with_access("TV", &tv.hex(), None).unwrap();
    np.add_with_access("Tablet", &tablet.hex(), None).unwrap();
    let profiles = crate::profiles::Profiles::load_with(Some(trust.join("profiles.json")), None);
    let host = open_host(21116, 3, np, Arc::new(profiles));
    let rt = runtime();
    run(&rt, async {
        let (on_tv, _send, _recv, _welcome, _media) = raw_session(21116, tv.identity()).await;
        let listed = async {
            while crate::session_status::snapshot().len() != 1 {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(HANG, listed)
            .await
            .expect("the TV streams");

        let refused = asking_to_take_over(21116, &stranger).await.err();
        assert_eq!(refused.map(|c| c.0), Some(REJECT_BUSY_CODE));
        assert!(on_tv.close_reason().is_none(), "the TV plays on");

        // The same ask from a listed device ends it, so the ask was live.
        let on_tablet = asking_to_take_over(21116, &tablet).await.expect("it asked");
        let code = tokio::time::timeout(HANG, closed_app_code(&on_tv)).await;
        code.expect("the TV's stream ends");
        on_tablet.0.close(QUIT_CODE.into(), b"");
    });
    ended(host);
}

/// With the gate off, a stranger's ask to take over opens no unlocked desk, for a controller or
/// for a stream.
#[cfg(target_os = "linux")]
#[test]
fn with_the_gate_off_a_stranger_takes_no_desk_over() {
    const TEST: &str = "gate::with_the_gate_off_a_stranger_takes_no_desk_over";
    const PORT: u16 = 21118;
    let Some((folder, paired, np)) = desk_host(TEST, 21117) else {
        return;
    };
    set_login(&folder, OPEN);
    let profiles =
        crate::profiles::Profiles::load_box(folder.join("profiles.json"), Some(PERSON_SEAT.into()));
    let _host = open_host(PORT, 99, np, Arc::new(profiles));
    let stranger = endpoint::generate_identity_mldsa87().unwrap();
    let rt = runtime();
    run(&rt, async {
        let dial = |identity, asks| async move {
            let dial = dial_desk(PORT, identity, asks, true);
            let bound = std::time::Duration::from_secs(20);
            tokio::time::timeout(bound, dial)
                .await
                .expect("an answer")
                .map(drop)
        };
        assert_eq!(dial(&stranger, Asks::Pad).await, Err(at_desk()));
        assert_eq!(dial(&stranger, Asks::Stream).await, Err(at_desk()));
        // The same ask from a listed device opens it, so the ask was live.
        assert_eq!(dial(&paired, Asks::Pad).await, Ok(()));
    });
    assert!(!folder.join("asked").exists(), "no lock was touched");
}

/// One PIN attempt, answered as if the device dialled from a public address: what it hears, and
/// the clocks the attempt was charged to.
async fn from_the_internet(np: &NativePairing) -> (Close, PairingClocks) {
    use crate::native_pairing::{classify_source, KnockSource};
    let peer: std::net::SocketAddr = "203.0.113.7:40000".parse().unwrap();
    assert_eq!(classify_source(Some(peer.ip())), KnockSource::Wan);
    let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = server.local_addr().unwrap().port();
    let clocks = PairingClocks::default();
    let device = Device::new();
    let asking = async {
        let mut dial = raw_dial(port, device.identity()).await;
        ask_to_pair(&mut dial, &device.fp, "0000").await;
        host_close(&dial.0).await
    };
    let answering = async {
        let conn = server.accept().await.unwrap().await.expect("handshake");
        let media = Arc::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap());
        let v2 = link::V2Link::new(conn.clone(), media);
        let conn = link::SessionLink::QuicV2(conn, Arc::new(v2));
        let link::Accepted::Stream(send, recv) = conn.accept_bi().await.unwrap() else {
            panic!("a control stream");
        };
        let mut recv = link::CtlReader::new(recv);
        let (ty, body) = recv.read_frame().await.unwrap();
        let req = msg::decode::<PairRequest>(ty, &body).expect("PairRequest");
        let wire = pairing::PairWire::V2 { send, recv };
        let host = (&[0; 32], pairing::Tells::Nothing);
        let served = serve_pairing_from(&conn, wire, req, host, np, &clocks, peer).await;
        assert!(served.is_err(), "the attempt is refused");
    };
    let (close, ()) = tokio::time::timeout(HANG, async { tokio::join!(asking, answering) })
        .await
        .expect("the attempt is answered");
    (close, clocks)
}

/// A stranger on the internet can't learn whether a window is open: both answers are the same.
#[test]
fn a_pin_from_the_internet_hears_one_answer_with_or_without_a_window() {
    let (np, _) = store("gate-internet-pin");
    runtime().block_on(async {
        let (shut, _) = from_the_internet(&np).await;
        let pin = np.arm(std::time::Duration::from_secs(60));
        let (open, _) = from_the_internet(&np).await;
        assert_eq!(shut, open);
        assert_eq!(open.0, RejectReason::PairingNotArmed.close_code());
        assert_eq!(open.2, "close_internet_pin");
        assert_eq!(np.current_pin(), Some(pin), "the window is its owner's");
    });
}

#[test]
fn a_pin_from_the_internet_costs_the_strict_clock_alone() {
    use crate::native_pairing::KnockSource;
    let (np, _) = store("gate-internet-clock");
    let (_, clocks) = runtime().block_on(from_the_internet(&np));
    assert!(clocks.charge(KnockSource::Lan), "the LAN clock is free");
    assert!(!clocks.charge(KnockSource::Wan), "the strict clock runs");
}
