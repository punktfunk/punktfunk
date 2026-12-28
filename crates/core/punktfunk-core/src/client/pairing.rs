//! The two ways a client gets paired: the PIN ceremony (SPAKE2, `NativeClient::pair`) and a
//! request the host's operator approves (`NativeClient::request_access`). Neither streams.
//! Both offer this device's ML-DSA-87 certificate and dial once more with it, so a device
//! leaves pairing on the certificate the host keeps. The host holds the offer only with proof
//! that the device has that key, which rides an access-only dial. A host that refuses the
//! P-256 certificate runs the PIN ceremony on the ML-DSA-87 one alone.

use super::worker::reject_from_close;
use super::{dial_addr, NativeClient, PqPin};
use crate::error::{PunktfunkError, Result};
use crate::quic::endpoint;
use crate::quic::v2::hello::RolloverOffer;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// What pairing gave this device: the host's P-256 fingerprint, which names the host, and the
/// host's ML-DSA-87 pin when the device offered its own or paired on it. Save both with the
/// pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairedHost {
    pub host: [u8; 32],
    pub pq: Option<PqPin>,
}

/// How long the dial that shows the host this device's ML-DSA-87 certificate may take. The
/// host answers it at once: it is one handshake and one frame.
const CONFIRM_WAIT: Duration = Duration::from_secs(5);

/// This device's ML-DSA-87 certificate (`pq`, certificate and key PEM) offered as its pin, with
/// its proof for the device that the P-256 certificate `named_by` names. An offer whose
/// signing fails goes bare, which only an older host holds.
pub(crate) fn rollover_offer(pq: (&str, &str), named_by: &str) -> Option<RolloverOffer> {
    let pin = endpoint::fingerprint_of_pem(pq.0).ok()?;
    let name = endpoint::fingerprint_of_pem(named_by).ok()?;
    let (cert, sig) = crate::tls::sign_device_rollover(pq, &name).unwrap_or_default();
    Some(RolloverOffer { pin, cert, sig })
}

impl NativeClient {
    /// Pair over TOFU QUIC: the PIN, not the handshake, authenticates the certs. Returns the
    /// host fingerprint to pin. Pass the same PEM identity later to [`NativeClient::connect`].
    /// The host stores `name` against this client. `pq` is this device's ML-DSA-87 identity:
    /// an access-only dial proves it to the host, which then holds it as the device's pin, and
    /// one more dial with it moves the device. A host that turns the P-256 certificate away is
    /// paired on `pq` alone, and its record names the device by that certificate.
    pub fn pair(
        host: &str,
        port: u16,
        identity: (&str, &str),
        pq: Option<(&str, &str)>,
        pin: &str,
        name: &str,
        timeout: Duration,
    ) -> Result<PairedHost> {
        let offer = pq.and_then(|(cert, _)| endpoint::fingerprint_of_pem(cert).ok());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(PunktfunkError::Io)?;
        rt.block_on(async move {
            let remote = dial_addr(host, port).await?;
            let first = Ceremony {
                identity,
                offer,
                pin,
                name,
            };
            let refused = match first.run(remote, timeout).await {
                Ok((host_fp, result)) => {
                    let pq = match (pq, result.prove, result.rollover) {
                        (Some(pq), Some(_), _) => prove(remote, identity, pq, host_fp, name).await,
                        // An older host held the offer at pairing.
                        (Some(pq), None, Some(host_pq)) => {
                            Some(confirm(remote, pq, host_pq, name).await)
                        }
                        _ => None,
                    };
                    return Ok(PairedHost { host: host_fp, pq });
                }
                Err(e) => e,
            };
            let wire = crate::reject::RejectReason::WireVersionMismatch;
            let (Some(pq), PunktfunkError::Rejected(r, _)) = (pq, &refused) else {
                return Err(refused);
            };
            if *r != wire {
                return Err(refused);
            }
            tracing::info!("the host turned the P-256 certificate away — pairing on ML-DSA-87");
            let alone = Ceremony {
                identity: pq,
                offer: None,
                ..first
            };
            match alone.run(remote, timeout).await {
                Ok((host_pq, result)) => Ok(PairedHost {
                    host: result.name.unwrap_or(host_pq),
                    pq: Some(PqPin::Confirmed(host_pq)),
                }),
                // No ML-DSA-87 certificate there: the host's first answer stands.
                Err(PunktfunkError::Io(_)) => Err(refused),
                Err(e) => Err(e),
            }
        })
    }

