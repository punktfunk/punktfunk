//! Core error type and the C ABI status codes it maps to.
//!
//! `PunktfunkStatus` is stable: `Ok` is 0, errors are negative, existing
//! variants must not be renumbered. Rejection codes live in the -20 block.

use thiserror::Error;

/// Internal error. Crosses the C ABI as a [`PunktfunkStatus`] code.
#[derive(Debug, Error)]
pub enum PunktfunkError {
    #[error("invalid argument: {0}")]
    InvalidArg(&'static str),
    #[error("fec error: {0}")]
    Fec(#[from] crate::fec::FecError),
    #[error("crypto seal/open failed")]
    Crypto,
    #[error("malformed packet")]
    BadPacket,
    #[error("no complete frame available yet")]
    NoFrame,
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("timed out")]
    Timeout,
    #[error("session closed")]
    Closed,
    /// Host turned this connection away with a typed [`crate::reject::RejectReason`], and
    /// what it said with it, already sanitized: its sentence (`reason`, empty when it had
    /// none) and, from a host that sent its `Refused` frame, the message that sentence is with
    /// its values (`reason_id` empty otherwise). Distinct from transport ([`Self::Io`] /
    /// [`Self::Timeout`]) and a failed PIN ([`Self::Crypto`]).
    #[error("rejected by host: {0}")]
    Rejected(crate::reject::RejectReason, crate::quic::Refused),
    /// A connect through an invite ended before it could dial the host. An operator who
    /// declines or never decides is [`Self::Rejected`], as on a connect over QUIC.
    #[error("join by invite: {0}")]
    Invite(#[from] InviteError),
}

/// Why an invite led to no host. Each asks something else of the person who opened the link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InviteError {
    /// Its name did not resolve, or it never answered.
    #[error("no answer from the invite server")]
    ServerUnreachable,
    /// The server has not known it for 30 s: the invite is closed, or its host is off.
    #[error("no host at the invite server for this invite")]
    Gone,
    /// The host says the invite has ended.
    #[error("the invite has ended")]
    Ended,
    /// The host says so many devices wait for approval that it takes no more.
    #[error("too many devices wait for approval")]
    TooManyWaiting,
    /// The invite server speaks only newer versions: update this app.
    #[error("the invite server needs a newer client")]
    AppOutdated,
    /// The invite server speaks only older versions: whoever runs it updates it.
    #[error("the invite server runs an older version")]
    ServerOutdated,
    /// The host let the device in, but no packet passed between them. The approval stands.
    #[error("no direct path to the host")]
    NoPath,
}

impl InviteError {
    /// Every variant with the word it crosses a process boundary or a program's output by.
    pub const ALL: &[(InviteError, &str)] = &[
        (InviteError::ServerUnreachable, "invite-server-unreachable"),
        (InviteError::Gone, "invite-gone"),
        (InviteError::Ended, "invite-ended"),
        (InviteError::TooManyWaiting, "invite-too-many-waiting"),
        (InviteError::AppOutdated, "invite-app-outdated"),
        (InviteError::ServerOutdated, "invite-server-outdated"),
        (InviteError::NoPath, "invite-no-path"),
    ];

    pub fn as_str(self) -> &'static str {
        let listed = Self::ALL.iter().find(|(e, _)| *e == self);
        listed.map_or("invite", |(_, word)| word)
    }

    pub fn from_token(word: &str) -> Option<InviteError> {
        Self::ALL.iter().find(|(_, w)| *w == word).map(|(e, _)| *e)
    }
}

pub type Result<T> = core::result::Result<T, PunktfunkError>;

