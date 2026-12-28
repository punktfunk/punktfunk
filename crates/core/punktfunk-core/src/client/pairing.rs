//! The two ways a client gets paired: the PIN ceremony (SPAKE2, `NativeClient::pair`) and a
//! request the host's operator approves (`NativeClient::request_access`). Neither streams.
//! A device with an ML-DSA-87 identity shows that certificate alone and asks the host for its
//! own. A device without one uses P-256, which a host may refuse.

use super::worker::reject_from_close;
use super::{dial_addr, NativeClient, PqPin, PqTrust};
use crate::error::{PunktfunkError, Result};
use crate::quic::endpoint;
use crate::reject::RejectReason;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// What pairing gave this device: the fingerprint that names the host, its P-256 one where it
/// is known, and the host's ML-DSA-87 pin when the device paired on ML-DSA-87. Save both with
/// the pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairedHost {
    pub host: [u8; 32],
    pub pq: Option<PqPin>,
}

/// The fingerprint of an identity's certificate, `None` when it does not parse.
pub(crate) fn own_fingerprint(identity: &(String, String)) -> Option<[u8; 32]> {
    endpoint::fingerprint_of_pem(&identity.0).ok()
}

/// The device code to show while the host's operator decides, from a `Pending` frame's `body`.
/// It is that of the fingerprint the host names, when that is one of this device's `own` two,
/// P-256 first: a host can't have it show another device's code. Empty for a device with none.
///
/// A host before 1.0.0 names none. It parks an ML-DSA-87 certificate only for a record it
/// holds, and such a record is named by the P-256 certificate.
pub(crate) fn waits_as(own: [Option<[u8; 32]>; 2], body: &[u8]) -> String {
    use crate::quic::v2::msg::{Pending, V2Message};
    let named = Pending::from_body(body).ok().and_then(|p| p.device);
    named
        .filter(|fp| own.contains(&Some(*fp)))
        .or(own[0])
        .or(own[1])
        .map_or_else(String::new, |fp| crate::fp::device_code(&fp))
}

/// What a refusal of an ML-DSA-87 certificate says about the host, `held` being its pin on this
/// device. A host before 1.0.0 answers a certificate it doesn't know with a plain "not armed",
/// because it expects a P-256 knock. A device with a confirmed pin was known there by that
/// certificate, so the host has removed it and it pairs again. For any other device the host
/// needs an update. A later host says "not armed" in words of its own.
pub(crate) fn older_host_refusal(e: PunktfunkError, held: Option<PqPin>) -> PunktfunkError {
    let reason = RejectReason::PairingNotArmed;
    match &e {
        PunktfunkError::Rejected(r, said)
            if *r == reason
                && said.reason.is_empty()
                && (said.reason_id.is_empty() || said.reason_id == reason.message_id()) =>
        {
            let means = match held {
                Some(PqPin::Confirmed(_)) => RejectReason::PairAgain,
                _ => RejectReason::HostNeedsUpdate,
            };
            PunktfunkError::Rejected(means, Default::default())
        }
        _ => e,
    }
}

/// What a TLS handshake that failed says about the host: it speaks another wire version, or it
/// has no ML-DSA-87 certificate to show a client that asks for one.
fn handshake_error(e: &quinn::ConnectionError) -> PunktfunkError {
    let refused = |r| PunktfunkError::Rejected(r, Default::default());
    if endpoint::refused_alpn(e) {
        refused(RejectReason::WireVersionMismatch)
    } else if endpoint::no_shared_certificate(e) {
        refused(RejectReason::HostNeedsUpdate)
    } else {
        PunktfunkError::Io(std::io::Error::other(e.to_string()))
    }
}

