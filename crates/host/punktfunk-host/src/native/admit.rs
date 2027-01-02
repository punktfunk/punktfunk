//! Admission of one connect: the trust record's grants, the profile, its lock and its
//! placement, and the device's offered pin.

use super::*;

/// What admission settled for one session. Every phase after it reads this.
pub(super) struct Admitted {
    pub(super) fp_hex: Option<String>,
    pub(super) grants: u32,
    pub(super) deadline_unix: Option<i64>,
    /// The trust record's watch, until the access task takes it.
    pub(super) access_watch:
        Option<tokio::sync::watch::Receiver<crate::native_pairing::AccessState>>,
    pub(super) expires_in_secs: u32,
    pub(super) profile_ref: crate::events::ProfileRef,
    /// This device's session count, until the scope holds it.
    pub(super) count: Option<crate::native_pairing::SessionCountGuard>,
    /// Its place on a locked profile's list, until the scope holds it.
    pub(super) presence: Option<crate::profiles::locks::Presence>,
    pub(super) knobs: SessionKnobs,
    /// Hello in hand; send thread finishes this when the first video packet leaves.
    pub(super) bringup: Arc<crate::bringup::Trace>,
    /// Session totals for the summary. The input, audio and encode paths all outlive the
    /// guard that reads them, so they bump a shared block rather than hand a figure over.
    pub(super) counters: Arc<crate::session_status::SessionCounters>,
    /// The host's ML-DSA-87 fingerprint when it now holds the device's offered pin
    /// ([`hold_offered_pin`]): the `ServerHello`'s answer.
    pub(super) rollover: Option<[u8; 32]>,
}

/// The device's name and the pin `first` offers for it. Only a device that presented its name
/// as a certificate is heard, and only with the offered key's signature naming it. A browser's
/// key moves by its token.
pub(super) fn proven_offer(
    conn: &link::SessionLink,
    first: &ClientHello,
) -> Option<([u8; 32], [u8; 32])> {
    let offer = first.rollover.as_ref().filter(|_| !conn.is_web())?;
    let name = conn.peer_fingerprint()?;
    let proven = punktfunk_core::tls::verify_device_rollover(&offer.cert, &offer.sig, &name)
        .is_ok_and(|pin| pin == offer.pin);
    (proven && conn.presented_fingerprint() == Some(name)).then_some((name, offer.pin))
}

/// The host's ML-DSA-87 fingerprint when it now holds the pin `first` offers for this device
/// ([`proven_offer`]): the answer `ServerHello`, `Redirect` or `Rollover` carries. Only a paired
/// device's offer is held. It holds one only while the host admits P-256, which
/// [`REFUSE_P256`](crate::native_pairing) ends: an app offers its pin on that certificate alone.
pub(super) fn hold_offered_pin(
    np: &NativePairing,
    host_pq: &[u8; 32],
    conn: &link::SessionLink,
    first: &ClientHello,
) -> Option<[u8; 32]> {
    first.rollover.as_ref()?;
    let heard = proven_offer(conn, first).is_some_and(|(name, pin)| np.hold_pin(&name, &pin));
    if !heard {
        let device = conn.peer_fingerprint().map(hex::encode).unwrap_or_default();
        tracing::debug!(%device, "offered ML-DSA-87 pin not held");
    }
    heard.then_some(*host_pq)
}

