//! What a device reads when its first message, its pairing ceremony or its wait for a session
//! slot ends without a session.

use super::*;
use punktfunk_core::quic::v2::features::FeatureSet;
use punktfunk_core::quic::v2::registry::{self, FEATURE_DEVICE_CODE};
use punktfunk_core::quic::v2::{io as v2io, msg};
use punktfunk_core::quic::{endpoint, pake};
use punktfunk_core::reject::{RejectReason, SETUP_FAILED_CLOSE_CODE};
use std::time::{Duration, Instant};

/// The longest one answer of the host may take, past its own 10 s handshake wait.
const SOON: Duration = Duration::from_secs(20);

/// A host's answer to a dial: the close code, the reason bytes and the refusal frame.
type Answer = (u64, Vec<u8>, Option<punktfunk_core::quic::Refused>);

/// The close of a setup that failed with no words of its own.
fn setup_failed() -> Answer {
    (u64::from(SETUP_FAILED_CLOSE_CODE), Vec::new(), None)
}

/// An ML-DSA-87 identity and the fingerprint of its certificate.
fn device() -> ((String, String), [u8; 32]) {
    let identity = endpoint::generate_identity_mldsa87().unwrap();
    let fp = endpoint::fingerprint_of_pem(&identity.0).unwrap();
    (identity, fp)
}

/// An empty pairing store of the test `tag`.
fn empty_store(tag: &str) -> Arc<NativePairing> {
    let store = access_store_path(tag);
    let _ = std::fs::remove_file(&store);
    Arc::new(NativePairing::load_with(Some(store), None, false).unwrap())
}

/// A host on `port` that ends once `dials` connections are done with.
fn host_on(
    port: u16,
    dials: u32,
    np: &Arc<NativePairing>,
    logs: Option<&Lines>,
    level: tracing::Level,
) -> std::thread::JoinHandle<Result<()>> {
    let logs = logs.map(|l| l.logger(level));
    let identity = crate::identity::ephemeral().unwrap();
    let np = np.clone();
    let host = spawn_logged_host(port, dials, np, test_profiles(), logs, None, identity);
    up(port, host)
}

/// Runs the device's side of a test, which ends by itself.
fn run<T>(device: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async { tokio::time::timeout(HANG, device).await })
        .expect("the device's side ends")
}

/// Waits until `done`, failing with `what` after `bound`.
async fn until(what: &str, bound: Duration, done: impl Fn() -> bool) {
    let deadline = Instant::now() + bound;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The host is done with every connection it was started for. The device's runtime keeps
/// running meanwhile, so its own closes leave.
async fn ended(host: std::thread::JoinHandle<Result<()>>) {
    until("the host is still busy with a connection", SOON, || {
        host.is_finished()
    })
    .await;
    host.join().unwrap().unwrap();
}

/// What the host closes `conn` with.
async fn answer(conn: &quinn::Connection) -> Answer {
    let closed = tokio::time::timeout(SOON, conn.closed())
        .await
        .expect("the host closes the connection");
    let quinn::ConnectionError::ApplicationClosed(closed) = closed else {
        panic!("expected an application close, got {closed:?}");
    };
    (
        closed.error_code.into(),
        closed.reason.to_vec(),
        refusal_frame(conn).await,
    )
}

/// The device's `ClientHello` from `dial`, naming [`FEATURE_DEVICE_CODE`]: an unknown device
/// that sends it parks for the operator.
async fn hello(dial: &mut RawDial) {
    let features = FeatureSet::default().with(FEATURE_DEVICE_CODE);
    v2io::send(&mut dial.1, &plain_hello(None, features))
        .await
        .expect("ClientHello");
}

fn pair_request(spake_a: Vec<u8>) -> PairRequest {
    PairRequest {
        name: "New Deck".into(),
        spake_a,
        device_key: Vec::new(),
        rollover: None,
        device_sig: Vec::new(),
    }
}

/// A first stream of another type than control, management or transfer fails the setup, even
/// with a paired device's hello on it.
#[test]
fn a_first_stream_of_another_type_fails_the_setup() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let np = empty_store("first-stream-type");
    let (identity, fp) = device();
    np.add_with_access("Desk", &hex::encode(fp), None).unwrap();
    let host = host_on(21350, 1, &np, None, tracing::Level::WARN);
    run(async {
        let (conn, _media) = raw_connect(21350, (&identity.0, &identity.1)).await;
        let (mut send, recv) = conn.open_bi().await.expect("stream");
        v2io::write_stream_type(&mut send, registry::STREAM_INPUT)
            .await
            .expect("stream type");
        // The host may have closed already.
        let _ = v2io::send(&mut send, &plain_hello(None, FeatureSet::default())).await;
        let answered = tokio::time::timeout(SOON, v2io::FrameReader::new(recv).read_frame())
            .await
            .expect("the host answers or closes");
        assert!(answered.is_err(), "the host answered the hello");
        assert_eq!(answer(&conn).await, setup_failed());
        ended(host).await;
    });
}