impl NativeClient {
    /// Pair over TOFU QUIC: the PIN, not the handshake, authenticates the certs. Returns the
    /// host fingerprint to pin. Pass the same PEM identities later to [`NativeClient::connect`].
    /// The host stores `name` against this client. `pq` is this device's ML-DSA-87 identity:
    /// with it the ceremony runs on ML-DSA-87 alone, the host's record names the device by that
    /// certificate, and a host that has none is `HostNeedsUpdate`. Without it the ceremony runs
    /// on `identity`.
    pub fn pair(
        host: &str,
        port: u16,
        identity: (&str, &str),
        pq: Option<(&str, &str)>,
        pin: &str,
        name: &str,
        timeout: Duration,
    ) -> Result<PairedHost> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(PunktfunkError::Io)?;
        rt.block_on(async move {
            let remote = dial_addr(host, port).await?;
            let ceremony = Ceremony {
                identity: pq.unwrap_or(identity),
                pin,
                name,
            };
            let (shown, result) = ceremony.run(remote, timeout).await?;
            Ok(match pq {
                Some(_) => PairedHost {
                    host: result.name.unwrap_or(shown),
                    pq: Some(PqPin::Confirmed(shown)),
                },
                None => PairedHost {
                    host: shown,
                    pq: None,
                },
            })
        })
    }

    /// Ask for access without a PIN: the host parks the request until its operator approves
    /// this device, then answers. Returns what to save as paired, and never starts a stream. An
    /// older host admits a session instead; that admission is the approval, and the session is
    /// closed before it streams.
    ///
    /// `pin` is the fingerprint that names the host: its advert's `fp`, or a link's. `pq` is
    /// this device's ML-DSA-87 identity and the host's ML-DSA-87 pin, from its record or its
    /// advert's `pq`. With an identity the request runs on ML-DSA-87 alone, and `pin` may be the
    /// host's ML-DSA-87 fingerprint itself. A host that has no such certificate, or knows no
    /// device by one, is `HostNeedsUpdate`. `PairAgain` is a host whose pin is not held, and an
    /// older one that removed this device. `on_pending` runs once, on this thread, when the
    /// operator is asked, with the device code to show. Setting `cancel` withdraws the request.
    #[allow(clippy::too_many_arguments)]
    pub fn request_access(
        host: &str,
        port: u16,
        identity: (&str, &str),
        pq: Option<&PqTrust>,
        pin: [u8; 32],
        name: &str,
        timeout: Duration,
        cancel: Option<Arc<AtomicBool>>,
        on_pending: Option<&dyn Fn(String)>,
    ) -> Result<PairedHost> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(PunktfunkError::Io)?;
        let own = [
            endpoint::fingerprint_of_pem(identity.0).ok(),
            pq.and_then(|t| own_fingerprint(&t.identity)),
        ];
        let host_pin = pq.and_then(|t| t.host_pin);
        let held = host_pin.map(PqPin::fingerprint);
        let knock = Knock {
            identity: pq.map_or(identity, |t| (&t.identity.0, &t.identity.1)),
            pin: held.unwrap_or(pin),
            name,
        };
        let pending = |body: &[u8]| {
            if let Some(hook) = on_pending {
                hook(waits_as(own, body));
            }
        };
        rt.block_on(async {
            let remote = dial_addr(host, port).await?;
            let asked = knock.dial(remote, timeout, cancel.as_deref(), &pending);
            let e = match asked.await {
                Ok(()) => {
                    let pq = pq.map(|_| PqPin::Confirmed(knock.pin));
                    return Ok(PairedHost { host: pin, pq });
                }
                Err(e) if pq.is_some() => older_host_refusal(e, host_pin),
                Err(e) => e,
            };
            // `pin` is the host's P-256 fingerprint, and the host showed its ML-DSA-87 one.
            Err(match e {
                PunktfunkError::Crypto if pq.is_some() && held.is_none() => {
                    PunktfunkError::Rejected(RejectReason::PairAgain, Default::default())
                }
                e => e,
            })
        })
    }
}

/// One PIN ceremony: the certificate this device shows, the PIN and the label the host stores.
struct Ceremony<'a> {
    identity: (&'a str, &'a str),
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
                rollover: None,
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
                .map_err(|e| handshake_error(&e))?;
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

/// One access-only dial: the certificate this device shows, the fingerprint the host must show
/// and the label the host stores.
struct Knock<'a> {
    identity: (&'a str, &'a str),
    pin: [u8; 32],
    name: &'a str,
}