    /// Ask for access without a PIN: the host parks the request until its operator approves
    /// this device, then answers. Returns the host fingerprint to pin as paired, and never
    /// starts a stream. An older host admits a session instead; that admission is the
    /// approval, and the session is closed before it streams.
    ///
    /// `pin` is the fingerprint the host must show: its advert's, or a link's. A host with
    /// none pairs by PIN, which proves the host; a request proves only this device. Setting
    /// `cancel` withdraws the request. `pq` is this device's ML-DSA-87 identity: a host that
    /// holds it is asked again with it, and that dial's answer is the host's.
    #[allow(clippy::too_many_arguments)]
    pub fn request_access(
        host: &str,
        port: u16,
        identity: (&str, &str),
        pq: Option<(&str, &str)>,
        pin: [u8; 32],
        name: &str,
        timeout: Duration,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<PairedHost> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(PunktfunkError::Io)?;
        rt.block_on(async move {
            let remote = dial_addr(host, port).await?;
            let deadline = tokio::time::Instant::now() + timeout;
            let left = || deadline.saturating_duration_since(tokio::time::Instant::now());
            let cancel = cancel.as_deref();
            let paired = |pq| PairedHost { host: pin, pq };
            let offer = pq.and_then(|pq| rollover_offer(pq, identity.0));
            let first = Knock {
                identity,
                pin,
                offer: offer.as_ref(),
            };
            let host_pq = match first.dial(remote, name, left(), cancel).await? {
                Knocked::Granted => return Ok(paired(None)),
                Knocked::Rollover(host_pq) => host_pq,
            };
            let Some(pq) = pq else {
                return Ok(paired(None));
            };
            let moved = Knock {
                identity: pq,
                pin: host_pq,
                offer: None,
            };
            match moved.dial(remote, name, left(), cancel).await {
                Ok(_) => Ok(paired(Some(PqPin::Confirmed(host_pq)))),
                // The ML-DSA-87 dial failed, so the P-256 one is asked
                // again without the offer, and its answer stands.
                Err(PunktfunkError::Io(_) | PunktfunkError::Crypto) => {
                    let plain = Knock {
                        offer: None,
                        ..first
                    };
                    plain.dial(remote, name, left(), cancel).await?;
                    Ok(paired(None))
                }
                Err(e) => Err(e),
            }
        })
    }
}

/// One PIN ceremony: the certificate this device shows, the ML-DSA-87 fingerprint it offers
/// the host to hold, the PIN and the label the host stores.
#[derive(Clone, Copy)]
struct Ceremony<'a> {
    identity: (&'a str, &'a str),
    offer: Option<[u8; 32]>,
    pin: &'a str,
    name: &'a str,
}