/// The trust record, the profile and its placement, a person's own account unlocked first.
/// `None` once the profile was sent to play on its seat's host. `pad` places a pad session.
pub(super) async fn admit_here(
    host: &SessionHost,
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    recv: &mut link::CtlReader,
    first: &ClientHello,
    pad: bool,
) -> Result<Option<(Admitted, crate::profiles::Resolved)>> {
    let fp_hex = conn.peer_fingerprint().map(hex::encode);
    // What the host spends between a paired device's hello and the session's negotiation.
    let admission = crate::bringup::Trace::start("admission", Arc::new(AtomicU32::new(0)));
    let Admission {
        grants,
        deadline_unix,
        watch,
        at_unix,
        session,
    } = admit(host, fp_hex.as_deref(), conn, first).await?;
    let rollover = hold_offered_pin(&host.np, &host.host_pq, conn, first);
    admission.mark("admitted");
    // Before anything is built for it: an unknown profile closes with no display touched.
    let resolved = match host
        .profiles
        .resolve(fp_hex.as_deref(), first.profile.as_deref())
    {
        Ok(r) => r,
        Err(e) => {
            use punktfunk_core::reject::RejectReason;
            let reason = match e {
                crate::profiles::ProfileError::Unknown
                | crate::profiles::ProfileError::NotThisSeat => RejectReason::ProfileUnknown,
                crate::profiles::ProfileError::SessionUnavailable => RejectReason::SeatUnavailable,
            };
            close_rejected(conn, reason).await;
            anyhow::bail!("profile refused: {e:?}");
        }
    };
    admission.mark("profile");
    tracing::info!(profile = %resolved.id, name = %resolved.display_name, via = ?resolved.via, "profile");
    // Before placement, so a profile that plays here and one sent to its seat pass one check.
    let fp = fp_hex.as_deref();
    let wire = (&mut *send, &mut *recv);
    let (presence, unlocked) = lock::admit(host, conn, wire, first, &resolved, fp).await?;
    admission.mark("unlocked");
    // A refusal ends the connect here and leaves the profile's last-used time alone.
    let placed = place_profile(
        conn,
        (send, recv),
        fp_hex.clone(),
        (first, rollover),
        (&resolved, unlocked),
        host,
        pad,
    )
    .await?;
    admission.finish("placed");
    host.profiles.touch(&resolved.id);
    if let Some(sent) = placed {
        // Every redirect record is held, so each one ends when its device leaves. A "this session"
        // grant and a friend invite last while their device plays, so the count is held too.
        if let (Some(fp), Some(sent)) = (fp_hex, sent) {
            let invites = host.invites.as_deref();
            let count = session.filter(|_| {
                host.np.is_session_only(&fp) || invites.is_some_and(|i| i.has_let_in(&fp))
            });
            hold_while_on_seat((count, presence), fp, sent, false);
        }
        return Ok(None);
    }
    let profile_ref = crate::events::ProfileRef {
        id: resolved.id.clone(),
        display_name: resolved.display_name.clone(),
    };
    let who = Admitted {
        fp_hex,
        grants,
        deadline_unix,
        access_watch: watch,
        expires_in_secs: remaining_secs_wire(deadline_unix, at_unix),
        profile_ref,
        count: session,
        presence,
        knobs: SessionKnobs::read(),
        bringup: crate::bringup::Trace::start("bringup", Arc::new(AtomicU32::new(0))),
        counters: Arc::new(crate::session_status::SessionCounters::default()),
        rollover,
    };
    Ok(Some((who, resolved)))
}

/// What admission resolved for this device: its effective grant mask, deadline and the record's
/// watch. Anonymous (`--open`) and an identity with no record keep full control — nothing on the
/// trust record to enforce.
struct Admission {
    grants: u32,
    deadline_unix: Option<i64>,
    watch: Option<tokio::sync::watch::Receiver<crate::native_pairing::AccessState>>,
    /// When admission ran; Welcome's remaining time counts from here.
    at_unix: i64,
    /// Counts this session while it runs. Held to the end of the session, so an error return or
    /// a cancelled task releases it too — a record granted "this session" is dropped once the
    /// guard falls and nothing reconnects inside the grace.
    session: Option<crate::native_pairing::SessionCountGuard>,
}

/// Grants once at admission, with its two typed refusals: access that expired since the pairing
/// gate, and a library launch without `GRANT_LAUNCH` — refused before the handshake, not a silent
/// bare desktop.
async fn admit(
    host: &SessionHost,
    fp_hex: Option<&str>,
    conn: &link::SessionLink,
    first: &ClientHello,
) -> Result<Admission> {
    let at_unix = crate::clock::unix_secs();
    let (grants, deadline_unix, watch) = match fp_hex {
        Some(fp_hex) => match host.np.admits(fp_hex, at_unix) {
            Some(mask) => {
                // Subscribe before reading the deadline so a racing edit lands in this borrow
                // or as the first change — never in a gap.
                let rx = host.np.subscribe(fp_hex);
                let deadline = rx.borrow().deadline_unix;
                (mask, deadline, Some(rx))
            }
            // Expired between the pairing gate and here: typed expiry, not a setup error.
            None if host.opts.require_pairing => {
                close_rejected(conn, punktfunk_core::reject::RejectReason::AccessExpired).await;
                anyhow::bail!("access expired between admission and session setup");
            }
            // `--open`: unpaired / expired identities keep full control.
            None => (GRANT_ALL, None, None),
        },
        None => (GRANT_ALL, None, None),
    };
    let session = fp_hex.map(|fp_hex| host.np.session_started(fp_hex));
    if let Some(fp_hex) = fp_hex {
        // A browser is told apart by the plane it came in on; any other client says.
        let platform = match conn {
            link::SessionLink::Web(..) => Some("web"),
            _ => first.platform.as_deref(),
        };
        host.np.note_session(fp_hex, platform);
    }
    if grants & GRANT_LAUNCH == 0 && first.hello.launch.is_some() {
        close_rejected(
            conn,
            punktfunk_core::reject::RejectReason::LaunchNotPermitted,
        )
        .await;
        anyhow::bail!("client requested a library launch without the LAUNCH grant");
    }
    Ok(Admission {
        grants,
        deadline_unix,
        watch,
        at_unix,
        session,
    })
}
