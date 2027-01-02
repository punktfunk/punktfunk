//! The pairing gate's parts: the refusals of an unpaired device, its parked knock and slot,
//! and the PIN ceremony's gate on both wires.

use super::*;

/// Close as pairing not armed, in `said`'s words. A client too old to read them words the code.
pub(super) async fn refuse_not_armed(conn: &link::SessionLink, said: Said) {
    let code = punktfunk_core::reject::RejectReason::PairingNotArmed.close_code();
    conn.refuse_said(code, &said).await;
}

/// Lists a device that asks for access from the internet, and says what it is told. Nobody can
/// approve such a request, so it gets no wait: the console makes a PIN for the listed device.
/// `None` for a device on the LAN, and on a seat, which lists nobody.
pub(super) fn list_internet_request(
    np: &NativePairing,
    label: &str,
    fp_hex: &str,
    peer: std::net::IpAddr,
    profile: Option<&str>,
) -> Option<Said> {
    use crate::native_pairing::{classify_source, KnockSource, Via};
    if np.pairing_refused() || classify_source(Some(peer)) != KnockSource::Wan {
        return None;
    }
    np.note_pending(label, fp_hex, Some(peer), &Via::DIRECT, profile);
    Some(Said::new(
        "close_internet_listed",
        "The host now lists this device. Get a PIN for it from the host's Devices page, then pair \
         with that PIN.",
    ))
}

/// A device on the internet tried a PIN that was not made for it.
fn internet_pin() -> Said {
    Said::new(
        "close_internet_pin",
        "Over the internet, this host only takes a PIN made for this device. Open the host's link \
         on this device and request access first.",
    )
}

/// Park an unpaired knock for console Approve. QUIC keep-alive (under the idle timeout,
/// `endpoint::stream_transport_idle`) holds the path; approval streams with no reconnect.
/// Under the pending TTL (`native_pairing::approval::PENDING_TTL`).
const PENDING_APPROVAL_WAIT: std::time::Duration = std::time::Duration::from_secs(180);

/// How often a parked `punktfunk/2` knock is told the host is still deciding.
pub(super) const PENDING_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// [`wait_for_approval`], then a session slot like any fresh client's (waits if busy).
///
/// `Ok(Ok(_))` is an admission with its slot. `Ok(Err(reason))` is the refusal to send.
/// `Err` means the client left before a decision.
pub(crate) async fn park_knock(
    conn: &link::SessionLink,
    send: Option<&mut link::CtlSend>,
    np: &NativePairing,
    label: &str,
    fp_hex: &str,
    first: &ClientHello,
    sem: &Arc<tokio::sync::Semaphore>,
) -> Result<Result<tokio::sync::OwnedSemaphorePermit, punktfunk_core::reject::RejectReason>> {
    if let Err(reason) = wait_for_approval(conn, send, np, label, fp_hex, first).await? {
        return Ok(Err(reason));
    }
    Ok(Ok(slot_while_connected(conn, sem).await?))
}

/// A session slot, waited for only while the client is still there. A waiter that left must not
/// take a slot, and with it, under `mode_conflict = steal`, another session's display.
pub(crate) async fn slot_while_connected(
    conn: &link::SessionLink,
    sem: &Arc<tokio::sync::Semaphore>,
) -> Result<tokio::sync::OwnedSemaphorePermit> {
    tokio::select! {
        biased;
        _ = conn.closed() => anyhow::bail!("client disconnected while waiting for a session slot"),
        p = sem.clone().acquire_owned() => Ok(p.expect("session semaphore is never closed")),
    }
}

