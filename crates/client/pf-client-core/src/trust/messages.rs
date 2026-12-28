//! User-facing sentences for a host's typed rejection and a failed pairing.

/// The sentence to show for a typed rejection: the host's own words when it sent any, by their
/// message id in this app's language ([`crate::host_text::word`]), else
/// [`connect_reject_message`] for the code.
///
/// A host knows things no client can — which monitor it was told to capture, and
/// that it no longer has one by that name. Only a host that had nothing specific
/// to say leaves the text empty, and then the generic line is the better one.
pub fn reject_message(
    reason: punktfunk_core::reject::RejectReason,
    said: Option<&punktfunk_core::quic::Refused>,
) -> String {
    let worded = said.map(|said| {
        let params: Vec<(&str, &str)> = said
            .reason_params
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        crate::host_text::word(&said.reason_id, &params, &said.reason)
    });
    match worded {
        Some(s) if !s.trim().is_empty() => s,
        _ => connect_reject_message(reason),
    }
}

/// User-facing sentence for a typed host rejection, shared by every desktop/console
/// surface so "declined" never renders as "timed out". The caller words other errors.
pub fn connect_reject_message(reason: punktfunk_core::reject::RejectReason) -> String {
    use pf_l10n::host as m;
    use punktfunk_core::reject::RejectReason as R;
    match reason {
        R::Denied => m::reject_denied(),
        R::ApprovalTimeout => m::reject_approval_timeout(),
        R::Superseded => m::reject_superseded(),
        R::IdentityRequired => m::reject_identity_required(),
        R::PairingNotArmed => m::reject_not_armed(),
        R::PairingBoundToOtherDevice => m::reject_bound_other(),
        R::PairingRateLimited => m::reject_rate_limited(),
        R::WireVersionMismatch => m::reject_wire_version(),
        R::Busy => m::reject_busy(),
        R::SetupFailed => m::reject_setup_failed(),
        R::AccessExpired => m::reject_access_expired(),
        R::LaunchNotPermitted => m::reject_launch_not_permitted(),
        R::HostPower => m::reject_host_power(),
        R::ProfileUnknown => m::reject_profile_unknown(),
        R::NoSeat => m::reject_no_seat(),
        R::SeatOccupied => m::reject_seat_occupied(),
        R::SeatUnavailable => m::reject_seat_unavailable(),
        R::ProfileLocked => m::reject_profile_locked(),
        R::PairAgain => m::reject_pair_again(),
        R::HostNeedsUpdate => m::reject_host_needs_update(),
        R::TakenOver => m::reject_taken_over(),
    }
    .into()
}

/// Why an invite led to no host, and what to do about it. It stands alone: no surface puts
/// "Couldn't connect" before it. A device the host turned away gets [`reject_message`].
pub fn invite_error_message(why: punktfunk_core::error::InviteError) -> &'static str {
    use pf_l10n::client as m;
    use punktfunk_core::error::InviteError as I;
    match why {
        I::ServerUnreachable => m::join_server_unreachable(),
        I::Gone => m::join_host_away(),
        I::Ended => m::join_ended(),
        I::TooManyWaiting => m::join_too_many_waiting(),
        I::AppOutdated => m::join_app_outdated(),
        I::ServerOutdated => m::join_server_outdated(),
        I::NoPath => m::join_no_path(),
    }
}

/// User-facing sentence for a failed [`pair_and_save`](super::pair_and_save). Crypto is a
/// wrong PIN; do not report a dead path or a disarmed host as one.
pub fn pair_error_message(err: &punktfunk_core::PunktfunkError) -> String {
    use punktfunk_core::PunktfunkError as E;
    match err {
        E::Crypto => pf_l10n::client::pair_wrong_pin().into(),
        E::Rejected(reason, said) => reject_message(*reason, Some(said)),
        E::Invite(why) => invite_error_message(*why).into(),
        E::Timeout => pf_l10n::client::error_host_timeout().into(),
        E::Io(_) => pf_l10n::client::error_host_unreachable().into(),
        other => {
            tracing::warn!(error = %other, "pairing failed");
            pf_l10n::client::pair_failed().into()
        }
    }
}

/// One sentence for a failed access request. A request has no PIN, so a crypto failure is
/// the host not matching its advert.
pub fn access_error_message(err: &punktfunk_core::PunktfunkError) -> String {
    match err {
        punktfunk_core::PunktfunkError::Crypto => pf_l10n::client::pair_identity_mismatch().into(),
        other => pair_error_message(other),
    }
}

/// Whether a refused access request goes on to the PIN: the host pairs this device by PIN only,
/// as it does for one on the internet, and [`access_error_message`] says so.
pub fn request_needs_pin(err: &punktfunk_core::PunktfunkError) -> bool {
    use punktfunk_core::{reject::RejectReason, PunktfunkError as E};
    matches!(err, E::Rejected(RejectReason::PairingNotArmed, _))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every close code is worded: `reject_<token>` is a host message, and the line a client
    /// shows for the code is that message.
    #[test]
    fn every_close_code_has_its_message() {
        for &r in punktfunk_core::reject::RejectReason::ALL {
            let msg = pf_l10n::get(&r.message_id()).unwrap_or_else(|| panic!("{}", r.message_id()));
            assert_eq!(connect_reject_message(r), msg.text(), "{r:?}");
        }
    }

    #[test]
    fn every_invite_ending_has_its_own_sentence() {
        use punktfunk_core::error::InviteError;
        let mut seen = std::collections::HashSet::new();
        for &(why, token) in InviteError::ALL {
            assert!(seen.insert(invite_error_message(why)), "{token}");
            assert_eq!(InviteError::from_token(token), Some(why));
        }
        assert_eq!(seen.len(), 7);
    }

    fn said(text: &str) -> punktfunk_core::quic::Refused {
        punktfunk_core::quic::Refused {
            reason: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_hosts_own_words_outrank_our_generic_line() {
        use punktfunk_core::reject::RejectReason as R;
        let own = "The host is set to capture a monitor called \"HDMI-A-3\", which isn't \
                   connected to it.";
        assert_eq!(reject_message(R::SetupFailed, Some(&said(own))), own);

        // No sentence, or nothing but space: ours is the better line.
        for empty in [None, Some(said("")), Some(said("   "))] {
            assert_eq!(
                reject_message(R::SetupFailed, empty.as_ref()),
                connect_reject_message(R::SetupFailed),
                "{empty:?}"
            );
        }
    }

    /// A refusal that names its message reads in this app's language, with its values; one
    /// whose id this build lacks reads as the host's English.
    #[test]
    fn a_refusal_is_worded_by_its_message() {
        use punktfunk_core::reject::RejectReason as R;
        let missing =
            said("The host's English.").worded("close_monitor_missing", &[("monitor", "DP-9")]);
        let known = reject_message(R::SetupFailed, Some(&missing));
        assert!(known.contains("\u{201c}DP-9\u{201d}"), "{known}");
        assert_ne!(known, "The host's English.");
        pf_l10n::with_language("en-XA", || {
            let worded = reject_message(R::SetupFailed, Some(&missing));
            assert!(
                worded.starts_with('[') && worded.contains("DP-9"),
                "{worded}"
            );
        });
        let newer = said("The host's English.").worded("close_from_a_newer_host", &[]);
        assert_eq!(
            reject_message(R::SetupFailed, Some(&newer)),
            "The host's English."
        );
    }
}
