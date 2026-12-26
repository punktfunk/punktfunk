//! Pad sessions over the host's real listener, on loopback.

use super::*;
use punktfunk_core::quic::v2::features::FeatureSet;
use punktfunk_core::quic::v2::hello::PadHello;
use punktfunk_core::quic::v2::{io as v2io, msg, registry};
use punktfunk_core::quic::{ClockEcho, ClockProbe, GRANT_GAMEPAD, GRANT_PRESET_VIEW_ONLY};

const PORT: u16 = 19829;

/// A paired device's certificate, with `grants` on `np`.
fn device(np: &NativePairing, name: &str, grants: u32) -> (String, String) {
    let (cert, key) = endpoint::generate_identity().unwrap();
    let access = crate::native_pairing::Access {
        grants,
        expires_unix: None,
        until_disconnect: false,
    };
    let fp_hex = hex::encode(endpoint::fingerprint_of_pem(&cert).unwrap());
    np.add_with_access(name, &fp_hex, Some(access)).unwrap();
    (cert, key)
}

/// A `PadHello` on a fresh dial, and what the host answers before the client's `Ready`.
async fn pad_dial(port: u16, identity: &(String, String)) -> (RawDial, ServerHello) {
    let (conn, mut send, mut recv, media) = raw_dial(port, (&identity.0, &identity.1)).await;
    let offered = FeatureSet::default().with(registry::FEATURE_PAD_WRITES);
    v2io::send(&mut send, &PadHello(plain_hello(None, offered)))
        .await
        .expect("PadHello");
    let (ty, body) = recv.read_frame().await.expect("the host's answer");
    let answer = msg::decode::<ServerHello>(ty, &body).expect("ServerHello");
    ((conn, send, recv, media), answer)
}

/// `until`, polled, or a failed test after [`HANG`].
async fn eventually(what: &str, until: impl Fn() -> bool) {
    let polled = async {
        while !until() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(HANG, polled).await.expect(what);
}

/// A host streams to one device. A second device's pad hello is answered with the pad session
/// bit and the gamepad grant alone, its clock probe is echoed, and the stream runs on. The
/// same device's next pad hello ends its first. A device that may send no controller is
/// refused in words. Unpairing ends the pad session.
#[test]
fn a_pad_session_runs_beside_a_stream() {
    use crate::session_status::pads;
    let _registry = crate::session_status::tests::registry_lock();
    let _serial = SESSION_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let store = access_store_path("pad");
    let _ = std::fs::remove_file(&store);
    let np = Arc::new(NativePairing::load_with(Some(store.clone()), None, false).unwrap());
    let tv = device(&np, "Living Room TV", GRANT_ALL);
    let phone = device(&np, "Phone", GRANT_ALL);
    let phone_fp = hex::encode(endpoint::fingerprint_of_pem(&phone.0).unwrap());
    let viewer = device(&np, "Viewer", GRANT_PRESET_VIEW_ONLY);
    let host = up(PORT, spawn_access_host(PORT, 4, np.clone()));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (stream, _send, _recv, _welcome, _media) = raw_session(PORT, (&tv.0, &tv.1)).await;

        let ((pad, mut send, mut recv, _media), answer) =
            tokio::time::timeout(HANG, pad_dial(PORT, &phone))
                .await
                .expect("a pad hello waits for no slot");
        assert!(answer.features.has(registry::FEATURE_PAD_SESSION));
        assert!(answer.features.has(registry::FEATURE_PAD_WRITES));
        assert_eq!(answer.welcome.grants, GRANT_GAMEPAD);
        assert_eq!(answer.suite, None, "no media to seal");
        v2io::send(&mut send, &Ready {}).await.expect("Ready");
        v2io::send(&mut send, &ClockProbe { t1_ns: 7 })
            .await
            .expect("clock probe");
        let echo = async {
            loop {
                let (ty, body) = recv.read_frame().await.expect("the echo");
                if let Ok(echo) = msg::decode::<ClockEcho>(ty, &body) {
                    break echo;
                }
            }
        };
        let echo = tokio::time::timeout(HANG, echo).await.expect("an echo");
        assert_eq!(echo.t1_ns, 7);
        eventually("the pad session is listed", || pads::count() == 1).await;
        assert!(stream.close_reason().is_none(), "the stream runs on");

        // The phone's link drops and it dials again: the earlier session ends for the new one.
        let ((again, mut send, _recv, _media), _) =
            tokio::time::timeout(HANG, pad_dial(PORT, &phone))
                .await
                .expect("the second pad hello is answered");
        assert_eq!(
            pads::count(),
            0,
            "the answer waits for the earlier pads to go"
        );
        v2io::send(&mut send, &Ready {}).await.expect("Ready");
        tokio::time::timeout(HANG, pad.closed())
            .await
            .expect("the earlier pad session is closed");
        eventually("one pad session is left", || pads::count() == 1).await;

        let (refused, mut send, _recv, _media) = raw_dial(PORT, (&viewer.0, &viewer.1)).await;
        v2io::send(
            &mut send,
            &PadHello(plain_hello(None, FeatureSet::default())),
        )
        .await
        .expect("PadHello");
        let code = tokio::time::timeout(HANG, closed_app_code(&refused))
            .await
            .expect("a device without the gamepad grant is refused");
        assert_eq!(
            code,
            punktfunk_core::reject::RejectReason::Denied.close_code()
        );
        let said = refusal_frame(&refused).await.expect("the refusal's words");
        assert_eq!(said.reason_id, "close_pad_not_allowed");

        assert_eq!(crate::session_status::stop_by_fingerprint(&phone_fp), 1);
        tokio::time::timeout(HANG, again.closed())
            .await
            .expect("unpairing ends the pad session");
        eventually("no pad session is left", || pads::count() == 0).await;
        assert!(stream.close_reason().is_none(), "the stream runs on");
        stream.close(QUIT_CODE.into(), b"");
    });
    let _ = std::fs::remove_file(&store);
    host.join().unwrap().unwrap();
}