impl Ceremony<'_> {
    /// Run SPAKE2 as A at `remote`, at most `timeout`. The fingerprint of the certificate the
    /// host showed, which the PIN proved, and the host's result.
    async fn run(
        self,
        remote: std::net::SocketAddr,
        timeout: Duration,
    ) -> Result<([u8; 32], crate::quic::PairResult)> {
        use crate::quic::{pake, PairChallenge, PairProof, PairRequest, PairResult};
        let Ceremony {
            identity,
            offer,
            pin,
            name,
        } = self;
        let client_fp = endpoint::fingerprint_of_pem(identity.0)
            .map_err(|_| PunktfunkError::InvalidArg("client cert pem"))?;
        // quinn's driver is spawned on the current runtime.
        let (ep, observed) =
            endpoint::client_pinned_with_identity(None, Some(identity), remote.ip());
        let ep = ep.map_err(|e| PunktfunkError::Io(std::io::Error::other(e.to_string())))?;

        // Never close here; the caller does, then flushes, so an early
        // return still lets the host see CONNECTION_CLOSE.
        let exchange = |conn: quinn::Connection, host_fp: [u8; 32]| async move {
            use crate::quic::v2::{io as v2io, msg::decode, registry};
            let (mut send, recv) = conn
                .open_bi()
                .await
                .map_err(|e| PunktfunkError::Io(std::io::Error::other(e.to_string())))?;
            v2io::write_stream_type(&mut send, registry::STREAM_CONTROL).await?;
            let mut recv = v2io::FrameReader::new(recv);
            // SPAKE2 as A; bind our fingerprint and the TOFU-observed host cert.
            let (pake, spake_a) = pake::start(true, pin, &client_fp, &host_fp);
            // No `device_key`: this client's identity is its certificate, which the
            // transport re-proves on every connection.
            let req = PairRequest {
                name: name.to_string(),
                spake_a,
                device_key: Vec::new(),
                rollover: offer,
                device_sig: Vec::new(),
            };
            v2io::send(&mut send, &req).await?;
            let (ty, body) = recv.read_frame().await?;
            let challenge = decode::<PairChallenge>(ty, &body)?;
            let confirms = pake.finish(&challenge.spake_b)?;
            // Host confirm = same key (PIN + certs). Pin only after this.
            if !pake::verify(&confirms.host, &challenge.confirm) {
                return Err(PunktfunkError::Crypto); // wrong PIN or MITM
            }
            let proof = PairProof {
                confirm: confirms.client,
            };
            v2io::send(&mut send, &proof).await?;
            let (ty, body) = recv.read_frame().await?;
            let result = decode::<PairResult>(ty, &body)?;
            if result.ok {
                Ok((host_fp, result))
            } else {
                Err(PunktfunkError::Crypto) // host rejected post-confirm
            }
        };

        let ceremony = async {
            let conn = ep
                .connect(remote, "punktfunk")
                .map_err(|_| PunktfunkError::InvalidArg("connect"))?
                .await
                .map_err(|e| match endpoint::refused_alpn(&e) {
                    true => PunktfunkError::Rejected(
                        crate::reject::RejectReason::WireVersionMismatch,
                        Default::default(),
                    ),
                    false => PunktfunkError::Io(std::io::Error::other(e.to_string())),
                })?;
            let host_fp = observed.lock().unwrap().ok_or(PunktfunkError::Crypto)?;
            let outcome = match exchange(conn.clone(), host_fp).await {
                // Prefer a typed host close (not armed / wrong device / rate-limit)
                // over the transport error from the aborted stream. Same race as
                // connect: 300 ms for CONNECTION_CLOSE to land.
                Err(e) => {
                    if conn.close_reason().is_none() {
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_millis(300),
                            conn.closed(),
                        )
                        .await;
                    }
                    Err(match reject_from_close(&conn).await {
                        Some((r, said)) => PunktfunkError::Rejected(r, said),
                        None => e,
                    })
                }
                ok => ok,
            };
            // Close so the host unblocks its read: 0 = ok, 1 = refused/aborted.
            let code: u32 = if outcome.is_ok() { 0 } else { 1 };
            conn.close(code.into(), b"pair done");
            outcome
        };
        let outcome = tokio::time::timeout(timeout, ceremony)
            .await
            .map_err(|_| PunktfunkError::Timeout);
        // Drain CONNECTION_CLOSE before dropping the runtime; else the host
        // waits the full pairing timeout. 2 s is enough for a local flush.
        let _ = tokio::time::timeout(Duration::from_secs(2), ep.wait_idle()).await;
        outcome?
    }
}

