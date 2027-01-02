//! One browser session: device-key admission on a WebTransport stream, then the native session.
//!
//! **Identity, with no client certificate.** The browser speaks first — a stream it opens does
//! not reach the host until it writes on it, so a host that greeted first would wait for a client
//! that was waiting for it. A first-time browser sends a `PairRequest` carrying its WebCrypto
//! device key; any other opens with `Hello`, and a host that requires pairing answers that with
//! an [`AuthChallenge`] rather than a `Welcome`. The signature that comes back is looked up in
//! the same store native clients live in. What mTLS does per packet, this does once.
//!
//! Admitted, the browser is a native client: the same `Hello` bytes, the same control stream
//! (as a [`crate::native::link::CtlSend`] pair) and the same pipeline run through
//! [`crate::native::run_admitted`], with video on a [`WebTransportPlane`] instead of a UDP
//! socket. Nothing below admission is browser-specific, and a second copy of the session is the
//! thing this file must never grow back into.

use super::{Serving, WebTransportPlane};
use crate::https::{sha256, DeviceKey, KeyAlgorithm};
use crate::native::link::{CtlReader, CtlRecv, CtlSend, SessionLink, V2Session};
use crate::native::{DataPlane, Served};
use crate::native_pairing::Via;
use anyhow::{Context, Result};
use punktfunk_core::quic::v2::hello::ClientHello;
use punktfunk_core::quic::v2::io as v2io;
use punktfunk_core::quic::v2::msg::decode;
use punktfunk_core::quic::{
    auth_signed_message, pair_signed_message, AuthChallenge, AuthResponse, PairRequest,
};
use punktfunk_core::reject::RejectReason;
use rand::Rng;
use std::sync::Arc;
use wtransport::Connection;

/// A refusal with the close code the native plane would use for it. Anything that is not one
/// of these closes as [`punktfunk_core::reject::SETUP_FAILED_CLOSE_CODE`].
#[derive(Debug)]
pub(crate) struct Refusal {
    pub(crate) code: u32,
    pub(crate) what: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.what)
    }
}

impl std::error::Error for Refusal {}

fn refused(code: u32, what: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Refusal {
        code,
        what: what.into(),
    })
}

fn rejected(reason: RejectReason) -> anyhow::Error {
    refused(reason.close_code(), reason.to_string())
}

/// Admit the browser, then run the native session on its connection.
///
/// `sem` is the pool the native plane draws from: a browser holds a session slot, not a
/// browser slot. The slot is taken once admission returns, so a peer that stalls before its
/// device signature holds none. An unpaired device takes one only on approval. A full host
/// waits here with the session accepted; the plane's keep-alive holds the path meanwhile.
/// `via` can make its knock and pairing strict. `unadmitted` is given back once admission
/// returns, or for a knock once the console decides it. A session a full plane evicted first
/// ends there.
pub(crate) async fn run(
    conn: Connection,
    serving: Arc<Serving>,
    sem: Arc<tokio::sync::Semaphore>,
    via: Arc<Via>,
    unadmitted: super::UnadmittedSlot,
) -> Result<Served> {
    let admitted = admit_session(&conn, &serving, &via).await?;
    let Some(Admitted {
        link,
        mut tx,
        rx,
        first,
        knock,
    }) = admitted
    else {
        return Ok(Served::Session);
    };
    if let Some(label) = &knock {
        let fp = link
            .peer_fingerprint()
            .context("a knock is keyed by its device")?;
        let pairing = &serving.plane.pairing;
        crate::native::wait_for_approval(
            &link,
            Some(&mut tx),
            pairing,
            label,
            &hex::encode(fp),
            &first,
        )
        .await?
        .map_err(rejected)?;
    }
    anyhow::ensure!(
        unadmitted.admit(),
        "closed before admission: the plane is full"
    );
    let permit = crate::native::slot_while_connected(&link, &sem).await?;
    let plane = WebTransportPlane::new(conn, link.v2_session().clone());
    crate::native::run_admitted(
        link,
        tx,
        rx,
        first,
        &serving.host,
        DataPlane::Web(plane),
        permit,
    )
    .await
}

/// Each step a browser takes before admission, the session request included: a peer still
/// silent after this holds a slot, not a handshake.
pub(super) const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// A browser past admission: its link, and the control stream with the first message read.
struct Admitted {
    link: SessionLink,
    tx: CtlSend,
    rx: CtlReader,
    first: ClientHello,
    /// The name it asks for access under, when the host does not admit this device yet.
    knock: Option<String>,
}

/// The control stream, its first message, and the device behind it.
///
/// The link comes back keyed by the fingerprint the device signature proved, so the session's
/// per-device decisions — mode cap, game re-adopt, its own stale session — see a browser as they
/// see a native client. A device the host does not admit, never paired or expired, comes back as
/// a knock. `None` once a `PairRequest` has run: pairing is its own connection, as on the native
/// plane, so a browser reconnects to stream. A relayed hello that could bring an account password
/// is refused before the challenge.
async fn admit_session(
    conn: &Connection,
    serving: &Serving,
    via: &Arc<Via>,
) -> Result<Option<Admitted>> {
    let (tx, mut rx) = tokio::time::timeout(HANDSHAKE_TIMEOUT, conn.accept_bi())
        .await
        .context("control stream: handshake timeout")?
        .context("accept control stream")?;
    // The stream says it is control, then carries frames as the native plane's does.
    let ty = tokio::time::timeout(HANDSHAKE_TIMEOUT, v2io::read_stream_type(&mut rx))
        .await
        .context("stream type: handshake timeout")?
        .context("read the stream type")?;
    anyhow::ensure!(
        ty == punktfunk_core::quic::v2::registry::STREAM_CONTROL,
        "first stream is type {ty}, not control"
    );
    let session = Arc::new(V2Session::new());
    let (mut tx, mut rx) = (CtlSend::Web(tx), CtlReader::new(CtlRecv::Web(rx)));
    let (ty, body) = tokio::time::timeout(HANDSHAKE_TIMEOUT, rx.read_frame())
        .await
        .context("first message: handshake timeout")?
        .context("read the first message")?;

    if let Ok(req) = decode::<PairRequest>(ty, &body) {
        pair(conn, tx, rx, req, serving, via).await?;
        return Ok(None);
    }
    let first = decode::<ClientHello>(ty, &body)
        .map_err(|e| anyhow::anyhow!("ClientHello decode: {e:?}"))?;
    let link = |fp| SessionLink::Web(conn.clone(), fp, session.clone(), via.clone());
    crate::native::unlock::refuse_relayed_hello(&link(None), &first, &serving.host.profiles)
        .await?;

    // Nothing is offered until the device answers. The nonce is fresh per connection, so a
    // captured response does not open a second one. Off (`serve --open`), the browser is as
    // anonymous as a native client would be, and the trust record enforces nothing.
    let (device_fp, knock) = if serving.plane.require_pairing {
        let mut nonce = [0u8; 32];
        rand::rng().fill_bytes(&mut nonce);
        // Bounded too: the write waits on the peer's stream credit.
        tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            v2io::send(&mut tx, &AuthChallenge { nonce }),
        )
        .await
        .context("AuthChallenge: handshake timeout")?
        .context("write AuthChallenge")?;
        let (ty, body) = tokio::time::timeout(HANDSHAKE_TIMEOUT, rx.read_frame())
            .await
            .context("AuthResponse: handshake timeout")?
            .context("read AuthResponse")?;
        let auth = decode::<AuthResponse>(ty, &body).map_err(|_| {
            refused(
                punktfunk_core::reject::PAIR_NO_IDENTITY_CLOSE_CODE,
                "this host requires pairing — no device signature",
            )
        })?;
        let (key, alg) = verify(&auth, &nonce, serving)?;
        if serving.plane.pairing.refuses(Some(alg)) {
            serving.plane.pairing.note_refused(&hex::encode(key));
            return Err(rejected(RejectReason::IdentityRequired));
        }
        // The session is keyed by the record's name, whichever key of the device signed. A key
        // the device moved away from opens nothing; the browser pairs again.
        let Some(fp_hex) = serving
            .plane
            .pairing
            .device_hex(&hex::encode(key), Some(alg))
        else {
            return Err(rejected(RejectReason::IdentityRequired));
        };
        let fp = <[u8; 32] as hex::FromHex>::from_hex(&fp_hex)
            .context("a paired device's name is not 32 hex bytes")?;
        // `admits`, not `list`: an expired record knocks like an unpaired device, and
        // re-approval is the re-grant.
        let now = crate::clock::unix_secs();
        let knock = match serving.plane.pairing.admits(&fp_hex, now) {
            Some(_) => {
                tracing::info!(fingerprint = %fp_hex, "browser authenticated");
                // A record with no page gets this one, so a page that works today stays familiar.
                if let Some(origin) = &via.origin {
                    serving.plane.pairing.remember_origin(&fp_hex, origin);
                }
                None
            }
            None => Some(knock_label(&first, &fp_hex)),
        };
        (Some(fp), knock)
    } else {
        (None, None)
    };
    Ok(Some(Admitted {
        link: link(device_fp),
        tx,
        rx,
        first,
        knock,
    }))
}

/// The console label for an unpaired browser, from its `ClientHello`.
fn knock_label(first: &ClientHello, fp_hex: &str) -> String {
    let name = first.hello.name.as_deref().unwrap_or("");
    crate::native_pairing::sanitize_device_name(name, fp_hex)
}

/// Does the device hold the key it names, signed over this nonce on this channel? Returns that
/// key's fingerprint and algorithm. A P-256, P-384 or ML-DSA-87 key ([`DeviceKey`]).
///
/// Checked before the pairing store is asked anything. A fingerprint is a public value anyone
/// can replay, so an unproven one may neither stream nor knock under a paired device's name.
fn verify(
    auth: &AuthResponse,
    nonce: &[u8; 32],
    serving: &Serving,
) -> Result<([u8; 32], KeyAlgorithm)> {
    let msg = auth_signed_message(&serving.cert_hash, nonce);
    let key = DeviceKey::parse(&auth.device_key)
        .context("device key is not a P-256, P-384 or ML-DSA-87 SPKI")?;
    anyhow::ensure!(
        key.verifies(&msg, &auth.signature),
        "the device signature does not verify"
    );
    Ok((sha256(&auth.device_key), key.alg))
}