/// A first message that is no `PairRequest`, `PadHello` or `ClientHello` fails the setup.
#[test]
fn a_first_message_of_another_type_fails_the_setup() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let np = empty_store("first-message-type");
    let (identity, _) = device();
    let host = host_on(21351, 1, &np, None, tracing::Level::WARN);
    run(async {
        let (conn, mut send, _recv, _media) = raw_dial(21351, (&identity.0, &identity.1)).await;
        v2io::send(&mut send, &punktfunk_core::quic::v2::hello::Ready {})
            .await
            .expect("Ready");
        assert_eq!(answer(&conn).await, setup_failed());
        ended(host).await;
    });
}

/// A device that stays connected and says nothing, with or without its control stream, fails
/// the setup once the handshake wait is over.
#[test]
fn a_silent_device_fails_the_setup_after_the_handshake_wait() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let np = empty_store("silent");
    let (identity, _) = device();
    let identity = (identity.0.as_str(), identity.1.as_str());
    let host = host_on(21352, 2, &np, None, tracing::Level::WARN);
    run(async {
        let started = Instant::now();
        let (no_stream, _media) = raw_connect(21352, identity).await;
        let (no_message, _send, _recv, _media2) = raw_dial(21352, identity).await;
        let timed = |conn| async move { (answer(conn).await, started.elapsed()) };
        let (no_stream, no_message) = tokio::join!(timed(&no_stream), timed(&no_message));
        for (what, (answer, after)) in [("no stream", no_stream), ("no message", no_message)] {
            assert_eq!(answer, setup_failed(), "{what}");
            assert!(after >= Duration::from_secs(9), "{what}: {after:?}");
        }
        ended(host).await;
    });
}

/// A device that closes before it opens any stream only asked whether the host is there: its
/// connection ends as a probe, not as a failed session.
#[test]
fn a_close_before_any_stream_is_a_reachability_probe() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let np = empty_store("probe");
    let (identity, _) = device();
    let logs = Lines::default();
    let host = host_on(21353, 1, &np, Some(&logs), tracing::Level::DEBUG);
    run(async {
        let (conn, _media) = raw_connect(21353, (&identity.0, &identity.1)).await;
        // The host's accept finishes a round trip after the device's.
        tokio::time::sleep(Duration::from_millis(300)).await;
        conn.close(0u32.into(), b"");
        ended(host).await;
    });
    let logs = logs.text();
    assert!(logs.contains("(reachability probe)"), "{logs}");
    assert!(!logs.contains("session ended with error"), "{logs}");
}

/// A `punktfunk/1` connection whose first message never comes is told the wire versions
/// differ, by the close alone.
#[test]
fn a_silent_pkf1_client_is_told_to_update() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let np = empty_store("silent-pkf1");
    np.admit_p256(true);
    let (cert, key) = endpoint::generate_identity().unwrap();
    let host = host_on(21354, 1, &np, None, tracing::Level::WARN);
    run(async {
        let (ep, _observed) = endpoint::client_pinned_offering(
            None,
            Some((cert.as_str(), key.as_str())),
            &[endpoint::QUIC_ALPN],
            LOOPBACK,
        );
        let ep = ep.expect("client endpoint");
        let started = Instant::now();
        let conn = ep
            .connect("127.0.0.1:21354".parse().unwrap(), "punktfunk")
            .unwrap()
            .await
            .unwrap();
        let (mut send, _recv) = conn.open_bi().await.unwrap();
        // One byte of a frame's length: the stream is open and no message is on it.
        send.write_all(&[0]).await.unwrap();
        let reason = RejectReason::WireVersionMismatch;
        let told = (
            u64::from(reason.close_code()),
            reason.to_string().into_bytes(),
            None,
        );
        assert_eq!(answer(&conn).await, told);
        let after = started.elapsed();
        assert!(after >= Duration::from_secs(9), "{after:?}");
        ended(host).await;
    });
}

/// A `PairRequest` whose SPAKE2 message does not read fails the setup. It spends no guess: the
/// PIN window stays open and nothing is stored.
#[test]
fn a_malformed_pair_request_leaves_the_pin_window_open() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let np = empty_store("malformed-spake");
    let pin = np.arm(Duration::from_secs(60));
    let (identity, _) = device();
    let host = host_on(21355, 1, &np, None, tracing::Level::WARN);
    run(async {
        let (conn, mut send, _recv, _media) = raw_dial(21355, (&identity.0, &identity.1)).await;
        v2io::send(&mut send, &pair_request(vec![0; 4]))
            .await
            .expect("PairRequest");
        assert_eq!(answer(&conn).await, setup_failed());
        ended(host).await;
    });
    assert_eq!(np.current_pin(), Some(pin));
    assert!(np.list().is_empty());
}