/// Stable C ABI status codes. `Ok` is 0; errors are negative so callers can
/// test `rc < 0`. Existing variants must not be renumbered — only append.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PunktfunkStatus {
    Ok = 0,
    InvalidArg = -1,
    Fec = -2,
    Crypto = -3,
    BadPacket = -4,
    NoFrame = -5,
    Unsupported = -6,
    Io = -7,
    NullPointer = -8,
    Timeout = -9,
    Closed = -10,
    /// `next_audio_pcm`: the host changed the audio format at the next packet. Reopen the player
    /// from the audio getters, which read the new format, then pull again.
    AudioFormat = -11,
    // -12..-19 reserved. The -20 block mirrors `RejectReason` one-to-one
    // so FFI callers can switch on the host's reason.
    RejectedNotArmed = -20,
    RejectedBoundOther = -21,
    RejectedRateLimited = -22,
    RejectedIdentityRequired = -23,
    RejectedDenied = -24,
    RejectedApprovalTimeout = -25,
    RejectedSuperseded = -26,
    RejectedWireVersion = -27,
    RejectedBusy = -28,
    RejectedSetupFailed = -29,
    RejectedAccessExpired = -30,
    RejectedLaunchNotPermitted = -31,
    RejectedHostPower = -32,
    RejectedProfileUnknown = -33,
    RejectedNoSeat = -34,
    RejectedSeatOccupied = -35,
    RejectedSeatUnavailable = -36,
    RejectedProfileLocked = -37,
    RejectedPairAgain = -38,
    RejectedHostNeedsUpdate = -39,
    RejectedTakenOver = -40,
    // -41..-59 are for further rejections. The -60 block mirrors `InviteError` one-to-one.
    InviteServerUnreachable = -60,
    InviteGone = -61,
    InviteEnded = -62,
    InviteTooManyWaiting = -63,
    InviteAppOutdated = -64,
    InviteServerOutdated = -65,
    InviteNoPath = -66,
    Panic = -99,
}

impl PunktfunkError {
    pub fn status(&self) -> PunktfunkStatus {
        match self {
            PunktfunkError::InvalidArg(_) => PunktfunkStatus::InvalidArg,
            PunktfunkError::Fec(_) => PunktfunkStatus::Fec,
            PunktfunkError::Crypto => PunktfunkStatus::Crypto,
            PunktfunkError::BadPacket => PunktfunkStatus::BadPacket,
            PunktfunkError::NoFrame => PunktfunkStatus::NoFrame,
            PunktfunkError::Unsupported(_) => PunktfunkStatus::Unsupported,
            PunktfunkError::Io(_) => PunktfunkStatus::Io,
            PunktfunkError::Timeout => PunktfunkStatus::Timeout,
            PunktfunkError::Closed => PunktfunkStatus::Closed,
            PunktfunkError::Rejected(r, _) => {
                use crate::reject::RejectReason as R;
                match r {
                    R::PairingNotArmed => PunktfunkStatus::RejectedNotArmed,
                    R::PairingBoundToOtherDevice => PunktfunkStatus::RejectedBoundOther,
                    R::PairingRateLimited => PunktfunkStatus::RejectedRateLimited,
                    R::IdentityRequired => PunktfunkStatus::RejectedIdentityRequired,
                    R::Denied => PunktfunkStatus::RejectedDenied,
                    R::ApprovalTimeout => PunktfunkStatus::RejectedApprovalTimeout,
                    R::Superseded => PunktfunkStatus::RejectedSuperseded,
                    R::WireVersionMismatch => PunktfunkStatus::RejectedWireVersion,
                    R::Busy => PunktfunkStatus::RejectedBusy,
                    R::SetupFailed => PunktfunkStatus::RejectedSetupFailed,
                    R::AccessExpired => PunktfunkStatus::RejectedAccessExpired,
                    R::LaunchNotPermitted => PunktfunkStatus::RejectedLaunchNotPermitted,
                    R::HostPower => PunktfunkStatus::RejectedHostPower,
                    R::ProfileUnknown => PunktfunkStatus::RejectedProfileUnknown,
                    R::NoSeat => PunktfunkStatus::RejectedNoSeat,
                    R::SeatOccupied => PunktfunkStatus::RejectedSeatOccupied,
                    R::SeatUnavailable => PunktfunkStatus::RejectedSeatUnavailable,
                    R::ProfileLocked => PunktfunkStatus::RejectedProfileLocked,
                    R::PairAgain => PunktfunkStatus::RejectedPairAgain,
                    R::HostNeedsUpdate => PunktfunkStatus::RejectedHostNeedsUpdate,
                    R::TakenOver => PunktfunkStatus::RejectedTakenOver,
                }
            }
            PunktfunkError::Invite(e) => match e {
                InviteError::ServerUnreachable => PunktfunkStatus::InviteServerUnreachable,
                InviteError::Gone => PunktfunkStatus::InviteGone,
                InviteError::Ended => PunktfunkStatus::InviteEnded,
                InviteError::TooManyWaiting => PunktfunkStatus::InviteTooManyWaiting,
                InviteError::AppOutdated => PunktfunkStatus::InviteAppOutdated,
                InviteError::ServerOutdated => PunktfunkStatus::InviteServerOutdated,
                InviteError::NoPath => PunktfunkStatus::InviteNoPath,
            },
        }
    }
}