/// How long a seat host waits for a device the box admitted to reach its copy of the box's
/// pairings. The supervisor copies them every 2 s; the box redirects at once.
pub(super) const TRUST_COPY_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Park an unpaired knock until the console decides, holding no session slot. A
/// `punktfunk/2` client hears `Pending` on `v2` meanwhile, every [`PENDING_EVERY`]. A seat host
/// parks nothing: it admits a device once the box's pairing reaches it, within
/// [`TRUST_COPY_WAIT`], and refuses one the box never paired.
///
/// `Ok(Ok(()))` is an admission. `Ok(Err(reason))` is the refusal to send. `Err` means the
/// client left before a decision.
pub(crate) async fn wait_for_approval(
    conn: &link::SessionLink,
    mut send: Option<&mut link::CtlSend>,
    np: &NativePairing,
    label: &str,
    fp_hex: &str,
    first: &ClientHello,
) -> Result<Result<(), punktfunk_core::reject::RejectReason>> {
    use punktfunk_core::reject::RejectReason;
    if np.pairing_refused() {
        if np.admits_within(fp_hex, TRUST_COPY_WAIT).await {
            tracing::info!(name = %label, fingerprint = %fp_hex,
                "the box's pairing reached this seat — admitting session");
            return Ok(Ok(()));
        }
        tracing::info!(name = %label, fingerprint = %fp_hex,
            "unpaired device knocked on a seat — it pairs with the box");
        return Ok(Err(RejectReason::PairingNotArmed));
    }
    tracing::info!(name = %label, fingerprint = %fp_hex,
        "unpaired device knocked — parking connection for delegated approval in the console");
    // QUIC-validated source IP for the pending per-source cap; a page server's relay or an
    // unfamiliar page makes the knock strict. Knock generation makes this connection the one an approval admits —
    // siblings must not all start a session.
    let knock_seq = np.note_pending(
        label,
        fp_hex,
        Some(conn.remote_address().ip()),
        conn.via(),
        first.profile.as_deref(),
    );
    if let Some((_, pin)) = proven_offer(conn, first) {
        np.note_offer(fp_hex, knock_seq, pin);
    }
    let wait = np.wait_for_decision(fp_hex, knock_seq, PENDING_APPROVAL_WAIT);
    tokio::pin!(wait);
    // The console shows the code of `fp_hex`, so the device shows that one too.
    let parked = v2msg::Pending {
        device: punktfunk_core::fp::parse_hex32(fp_hex),
    };
    let mut pending = tokio::time::interval(PENDING_EVERY);
    let decision = loop {
        tokio::select! {
            d = &mut wait => break d,
            _ = conn.closed() => anyhow::bail!("client disconnected before pairing approval"),
            _ = pending.tick() => {
                // Bounded: a peer that stops reading would hold this arm, and the decision and
                // close arms with it, past every wait.
                if let Some(w) = send.as_deref_mut() {
                    let sent = punktfunk_core::quic::v2::io::send(w, &parked);
                    if !matches!(tokio::time::timeout(PENDING_EVERY, sent).await, Ok(Ok(_))) {
                        anyhow::bail!("client stopped reading while its pairing approval was pending");
                    }
                }
            }
        }
    };
    let reason = match decision {
        PairingDecision::Approved => {
            tracing::info!(name = %label, fingerprint = %fp_hex,
                "device approved in console — admitting session (no reconnect)");
            return Ok(Ok(()));
        }
        PairingDecision::Denied => RejectReason::Denied,
        // The device can knock again.
        PairingDecision::TimedOut => RejectReason::ApprovalTimeout,
        // Only the newest connection from a device is admitted on approval.
        PairingDecision::Superseded => RejectReason::Superseded,
    };
    Ok(Err(reason))
}

