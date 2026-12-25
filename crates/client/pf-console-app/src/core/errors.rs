//! Why a stream or a speed test did not start, in a sentence for the player.
//!
//! A host's refusal and a failed pairing are worded by `pf_client_core::trust`; the rest come
//! from `pf-l10n`. An error's own text is English for the log and is in no sentence.
use pf_client_core::trust;
use pf_l10n::client;
use punktfunk_core::PunktfunkError;

/// Why a dial failed, or `None` for a kind that is a fault of this device and says nothing to a
/// player. Crypto is a host that shows another certificate than its pin. A host's own sentence
/// knows more than its reason code, so `trust` lets it win.
fn connect_message(err: &PunktfunkError) -> Option<String> {
    let said = match err {
        PunktfunkError::Rejected(reason, said) => trust::reject_message(*reason, Some(said)),
        PunktfunkError::Invite(why) => trust::invite_error_message(*why).into(),
        PunktfunkError::Timeout => client::error_host_timeout().into(),
        PunktfunkError::Io(e) => {
            tracing::warn!(error = %e, "host unreachable");
            client::error_host_unreachable().into()
        }
        PunktfunkError::Closed => client::ended_closed().into(),
        PunktfunkError::Crypto => client::dial_fingerprint_changed().into(),
        _ => return None,
    };
    Some(said)
}

/// Why `err` stopped an operation, for the player: a core error's sentence where it has one,
/// else `fallback`. The caller logs the chain; it never reaches the screen.
pub fn friendly(err: &anyhow::Error, fallback: &str) -> String {
    err.downcast_ref::<PunktfunkError>()
        .and_then(connect_message)
        .unwrap_or_else(|| fallback.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::reject::RejectReason;

    /// Every sentence a failure shows comes from `pf-l10n`: in the pseudo-language each reads
    /// bracketed, and a literal would not.
    #[test]
    fn every_failure_reads_the_language() {
        let errors = [
            PunktfunkError::Rejected(RejectReason::Busy, Default::default()),
            PunktfunkError::Timeout,
            PunktfunkError::Io(std::io::ErrorKind::NotFound.into()),
            PunktfunkError::Closed,
            PunktfunkError::Crypto,
            PunktfunkError::Invite(punktfunk_core::error::InviteError::Ended),
        ];
        pf_l10n::with_language("en-XA", || {
            for e in &errors {
                let said = connect_message(e).unwrap();
                assert!(said.starts_with('['), "{e:?}: {said}");
            }
        });
        let plain = connect_message(&PunktfunkError::Timeout).unwrap();
        assert!(!plain.starts_with('['));
    }

    /// An error's own text is English for a log. A sentence that carries it is no sentence.
    #[test]
    fn no_sentence_carries_the_errors_own_text() {
        use punktfunk_core::fec::FecError;
        let errors = [
            PunktfunkError::InvalidArg("fingerprint"),
            PunktfunkError::Fec(FecError::Config("k")),
            PunktfunkError::Crypto,
            PunktfunkError::BadPacket,
            PunktfunkError::NoFrame,
            PunktfunkError::Unsupported("codec"),
            PunktfunkError::Io(std::io::ErrorKind::NotFound.into()),
            PunktfunkError::Timeout,
            PunktfunkError::Closed,
            PunktfunkError::Rejected(RejectReason::Busy, Default::default()),
        ];
        for e in errors {
            let own = e.to_string();
            let paired = [
                trust::pair_error_message(&e),
                trust::access_error_message(&e),
            ];
            let dialled = friendly(&e.into(), client::dial_stream_start_failed());
            for said in paired.into_iter().chain([dialled]) {
                assert!(!said.is_empty() && !said.contains(&own), "{own}: {said}");
            }
        }
    }

    /// Outside a pairing, the crypto kind is a host that shows another certificate than its pin.
    #[test]
    fn a_changed_certificate_says_the_identity_changed() {
        let changed = anyhow::Error::new(PunktfunkError::Crypto).context("connect");
        assert_eq!(
            friendly(&changed, "unused"),
            client::dial_fingerprint_changed()
        );
    }

    #[test]
    fn an_untyped_error_reads_as_the_fallback() {
        let err = anyhow::anyhow!("decoder open: CreateDecoder returned 0x811d0209");
        assert_eq!(
            friendly(&err, "Couldn't start the stream"),
            "Couldn't start the stream"
        );
        let typed = anyhow::Error::new(PunktfunkError::Timeout).context("connect");
        assert_eq!(friendly(&typed, "unused"), client::error_host_timeout());
    }

    #[test]
    fn a_hosts_own_sentence_wins_over_the_reason_line() {
        let rejected = |text: &str| {
            let said = punktfunk_core::quic::Refused {
                reason: text.into(),
                ..Default::default()
            };
            PunktfunkError::Rejected(RejectReason::NoSeat, said)
        };
        let said = |text: &str| connect_message(&rejected(text)).unwrap();
        assert_eq!(said("Seat 2 is in use."), "Seat 2 is in use.");
        assert_eq!(said(" "), "All seats are taken.");
    }

    #[test]
    fn a_refusal_reads_the_cores_sentence() {
        for &r in RejectReason::ALL {
            let err = PunktfunkError::Rejected(r, Default::default());
            let cores = Some(trust::connect_reject_message(r));
            assert_eq!(connect_message(&err), cores, "{r:?}");
        }
    }

    #[test]
    fn transport_trouble_reads_the_client_messages() {
        let said = |e: PunktfunkError| connect_message(&e).unwrap();
        assert_eq!(said(PunktfunkError::Timeout), client::error_host_timeout());
        assert_eq!(said(PunktfunkError::Closed), client::ended_closed());
    }
}
