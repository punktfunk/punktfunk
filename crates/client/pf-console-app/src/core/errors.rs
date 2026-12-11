//! User-facing sentences for `punktfunk-core`'s error and rejection types.
//!
//! A host's refusal is worded by `pf_client_core::trust`; the rest come from `pf-l10n`. Without
//! this, failures render as Debug strings (e.g. "connect: Rejected(Busy)").
use pf_client_core::trust;
use pf_l10n::client;
use punktfunk_core::PunktfunkError;

/// Why connect/probe failed (distinguishes rejection from transport trouble). A host's own
/// sentence knows more than its reason code, so `trust` lets it win.
fn connect_message(err: &PunktfunkError) -> String {
    match err {
        PunktfunkError::Rejected(reason, said) => {
            trust::reject_message(*reason, Some(&said.reason))
        }
        PunktfunkError::Timeout => client::error_host_timeout().into(),
        PunktfunkError::Io(e) => {
            tracing::warn!(error = %e, "host unreachable");
            client::error_host_unreachable().into()
        }
        PunktfunkError::Closed => client::ended_closed().into(),
        other => client::dial_connect_failed(other),
    }
}

/// Why PIN pairing failed (Crypto = wrong PIN, not network problem).
pub fn pair_message(err: &PunktfunkError) -> String {
    match err {
        PunktfunkError::Crypto => client::pair_wrong_pin().into(),
        other => connect_message(other),
    }
}

/// Why a request for access failed. It has no PIN, so Crypto is a host that didn't match its advert.
pub fn access_message(err: &PunktfunkError) -> String {
    match err {
        PunktfunkError::Crypto => client::pair_identity_mismatch().into(),
        other => connect_message(other),
    }
}

/// Why `err` stopped an operation, for the player: a core error in its own words, else
/// `fallback`. The caller logs the chain; it never reaches the screen.
pub fn friendly(err: &anyhow::Error, fallback: &str) -> String {
    err.downcast_ref::<PunktfunkError>()
        .map_or_else(|| fallback.into(), connect_message)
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
            PunktfunkError::BadPacket,
        ];
        pf_l10n::with_language("en-XA", || {
            for e in &errors {
                for said in [pair_message(e), access_message(e)] {
                    assert!(said.starts_with('['), "{e:?}: {said}");
                }
            }
        });
        assert!(!pair_message(&PunktfunkError::Timeout).starts_with('['));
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
        assert_eq!(
            connect_message(&rejected("Seat 2 is in use.")),
            "Seat 2 is in use."
        );
        let silent = rejected(" ");
        assert_eq!(connect_message(&silent), "All seats are taken.");
    }

    #[test]
    fn a_refusal_reads_the_cores_sentence() {
        for &r in RejectReason::ALL {
            let err = PunktfunkError::Rejected(r, Default::default());
            assert_eq!(
                connect_message(&err),
                trust::connect_reject_message(r),
                "{r:?}"
            );
        }
    }

    #[test]
    fn transport_trouble_reads_the_client_messages() {
        assert_eq!(
            connect_message(&PunktfunkError::Timeout),
            client::error_host_timeout()
        );
        assert_eq!(
            connect_message(&PunktfunkError::Closed),
            client::ended_closed()
        );
        assert_eq!(
            pair_message(&PunktfunkError::Crypto),
            client::pair_wrong_pin()
        );
        assert_eq!(
            access_message(&PunktfunkError::Crypto),
            client::pair_identity_mismatch()
        );
    }
}