/// A `PairRequest` on `conn`, answered by the address it came from. Pairing is its own
/// connection; no session follows on it. `host` is the certificate this connection was served,
/// and what the result tells the device beside its outcome.
pub(super) async fn serve_pairing<W, R>(
    conn: &link::SessionLink,
    wire: pairing::PairWire<W, R>,
    req: PairRequest,
    host: (&[u8; 32], pairing::Tells<'_>),
    np: &NativePairing,
    pairing_clocks: &PairingClocks,
) -> Result<Served>
where
    W: tokio::io::AsyncWrite + Unpin,
    R: tokio::io::AsyncRead + Unpin,
{
    let peer = conn.remote_address();
    serve_pairing_from(conn, wire, req, host, np, pairing_clocks, peer).await
}

/// The PIN gate, then the ceremony, for a device at `peer`. The address picks the rate clock and
/// decides whether the device is on the internet.
pub(super) async fn serve_pairing_from<W, R>(
    conn: &link::SessionLink,
    wire: pairing::PairWire<W, R>,
    req: PairRequest,
    host: (&[u8; 32], pairing::Tells<'_>),
    np: &NativePairing,
    pairing_clocks: &PairingClocks,
    peer: std::net::SocketAddr,
) -> Result<Served>
where
    W: tokio::io::AsyncWrite + Unpin,
    R: tokio::io::AsyncRead + Unpin,
{
    // Fingerprint-bound PIN window: only this device may consume (or burn) it. Pairing binds the
    // certificate presented: a new record's name, or the pin of the record it pairs again.
    let Some(client_fp) = conn.presented_fingerprint() else {
        close_rejected(conn, punktfunk_core::reject::RejectReason::IdentityRequired).await;
        anyhow::bail!("pairing requires the client to present a certificate");
    };
    let client_fp_hex = hex::encode(client_fp);
    // The class is free to compute and tells the peer nothing, so it picks the clock. The charge
    // comes before arming is consulted, on every outcome: otherwise "is pairing armed?" is a free
    // oracle. A spam of strict attempts holds only the strict clock.
    let source = crate::native_pairing::classify_source(Some(peer.ip()));
    if !pairing_clocks.charge(source) {
        close_rejected(
            conn,
            punktfunk_core::reject::RejectReason::PairingRateLimited,
        )
        .await;
        anyhow::bail!("pairing rate-limited — retry shortly");
    }
    // Live PIN per attempt so a lapsed window no longer pairs; honor fingerprint binding
    // and the address the knock came from.
    let pin = match np.pin_for_attempt(&client_fp_hex, source) {
        crate::native_pairing::PinAttempt::Pin(pin) => pin,
        crate::native_pairing::PinAttempt::Disarmed => {
            // The same words as `UnboundForWan`: a stranger must not learn whether a window is open.
            if source == crate::native_pairing::KnockSource::Wan {
                refuse_not_armed(conn, internet_pin()).await;
            } else {
                close_rejected(conn, punktfunk_core::reject::RejectReason::PairingNotArmed).await;
            }
            anyhow::bail!("pairing not armed (arm it in the console or with `ctl pair arm`)")
        }
        // Armed for a different device: reject without the ceremony so this does not burn the window.
        crate::native_pairing::PinAttempt::BoundToOther => {
            close_rejected(
                conn,
                punktfunk_core::reject::RejectReason::PairingBoundToOtherDevice,
            )
            .await;
            anyhow::bail!(
                "pairing is armed for a different device — this attempt does not consume the window"
            )
        }
        // An open window is for the device in the operator's hands. This one is on the
        // internet, so it reads as not armed and the window survives for its owner.
        crate::native_pairing::PinAttempt::UnboundForWan => {
            refuse_not_armed(conn, internet_pin()).await;
            anyhow::bail!(
                "a PIN for any device is refused from the internet — open this host's link on the \
                 device ({client_fp_hex}), request access there, then click Pair with PIN on its \
                 row on the console's Devices page"
            )
        }
    };
    pair_ceremony(conn, wire, req, &client_fp, host, np, &pin)
        .await
        .map(|()| Served::Session)
}

/// The key type of the client certificate `conn` presented.
pub(super) fn presented_key(conn: &quinn::Connection) -> Option<crate::https::KeyAlgorithm> {
    let certs = conn
        .peer_identity()?
        .downcast::<Vec<rustls::pki_types::CertificateDer<'static>>>()
        .ok()?;
    crate::https::cert_key_algorithm(certs.first()?)
}

/// A `pkf1` dial, which gets here only while the host admits P-256: every such client has a P-256
/// certificate, and `REFUSE_P256` ends that before. A client that pairs reaches the PIN ceremony,
/// in that wire's framing. Any other dial is closed with the wire-version code, which the client
/// shows as "update both".
pub(super) async fn serve_pkf1(
    conn: quinn::Connection,
    media_socket: Arc<std::net::UdpSocket>,
    host_fp: &[u8; 32],
    np: &NativePairing,
    pairing_clocks: &PairingClocks,
) {
    let peer = conn.remote_address();
    let first = async {
        let (send, mut recv) = conn.accept_bi().await?;
        let first = pkf1::read(&mut recv).await?;
        anyhow::Ok((send, recv, first))
    };
    if let Ok(Ok((send, recv, first))) = tokio::time::timeout(HANDSHAKE_TIMEOUT, first).await {
        if let Ok(req) = PairRequest::decode_pkf1(&first) {
            let link = link::SessionLink::QuicV2(
                conn.clone(),
                Arc::new(link::V2Link::new(conn.clone(), media_socket)),
            );
            let wire = pairing::PairWire::Pkf1 { send, recv };
            let host = (host_fp, pairing::Tells::Nothing);
            match serve_pairing(&link, wire, req, host, np, pairing_clocks).await {
                Ok(_) => tracing::info!(%peer, "pairing over punktfunk/1 complete"),
                Err(e) => {
                    tracing::warn!(%peer, error = %format!("{e:#}"), "pairing over punktfunk/1 failed")
                }
            }
            return;
        }
    }
    let reason = punktfunk_core::reject::RejectReason::WireVersionMismatch;
    conn.close(reason.close_code().into(), reason.to_string().as_bytes());
    tracing::info!(%peer, "punktfunk/1 client refused — it needs an update");
}