/// A ceremony up to the host's challenge: the device has read it and owes its proof.
async fn challenged(port: u16, np: &NativePairing) -> RawDial {
    let pin = np.arm(Duration::from_secs(60));
    let (identity, fp) = device();
    let mut dial = raw_dial(port, (&identity.0, &identity.1)).await;
    let (_, spake_a) = pake::start(true, &pin, &fp, &[0; 32]);
    v2io::send(&mut dial.1, &pair_request(spake_a))
        .await
        .expect("PairRequest");
    let (ty, body) = tokio::time::timeout(SOON, dial.2.read_frame())
        .await
        .expect("the host answers")
        .expect("challenge");
    msg::decode::<punktfunk_core::quic::PairChallenge>(ty, &body).expect("PairChallenge");
    dial
}

/// A frame that is no `PairProof` where the proof is due fails the setup. The challenge already
/// spent the PIN, and nothing is stored.
#[test]
fn another_frame_in_place_of_the_proof_spends_the_pin() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let np = empty_store("no-proof");
    let host = host_on(21356, 1, &np, None, tracing::Level::WARN);
    run(async {
        let (conn, mut send, _recv, _media) = challenged(21356, &np).await;
        v2io::send(&mut send, &punktfunk_core::quic::v2::hello::Ready {})
            .await
            .expect("Ready");
        assert_eq!(answer(&conn).await, setup_failed());
        ended(host).await;
    });
    assert_eq!(np.current_pin(), None);
    assert!(np.list().is_empty());
}

/// A device that leaves after the challenge has spent the PIN. Nothing is stored, and the host
/// does not sit out its wait for the proof.
#[test]
fn leaving_before_the_proof_spends_the_pin() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let np = empty_store("left-before-proof");
    let host = host_on(21357, 1, &np, None, tracing::Level::WARN);
    run(async {
        let (conn, _send, _recv, _media) = challenged(21357, &np).await;
        conn.close(0u32.into(), b"");
        ended(host).await;
    });
    assert_eq!(np.current_pin(), None);
    assert!(np.list().is_empty());
}

/// An unknown device that leaves while every slot is taken never reaches the operator: once a
/// slot is free, no request is listed.
#[test]
fn a_device_that_leaves_while_every_slot_is_taken_is_never_listed() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let np = empty_store("left-in-slot-queue");
    let (holder, holder_fp) = device();
    np.add_with_access("Holder", &hex::encode(holder_fp), None)
        .unwrap();
    let (identity, _) = device();
    let host = host_on(21358, 2, &np, None, tracing::Level::WARN);
    run(async {
        let (streaming, _send, _recv, _welcome, _media) =
            raw_session(21358, (&holder.0, &holder.1)).await;
        let mut waiter = raw_dial(21358, (&identity.0, &identity.1)).await;
        hello(&mut waiter).await;
        // Long enough for the host to read the hello, and then to see the close.
        tokio::time::sleep(Duration::from_millis(500)).await;
        waiter.0.close(0u32.into(), b"");
        tokio::time::sleep(Duration::from_millis(500)).await;
        streaming.close(QUIT_CODE.into(), b"");
        ended(host).await;
    });
    assert!(np.pending().is_empty(), "the operator is asked about it");
}

/// A device approved while every slot is taken, and gone before one is free, stays paired and
/// starts no session. The host drops its wait at once, not when a slot frees.
#[test]
fn an_approved_device_that_leaves_the_slot_queue_is_paired_without_a_session() {
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let np = empty_store("approved-in-slot-queue");
    let (holder, holder_fp) = device();
    np.add_with_access("Holder", &hex::encode(holder_fp), None)
        .unwrap();
    let (identity, fp) = device();
    let fp_hex = hex::encode(fp);
    let logs = Lines::default();
    let host = host_on(21359, 2, &np, Some(&logs), tracing::Level::WARN);
    run(async {
        let mut knock = raw_dial(21359, (&identity.0, &identity.1)).await;
        hello(&mut knock).await;
        until("the knock is not listed", SOON, || !np.pending().is_empty()).await;
        // A parked knock holds no slot, so this device takes the only one.
        let (streaming, _send, _recv, _welcome, _media) =
            raw_session(21359, (&holder.0, &holder.1)).await;
        np.approve_pending(np.pending()[0].id, None, None)
            .unwrap()
            .paired()
            .expect("the pending request is approved");
        tokio::time::sleep(Duration::from_millis(500)).await;
        knock.0.close(0u32.into(), b"");
        until(
            "the host still waits for a slot for a device that left",
            Duration::from_secs(5),
            || {
                let gone = "client disconnected while waiting for a session slot";
                logs.text().contains(gone)
            },
        )
        .await;
        streaming.close(QUIT_CODE.into(), b"");
        ended(host).await;
    });
    assert!(np.list().iter().any(|c| c.fingerprint == fp_hex));
    let connected = crate::events::bus()
        .subscribe(0)
        .catch_up
        .into_iter()
        .any(|e| match e.kind {
            crate::events::EventKind::ClientConnected { client } => {
                client.fingerprint.as_deref() == Some(fp_hex.as_str())
            }
            _ => false,
        });
    assert!(!connected, "no session starts for a device that left");
}