/// Offer the host at `remote`, pinned to `host_fp`, this device's ML-DSA-87 certificate with
/// proof on an access-only dial, then [`confirm`] the pin the host answers with. `None` when
/// the host holds nothing: the next connect offers again.
async fn prove(
    remote: std::net::SocketAddr,
    identity: (&str, &str),
    pq: (&str, &str),
    host_fp: [u8; 32],
    name: &str,
) -> Option<PqPin> {
    let offer = rollover_offer(pq, identity.0)?;
    let knock = Knock {
        identity,
        pin: host_fp,
        offer: Some(&offer),
    };
    match knock.dial(remote, name, CONFIRM_WAIT, None).await {
        Ok(Knocked::Rollover(host_pq)) => Some(confirm(remote, pq, host_pq, name).await),
        Ok(Knocked::Granted) => None,
        Err(e) => {
            tracing::info!(error = %e, "the host didn't take this device's ML-DSA-87 pin yet");
            None
        }
    }
}

/// Show the host at `remote` this device's ML-DSA-87 certificate, pinned to `host_pq`, so the
/// host makes the pin it holds this device's credential. `Confirmed` once the host answered
/// that dial; `Pending` when it didn't, and the next connect tries the pin again.
pub(crate) async fn confirm(
    remote: std::net::SocketAddr,
    pq: (&str, &str),
    host_pq: [u8; 32],
    name: &str,
) -> PqPin {
    let knock = Knock {
        identity: pq,
        pin: host_pq,
        offer: None,
    };
    match knock.dial(remote, name, CONFIRM_WAIT, None).await {
        Ok(_) => PqPin::Confirmed(host_pq),
        Err(e) => {
            tracing::info!(error = %e, "the host's ML-DSA-87 pin isn't confirmed yet");
            PqPin::Pending(host_pq)
        }
    }
}

/// One access-only dial: the certificate this device shows, the fingerprint the host must
/// show, and the ML-DSA-87 certificate the hello offers the host to hold.
#[derive(Clone, Copy)]
struct Knock<'a> {
    identity: (&'a str, &'a str),
    pin: [u8; 32],
    offer: Option<&'a RolloverOffer>,
}

/// A host's answer to an access-only dial.
enum Knocked {
    /// The host admits this device.
    Granted,
    /// The host holds the offered pin and shows this ML-DSA-87 fingerprint: dial again with
    /// the ML-DSA-87 certificate.
    Rollover([u8; 32]),
}

impl Knock<'_> {
    /// Dial `remote` and wait for the host's answer, at most `budget`, until `cancel` is set.
    async fn dial(
        self,
        remote: std::net::SocketAddr,
        name: &str,
        budget: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<Knocked> {
        let Knock {
            identity,
            pin,
            offer,
        } = self;
        let (ep, observed) =
            endpoint::client_pinned_with_identity(Some(pin), Some(identity), remote.ip());
        let ep = ep.map_err(|e| PunktfunkError::Io(std::io::Error::other(e.to_string())))?;
        let knock = async {
            let conn = ep
                .connect(remote, "punktfunk")
                .map_err(|_| PunktfunkError::InvalidArg("connect"))?
                .await
                .map_err(|e| {
                    let seen = *observed.lock().unwrap();
                    if seen.is_some_and(|seen| seen != pin) {
                        PunktfunkError::Crypto
                    } else if endpoint::refused_alpn(&e) {
                        PunktfunkError::Rejected(
                            crate::reject::RejectReason::WireVersionMismatch,
                            Default::default(),
                        )
                    } else {
                        PunktfunkError::Io(std::io::Error::other(e.to_string()))
                    }
                })?;
            match knock_once(&conn, name, offer).await {
                Ok(answer) => {
                    conn.close(crate::quic::QUIT_CLOSE_CODE.into(), b"access only");
                    Ok(answer)
                }
                Err(e) => {
                    if conn.close_reason().is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_millis(300), conn.closed()).await;
                    }
                    if access_granted(&conn) {
                        return Ok(Knocked::Granted);
                    }
                    Err(match reject_from_close(&conn).await {
                        Some((r, said)) => PunktfunkError::Rejected(r, said),
                        None => e,
                    })
                }
            }
        };
        let cancelled = async {
            let Some(cancel) = cancel else {
                return std::future::pending().await;
            };
            while !cancel.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let outcome = tokio::select! {
            r = tokio::time::timeout(budget, knock) => r.unwrap_or(Err(PunktfunkError::Timeout)),
            () = cancelled => Err(PunktfunkError::Timeout),
        };
        // The host withdraws a parked request only when its connection closes.
        ep.close(crate::quic::QUIT_CLOSE_CODE.into(), b"access request done");
        let _ = tokio::time::timeout(Duration::from_secs(2), ep.wait_idle()).await;
        outcome
    }
}