/// Pair a browser, then end the connection.
///
/// The identities are what makes this the native ceremony rather than a second one: the client's
/// is the SHA-256 of the device key it just sent, the host's is the hash of the certificate this
/// endpoint presented — which the browser had to pin to connect at all, so a man in the middle
/// cannot hold it without the host's private key. A relayed attempt, or one from an unfamiliar
/// public page, is strict. A paired device keeps its page on its record. Only a request the
/// device key signed pairs an existing record again; an unsigned one is told to update.
async fn pair(
    conn: &Connection,
    tx: CtlSend,
    rx: CtlReader,
    req: PairRequest,
    serving: &Serving,
    via: &Arc<Via>,
) -> Result<()> {
    let key = DeviceKey::parse(&req.device_key)
        .context("a browser must pair with a P-256, P-384 or ML-DSA-87 device key")?;
    let alg = key.alg;
    // A key this host admits nowhere is not paired: the PIN would be spent on a record that
    // opens nothing. The page is an older one.
    if serving.plane.pairing.refuses(Some(alg)) {
        return Err(rejected(RejectReason::WireVersionMismatch));
    }
    // The class picks the clock and tells the peer nothing. The charge comes before arming is
    // consulted, on every outcome: otherwise this plane answers "is pairing armed?" for free, to
    // anyone. A stranger's attempts hold only the strict clock.
    let source = via.classify(Some(conn.remote_address().ip()));
    if !serving.pairing_clocks.charge(source) {
        return Err(refused(
            punktfunk_core::reject::PAIR_RATE_LIMITED_CLOSE_CODE,
            "pairing rate-limited — retry shortly",
        ));
    }
    let client_fp = sha256(&req.device_key);
    // Anyone can name a paired browser's public key, so only a signature over this request
    // pairs its record again. An unsigned request still pairs a new browser.
    let signed = pair_signed_message(&serving.cert_hash, &req.spake_a, &req.name);
    if !req.device_sig.is_empty() && !key.verifies(&signed, &req.device_sig) {
        return Err(refused(
            punktfunk_core::reject::PAIR_DENIED_CLOSE_CODE,
            "the device key's signature over the pairing request does not verify",
        ));
    }
    let pairing = &serving.plane.pairing;
    if req.device_sig.is_empty() && pairing.paired_as(&hex::encode(client_fp)).is_some() {
        return Err(rejected(RejectReason::WireVersionMismatch));
    }
    let pin = match serving
        .plane
        .pairing
        .pin_for_attempt(&hex::encode(client_fp), source)
    {
        crate::native_pairing::PinAttempt::Pin(pin) => pin,
        crate::native_pairing::PinAttempt::Disarmed => {
            return Err(refused(
                punktfunk_core::reject::PAIR_NOT_ARMED_CLOSE_CODE,
                "pairing is not armed — arm it in the console, then retry",
            ))
        }
        crate::native_pairing::PinAttempt::BoundToOther => {
            return Err(refused(
                punktfunk_core::reject::PAIR_BOUND_OTHER_CLOSE_CODE,
                "pairing is armed for a different device",
            ))
        }
        // Same rule as the native plane: an open window is for the device in the operator's
        // hands, so a browser knocking from the internet reads as not armed.
        crate::native_pairing::PinAttempt::UnboundForWan => {
            return Err(refused(
                punktfunk_core::reject::PAIR_NOT_ARMED_CLOSE_CODE,
                "pairing is not armed for this device — arm a PIN bound to its fingerprint",
            ))
        }
    };
    crate::native::pair_ceremony(
        &crate::native::link::SessionLink::Web(
            conn.clone(),
            None,
            Arc::new(V2Session::new()),
            via.clone(),
        ),
        crate::native::PairWire::V2 { send: tx, recv: rx },
        req,
        &client_fp,
        (&serving.cert_hash, crate::native::Tells::Nothing),
        &serving.plane.pairing,
        &pin,
    )
    .await?;
    // The record is named by the browser's first key, and lists the algorithm of this one.
    let record = pairing.device_hex(&hex::encode(client_fp), Some(alg));
    if let (Some(record), Some(origin)) = (record, &via.origin) {
        pairing.remember_origin(&record, origin);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_pairing::Relay;
    use pf_seats::ipc::{ApiError, Command, CommandResult};
    use punktfunk_core::quic::auth_signed_message;
    use punktfunk_core::quic::v2::hello::ClientHello;
    use punktfunk_core::quic::v2::msg::V2Message;
    use punktfunk_core::quic::{Hello, Refused};
    use rcgen::{KeyPair, PublicKeyData as _, SigningKey as _, PKCS_ECDSA_P384_SHA384};

    fn store(tag: &str) -> Arc<crate::native_pairing::NativePairing> {
        let path = crate::test_support::scratch().join(format!("pf-wt-auth-{tag}.json"));
        Arc::new(crate::native_pairing::NativePairing::load_with(Some(path), None, false).unwrap())
    }

    fn serving(pairing: Arc<crate::native_pairing::NativePairing>) -> Serving {
        Serving {
            plane: crate::webtransport::Plane {
                bind: "127.0.0.1:9778".parse().unwrap(),
                sans: Vec::new(),
                origins: Vec::new(),
                identity: crate::identity::ephemeral().unwrap(),
                pairing: pairing.clone(),
                require_pairing: true,
            },
            cert_hash: [0x11; 32],
            pairing_clocks: Default::default(),
            host: crate::native::SessionHost::for_tests(pairing, crate::native::test_profiles()),
        }
    }

    fn respond(key: &KeyPair, binding: &[u8; 32], nonce: &[u8; 32]) -> AuthResponse {
        let device_key = key.subject_public_key_info();
        let signature = key.sign(&auth_signed_message(binding, nonce)).unwrap();
        AuthResponse {
            device_key,
            signature,
        }
    }

    /// A signature proves the key only over *this* nonce on *this* connection, and yields that
    /// key's own fingerprint: a second key cannot claim someone else's.
    #[test]
    fn a_device_proves_its_key_over_this_nonce_on_this_channel() {
        let s = serving(store("verify"));
        let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let nonce = [0x77u8; 32];
        let auth = respond(&key, &s.cert_hash, &nonce);
        assert_eq!(
            verify(&auth, &nonce, &s).unwrap(),
            (sha256(&key.subject_public_key_info()), KeyAlgorithm::P256),
            "the session is keyed by the device fingerprint"
        );
        for alg in [&PKCS_ECDSA_P384_SHA384, &rcgen::PKCS_ML_DSA_87] {
            let key = KeyPair::generate_for(alg).unwrap();
            let auth = respond(&key, &s.cert_hash, &nonce);
            let (fp, _) = verify(&auth, &nonce, &s).unwrap();
            assert_eq!(fp, sha256(&key.subject_public_key_info()));
        }

        assert!(verify(&auth, &[0x78; 32], &s).is_err(), "replayed nonce");
        let mut elsewhere = serving(store("verify-elsewhere"));
        elsewhere.cert_hash = [0x22; 32];
        assert!(
            verify(&auth, &nonce, &elsewhere).is_err(),
            "a response captured on one connection must not open another"
        );

        // Another key's signature proves that key, never this one's fingerprint.
        let other = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let mut claimed = respond(&other, &s.cert_hash, &nonce);
        claimed.device_key = auth.device_key.clone();
        assert!(verify(&claimed, &nonce, &s).is_err());

        let mut bent = auth.clone();
        let last = bent.signature.len() - 1;
        bent.signature[last] ^= 0xff;
        assert!(verify(&bent, &nonce, &s).is_err());
    }

    /// The `ClientHello` frame a browser opens a session with.
    fn hello(name: &str, launch: Option<&str>) -> Vec<u8> {
        client_hello(name, launch).encode_v2()
    }

    /// [`hello`] before it is encoded.
    fn client_hello(name: &str, launch: Option<&str>) -> ClientHello {
        use punktfunk_core::config::{CompositorPref, GamepadPref};
        let hello = Hello {
            mode: punktfunk_core::Mode {
                width: 1280,
                height: 720,
                refresh_hz: 60,
                refresh_mhz: 0,
            },
            compositor: CompositorPref::Auto,
            gamepad: GamepadPref::Auto,
            bitrate_kbps: 0,
            name: Some(name.into()),
            launch: launch.map(Into::into),
            video_caps: 0,
            audio_channels: 2,
            video_codecs: 0,
            preferred_codec: punktfunk_core::quic::CodecPreference::None,
            display_hdr: None,
            client_caps: 0,
            max_shard_payload: 0,
            audio_rate_hz: punktfunk_core::audio::SAMPLE_RATE_HZ,
            audio_bits: punktfunk_core::audio::pcm::BITS_16,
            audio_layout: 0,
            video_fit: 0,
            audio_bitstreams: 0,
        };
        ClientHello {
            rollover: None,
            vr: None,
            stamp_error_us: None,
            take_over: false,
            hello,
            client_label: None,
            abr_features: 0,
            preset: None,
            link: Default::default(),
            probe_only: false,
            pyrowave_bpp_x100: 0,
            slices: 0,
            resume: None,
            suites: Vec::new(),
            features: Default::default(),
            profile: None,
            access_only: false,
            screens: Vec::new(),
            view: None,
            screen_wish: None,
            display_mm: None,
            monitor_mm: None,
            platform: None,
        }
    }

    /// [`loopback_from`] for a browser no page server relays.
    fn loopback() -> (
        wtransport::Endpoint<wtransport::endpoint::endpoint_side::Server>,
        impl std::future::Future<
            Output = (
                wtransport::Connection,
                wtransport::SendStream,
                punktfunk_core::quic::v2::io::FrameReader<wtransport::RecvStream>,
            ),
        >,
    ) {
        loopback_from(None)
    }

    /// A host endpoint on loopback, and a browser that dials its `/pf2` and opens the control
    /// stream. `relayed` is what a page server between them says of the browser's address.
    fn loopback_from(
        relayed: Option<&str>,
    ) -> (
        wtransport::Endpoint<wtransport::endpoint::endpoint_side::Server>,
        impl std::future::Future<
            Output = (
                wtransport::Connection,
                wtransport::SendStream,
                punktfunk_core::quic::v2::io::FrameReader<wtransport::RecvStream>,
            ),
        >,
    ) {
        let identity = wtransport::Identity::self_signed(["localhost"]).unwrap();
        let cert = identity.certificate_chain().as_slice()[0].hash();
        let loopback: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let server = wtransport::Endpoint::server(
            wtransport::ServerConfig::builder()
                .with_bind_address(loopback)
                .with_identity(identity)
                .build(),
        )
        .unwrap();
        let port = server.local_addr().unwrap().port();
        let mut to =
            wtransport::endpoint::ConnectOptions::builder(format!("https://127.0.0.1:{port}/pf2"));
        if let Some(addr) = relayed {
            to = to.add_header(punktfunk_core::provenance::CLIENT_ADDR_HEADER, addr);
        }
        let browser = async move {
            let conn = wtransport::Endpoint::client(
                wtransport::ClientConfig::builder()
                    .with_bind_address(loopback)
                    .with_server_certificate_hashes([cert])
                    .build(),
            )
            .unwrap()
            .connect(to.build())
            .await
            .unwrap();
            let (mut tx, rx) = conn.open_bi().await.unwrap().await.unwrap();
            use punktfunk_core::quic::v2::{io, registry};
            io::write_stream_type(&mut tx, registry::STREAM_CONTROL)
                .await
                .unwrap();
            (conn, tx, io::FrameReader::new(rx))
        };
        (server, browser)
    }

    /// One browser dial over loopback WebTransport, up to admission; `first` is the browser's
    /// first control frame. The browser's end is returned too: dropping it would close the
    /// session under the test.
    async fn admit_over_loopback(
        s: &Serving,
        key: &KeyPair,
        first: &[u8],
        via: Via,
    ) -> (
        wtransport::Connection,
        punktfunk_core::quic::v2::io::FrameReader<wtransport::RecvStream>,
        Admitted,
    ) {
        let (server, dial) = loopback();
        let browser = async {
            let (conn, mut tx, mut rx) = dial.await;
            use punktfunk_core::quic::v2::{io, msg};
            tx.write_all(first).await.unwrap();
            let (ty, body) = rx.read_frame().await.unwrap();
            let nonce = msg::decode::<AuthChallenge>(ty, &body).unwrap().nonce;
            io::send(&mut tx, &respond(key, &s.cert_hash, &nonce))
                .await
                .unwrap();
            (conn, rx)
        };
        let host = async {
            let conn = server.accept().await.await.unwrap().accept().await.unwrap();
            admit_session(&conn, s, &Arc::new(via))
                .await
                .unwrap()
                .expect("a session, not a pairing")
        };
        let ((conn, rx), admitted) = tokio::join!(browser, host);
        (conn, rx, admitted)
    }

    /// One `PairRequest` over loopback WebTransport, by `relay`; returns the refusal's close
    /// code. Pairing is never armed here, so an answered attempt reads "not armed".
    async fn pair_over_loopback(s: &Serving, relay: Relay) -> u32 {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        send_pair_request(s, relay, unsigned(&key)).await
    }

    /// A pairing request for `key` with no signature by it.
    fn unsigned(key: &KeyPair) -> PairRequest {
        PairRequest {
            name: "Safari on Mac".into(),
            spake_a: vec![0; 33],
            device_key: key.subject_public_key_info(),
            rollover: None,
            device_sig: Vec::new(),
        }
    }

    /// [`pair_over_loopback`] for a request the test built.
    async fn send_pair_request(s: &Serving, relay: Relay, req: PairRequest) -> u32 {
        let (server, dial) = loopback();
        let browser = async {
            let (conn, mut tx, _rx) = dial.await;
            tx.write_all(&req.encode_v2()).await.unwrap();
            conn
        };
        let host = async {
            let conn = server.accept().await.await.unwrap().accept().await.unwrap();
            let via = Arc::new(Via {
                relay,
                ..Via::DIRECT
            });
            let Err(e) = admit_session(&conn, s, &via).await else {
                panic!("refused");
            };
            e.downcast_ref::<Refusal>().expect("a typed refusal").code
        };
        tokio::join!(browser, host).1
    }

    /// A stranger relayed through a page server every second holds only the strict clock: a
    /// direct attempt from the home network is still answered.
    #[tokio::test]
    async fn relayed_pairing_attempts_leave_the_local_clock_free() {
        use punktfunk_core::reject::{PAIR_NOT_ARMED_CLOSE_CODE, PAIR_RATE_LIMITED_CLOSE_CODE};
        let s = serving(store("clocks"));
        let lan = Relay::For("192.168.1.20".parse().unwrap());
        assert_eq!(pair_over_loopback(&s, lan).await, PAIR_NOT_ARMED_CLOSE_CODE);
        assert_eq!(
            pair_over_loopback(&s, Relay::Unnamed).await,
            PAIR_RATE_LIMITED_CLOSE_CODE,
            "relayed attempts share the strict clock"
        );
        assert_eq!(
            pair_over_loopback(&s, Relay::Direct).await,
            PAIR_NOT_ARMED_CLOSE_CODE,
            "a direct loopback attempt runs on the local clock"
        );
    }

    /// A request naming a paired browser's key pairs that record again only with the key's
    /// signature over the request. Unsigned, it is told to update; signed by another key or over
    /// another name, it is denied. An unsigned request for a new key goes on as before. Pairing
    /// is never armed here, so "not armed" means the request passed the signature check.
    #[tokio::test]
    async fn only_a_signed_request_pairs_a_browser_again() {
        use punktfunk_core::reject::{PAIR_DENIED_CLOSE_CODE, PAIR_NOT_ARMED_CLOSE_CODE};
        let np = store("repair");
        let victim = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let name = hex::encode(sha256(&victim.subject_public_key_info()));
        np.add("Enrico's browser", &name).unwrap();
        // A fresh serving per attempt: each has its own pairing clock.
        let attempt = |req| {
            let s = serving(np.clone());
            async move { send_pair_request(&s, Relay::Direct, req).await }
        };
        let binding = serving(np.clone()).cert_hash;
        let sign = |key: &KeyPair, name: &str| {
            key.sign(&pair_signed_message(&binding, &[7; 33], name))
                .unwrap()
        };
        let request = |name: &str, device_sig| PairRequest {
            name: name.into(),
            spake_a: vec![7; 33],
            device_key: victim.subject_public_key_info(),
            rollover: None,
            device_sig,
        };

        let too_old = RejectReason::WireVersionMismatch.close_code();
        assert_eq!(attempt(request("Squat", Vec::new())).await, too_old);
        let other = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let forged = request("Squat", sign(&other, "Squat"));
        assert_eq!(attempt(forged).await, PAIR_DENIED_CLOSE_CODE);
        let renamed = request("Squat", sign(&victim, "Enrico's browser"));
        assert_eq!(attempt(renamed).await, PAIR_DENIED_CLOSE_CODE);
        let signed = request("Enrico's browser", sign(&victim, "Enrico's browser"));
        assert_eq!(attempt(signed).await, PAIR_NOT_ARMED_CLOSE_CODE);
        let s = serving(np.clone());
        assert_eq!(
            pair_over_loopback(&s, Relay::Direct).await,
            PAIR_NOT_ARMED_CLOSE_CODE
        );
        assert_eq!(np.list()[0].name, "Enrico's browser");
    }

    /// A host that admits no P-256 key pairs none: the page is told it is too old, before the
    /// pairing clock is charged.
    #[tokio::test]
    async fn a_p256_key_is_not_paired_once_p256_is_refused() {
        let np = store("refused-pair");
        let s = serving(np);
        let too_old = RejectReason::WireVersionMismatch.close_code();
        let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        for _ in 0..2 {
            let refused = send_pair_request(&s, Relay::Unnamed, unsigned(&key)).await;
            assert_eq!(refused, too_old);
        }
    }

    /// An admitted browser is its device for the rest of the session, as a native client is its
    /// certificate. Over a real WebTransport connection, because the link is what carries it.
    #[tokio::test]
    async fn an_admitted_browser_is_keyed_by_its_device() {
        let np = store("keyed");
        let s = serving(np.clone());
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let fp = sha256(&key.subject_public_key_info());
        np.add("Enrico's browser", &hex::encode(fp)).unwrap();

        let first = hello("Safari on Mac", None);
        let (_browser, _rx, admitted) = admit_over_loopback(&s, &key, &first, Via::DIRECT).await;
        assert!(admitted.link.is_web());
        assert_eq!(admitted.link.peer_fingerprint(), Some(fp));
        assert!(admitted.knock.is_none(), "a paired device streams at once");
    }

    /// A page server is one address for every browser behind it. A browser is on the path of
    /// the visitor the page server names, and one it names nobody for stays at its address.
    #[tokio::test]
    async fn a_relayed_browser_is_on_the_path_of_its_visitor() {
        let s = serving(store("visitor-path"));
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let first = hello("Safari on Mac", None);
        let visitor: std::net::IpAddr = "198.51.100.7".parse().unwrap();
        for (relay, named) in [
            (Relay::For(visitor), Some(visitor)),
            (Relay::Unnamed, None),
            (Relay::Direct, None),
        ] {
            let via = crate::webtransport::via(relay, None, &s);
            let (_browser, _rx, admitted) = admit_over_loopback(&s, &key, &first, via).await;
            let link = admitted.link;
            let peer = link.remote_address().ip();
            assert_eq!(link.path_ip(), named.unwrap_or(peer), "{relay:?}");
        }
    }

    /// A browser that registered a P-384 key is still its record when that key signs, and the
    /// signature makes it the record's pin.
    #[tokio::test]
    async fn a_browser_on_its_next_key_is_keyed_by_its_record() {
        let np = store("next-key");
        let s = serving(np.clone());
        let old = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let next = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let name = sha256(&old.subject_public_key_info());
        let next_fp = sha256(&next.subject_public_key_info());
        np.add("Enrico's browser", &hex::encode(name)).unwrap();
        assert!(np.hold_pin(&name, &next_fp));

        let first = hello("Safari on Mac", None);
        let (_browser, _rx, admitted) = admit_over_loopback(&s, &next, &first, Via::DIRECT).await;
        assert_eq!(admitted.link.peer_fingerprint(), Some(name));
        assert!(admitted.knock.is_none());
        let record = &np.list()[0];
        assert_eq!(record.pin, Some(hex::encode(next_fp)));
        assert_eq!(record.key_algorithm.as_deref(), Some("p384"));
    }

    /// A browser that signs in with a P-256 key is refused with the code that says to pair. One
    /// on a P-384 key is admitted.
    #[tokio::test]
    async fn a_refused_p256_browser_key_is_told_to_pair() {
        use punktfunk_core::quic::v2::{io, msg};
        let np = store("refuse-p256");
        let s = serving(np.clone());
        let old = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let first = hello("Safari on Mac", None);
        let (server, dial) = loopback();
        let browser = async {
            let (conn, mut tx, mut rx) = dial.await;
            tx.write_all(&first).await.unwrap();
            let (ty, body) = rx.read_frame().await.unwrap();
            let nonce = msg::decode::<AuthChallenge>(ty, &body).unwrap().nonce;
            io::send(&mut tx, &respond(&old, &s.cert_hash, &nonce))
                .await
                .unwrap();
            conn
        };
        let host = async {
            let conn = server.accept().await.await.unwrap().accept().await.unwrap();
            let Err(e) = admit_session(&conn, &s, &Arc::new(Via::DIRECT)).await else {
                panic!("a P-256 key must be refused");
            };
            e.downcast_ref::<Refusal>().expect("a typed refusal").code
        };
        let code = tokio::join!(browser, host).1;
        assert_eq!(code, RejectReason::IdentityRequired.close_code());

        let next = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let (_browser, _rx, admitted) = admit_over_loopback(&s, &next, &first, Via::DIRECT).await;
        assert!(admitted.link.is_web());
    }

    /// An ML-DSA-87 key and its signature are far larger than ECDSA's, and still fit the one
    /// frame a browser proves its key in.
    #[tokio::test]
    async fn a_browser_on_an_mldsa87_key_is_admitted() {
        let np = store("mldsa87");
        let s = serving(np.clone());
        let key = KeyPair::generate_for(&rcgen::PKCS_ML_DSA_87).unwrap();
        let fp = sha256(&key.subject_public_key_info());
        np.add("Enrico's browser", &hex::encode(fp)).unwrap();

        let first = hello("Chrome on Linux", None);
        let (_browser, _rx, admitted) = admit_over_loopback(&s, &key, &first, Via::DIRECT).await;
        assert_eq!(admitted.link.peer_fingerprint(), Some(fp));
        assert_eq!(np.list()[0].key_algorithm.as_deref(), Some("mldsa87"));
    }

    /// A page is familiar on a private address, under a local name, as a local file, in the
    /// plane's origin list or on a pairing record. Anything else, `null` included, is strict. A
    /// record never keeps `null` or an origin cut to fit, and a cut origin is strict even when
    /// its kept part reads as a local name.
    #[test]
    fn only_an_unfamiliar_public_page_is_strict() {
        let np = store("familiar");
        let mut s = serving(np.clone());
        s.plane.origins = vec!["https://play.example.com".into()];
        np.add("Enrico's browser", "aa11").unwrap();
        np.remember_origin("aa11", "https://web.punktfunk.io");
        let cap = |o: String| o.chars().take(Via::ORIGIN_CAP).collect::<String>();
        let cut = cap(format!("https://play.{}.example", "a".repeat(200)));
        let cut_local = cap(format!(
            "https://{}.{}.local.evil.example",
            "a".repeat(63),
            "b".repeat(50)
        ));
        assert!(cut_local.ends_with(".local") && crate::webtransport::local_origin(&cut_local));
        for (fp, page) in [("bb22", "null"), ("cc33", cut.as_str())] {
            np.add("Sandboxed page", fp).unwrap();
            np.remember_origin(fp, page);
            assert!(!np.knows_origin(page), "{page}");
        }
        let strict = |origin: Option<&str>| {
            crate::webtransport::via(Relay::Direct, origin.map(Into::into), &s).unfamiliar_origin
        };
        for familiar in [
            "https://192.168.1.10:8443",
            "https://[fd00::1]:8443",
            "https://desk.local",
            "http://localhost:5173",
            "file://",
            "https://play.example.com",
            "https://web.punktfunk.io",
        ] {
            assert!(!strict(Some(familiar)), "{familiar}");
        }
        for unfamiliar in [
            "https://evil.example",
            "https://8.8.8.8",
            "https://desk.local.evil.example",
            "null",
            cut.as_str(),
            cut_local.as_str(),
        ] {
            assert!(strict(Some(unfamiliar)), "{unfamiliar}");
        }
        assert!(
            !strict(None),
            "a client that is not a page is classified by its address"
        );
    }

    /// A page this host does not know cannot knock its way in with one click, even from the LAN.
    /// The row carries the page, and approve is refused for it.
    #[tokio::test]
    async fn a_knock_from_an_unfamiliar_page_is_strict_and_names_it() {
        use crate::native_pairing::{ApproveOutcome, KnockSource};
        let np = store("evil-page");
        let s = serving(np.clone());
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        let via = crate::webtransport::via(Relay::Direct, Some("https://evil.example".into()), &s);
        let first = hello("Chrome on Mac", None);
        let (_browser, _rx, admitted) = admit_over_loopback(&s, &key, &first, via).await;
        let label = admitted.knock.expect("an unpaired device knocks");

        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let park = crate::native::park_knock(
            &admitted.link,
            None,
            &np,
            &label,
            &fp_hex,
            &admitted.first,
            &sem,
        );
        let console = async {
            let pending = loop {
                if let Some(p) = np.pending().into_iter().find(|p| p.fingerprint == fp_hex) {
                    break p;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            };
            assert_eq!(
                pending.source,
                KnockSource::Wan,
                "a loopback peer, still strict"
            );
            assert_eq!(pending.origin.as_deref(), Some("https://evil.example"));
            assert!(pending.unfamiliar_origin && !pending.relayed);
            assert!(matches!(
                np.approve_pending(pending.id, None, None).unwrap(),
                ApproveOutcome::WanNeedsBoundPin {
                    unfamiliar_origin: true,
                    ..
                }
            ));
            assert!(np.deny_pending(pending.id));
        };
        let (parked, ()) = tokio::join!(park, console);
        assert!(parked.unwrap().is_err(), "denied");
    }

    /// A device paired before pages were kept gets its page on its next session, so the page it
    /// uses today stays familiar. A record that names a page keeps it.
    #[tokio::test]
    async fn a_paired_session_fills_in_a_missing_origin() {
        let np = store("fill-origin");
        let s = serving(np.clone());
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        np.add("Enrico's browser", &fp_hex).unwrap();
        let page = |origin: &str| Via {
            origin: Some(origin.into()),
            ..Via::DIRECT
        };
        let first = hello("Safari on Mac", None);
        let (_b, _rx, admitted) =
            admit_over_loopback(&s, &key, &first, page("https://play.example.com")).await;
        assert!(admitted.knock.is_none());
        assert!(np.knows_origin("https://play.example.com"));

        let (_b, _rx, _) =
            admit_over_loopback(&s, &key, &first, page("https://other.example.com")).await;
        assert!(np.knows_origin("https://play.example.com"));
        assert!(!np.knows_origin("https://other.example.com"));
    }

    /// Through the real accept loop: each first contact is answered with Retry, eight sessions
    /// from one address wait for admission, and the ninth is refused.
    #[tokio::test]
    async fn the_ninth_unadmitted_session_from_one_address_is_refused() {
        let s = Arc::new(serving(store("unadmitted")));
        let identity = wtransport::Identity::self_signed(["localhost"]).unwrap();
        let cert = identity.certificate_chain().as_slice()[0].hash();
        let loopback: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let server = wtransport::Endpoint::server(
            wtransport::ServerConfig::builder()
                .with_bind_address(loopback)
                .with_identity(identity)
                .build(),
        )
        .unwrap();
        let url = format!(
            "https://127.0.0.1:{}/pf2",
            server.local_addr().unwrap().port()
        );
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let browsers = async {
            let client = wtransport::Endpoint::client(
                wtransport::ClientConfig::builder()
                    .with_bind_address(loopback)
                    .with_server_certificate_hashes([cert])
                    .build(),
            )
            .unwrap();
            let mut waiting = Vec::new();
            for i in 0..super::super::UNADMITTED_PER_ADDR {
                let conn = client.connect(&url).await;
                waiting.push(conn.unwrap_or_else(|e| panic!("session {i}: {e}")));
            }
            let Err(ninth) = client.connect(&url).await else {
                panic!("the ninth is refused");
            };
            assert!(ninth.to_string().contains("refused"), "{ninth}");
            waiting
        };
        tokio::select! {
            () = crate::webtransport::accept_loop(&server, s.clone(), sem, Default::default()) => unreachable!(),
            waiting = browsers => drop(waiting),
        }
    }

    /// An unpaired browser asks for access under its `Hello` name, waits without a session slot,
    /// and the console's approval admits this same connection.
    #[tokio::test]
    async fn an_unpaired_browser_knocks_and_approval_admits_it() {
        let np = store("knock");
        let s = serving(np.clone());
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        let first = hello("Safari on Mac", None);
        let (_browser, _rx, admitted) = admit_over_loopback(&s, &key, &first, Via::DIRECT).await;
        let label = admitted.knock.expect("an unpaired device knocks");
        assert_eq!(label, "Safari on Mac");

        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let park = crate::native::park_knock(
            &admitted.link,
            None,
            &np,
            &label,
            &fp_hex,
            &admitted.first,
            &sem,
        );
        let console = async {
            let pending = loop {
                if let Some(p) = np.pending().into_iter().find(|p| p.fingerprint == fp_hex) {
                    break p;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            };
            assert_eq!(pending.name, "Safari on Mac");
            assert_eq!(sem.available_permits(), 1, "a parked knock holds no slot");
            np.approve_pending(pending.id, None, None).unwrap();
        };
        let (parked, ()) = tokio::join!(park, console);
        let _slot = parked
            .unwrap()
            .expect("approval admits the parked connection");
        assert_eq!(
            sem.available_permits(),
            0,
            "the admitted session holds its slot again"
        );
    }

    /// A knock keeps its unadmitted slot while the console decides, so parked knocks count
    /// against the plane's cap. A denial gives it back.
    #[tokio::test]
    async fn a_parked_knock_holds_its_unadmitted_slot() {
        let np = store("parked-slot");
        let s = Arc::new(serving(np.clone()));
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        let pool = Arc::new(super::super::Unadmitted::default());
        let (server, dial) = loopback();
        let browser = async {
            let (conn, mut tx, mut rx) = dial.await;
            use punktfunk_core::quic::v2::{io, msg};
            tx.write_all(&hello("Safari on Mac", None)).await.unwrap();
            let (ty, body) = rx.read_frame().await.unwrap();
            let nonce = msg::decode::<AuthChallenge>(ty, &body).unwrap().nonce;
            io::send(&mut tx, &respond(&key, &s.cert_hash, &nonce))
                .await
                .unwrap();
            (conn, tx, rx)
        };
        let host = async {
            let conn = server.accept().await.await.unwrap().accept().await.unwrap();
            let (slot, _evicted) = pool.take(conn.remote_address().ip()).unwrap();
            let sem = Arc::new(tokio::sync::Semaphore::new(1));
            run(conn, s.clone(), sem, Arc::new(Via::DIRECT), slot).await
        };
        let console = async {
            let pending = loop {
                if let Some(p) = np.pending().into_iter().find(|p| p.fingerprint == fp_hex) {
                    break p;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            };
            assert_eq!(pool.held(), 1, "a parked knock holds its slot");
            assert!(np.deny_pending(pending.id));
        };
        let (_browser, ran, ()) = tokio::join!(browser, host, console);
        assert!(ran.is_err(), "denied");
        assert_eq!(pool.held(), 0);
    }

    /// A browser's close code reaches the session: `QUIT_CLOSE_CODE` is how a player ends the
    /// title rather than leaving it running.
    #[tokio::test]
    async fn a_browser_link_reports_the_close_code() {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let s = serving(store("closed"));
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        s.plane.pairing.add("Enrico's browser", &fp_hex).unwrap();
        let first = hello("Safari on Mac", None);
        let (browser, _rx, admitted) = admit_over_loopback(&s, &key, &first, Via::DIRECT).await;
        let quit = punktfunk_core::quic::QUIT_CLOSE_CODE;
        browser.close(wtransport::VarInt::from_u32(quit), b"");
        let closed =
            tokio::time::timeout(std::time::Duration::from_secs(5), admitted.link.closed())
                .await
                .expect("the close reaches the host");
        assert!(closed.closed_with(quit), "{closed}");
    }

    /// A browser reads why the host refused it: WebKit shows a page nothing of a close reason, so
    /// the typed refusal rides its own stream, as the `Refused` frame. Here the device may not
    /// launch titles, and asks to.
    #[tokio::test]
    async fn a_browser_reads_why_its_launch_was_refused() {
        use punktfunk_core::quic::v2::msg::V2Message;
        use punktfunk_core::quic::{Refused, GRANT_ALL, GRANT_LAUNCH};
        let np = store("pf2-refused");
        let s = serving(np.clone());
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let no_launch = crate::native_pairing::Access {
            grants: GRANT_ALL & !GRANT_LAUNCH,
            expires_unix: None,
            until_disconnect: false,
        };
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        np.add_with_access("Enrico's browser", &fp_hex, Some(no_launch))
            .unwrap();
        let first = hello("Safari on Mac", Some("steam:570"));
        let (browser, _rx, admitted) = admit_over_loopback(&s, &key, &first, Via::DIRECT).await;
        let Admitted {
            link,
            tx,
            rx,
            first,
            ..
        } = admitted;
        let SessionLink::Web(host, ..) = &link else {
            unreachable!("a browser's link")
        };
        let plane = DataPlane::Web(WebTransportPlane::new(
            host.clone(),
            link.v2_session().clone(),
        ));
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let permit = sem.try_acquire_owned().unwrap();
        let session =
            crate::native::run_admitted(link.clone(), tx, rx, first, &s.host, plane, permit);
        let read = async {
            let mut uni = browser.accept_uni().await.unwrap();
            let (ty, body) = punktfunk_core::quic::v2::io::read_one_frame(&mut uni)
                .await
                .unwrap();
            assert_eq!(ty, Refused::TYPE);
            Refused::from_body(&body).unwrap()
        };
        let (ended, said) = tokio::join!(session, read);
        assert!(ended.is_err(), "the session is refused");
        let why = RejectReason::LaunchNotPermitted;
        assert_eq!(said.code, why.close_code());
        assert_eq!(said.reason, why.to_string());
        assert_eq!(said.reason_id, "reject_launch_not_permitted");
        // Refused or not, the device connected: its hello names no platform, its plane does.
        let record = &np.list()[0];
        assert_eq!(record.platform.as_deref(), Some("web"));
        assert!(record.last_seen_unix.is_some());
    }

    /// A host whose supervisor lists one running seat, a person's own Linux account or a made
    /// one, with a paired browser and Jane's profile on that seat, the host's default.
    struct OneSeat {
        serving: Arc<Serving>,
        key: KeyPair,
        sup: Arc<crate::native::unlock::fake::Fake>,
        /// The supervisor answers for the browser and for Jane's profile, and the seat's host for
        /// its status and its browser plane.
        _armed: Vec<Box<dyn std::any::Any>>,
    }

    type Answer = fn(&Command) -> Result<CommandResult, ApiError>;

    /// `profile` is the id Jane's profile has here, unique to the test: the fake supervisor is
    /// armed under it. `listed` is whether the supervisor lists the seat. The seat's host says that
    /// nobody streams there. Its browser plane answers from the second time it is asked on.
    fn one_seat(profile: &str, own_account: bool, listed: bool, answer: Answer) -> OneSeat {
        use crate::native::unlock::fake::{self, Fake};
        let np = store(profile);
        let mut s = serving(np.clone());
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        np.add("Jane's browser", &fp_hex).unwrap();
        let seat_id = hex::encode(&sha256(profile.as_bytes())[..16]);
        let dir = crate::test_support::scratch().join(format!("pf-wt-seat-{profile}"));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("profiles.json");
        let profiles = serde_json::json!({"version": 1, "default_profile_id": profile,
            "profiles": [
                {"id": OWNER, "display_name": "Enrico", "os_account": {"kind": "operator"}},
                {"id": profile, "display_name": "Jane",
                 "os_account": {"kind": "seat", "seat": seat_id}}]});
        std::fs::write(&file, profiles.to_string()).unwrap();
        s.host.profiles = Arc::new(crate::profiles::Profiles::load_with(Some(file), None));
        // `native_port` 9780 makes the browser port 9784.
        let mut seat = fake::person(&seat_id, 9780);
        if !own_account {
            seat.kind = pf_seats::model::RowKind::made();
        }
        let seats = if listed { vec![seat] } else { Vec::new() };
        let sup = Arc::new(Fake::new(seats, answer));
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let plane = crate::seats::placement::plane_fake::arm(&seat_id, move |_| {
            let nth = asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            (nth > 0).then(|| serde_json::json!({"port": 9784, "cert_hash_sha256": PLANE}))
        });
        let host = crate::seats::placement::plane_fake::arm_host(&seat_id, |_| {
            Some(serde_json::json!({"sessions": [], "controllers": []}))
        });
        OneSeat {
            serving: Arc::new(s),
            key,
            _armed: vec![
                Box::new(fake::arm(&fp_hex, sup.clone())),
                Box::new(fake::arm(profile, sup.clone())),
                Box::new(plane),
                Box::new(host),
            ],
            sup,
        }
    }

    /// The owner's profile in [`one_seat`], which plays on the host itself.
    const OWNER: &str = "4f1c3a9b0e27";
    /// The certificate hash the seat's browser plane answers in [`one_seat`].
    const PLANE: &str = "abababababababababababababababababababababababababababababababab";

    impl OneSeat {
        /// Puts the PIN 2468 on `profile`.
        fn lock(&self, profile: &str) {
            let locks = self.serving.host.profiles.locks();
            let locked = locks.edit(profile, |lock, _| {
                lock.locked = true;
                lock.pin = pf_seats::profile_locks::PinHash::new("2468");
            });
            locked.unwrap();
        }

        /// One browser session through the plane's own [`super::super::session`], as a page
        /// dials it: for `profile`, with the page server's mark when `relayed` has one, and
        /// with `secret` announced in the hello and sent behind `AuthResponse`. Whether the
        /// host sent its `AuthChallenge`, and how it answered the hello.
        async fn dial(
            &self,
            relayed: Option<&str>,
            profile: Option<&str>,
            secret: Option<&str>,
        ) -> (
            bool,
            Result<punktfunk_core::quic::v2::msg::Redirect, Refused>,
        ) {
            use punktfunk_core::quic::v2::msg::{
                ProfileUnlock, Redirect, Zeroizing, UNLOCK_PASSWORD,
            };
            use punktfunk_core::quic::v2::{io, registry};
            let unlock = secret.map(|secret| {
                let secret = Zeroizing::new(secret.as_bytes().to_vec());
                ProfileUnlock::new(UNLOCK_PASSWORD, secret, false, 0, Vec::new()).unwrap()
            });
            let mut first = client_hello("Safari on Mac", None);
            first.profile = profile.map(str::to_owned);
            first.features = first
                .features
                .with(registry::FEATURE_PROFILES)
                .with(registry::FEATURE_PROFILE_UNLOCK);
            if unlock.is_some() {
                first.features = first.features.with(registry::FEATURE_UNLOCK_FOLLOWS);
            }
            let first = first.encode_v2();
            let (server, dial) = loopback_from(relayed);
            let browser = async {
                let (conn, mut tx, mut rx) = dial.await;
                tx.write_all(&first).await.unwrap();
                let mut challenged = false;
                loop {
                    tokio::select! {
                        frame = rx.read_frame() => {
                            let (ty, body) = frame.expect("an answer before the close");
                            if ty == Redirect::TYPE {
                                return (challenged, Ok(Redirect::from_body(&body).unwrap()));
                            }
                            if ty != AuthChallenge::TYPE {
                                continue;
                            }
                            challenged = true;
                            let nonce = decode::<AuthChallenge>(ty, &body).unwrap().nonce;
                            let auth = respond(&self.key, &self.serving.cert_hash, &nonce);
                            io::send(&mut tx, &auth).await.unwrap();
                            if let Some(unlock) = &unlock {
                                io::write_frame(&mut tx, &unlock.encode()).await.unwrap();
                            }
                        }
                        uni = conn.accept_uni() => {
                            let (ty, body) = io::read_one_frame(&mut uni.unwrap()).await.unwrap();
                            assert_eq!(ty, Refused::TYPE);
                            // A challenge sent before the refusal may still be unread.
                            while let Ok((ty, _)) = rx.read_frame().await {
                                challenged |= ty == AuthChallenge::TYPE;
                            }
                            return (challenged, Err(Refused::from_body(&body).unwrap()));
                        }
                    }
                }
            };
            let pool = Arc::new(super::super::Unadmitted::default());
            let host = async {
                let incoming = server.accept().await;
                let (slot, _evicted) = pool.take(incoming.remote_address().ip()).unwrap();
                let accept = pool.turns.off_workers(incoming);
                let sem = Arc::new(tokio::sync::Semaphore::new(1));
                super::super::session(accept, &self.serving, sem, slot).await
            };
            let (heard, served) = tokio::join!(browser, host);
            served.unwrap();
            heard
        }
    }

    /// The page server's mark on what it relays: the browser's address, or that it has none.
    const RELAYED: [Option<&str>; 2] = [Some("192.0.2.7"), Some("unknown")];

    const NEEDS_DIRECT: &str = "close_unlock_needs_direct";

    fn nothing_asked(_: &Command) -> Result<CommandResult, ApiError> {
        panic!("the supervisor is asked nothing")
    }

    /// A page sends its password only in answer to `AuthChallenge`, so a relayed browser that
    /// asks for a person's own Linux account hears the refusal and never a challenge, whether
    /// or not its hello announces an unlock.
    #[tokio::test]
    async fn a_relayed_browser_is_refused_a_person_s_own_account_before_the_challenge() {
        let host = one_seat("7a11ce00b001", true, true, nothing_asked);
        for relayed in RELAYED {
            for secret in [Some("correct horse"), None] {
                let (challenged, end) = host.dial(relayed, Some("7a11ce00b001"), secret).await;
                let said = end.expect_err("refused");
                assert_eq!(said.code, RejectReason::SeatUnavailable.close_code());
                assert_eq!(said.reason_id, NEEDS_DIRECT);
                assert_eq!(
                    said.reason,
                    "This profile opens only over a direct connection to the host, or in the \
                     Punktfunk app."
                );
                assert!(!challenged, "{relayed:?}, unlock {}", secret.is_some());
            }
        }
    }

    /// A relayed hello that announces an unlock is refused before the challenge too while the
    /// host can't tell that it brings no account password: it names no profile, or one the host
    /// doesn't know, or the supervisor doesn't list the profile's seat.
    #[tokio::test]
    async fn a_relayed_unlock_the_host_can_t_place_is_refused_before_the_challenge() {
        let host = one_seat("7a11ce00b002", false, true, nothing_asked);
        for profile in [None, Some("0123456789ab")] {
            let (challenged, end) = host.dial(RELAYED[0], profile, Some("correct horse")).await;
            assert_eq!(end.expect_err("refused").reason_id, NEEDS_DIRECT);
            assert!(!challenged, "{profile:?}");
        }
        // Windows has no Linux account, so nothing is unsure there.
        if cfg!(not(windows)) {
            let host = one_seat("7a11ce00b003", true, false, nothing_asked);
            let dialled = host.dial(RELAYED[0], Some("7a11ce00b003"), Some("correct horse"));
            let (challenged, end) = dialled.await;
            assert_eq!(end.expect_err("refused").reason_id, "close_unlock_silent");
            assert!(!challenged);
        }
    }

    /// A relayed browser opens every other profile: one on a made seat with its PIN or with no
    /// lock, and one that plays on the host itself, whose wrong PIN the host reads and refuses.
    #[tokio::test]
    async fn a_relayed_browser_opens_a_profile_with_a_pin_and_one_with_none() {
        let host = one_seat("7a11ce00b004", false, true, nothing_asked);
        let jane = Some("7a11ce00b004");
        let (challenged, end) = host.dial(RELAYED[0], jane, None).await;
        assert!(challenged);
        assert_eq!(end.expect("no lock").port, 9784);

        host.lock("7a11ce00b004");
        let (challenged, end) = host.dial(RELAYED[0], jane, Some("2468")).await;
        assert!(challenged);
        assert_eq!(end.expect("its PIN opens it").port, 9784);

        host.lock(OWNER);
        let (challenged, end) = host.dial(RELAYED[0], Some(OWNER), Some("1357")).await;
        assert!(challenged);
        assert_eq!(end.expect_err("refused").reason_id, "close_lock_pin_wrong");
    }

    /// A relayed hello that names no profile and announces no unlock can't be told apart before
    /// the challenge. Where it lands on a person's own account, it is refused with the
    /// supervisor never asked.
    #[tokio::test]
    async fn a_relayed_browser_that_names_no_profile_never_lands_on_a_person_s_own_account() {
        let host = one_seat("7a11ce00b005", true, true, nothing_asked);
        for relayed in RELAYED {
            let (challenged, end) = host.dial(relayed, None, None).await;
            assert!(challenged);
            assert_eq!(end.expect_err("refused").reason_id, NEEDS_DIRECT);
        }
        assert!(host.sup.asked().is_empty());
    }

    /// A browser on a direct connection asks the supervisor as an app does, and a password
    /// `ProfileUnlock` sent after `AuthResponse` reaches the supervisor intact.
    #[tokio::test]
    async fn a_direct_browser_asks_for_a_person_s_own_account() {
        use pf_seats::ipc::Proof;
        let host = one_seat("7a11ce00b006", true, true, |command| {
            Err(crate::native::unlock::fake::refused(
                match command {
                    Command::Unlock {
                        proof: Proof::None, ..
                    } => "unlock_required",
                    _ => "credential_wrong",
                },
                "Type this account's password.",
            ))
        });
        for secret in [None, Some("correct horse")] {
            let (challenged, end) = host.dial(None, Some("7a11ce00b006"), secret).await;
            assert!(challenged);
            let said = end.expect_err("refused");
            assert_eq!(said.code, RejectReason::ProfileLocked.close_code());
        }
        let asked = host.sup.asked();
        let [Command::Unlock { proof: none, .. }, Command::Unlock { proof: typed, .. }] =
            asked.as_slice()
        else {
            panic!("{asked:?}")
        };
        assert_eq!(none, &Proof::None);
        let Proof::Password { password, .. } = typed else {
            panic!("a password")
        };
        assert_eq!(password.expose(), "correct horse");
    }

    /// A direct browser waits out a seat whose browser plane doesn't answer yet, whether its own
    /// unlock started the seat or the seat ran already, and is sent to the seat's browser port
    /// with that plane's hash.
    #[tokio::test]
    async fn a_direct_browser_waits_for_the_browser_plane_of_a_person_s_seat() {
        fn unlocked(command: &Command, started: bool) -> Result<CommandResult, ApiError> {
            match command {
                Command::Unlock { id, .. } => Ok(CommandResult::Unlocked {
                    seat: crate::native::unlock::fake::person(id.as_str(), 9780),
                    started,
                }),
                _ => Ok(CommandResult::Left),
            }
        }
        let hosts: [(&str, Answer); 2] = [
            ("7a11ce00b007", |command| unlocked(command, true)),
            ("7a11ce00b008", |command| unlocked(command, false)),
        ];
        for (profile, answer) in hosts {
            let host = one_seat(profile, true, true, answer);
            let (_, end) = host.dial(None, Some(profile), Some("correct horse")).await;
            let to = end.unwrap_or_else(|said| panic!("redirected: {said:?}"));
            assert_eq!(to.port, 9784, "the seat's browser port");
            assert_eq!(to.cert_hash, PLANE);
            assert_eq!(to.profile, profile);
        }
    }

    /// `await_browser_plane_with` returns immediately when ready on `browser_port`, retries past
    /// initial 404s, ignores the wrong (`native_port`) port until budget expiry, and errors on
    /// client disconnect.
    #[tokio::test]
    async fn await_browser_plane_handles_ready_retry_wrong_port_and_close() {
        use crate::native::await_browser_plane_with;
        use crate::native::unlock::fake;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        let seat = fake::person(&"d0d0".repeat(8), 9780); // browser_port = 9784
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let s = serving(store("await-plane"));
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        s.plane.pairing.add("Browser", &fp_hex).unwrap();
        let first = hello("Browser", None);

        // 1. Immediate hit on browser_port (9784) -> 1 poll, 0 Pending frames.
        let (_b1, _brx1, mut adm1) = admit_over_loopback(&s, &key, &first, Via::DIRECT).await;
        let polls = Arc::new(AtomicUsize::new(0));
        let p1 = Arc::clone(&polls);
        let got = await_browser_plane_with(
            &adm1.link,
            &mut adm1.tx,
            seat.clone(),
            Duration::from_secs(2),
            Duration::from_millis(20),
            Duration::from_secs(60),
            move |_| {
                p1.fetch_add(1, Ordering::SeqCst);
                Some(serde_json::json!({"port": 9784, "cert_hash_sha256": "aa"}))
            },
        )
        .await
        .unwrap();
        assert!(got.is_some());
        assert_eq!(polls.load(Ordering::SeqCst), 1);

        // 2. Wrong port (native_port = 9780) never matches -> Ok(None) after budget.
        let (_b2, _brx2, mut adm2) = admit_over_loopback(&s, &key, &first, Via::DIRECT).await;
        let got = await_browser_plane_with(
            &adm2.link,
            &mut adm2.tx,
            seat.clone(),
            Duration::from_millis(60),
            Duration::from_millis(15),
            Duration::from_secs(60),
            |_| Some(serde_json::json!({"port": 9780, "cert_hash_sha256": "aa"})),
        )
        .await
        .unwrap();
        assert!(got.is_none(), "native_port must not match browser_port");

        // 3. Browser closes mid-wait -> Err.
        let (b3, _brx3, mut adm3) = admit_over_loopback(&s, &key, &first, Via::DIRECT).await;
        let closer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            b3.close(wtransport::VarInt::from_u32(0), b"bye");
        });
        let res = await_browser_plane_with(
            &adm3.link,
            &mut adm3.tx,
            seat,
            Duration::from_secs(5),
            Duration::from_millis(20),
            Duration::from_secs(60),
            |_| None,
        )
        .await;
        closer.await.unwrap();
        assert!(res.is_err(), "closing browser must abort wait");
    }

    /// Set on the child only.
    const SEAT_HOST_CHILD: &str = "PF_WT_SEAT_HOST_TEST_CHILD";

    /// The host of a person's own Linux account refuses a relayed browser past admission too, by
    /// the check `place_profile` makes. The same marker on Windows names an existing Windows
    /// account, which no password from the device opens, and lets the browser through. The
    /// marker is process environment, so the body runs in a child of this test binary.
    #[tokio::test]
    async fn an_own_account_seat_host_refuses_a_relayed_browser_on_linux_alone() {
        if std::env::var_os(SEAT_HOST_CHILD).is_none() {
            let module = module_path!().split_once("::").expect("crate::module").1;
            let test = format!(
                "{module}::an_own_account_seat_host_refuses_a_relayed_browser_on_linux_alone"
            );
            let config = crate::test_support::tempdir().unwrap();
            let mut child =
                std::process::Command::new(std::env::current_exe().expect("this test binary"));
            child.args(["--exact", &test, "--nocapture"]);
            for (key, _) in std::env::vars_os() {
                if key.to_string_lossy().starts_with("PUNKTFUNK_") {
                    child.env_remove(key);
                }
            }
            let out = child
                .env(SEAT_HOST_CHILD, "1")
                .env("PUNKTFUNK_CONFIG_DIR", config.path())
                .env("PUNKTFUNK_SEAT_SESSION", "1")
                .env("PUNKTFUNK_SEAT_ID", "0123456789abcdef0123456789abcdef")
                .env("PUNKTFUNK_SEAT_OWN_ACCOUNT", "1")
                .output()
                .expect("run the child");
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{stdout}{stderr}");
            assert!(stdout.contains("1 passed"), "no test ran: {stdout}");
            return;
        }
        let host = one_seat("7a11ce00b009", true, true, nothing_asked);
        let s = &host.serving;
        let profile = s.host.profiles.pick(None, Some("7a11ce00b009")).unwrap();
        for relay in [
            Relay::Direct,
            Relay::For([192, 0, 2, 7].into()),
            Relay::Unnamed,
        ] {
            let first = hello("Safari on Mac", None);
            let admitted = admit_over_loopback(s, &host.key, &first, Via::DIRECT).await;
            let (browser, _rx, mut admitted) = admitted;
            let SessionLink::Web(conn, fp, session, _) = admitted.link else {
                unreachable!("a browser's link")
            };
            let via = Via {
                relay,
                ..Via::DIRECT
            };
            let link = SessionLink::Web(conn, fp, session, Arc::new(via));
            let placed = crate::native::place_profile(
                &link,
                (&mut admitted.tx, &mut admitted.rx),
                fp.map(hex::encode),
                (&admitted.first, None),
                (&profile, false),
                &s.host,
                false,
            )
            .await;
            if !relay.is_relayed() || cfg!(not(target_os = "linux")) {
                assert!(matches!(placed, Ok(None)), "{relay:?} plays here");
                continue;
            }
            assert!(placed.is_err(), "{relay:?}");
            let mut uni = browser.accept_uni().await.unwrap();
            let (_, body) = v2io::read_one_frame(&mut uni).await.unwrap();
            assert_eq!(Refused::from_body(&body).unwrap().reason_id, NEEDS_DIRECT);
        }
    }

    /// A `Redirect` reaches the browser before any `ServerHello`, and the host then closes.
    #[tokio::test]
    async fn a_redirect_reaches_the_client_before_the_server_hello() {
        use punktfunk_core::quic::v2::msg::{Redirect, V2Message};
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let s = serving(store("redirect"));
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        s.plane.pairing.add("Enrico's browser", &fp_hex).unwrap();
        let first = hello("Safari on Mac", None);
        let (browser, mut rx, admitted) = admit_over_loopback(&s, &key, &first, Via::DIRECT).await;
        let Admitted { link, mut tx, .. } = admitted;
        let to = Redirect {
            rollover: String::new(),
            addr: "192.168.1.20".into(),
            port: 9778,
            profile: "9a3f1c2b7e40".into(),
            seat_no: 1,
            seat_name: "Seat 1".into(),
            occupant: String::new(),
            pin: String::new(),
            cert_hash: "cd".repeat(32),
        };
        let host = crate::native::redirect(&link, &mut tx, &to);
        let read = async {
            let (ty, body) = rx.read_frame().await.unwrap();
            assert_eq!(ty, Redirect::TYPE);
            let got = Redirect::from_body(&body).unwrap();
            browser.close(wtransport::VarInt::from_u32(0), b"");
            got
        };
        let (sent, got) = tokio::join!(host, read);
        sent.unwrap();
        assert_eq!(got, to);
    }

    /// A live browser session with clipboard configured as `files` advertises `HOST_CAP_CLIPBOARD`
    /// without `FEATURE_FILES`, answers `ClipControl` with text-only policy (`CLIP_POLICY_TEXT`),
    /// and declines a bi-stream fetch cleanly when no display backend exists.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_browser_session_advertises_text_clipboard_and_declines_fetches() {
        const CHILD: &str = "PF_TEST_WEB_CLIPBOARD_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let test = "webtransport::session::tests::a_browser_session_advertises_text_clipboard_and_declines_fetches";
            let mut child =
                std::process::Command::new(std::env::current_exe().expect("this test binary"));
            child.args(["--exact", test, "--nocapture"]);
            for (key, _) in std::env::vars_os() {
                if key.to_string_lossy().starts_with("PUNKTFUNK_") {
                    child.env_remove(key);
                }
            }
            let out = child
                .env(CHILD, "1")
                .env("PUNKTFUNK_CLIPBOARD", "files")
                .output()
                .expect("run the child");
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{stdout}{stderr}");
            assert!(stdout.contains("1 passed"), "no test ran: {stdout}");
            return;
        }

        use punktfunk_core::quic::v2::hello::{Ready, ServerHello};
        use punktfunk_core::quic::v2::msg::V2Message;
        use punktfunk_core::quic::v2::registry::FEATURE_FILES;
        use punktfunk_core::quic::{
            clipstream, ClipControl, ClipFetch, ClipState, CLIP_FETCH_UNAVAILABLE,
            CLIP_FILE_INDEX_NONE, CLIP_FLAG_FILES, CLIP_POLICY_TEXT,
            CLIP_REASON_BACKEND_UNAVAILABLE, HOST_CAP_CLIPBOARD, QUIT_CLOSE_CODE,
        };

        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let np = store("web-clip");
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        np.add("Test Browser", &fp_hex).unwrap();
        let mut s = serving(np);
        // Outlive the ClipControl + ClipFetch exchange instead of exiting after 0 synthetic frames.
        Arc::get_mut(&mut s.host.opts).unwrap().frames = 600;
        let s = Arc::new(s);
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let (server, dial) = loopback();

        let host_task = tokio::spawn({
            let s = s.clone();
            async move {
                let conn = server.accept().await.await.unwrap().accept().await.unwrap();
                let pool = Arc::new(super::super::Unadmitted::default());
                let (unadmitted, _evict) = pool.take(conn.remote_address().ip()).unwrap();
                let _ = run(conn, s, sem, Arc::new(Via::DIRECT), unadmitted).await;
            }
        });

        let (browser, mut tx, mut rx) = dial.await;
        let first = hello("Test Browser", None);
        tx.write_all(&first).await.unwrap();
        let (ty, body) = rx.read_frame().await.unwrap();
        let nonce = decode::<AuthChallenge>(ty, &body).unwrap().nonce;
        v2io::send(&mut tx, &respond(&key, &s.cert_hash, &nonce))
            .await
            .unwrap();

        let server_hello = loop {
            let (ty, body) = rx.read_frame().await.unwrap();
            if ty == ServerHello::TYPE {
                break ServerHello::from_body(&body).unwrap();
            }
        };
        assert_ne!(
            server_hello.welcome.host_caps & HOST_CAP_CLIPBOARD,
            0,
            "browser welcome advertises HOST_CAP_CLIPBOARD"
        );
        assert!(
            !server_hello.features.has(FEATURE_FILES),
            "browser welcome must not advertise FEATURE_FILES"
        );

        v2io::send(&mut tx, &Ready {}).await.unwrap();
        v2io::send(
            &mut tx,
            &ClipControl {
                enabled: true,
                flags: CLIP_FLAG_FILES,
            },
        )
        .await
        .unwrap();

        let state = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let (ty, body) = rx.read_frame().await.unwrap();
                if ty == ClipState::TYPE {
                    break ClipState::from_body(&body).unwrap();
                }
            }
        })
        .await
        .expect("host replies with ClipState");
        assert!(!state.enabled);
        assert_eq!(state.policy, CLIP_POLICY_TEXT);
        assert_eq!(state.reason, CLIP_REASON_BACKEND_UNAVAILABLE);

        // Fetch on a bi-stream is declined cleanly by spawn_decline_loop(ClipConn::Web).
        let (mut fetch_tx, mut fetch_rx) = browser.open_bi().await.unwrap().await.unwrap();
        clipstream::write_fetch_request(
            &mut fetch_tx,
            &ClipFetch {
                seq: 1,
                file_index: CLIP_FILE_INDEX_NONE,
                mime: "text/plain;charset=utf-8".into(),
            },
        )
        .await
        .unwrap();
        let hdr = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            clipstream::read_fetch_hdr(&mut fetch_rx),
        )
        .await
        .expect("fetch reply arrives")
        .unwrap();
        assert_eq!(hdr.status, CLIP_FETCH_UNAVAILABLE);

        browser.close(wtransport::VarInt::from_u32(QUIT_CLOSE_CODE), b"");
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), host_task).await;

        // A browser that comes through a page server's bridge is offered the clipboard too.
        {
            let (srv, dial) = loopback();
            let relayed = tokio::spawn({
                let s = s.clone();
                async move {
                    let conn = srv.accept().await.await.unwrap().accept().await.unwrap();
                    let pool = Arc::new(super::super::Unadmitted::default());
                    let (unadmitted, _evict) = pool.take(conn.remote_address().ip()).unwrap();
                    let via = Via {
                        relay: Relay::Unnamed,
                        ..Via::DIRECT
                    };
                    let sem = Arc::new(tokio::sync::Semaphore::new(1));
                    let _ = run(conn, s, sem, Arc::new(via), unadmitted).await;
                }
            });
            let (browser, mut tx, mut rx) = dial.await;
            tx.write_all(&hello("Test Browser", None)).await.unwrap();
            let welcome = loop {
                let (ty, body) = rx.read_frame().await.unwrap();
                if ty == ServerHello::TYPE {
                    break ServerHello::from_body(&body).unwrap().welcome;
                }
                let nonce = decode::<AuthChallenge>(ty, &body).unwrap().nonce;
                v2io::send(&mut tx, &respond(&key, &s.cert_hash, &nonce))
                    .await
                    .unwrap();
            };
            assert_ne!(welcome.host_caps & HOST_CAP_CLIPBOARD, 0);
            browser.close(wtransport::VarInt::from_u32(QUIT_CLOSE_CODE), b"");
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), relayed).await;
        }

        // With a non-None target, `start_clipboard` on SessionLink::Web spawns the live
        // coordinator (cmd_tx stays open) instead of returning an inert handle, and keeps drags
        // off for browsers.
        {
            let (srv2, dial2) = loopback();
            let (host_conn, browser_conn) = tokio::join!(
                async { srv2.accept().await.await.unwrap().accept().await.unwrap() },
                async {
                    let (conn, _tx, _rx) = dial2.await;
                    conn
                }
            );
            let link = crate::native::link::SessionLink::Web(
                host_conn,
                None,
                Arc::new(crate::native::link::V2Session::new()),
                Arc::new(Via::DIRECT),
            );
            let coord = crate::native::start_clipboard(
                &link,
                Arc::new(std::sync::atomic::AtomicU32::new(
                    punktfunk_core::quic::GRANT_ALL,
                )),
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
                pf_clipboard::ClipTarget::Session,
                Arc::new(|| None),
            )
            .await;
            assert!(coord.drags.is_none());
            assert!(
                coord
                    .cmd_tx
                    .send(pf_clipboard::ClipCoordCmd::SetEnabled(true))
                    .is_ok(),
                "start_clipboard on WebTransport must spawn the coordinator, not an inert handle"
            );
            browser_conn.close(wtransport::VarInt::from_u32(QUIT_CLOSE_CODE), b"");
        }

        // With an available backend, a browser asking for CLIP_FLAG_FILES still gets
        // CLIP_POLICY_TEXT + CLIP_REASON_NO_FILES and dispatches WantsFiles(false).
        {
            use pf_clipboard::{ClipCoord, ClipCoordCmd};
            use punktfunk_core::quic::CLIP_REASON_NO_FILES;
            let (_avail_tx, available) = tokio::sync::watch::channel(true);
            let (cmd_tx, mut cmds) = tokio::sync::mpsc::unbounded_channel();
            let (_offers_tx, offer_rx) = tokio::sync::mpsc::unbounded_channel();
            crate::native::tests::script_clipboard(ClipCoord {
                available,
                cmd_tx,
                offer_rx,
                drags: None,
            });

            let sem2 = Arc::new(tokio::sync::Semaphore::new(1));
            let (srv3, dial3) = loopback();
            let host_task3 = tokio::spawn({
                let s = s.clone();
                async move {
                    let conn = srv3.accept().await.await.unwrap().accept().await.unwrap();
                    let pool = Arc::new(super::super::Unadmitted::default());
                    let (unadmitted, _evict) = pool.take(conn.remote_address().ip()).unwrap();
                    let _ = run(conn, s, sem2, Arc::new(Via::DIRECT), unadmitted).await;
                }
            });

            let (browser3, mut tx3, mut rx3) = dial3.await;
            tx3.write_all(&hello("Test Browser", None)).await.unwrap();
            let (ty, body) = rx3.read_frame().await.unwrap();
            let nonce = decode::<AuthChallenge>(ty, &body).unwrap().nonce;
            v2io::send(&mut tx3, &respond(&key, &s.cert_hash, &nonce))
                .await
                .unwrap();
            loop {
                let (ty, _) = rx3.read_frame().await.unwrap();
                if ty == ServerHello::TYPE {
                    break;
                }
            }
            v2io::send(&mut tx3, &Ready {}).await.unwrap();
            v2io::send(
                &mut tx3,
                &ClipControl {
                    enabled: true,
                    flags: CLIP_FLAG_FILES,
                },
            )
            .await
            .unwrap();

            let state = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let (ty, body) = rx3.read_frame().await.unwrap();
                    if ty == ClipState::TYPE {
                        break ClipState::from_body(&body).unwrap();
                    }
                }
            })
            .await
            .expect("host replies with ClipState");
            assert!(state.enabled);
            assert_eq!(state.policy, CLIP_POLICY_TEXT);
            assert_eq!(state.reason, CLIP_REASON_NO_FILES);
            assert!(matches!(
                cmds.try_recv(),
                Ok(ClipCoordCmd::WantsFiles(false))
            ));
            assert!(matches!(
                cmds.try_recv(),
                Ok(ClipCoordCmd::SetEnabled(true))
            ));

            browser3.close(wtransport::VarInt::from_u32(QUIT_CLOSE_CODE), b"");
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), host_task3).await;
        }
    }

    type PlaneServer = wtransport::Endpoint<wtransport::endpoint::endpoint_side::Server>;

    /// A host endpoint on `port`, and a browser that dials `path` on it with `header`.
    fn dialling(
        port: u16,
        path: &str,
        header: Option<(&str, &str)>,
    ) -> (
        PlaneServer,
        impl std::future::Future<Output = wtransport::Connection>,
    ) {
        let identity = wtransport::Identity::self_signed(["localhost"]).unwrap();
        let cert = identity.certificate_chain().as_slice()[0].hash();
        let server = wtransport::Endpoint::server(
            wtransport::ServerConfig::builder()
                .with_bind_address(([127, 0, 0, 1], port).into())
                .with_identity(identity)
                .build(),
        )
        .unwrap();
        let mut to = wtransport::endpoint::ConnectOptions::builder(format!(
            "https://127.0.0.1:{port}{path}"
        ));
        if let Some((name, value)) = header {
            to = to.add_header(name, value);
        }
        let browser = async move {
            wtransport::Endpoint::client(
                wtransport::ClientConfig::builder()
                    .with_bind_address(([127, 0, 0, 1], 0).into())
                    .with_server_certificate_hashes([cert])
                    .build(),
            )
            .unwrap()
            .connect(to.build())
            .await
            .unwrap()
        };
        (server, browser)
    }

    /// The control stream a browser opens once its session is up.
    async fn control(
        conn: &wtransport::Connection,
    ) -> (
        wtransport::SendStream,
        v2io::FrameReader<wtransport::RecvStream>,
    ) {
        let (mut tx, rx) = conn.open_bi().await.unwrap().await.unwrap();
        v2io::write_stream_type(&mut tx, punktfunk_core::quic::v2::registry::STREAM_CONTROL)
            .await
            .unwrap();
        (tx, v2io::FrameReader::new(rx))
    }

    /// The plane's own [`super::super::session`] for the next dial, on `sem` and `pool`.
    async fn serve_one(
        server: &PlaneServer,
        s: &Arc<Serving>,
        sem: Arc<tokio::sync::Semaphore>,
        pool: &Arc<super::super::Unadmitted>,
    ) {
        let incoming = server.accept().await;
        let (slot, _evicted) = pool.take(incoming.remote_address().ip()).unwrap();
        let accept = pool.turns.off_workers(incoming);
        super::super::session(accept, s, sem, slot).await.unwrap();
    }

    /// The close code the host ended `conn` with.
    async fn close_code(conn: &wtransport::Connection) -> u32 {
        match conn.closed().await {
            wtransport::error::ConnectionError::ApplicationClosed(ac) => {
                ac.code().into_inner() as u32
            }
            other => panic!("not the host's close: {other}"),
        }
    }

    /// One dial the host must refuse: `first`, then `reply` to an `AuthChallenge`, through the
    /// plane's own session. Whether the challenge was sent, and the `Refused` the browser read,
    /// whose code the close carries too. An admission fails the test.
    async fn refused_dial(
        s: &Arc<Serving>,
        port: u16,
        header: Option<(&str, &str)>,
        first: Vec<u8>,
        reply: impl Fn([u8; 32]) -> Vec<u8>,
    ) -> (bool, Refused) {
        use punktfunk_core::quic::v2::hello::ServerHello;
        let (server, dial) = dialling(port, "/pf2", header);
        let browser = async {
            let conn = dial.await;
            let (mut tx, mut rx) = control(&conn).await;
            tx.write_all(&first).await.unwrap();
            let mut challenged = false;
            let answer = async {
                loop {
                    tokio::select! {
                        Ok((ty, body)) = rx.read_frame() => {
                            assert_ne!(ty, ServerHello::TYPE, "admitted");
                            if ty == AuthChallenge::TYPE {
                                challenged = true;
                                let nonce = decode::<AuthChallenge>(ty, &body).unwrap().nonce;
                                tx.write_all(&reply(nonce)).await.unwrap();
                            }
                        }
                        uni = conn.accept_uni() => {
                            let (ty, body) =
                                v2io::read_one_frame(&mut uni.unwrap()).await.unwrap();
                            assert_eq!(ty, Refused::TYPE);
                            break Refused::from_body(&body).unwrap();
                        }
                    }
                }
            };
            let said = tokio::time::timeout(std::time::Duration::from_secs(20), answer)
                .await
                .expect("the host refuses");
            assert_eq!(close_code(&conn).await, said.code);
            (challenged, said)
        };
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let pool = Arc::new(super::super::Unadmitted::default());
        tokio::join!(browser, serve_one(&server, s, sem, &pool)).0
    }

    /// [`respond`] as the frame a browser sends.
    fn signed_by<'a>(key: &'a KeyPair, s: &'a Serving) -> impl Fn([u8; 32]) -> Vec<u8> + 'a {
        move |nonce| respond(key, &s.cert_hash, &nonce).encode_v2()
    }

    /// A refusal the browser reads as its code and message id, with no English of the host's.
    fn assert_said(said: &Refused, reason: RejectReason) {
        assert_eq!(said.code, reason.close_code());
        assert_eq!(said.reason_id, reason.message_id());
        assert_eq!(said.reason, "");
    }

    /// A page that dials anything but `/pf2` is told to update, in `punktfunk/1`'s framing.
    #[tokio::test]
    async fn a_page_on_another_path_is_told_to_update() {
        use punktfunk_core::quic::pkf1;
        let s = Arc::new(serving(store("older-page")));
        let (server, dial) = dialling(21150, "/stream", None);
        let code = RejectReason::WireVersionMismatch.close_code();
        let browser = async {
            let conn = dial.await;
            let heard = async {
                let mut uni = conn.accept_uni().await.unwrap();
                let mut all = Vec::new();
                tokio::io::AsyncReadExt::read_to_end(&mut uni, &mut all)
                    .await
                    .unwrap();
                all
            };
            let all = tokio::time::timeout(std::time::Duration::from_secs(5), heard)
                .await
                .expect("the host says why");
            let said = Refused {
                code,
                reason: "This page is older than the host. Reload it or update the app, then \
                         try again."
                    .into(),
                ..Default::default()
            };
            assert_eq!(all, pkf1::frame(&said.encode_pkf1()));
            assert_eq!(close_code(&conn).await, code);
        };
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let pool = Arc::new(super::super::Unadmitted::default());
        tokio::join!(browser, serve_one(&server, &s, sem, &pool));
    }

    /// Set on the child only.
    #[cfg(target_os = "linux")]
    const OWN_ACCOUNT_CHILD: &str = "PF_WT_OWN_ACCOUNT_TEST_CHILD";

    /// The host of a person's own Linux account refuses a relayed browser before the challenge,
    /// whatever its hello asks for. The marker is process environment, so the body runs in a
    /// child of this test binary.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_relayed_browser_is_never_challenged_by_an_own_account_host() {
        if std::env::var_os(OWN_ACCOUNT_CHILD).is_none() {
            let module = module_path!().split_once("::").expect("crate::module").1;
            let test =
                format!("{module}::a_relayed_browser_is_never_challenged_by_an_own_account_host");
            let config = crate::test_support::tempdir().unwrap();
            let mut child =
                std::process::Command::new(std::env::current_exe().expect("this test binary"));
            child.args(["--exact", &test, "--nocapture"]);
            for (key, _) in std::env::vars_os() {
                if key.to_string_lossy().starts_with("PUNKTFUNK_") {
                    child.env_remove(key);
                }
            }
            let out = child
                .env(OWN_ACCOUNT_CHILD, "1")
                .env("PUNKTFUNK_CONFIG_DIR", config.path())
                .env("PUNKTFUNK_SEAT_SESSION", "1")
                .env("PUNKTFUNK_SEAT_ID", "0123456789abcdef0123456789abcdef")
                .env("PUNKTFUNK_SEAT_OWN_ACCOUNT", "1")
                .output()
                .expect("run the child");
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{stdout}{stderr}");
            assert!(stdout.contains("1 passed"), "no test ran: {stdout}");
            return;
        }
        let host = one_seat("7a11ce00b00a", true, true, nothing_asked);
        for relayed in RELAYED {
            let (challenged, end) = host.dial(relayed, None, None).await;
            let said = end.expect_err("refused");
            assert_eq!(said.code, RejectReason::SeatUnavailable.close_code());
            assert_eq!(said.reason_id, NEEDS_DIRECT);
            assert!(!challenged, "{relayed:?}");
        }
    }

    /// A challenged browser that answers with anything but its signature is told the host
    /// requires an identity.
    #[tokio::test]
    async fn a_browser_that_answers_the_challenge_with_no_signature_is_told_to_pair() {
        let s = Arc::new(serving(store("no-signature")));
        let first = hello("Safari on Mac", None);
        let again = first.clone();
        let (challenged, said) = refused_dial(&s, 21151, None, first, move |_| again.clone()).await;
        assert!(challenged);
        assert_said(&said, RejectReason::IdentityRequired);
    }

    /// A key its record moved off opens nothing and leaves no request for access: the browser
    /// is told to pair again.
    #[tokio::test]
    async fn a_key_the_record_moved_off_is_told_to_pair() {
        let np = store("moved-off");
        let s = Arc::new(serving(np.clone()));
        let old = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let next = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let name = sha256(&old.subject_public_key_info());
        let next_fp = sha256(&next.subject_public_key_info());
        np.add("Enrico's browser", &hex::encode(name)).unwrap();
        assert!(np.hold_pin(&name, &next_fp));
        // The next key shows up, and the record moves to it.
        np.device_hex(&hex::encode(next_fp), Some(KeyAlgorithm::P384));
        assert_eq!(
            np.device_hex(&hex::encode(name), Some(KeyAlgorithm::P384)),
            None
        );

        let first = hello("Safari on Mac", None);
        let (challenged, said) = refused_dial(&s, 21152, None, first, signed_by(&old, &s)).await;
        assert!(challenged);
        assert_said(&said, RejectReason::IdentityRequired);
        assert!(np.pending().is_empty());
    }

    /// A PIN armed for one device answers no other browser, and stays armed for its own.
    #[tokio::test]
    async fn a_pin_bound_to_another_device_is_refused_and_stays_armed() {
        use crate::native_pairing::{KnockSource, PinAttempt};
        let np = store("bound-other");
        let s = Arc::new(serving(np.clone()));
        let other = "ab".repeat(32);
        let pin = np.arm_for(
            std::time::Duration::from_secs(300),
            Some(other.clone()),
            None,
        );
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let first = unsigned(&key).encode_v2();
        let (_, said) = refused_dial(&s, 21153, None, first, |_| Vec::new()).await;
        assert_said(&said, RejectReason::PairingBoundToOtherDevice);
        assert!(matches!(
            np.pin_for_attempt(&other, KnockSource::Lan),
            PinAttempt::Pin(armed) if armed == pin
        ));
    }

    /// An open PIN window does not answer a browser from the internet. It reads "not armed",
    /// and the window stays open for a device at home.
    #[tokio::test]
    async fn a_pin_attempt_from_the_internet_reads_an_open_window_as_not_armed() {
        use crate::native_pairing::{KnockSource, PinAttempt};
        let np = store("wan-unbound");
        let s = Arc::new(serving(np.clone()));
        let pin = np.arm(std::time::Duration::from_secs(300));
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let first = unsigned(&key).encode_v2();
        let relayed = (
            punktfunk_core::provenance::CLIENT_ADDR_HEADER,
            "198.51.100.7",
        );
        let (_, said) = refused_dial(&s, 21154, Some(relayed), first, |_| Vec::new()).await;
        assert_said(&said, RejectReason::PairingNotArmed);
        assert!(matches!(
            np.pin_for_attempt("a-device-at-home", KnockSource::Lan),
            PinAttempt::Pin(armed) if armed == pin
        ));
    }

    /// The pending request for `fp_hex`, once the host lists it.
    async fn listed_request(
        np: &crate::native_pairing::NativePairing,
        fp_hex: &str,
    ) -> crate::native_pairing::PendingRequest {
        let listed = async {
            loop {
                if let Some(p) = np.pending().into_iter().find(|p| p.fingerprint == fp_hex) {
                    break p;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), listed)
            .await
            .expect("the knock is listed")
    }

    /// A browser whose request the operator denies is closed as denied, and no record is made.
    #[tokio::test]
    async fn a_denied_browser_knock_is_told_it_was_denied() {
        let np = store("denied");
        let s = Arc::new(serving(np.clone()));
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        let first = hello("Safari on Mac", None);
        let console = async {
            let pending = listed_request(&np, &fp_hex).await;
            assert!(np.deny_pending(pending.id));
        };
        let dial = refused_dial(&s, 21155, None, first, signed_by(&key, &s));
        let ((_, said), ()) = tokio::join!(dial, console);
        assert_said(&said, RejectReason::Denied);
        assert!(np.list().is_empty());
    }

    /// What a browser heard on its way to a session.
    struct Welcomed {
        challenged: bool,
        grants: u32,
    }

    /// The browser's side up to `ServerHello`, signing with `key` if it is challenged.
    async fn welcomed(
        s: &Serving,
        tx: &mut wtransport::SendStream,
        rx: &mut v2io::FrameReader<wtransport::RecvStream>,
        key: &KeyPair,
    ) -> Welcomed {
        use punktfunk_core::quic::v2::hello::ServerHello;
        let mut challenged = false;
        let answer = async {
            loop {
                let (ty, body) = rx.read_frame().await.expect("admitted, not closed");
                if ty == ServerHello::TYPE {
                    break ServerHello::from_body(&body).unwrap().welcome.grants;
                }
                if ty == AuthChallenge::TYPE {
                    challenged = true;
                    let nonce = decode::<AuthChallenge>(ty, &body).unwrap().nonce;
                    v2io::send(tx, &respond(key, &s.cert_hash, &nonce))
                        .await
                        .unwrap();
                }
            }
        };
        let grants = tokio::time::timeout(std::time::Duration::from_secs(20), answer)
            .await
            .expect("a ServerHello");
        Welcomed { challenged, grants }
    }

    /// The browser ends its session as a player who quits does.
    fn quit(conn: &wtransport::Connection) {
        let code = punktfunk_core::quic::QUIT_CLOSE_CODE;
        conn.close(wtransport::VarInt::from_u32(code), b"");
    }

    /// An approval admits the connection that asked: it holds no session slot while it waits,
    /// takes one once approved, and hears its `ServerHello`.
    #[tokio::test]
    async fn an_approved_browser_knock_becomes_a_session_on_the_same_connection() {
        let np = store("approved");
        let s = Arc::new(serving(np.clone()));
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        let (server, dial) = dialling(21156, "/pf2", None);
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let pool = Arc::new(super::super::Unadmitted::default());
        let browser = async {
            let conn = dial.await;
            let (mut tx, mut rx) = control(&conn).await;
            tx.write_all(&hello("Safari on Mac", None)).await.unwrap();
            let console = async {
                let pending = listed_request(&np, &fp_hex).await;
                assert_eq!(pending.name, "Safari on Mac");
                assert_eq!(sem.available_permits(), 1, "a parked knock holds no slot");
                assert_eq!(pool.held(), 1);
                np.approve_pending(pending.id, None, None).unwrap();
            };
            let (heard, ()) = tokio::join!(welcomed(&s, &mut tx, &mut rx, &key), console);
            assert!(heard.challenged);
            assert_eq!(heard.grants, punktfunk_core::quic::GRANT_ALL);
            assert_eq!(sem.available_permits(), 0, "the session holds a slot");
            assert_eq!(pool.held(), 0);
            assert_eq!(np.list()[0].fingerprint, fp_hex);
            quit(&conn);
        };
        let host = serve_one(&server, &s, sem.clone(), &pool);
        tokio::join!(browser, host);
    }

    /// A request from a page the host does not know waits like any other, and the console's
    /// one-click approval is refused: only a PIN bound to the device admits it.
    #[tokio::test]
    async fn a_strict_browser_knock_waits_and_cannot_be_approved() {
        use crate::native_pairing::{ApproveOutcome, KnockSource};
        let np = store("strict-parked");
        let s = Arc::new(serving(np.clone()));
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        let (server, dial) = dialling(21157, "/pf2", Some(("origin", "https://evil.example")));
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let pool = Arc::new(super::super::Unadmitted::default());
        let browser = async {
            let conn = dial.await;
            let (mut tx, mut rx) = control(&conn).await;
            tx.write_all(&hello("Chrome on Mac", None)).await.unwrap();
            let (ty, body) = rx.read_frame().await.unwrap();
            let nonce = decode::<AuthChallenge>(ty, &body).unwrap().nonce;
            v2io::send(&mut tx, &respond(&key, &s.cert_hash, &nonce))
                .await
                .unwrap();
            let pending = listed_request(&np, &fp_hex).await;
            assert_eq!(pending.source, KnockSource::Wan);
            assert_eq!(pending.origin.as_deref(), Some("https://evil.example"));
            // The browser hears that the host is still deciding.
            let (ty, _) = rx.read_frame().await.unwrap();
            assert_eq!(ty, punktfunk_core::quic::v2::msg::Pending::TYPE);

            assert!(matches!(
                np.approve_pending(pending.id, None, None).unwrap(),
                ApproveOutcome::WanNeedsBoundPin {
                    relayed: false,
                    unfamiliar_origin: true,
                }
            ));
            assert!(np.list().is_empty());
            listed_request(&np, &fp_hex).await;
            assert_eq!(pool.held(), 1, "still parked");
            assert_eq!(sem.available_permits(), 1);
            quit(&conn);
        };
        let host = serve_one(&server, &s, sem.clone(), &pool);
        tokio::join!(browser, host);
    }

    /// With the pairing gate off a browser is asked to prove nothing: it streams with every
    /// grant, and the host neither lists it nor keeps a record of it.
    #[tokio::test]
    async fn with_pairing_off_a_browser_is_anonymous_with_every_grant() {
        let np = store("open");
        let mut s = serving(np.clone());
        s.plane.require_pairing = false;
        Arc::get_mut(&mut s.host.opts).unwrap().require_pairing = false;
        let s = Arc::new(s);
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let (server, dial) = dialling(21158, "/pf2", None);
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let pool = Arc::new(super::super::Unadmitted::default());
        let browser = async {
            let conn = dial.await;
            let (mut tx, mut rx) = control(&conn).await;
            tx.write_all(&hello("Safari on Mac", None)).await.unwrap();
            let heard = welcomed(&s, &mut tx, &mut rx, &key).await;
            assert!(!heard.challenged);
            assert_eq!(heard.grants, punktfunk_core::quic::GRANT_ALL);
            assert!(np.list().is_empty());
            assert!(np.pending().is_empty());
            quit(&conn);
        };
        let host = serve_one(&server, &s, sem, &pool);
        tokio::join!(browser, host);
    }

    /// A browser's `access_only` is not read: its hello starts a session like any other.
    #[tokio::test]
    async fn a_browser_that_asks_for_access_only_gets_a_session() {
        let np = store("access-only");
        let s = Arc::new(serving(np.clone()));
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let fp_hex = hex::encode(sha256(&key.subject_public_key_info()));
        np.add("Enrico's browser", &fp_hex).unwrap();
        let (server, dial) = dialling(21159, "/pf2", None);
        let sem = Arc::new(tokio::sync::Semaphore::new(1));
        let pool = Arc::new(super::super::Unadmitted::default());
        let browser = async {
            let conn = dial.await;
            let (mut tx, mut rx) = control(&conn).await;
            let mut first = client_hello("Safari on Mac", None);
            first.access_only = true;
            tx.write_all(&first.encode_v2()).await.unwrap();
            let heard = welcomed(&s, &mut tx, &mut rx, &key).await;
            assert!(heard.challenged);
            assert_eq!(sem.available_permits(), 0, "a session, slot and all");
            quit(&conn);
        };
        let host = serve_one(&server, &s, sem.clone(), &pool);
        tokio::join!(browser, host);
    }
}