impl Knock<'_> {
    /// Dial `remote` and wait until the host admits this device, at most `budget`, until
    /// `cancel` is set. `pending` gets the body of the host's first `Pending`.
    async fn dial(
        &self,
        remote: std::net::SocketAddr,
        budget: Duration,
        cancel: Option<&AtomicBool>,
        pending: &dyn Fn(&[u8]),
    ) -> Result<()> {
        let &Knock {
            identity,
            pin,
            name,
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
                    match seen.is_some_and(|seen| seen != pin) {
                        true => PunktfunkError::Crypto,
                        false => handshake_error(&e),
                    }
                })?;
            match knock_once(&conn, name, pending).await {
                Ok(()) => {
                    conn.close(crate::quic::QUIT_CLOSE_CODE.into(), b"access only");
                    Ok(())
                }
                Err(e) => {
                    if conn.close_reason().is_none() {
                        let _ =
                            tokio::time::timeout(Duration::from_millis(300), conn.closed()).await;
                    }
                    if access_granted(&conn) {
                        return Ok(());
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

/// Send an access-only hello and wait. `Ok` here is an older host's `ServerHello`; a host that
/// knows the field grants by closing, which surfaces as the read error. `pending` gets the body
/// of the first `Pending`.
async fn knock_once(conn: &quinn::Connection, name: &str, pending: &dyn Fn(&[u8])) -> Result<()> {
    use crate::quic::v2::hello::{ClientHello, ServerHello};
    use crate::quic::v2::{features::FeatureSet, io as v2io, msg::V2Message, registry};
    let (mut send, recv) = conn
        .open_bi()
        .await
        .map_err(|e| PunktfunkError::Io(std::io::Error::other(e.to_string())))?;
    v2io::write_stream_type(&mut send, registry::STREAM_CONTROL).await?;
    let mut recv = v2io::FrameReader::new(recv);
    // A mode, codec and suite an older host can admit, so it reaches its `ServerHello`.
    let hello = ClientHello {
        rollover: None,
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
        features: FeatureSet::default().with(registry::FEATURE_DEVICE_CODE),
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
            ServerHello::TYPE => return Ok(()),
            registry::MSG_PENDING if !std::mem::replace(&mut waiting, true) => {
                tracing::info!("the host is waiting for this device to be approved");
                pending(&body);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quic::Refused;

    /// "Not armed" without words, or under its own message id, is a host that doesn't take an
    /// ML-DSA-87 knock, and to a device with a confirmed pin one that removed it. A host's worded
    /// one keeps its words, and so does any other refusal.
    #[test]
    fn a_plain_not_armed_is_an_older_host() {
        let said = |reason: &str, reason_id: &str| Refused {
            reason: reason.into(),
            reason_id: reason_id.into(),
            ..Default::default()
        };
        let (pending, confirmed) = (PqPin::Pending([7; 32]), PqPin::Confirmed([7; 32]));
        for (held, means) in [
            (None, RejectReason::HostNeedsUpdate),
            (Some(pending), RejectReason::HostNeedsUpdate),
            (Some(confirmed), RejectReason::PairAgain),
        ] {
            let read = |r, said| match older_host_refusal(PunktfunkError::Rejected(r, said), held) {
                PunktfunkError::Rejected(r, _) => r,
                other => panic!("{other:?}"),
            };
            let not_armed = RejectReason::PairingNotArmed;
            for plain in [said("", ""), said("", "reject_not_armed")] {
                assert_eq!(read(not_armed, plain), means);
            }
            let worded = said("Pair this device at home first.", "close_internet_pin");
            assert_eq!(read(not_armed, worded), not_armed);
            assert_eq!(
                read(RejectReason::Denied, said("", "")),
                RejectReason::Denied
            );
            assert!(matches!(
                older_host_refusal(PunktfunkError::Crypto, held),
                PunktfunkError::Crypto
            ));
        }
    }

    /// The code to show is the host's word only for a certificate of this device.
    #[test]
    fn a_waiting_device_shows_only_its_own_code() {
        use crate::quic::v2::msg::{Pending, V2Message as _};
        let body = |device| Pending { device }.fields().into_body();
        let code = |fp| crate::fp::device_code(&fp);
        let (p256, pq) = ([1; 32], [2; 32]);
        let own = [Some(p256), Some(pq)];
        assert_eq!(waits_as(own, &body(Some(pq))), code(pq));
        assert_eq!(waits_as(own, &body(Some(p256))), code(p256));
        for other in [body(Some([3; 32])), body(None), vec![0xff]] {
            assert_eq!(waits_as(own, &other), code(p256));
            assert_eq!(waits_as([None, Some(pq)], &other), code(pq));
        }
        assert_eq!(waits_as([None, None], &body(Some([3; 32]))), "");
    }
}