/// Send an access-only hello and wait. `Granted` here is an older host's `ServerHello`; a host
/// that knows the field grants by closing, which surfaces as the read error. A `Rollover`
/// answers only a hello that offered a pin.
async fn knock_once(
    conn: &quinn::Connection,
    name: &str,
    offer: Option<&RolloverOffer>,
) -> Result<Knocked> {
    use crate::quic::v2::hello::{ClientHello, ServerHello};
    use crate::quic::v2::msg::Rollover;
    use crate::quic::v2::{io as v2io, msg::V2Message, registry};
    let (mut send, recv) = conn
        .open_bi()
        .await
        .map_err(|e| PunktfunkError::Io(std::io::Error::other(e.to_string())))?;
    v2io::write_stream_type(&mut send, registry::STREAM_CONTROL).await?;
    let mut recv = v2io::FrameReader::new(recv);
    // A mode, codec and suite an older host can admit, so it reaches its `ServerHello`.
    let hello = ClientHello {
        rollover: offer.cloned(),
        vr: None,
        stamp_error_us: None,
        take_over: false,
        hello: crate::quic::Hello {
            mode: crate::config::Mode {
                width: 1280,
                height: 720,
                refresh_hz: 60,
                refresh_mhz: 0,
            },
            compositor: crate::config::CompositorPref::Auto,
            gamepad: crate::config::GamepadPref::Auto,
            bitrate_kbps: 0,
            name: Some(name.to_string()),
            launch: None,
            video_caps: 0,
            audio_channels: 2,
            video_codecs: 0,
            preferred_codec: crate::quic::CodecPreference::None,
            display_hdr: None,
            client_caps: 0,
            max_shard_payload: crate::config::max_shard_payload() as u16,
            audio_rate_hz: 0,
            audio_bits: 0,
            audio_layout: 0,
            video_fit: 0,
            audio_bitstreams: 0,
        },
        client_label: Some(super::client_label()),
        platform: Some(crate::quic::PLATFORM.into()),
        abr_features: 0,
        preset: None,
        link: Default::default(),
        probe_only: false,
        pyrowave_bpp_x100: 0,
        slices: 0,
        resume: None,
        suites: vec![crate::crypto::MediaSuite::Aes128Gcm],
        features: Default::default(),
        profile: None,
        access_only: true,
        screens: Vec::new(),
        view: None,
        screen_wish: None,
        display_mm: None,
        monitor_mm: None,
    }
    .within_cap();
    v2io::send(&mut send, &hello).await?;
    let mut waiting = false;
    loop {
        let (ty, body) = recv.read_frame().await?;
        match ty {
            ServerHello::TYPE => return Ok(Knocked::Granted),
            Rollover::TYPE if offer.is_some() => {
                return Ok(Knocked::Rollover(Rollover::from_body(&body)?.pin));
            }
            registry::MSG_PENDING if !std::mem::replace(&mut waiting, true) => {
                tracing::info!("the host is waiting for this device to be approved");
            }
            _ => {}
        }
    }
}

fn access_granted(conn: &quinn::Connection) -> bool {
    matches!(
        conn.close_reason(),
        Some(quinn::ConnectionError::ApplicationClosed(ac))
            if u64::from(ac.error_code) == u64::from(crate::reject::ACCESS_GRANTED_CLOSE_CODE)
    )
}
