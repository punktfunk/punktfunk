//! Every refusal the front door gives a device. A [`Refusal`] says what is refused, and
//! [`refuse`] closes the link with it. What a device reads of each is [`Refusal::reads`], pinned
//! by a table in this file's tests. Where setup fails, the words come from the cause
//! ([`setup_failed_sentence`]). The host's log reads another line, which the site words
//! ([`RefusedConnect::because`]).
//!
//! These closes carry a code other than 0 or 1 and don't come through [`refuse`]:
//! - `webtransport.rs`: a browser refused before it has a link, or whose setup fails, is closed
//!   by the door's error arm, and a `punktfunk/1` page in that protocol's own framing.
//! - `webtransport/mgmt.rs`: a management connection has its own code and no `Refused` frame.
//! - An access-only hello that is granted, a redirect to a seat and a game that exits end a
//!   connection that was served. None is a refusal.

use super::*;
use punktfunk_core::reject::RejectReason;

/// Declares [`Refusal`] and, for the test that walks them, the name of every variant.
macro_rules! refusals {
    ($($(#[$attr:meta])* $name:ident $(($($field:ty),+))?,)+) => {
        /// What a device is refused for. Two refusals a device can tell apart are two variants.
        /// A variant has a field only where the words vary.
        #[derive(Debug)]
        pub(crate) enum Refusal {
            $($(#[$attr])* $name $(($($field),+))?,)+
        }

        #[cfg(test)]
        #[derive(Clone, Copy, Debug)]
        enum RefusalKind {
            $($name,)+
        }

        #[cfg(test)]
        impl Refusal {
            const KINDS: &'static [RefusalKind] = &[$(RefusalKind::$name,)+];
        }
    };
}

refusals! {
    /// The device proved no identity that the host can pair or let in.
    IdentityRequired,
    /// No PIN is open to this device, or it knocked where nobody can approve it.
    PairingNotArmed,
    /// The open PIN is for another device.
    PairingBoundToOtherDevice,
    /// The last pairing attempt was a moment ago.
    PairingRateLimited,
    /// The operator denied the request, or another key signed a browser's pairing request.
    Denied,
    /// Nobody decided the request in time.
    ApprovalTimeout,
    /// A newer connection of the same device carries its request now.
    Superseded,
    /// The app is too old: it dials `punktfunk/1`, shows a P-256 key the host refuses, or pairs
    /// a browser again with no signature.
    WireVersionMismatch,
    /// The device's access ran out, or its record was removed.
    AccessExpired,
    /// The device may not launch games, and its hello names one.
    LaunchNotPermitted,
    /// A power action ends every session.
    HostPower,
    /// The hello names a profile this host doesn't have.
    ProfileUnknown,
    /// Every seat is taken.
    NoSeat,
    /// Another device plays on the profile's seat.
    SeatOccupied,
    /// The profile's seat can't run, or the login at the desk isn't this device's to open.
    SeatUnavailable,
    /// Another device took the seat over, and no record names it.
    TakenOver,
    /// Another session holds the display or the VR driver.
    Busy,
    /// A device on the internet asked for access. The host lists it, and it needs a PIN.
    InternetListed,
    /// A device on the internet tried a PIN that was not made for it.
    InternetPin,
    /// The profile was removed while the device played as it.
    ProfileRemoved,
    /// The profile closed to the device while it played as it.
    SignedOut,
    /// The named device took the seat over.
    TakenOverBy(String),
    /// The named account is signed in at the host itself.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "only Linux has a desk lock"))]
    AtTheDesk(String),
    /// The device may not send a controller, and asked for a pad session.
    PadNotAllowed,
    /// The profile is locked, and the device isn't on its list and can't get on it.
    LockNotAllowed,
    /// The profile is locked and the hello brought no PIN. No words: the client shows its prompt.
    LockPinNeeded,
    /// The profile is locked and the client can't send a PIN.
    LockPinUpdate,
    /// The PIN the hello announced didn't arrive whole.
    LockPinUnreadable,
    /// The PIN is wrong.
    LockPinWrong,
    /// Too many wrong PINs: no other is read for this long.
    LockPinWait(std::time::Duration),
    /// The device's key didn't open the profile, and its PIN still can.
    LockKeyFailed,
    /// The PIN is right and the profile's list is full.
    LockFull,
    /// The PIN is right and the list couldn't be saved.
    LockNotSaved,
    /// A page server relays the browser to a person's own account, and would read its password.
    UnlockNeedsDirect,
    /// The seat supervisor lists no seat for a relayed browser's profile.
    UnlockSilent,
    /// The password the hello announced didn't arrive whole.
    UnlockUnreadable,
    /// As [`Refusal::UnlockUnreadable`], for a client that has no password prompt.
    UnlockUpdateApp,
    /// The seat supervisor's answer to an unlock, and whether the client has a password prompt.
    UnlockAnswer(pf_seats::ipc::ApiError, bool),
    /// The shared display is in HDR and the joining session can't be.
    JoinNeedsHdr,
    /// The joining session can't take the shared capture's format.
    JoinFormat(crate::vdisplay::admission::FormatGap),
    /// The client moved to a path that the stream's packets don't fit.
    PathChanged,
    /// The stream's packets don't fit the client's first path.
    PathTooSmall,
    /// The session didn't start, or SteamVR ended it. The words are the cause's, empty for none.
    SetupFailed(Said),
}

impl Refusal {
    /// The close code and the words a device reads with it.
    fn reads(&self) -> (u32, Said) {
        use RejectReason as R;
        // The close code's own message: a native client words it from the code alone.
        let own = |r: R| (r.close_code(), Said::new(&r.message_id(), &r.to_string()));
        let worded = |r: R, (id, text): (&str, &str)| (r.close_code(), Said::new(id, text));
        match self {
            Refusal::IdentityRequired => own(R::IdentityRequired),
            Refusal::PairingNotArmed => own(R::PairingNotArmed),
            Refusal::PairingBoundToOtherDevice => own(R::PairingBoundToOtherDevice),
            Refusal::PairingRateLimited => own(R::PairingRateLimited),
            Refusal::Denied => own(R::Denied),
            Refusal::ApprovalTimeout => own(R::ApprovalTimeout),
            Refusal::Superseded => own(R::Superseded),
            Refusal::WireVersionMismatch => own(R::WireVersionMismatch),
            Refusal::AccessExpired => own(R::AccessExpired),
            Refusal::LaunchNotPermitted => own(R::LaunchNotPermitted),
            Refusal::HostPower => own(R::HostPower),
            Refusal::ProfileUnknown => own(R::ProfileUnknown),
            Refusal::NoSeat => own(R::NoSeat),
            Refusal::SeatOccupied => own(R::SeatOccupied),
            Refusal::SeatUnavailable => own(R::SeatUnavailable),
            Refusal::TakenOver => own(R::TakenOver),
            // No English: the client words the message, and the live mode stays in the log.
            Refusal::Busy => (REJECT_BUSY_CODE, Said::new(&R::Busy.message_id(), "")),
            Refusal::InternetListed => worded(
                R::PairingNotArmed,
                (
                    "close_internet_listed",
                    "The host now lists this device. Get a PIN for it from the host's Devices page, then pair \
                     with that PIN.",
                ),
            ),
            Refusal::InternetPin => worded(
                R::PairingNotArmed,
                (
                    "close_internet_pin",
                    "Over the internet, this host only takes a PIN made for this device. Open the host's link \
                     on this device and request access first.",
                ),
            ),
            Refusal::ProfileRemoved => worded(
                R::SeatUnavailable,
                (
                    "close_profile_removed",
                    "Your profile was removed by the host's owner.",
                ),
            ),
            Refusal::SignedOut => worded(R::SeatUnavailable, lock::SIGNED_OUT),
            Refusal::TakenOverBy(device) => {
                let text = format!("{device} took over this profile.");
                let said = Said::new("close_taken_over_by", &text).param("device", device);
                (R::TakenOver.close_code(), said)
            }
            Refusal::AtTheDesk(account) => {
                let text = format!(
                    "{account} is signed in at the host itself. Try again once they have signed out."
                );
                let said = Said::new("apierr_account_at_desk", &text).param("account", account);
                (R::SeatUnavailable.close_code(), said)
            }
            Refusal::PadNotAllowed => worded(
                R::Denied,
                (
                    "close_pad_not_allowed",
                    "This device isn't allowed to send a controller to this host. The host's owner can \
                     allow it on the Devices page of the host's web console.",
                ),
            ),
            Refusal::LockNotAllowed => worded(R::SeatUnavailable, lock::NOT_ALLOWED),
            Refusal::LockPinNeeded => (R::ProfileLocked.close_code(), Said::default()),
            Refusal::LockPinUpdate => worded(R::SeatUnavailable, lock::PIN_UPDATE),
            Refusal::LockPinUnreadable => worded(R::ProfileLocked, lock::PIN_UNREADABLE),
            Refusal::LockPinWrong => worded(R::ProfileLocked, lock::PIN_WRONG),
            Refusal::LockPinWait(wait) => (R::ProfileLocked.close_code(), lock::wait_words(*wait)),
            Refusal::LockKeyFailed => worded(R::ProfileLocked, lock::KEY_FAILED),
            Refusal::LockFull => worded(R::ProfileLocked, lock::FULL),
            Refusal::LockNotSaved => worded(R::SeatUnavailable, lock::NOT_SAVED),
            Refusal::UnlockNeedsDirect => worded(R::SeatUnavailable, unlock::RELAYED),
            Refusal::UnlockSilent => worded(R::SeatUnavailable, unlock::SILENT),
            Refusal::UnlockUnreadable => worded(R::ProfileLocked, unlock::UNREADABLE),
            Refusal::UnlockUpdateApp => worded(R::SeatUnavailable, unlock::UPDATE),
            Refusal::UnlockAnswer(error, offered) => {
                let (reason, said) = unlock::refusal(error, *offered);
                (reason.close_code(), said)
            }
            Refusal::JoinNeedsHdr => worded(
                R::Busy,
                (
                    "close_join_needs_hdr",
                    crate::vdisplay::admission::JOIN_NEEDS_HDR,
                ),
            ),
            Refusal::JoinFormat(gap) => worded(R::Busy, gap.said()),
            Refusal::PathChanged => (
                punktfunk_core::quic::PATH_SHRANK_CLOSE_CODE,
                Said::new(
                    "close_path_changed",
                    "The network changed, so the stream couldn't be resized.",
                ),
            ),
            Refusal::PathTooSmall => (
                punktfunk_core::quic::PATH_SHRANK_CLOSE_CODE,
                Said::new(
                    "close_path_too_small",
                    "The stream's packets are too large for this network.",
                ),
            ),
            Refusal::SetupFailed(said) => (R::SetupFailed.close_code(), said.clone()),
        }
    }

    pub(crate) fn code(&self) -> u32 {
        self.reads().0
    }

    pub(crate) fn said(&self) -> Said {
        self.reads().1
    }

    /// The error of a refusal its device has not heard. Only a browser's door gives one: the link
    /// is made later, so the door's own error arm closes with it.
    pub(crate) fn untold(self) -> RefusedConnect {
        RefusedConnect {
            why: self.said().text,
            told: false,
            refusal: self,
        }
    }
}

/// The error of a refused connect. It reads as the line for the host's log, by default the
/// refusal's own English.
#[derive(Debug)]
pub(crate) struct RefusedConnect {
    pub(crate) refusal: Refusal,
    /// The device heard the refusal, and its link is closed.
    pub(crate) told: bool,
    why: String,
}

impl RefusedConnect {
    /// The same error, read as `why` in the host's log.
    pub(crate) fn because(self, why: impl std::fmt::Display) -> anyhow::Error {
        let why = why.to_string();
        RefusedConnect { why, ..self }.into()
    }
}

impl std::fmt::Display for RefusedConnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for RefusedConnect {}

/// Closes `conn` with `refusal` before the session task returns, and gives the error that carries
/// it. A bare drop closes with code 0, which the client can't tell from transport trouble. A
/// browser is never shown a close reason, so it always reads the words from a `Refused` frame
/// sent before the close.
pub(crate) async fn refuse(conn: &link::SessionLink, refusal: Refusal) -> RefusedConnect {
    match conn {
        link::SessionLink::Web(c, ..) => {
            let (code, said) = refusal.reads();
            crate::webtransport::refuse(c, said.refused(code)).await;
            conn.close(code, said.text.as_bytes());
        }
        link::SessionLink::QuicV2(c, _) => refuse_quic(c, &refusal).await,
    }
    RefusedConnect {
        told: true,
        ..refusal.untold()
    }
}

/// [`refuse`] on a native connection, also before a link is made of it and after the link is
/// gone. The client reads a `Refused` frame before the close when the words say more than the
/// code ([`Said::says_more`]).
pub(super) async fn refuse_quic(conn: &quinn::Connection, refusal: &Refusal) {
    let (code, said) = refusal.reads();
    if said.says_more(code) {
        say_refusal(conn, &said.refused(code)).await;
    }
    conn.close(code.into(), said.text.as_bytes());
}

/// Sends `refused` on a [`STREAM_REFUSAL`] stream, then waits until the client's transport has
/// acknowledged it, 300 ms at most: the close that follows carries no retransmit. A client
/// that never accepts the stream still acknowledges it.
///
/// [`STREAM_REFUSAL`]: punktfunk_core::quic::v2::registry::STREAM_REFUSAL
async fn say_refusal(conn: &quinn::Connection, refused: &punktfunk_core::quic::Refused) {
    use punktfunk_core::quic::v2::{io, msg::V2Message, registry};
    let said = async {
        let mut uni = conn.open_uni().await?;
        io::write_stream_type(&mut uni, registry::STREAM_REFUSAL).await?;
        tokio::io::AsyncWriteExt::write_all(&mut uni, &refused.encode_v2()).await?;
        uni.finish()?;
        let _ = uni.stopped().await;
        anyhow::Ok(())
    };
    let _ = tokio::time::timeout(std::time::Duration::from_millis(300), said).await;
}

/// A close reason a person reads: its English, the host message it is (`close_*`,
/// `reject_*`, `apierr_*`; empty for none), and that message's placeholder values. The close
/// carries the English alone; the `Refused` frame before it carries all three.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Said {
    pub(crate) text: String,
    pub(crate) id: String,
    pub(crate) params: Vec<(String, String)>,
}

impl Said {
    pub(crate) fn new(id: &str, text: &str) -> Self {
        Said {
            text: text.to_string(),
            id: id.to_string(),
            params: Vec::new(),
        }
    }

    /// Fills the placeholder `name`.
    pub(crate) fn param(mut self, name: &str, value: impl ToString) -> Self {
        self.params.push((name.to_string(), value.to_string()));
        self
    }

    /// The `Refused` frame a client reads for a close with `code` and these words, the
    /// English cut to the wire's bound.
    pub(crate) fn refused(&self, code: u32) -> punktfunk_core::quic::Refused {
        let params: Vec<(&str, &str)> = self
            .params
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let mut cut = self
            .text
            .len()
            .min(punktfunk_core::quic::REFUSED_REASON_MAX);
        while !self.text.is_char_boundary(cut) {
            cut -= 1;
        }
        punktfunk_core::quic::Refused {
            code,
            reason: self.text[..cut].to_string(),
            ..Default::default()
        }
        .worded(&self.id, &params)
    }

    /// Whether these words name a message other than `code`'s own `reject_*`, which a native
    /// client words from the code alone.
    fn says_more(&self, code: u32) -> bool {
        let own = punktfunk_core::reject::RejectReason::from_close_code(code)
            .map(|reason| reason.message_id());
        !self.id.is_empty() && own.as_deref() != Some(self.id.as_str())
    }
}

/// No GPU encoder for the session: a pipeline that did not build on a GPU whose probe found
/// none, or a host that offers no codec. A client reads `close_gpu_no_encoder` for it.
#[derive(Debug)]
pub(crate) struct NoEncoder;

impl std::fmt::Display for NoEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the session GPU has no video encoder")
    }
}

/// The words a person reads when setup fails, or `None` where the host has no
/// wording better than the client's own generic one. Every close that carries text
/// goes through here: the reason bytes reach a user, and an `anyhow` chain is
/// operator register.
///
/// `downcast_ref` walks the context chain, so a failure keeps its sentence however
/// deep under `.context()` it was raised.
pub(crate) fn setup_failed_sentence(e: &anyhow::Error) -> Option<Said> {
    if let Some(m) = e.downcast_ref::<pf_vdisplay::monitors::MonitorNotFound>() {
        let (id, params) = m.message();
        return Some(
            params
                .into_iter()
                .fold(Said::new(id, &m.user_message()), |said, (name, value)| {
                    said.param(name, value)
                }),
        );
    }
    #[cfg(target_os = "linux")]
    if let Some(d) = e.downcast_ref::<crate::compositor_route::DesktopCantStream>() {
        return Some(d.words());
    }
    #[cfg(target_os = "linux")]
    if let Some(n) = e.downcast_ref::<pf_vdisplay::NoVirtualOutputs>() {
        return Some(Said::new("close_niri_no_outputs", n.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(n) = e.downcast_ref::<pf_vdisplay::NoVulkanDriver>() {
        return Some(Said::new("close_gamescope_no_vulkan", n.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(g) = e.downcast_ref::<pf_vdisplay::GpuNeedsReset>() {
        return Some(Said::new("close_gamescope_gpu_reset", g.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(s) = e.downcast_ref::<pf_vdisplay::SteamStillRunning>() {
        return Some(Said::new("close_steam_still_running", s.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(m) = e.downcast_ref::<pf_vdisplay::UmbrielIpcMismatch>() {
        return Some(Said::new("close_umbriel_mismatch", m.user_message()));
    }
    // Umbriel, mango and Aqueous are the Linux backends whose outputs have no PipeWire node. The
    // backend in use says which one refused.
    #[cfg(target_os = "linux")]
    if e.downcast_ref::<pf_capture::NoPipeWireNode>().is_some() {
        if crate::vdisplay::in_use() == Some(crate::vdisplay::Compositor::Mango) {
            return Some(Said::new(
                "close_mango_no_capture",
                "The host can't stream this mango session without a GPU encoder.",
            ));
        }
        if crate::vdisplay::in_use() == Some(crate::vdisplay::Compositor::Aqueous) {
            return Some(Said::new(
                "close_aqueous_no_capture",
                "The host can't stream this Aqueous session without a GPU encoder.",
            ));
        }
        return Some(Said::new(
            "close_umbriel_no_capture",
            "The host can't stream this Umbriel session without a GPU encoder.",
        ));
    }
    #[cfg(target_os = "linux")]
    if e.downcast_ref::<pf_capture::SharedCaptureTaken>().is_some() {
        return Some(Said::new(
            "close_join_other_codec",
            "Couldn't join the shared screen — it streams in a format this device's video codec \
             can't use. Set the same video codec on both devices, then join again.",
        ));
    }
    if e.downcast_ref::<pf_capture::NotShared>().is_some() {
        return Some(Said::new(
            "close_join_not_shared",
            "Couldn't join the shared screen — the first device connected before the screen could \
             be shared. After that device connects again, join again.",
        ));
    }
    #[cfg(target_os = "macos")]
    if let Some(n) = e.downcast_ref::<pf_capture::NoScreenRecording>() {
        return Some(Said::new("close_no_screen_recording", n.user_message()));
    }
    if let Some(r) = e.downcast_ref::<stream::vr::VrRefusal>() {
        return Some(r.words());
    }
    if let Some(d) = e.downcast_ref::<pf_vdisplay::DisplayAsleep>() {
        return Some(Said::new("close_display_asleep", &d.user_message()));
    }
    // Last: a build on a GPU with no encoder can fail earlier, for a cause with its own words.
    if e.downcast_ref::<NoEncoder>().is_some() {
        return Some(Said::new(
            "close_gpu_no_encoder",
            "The graphics card that draws the host's picture has no video encoder the host can \
             use. The host's owner can install that card's video encoding driver to fix it.",
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refusal of `kind`, and what a device reads of it: the close code, the message id
    /// and the English. A kind with no arm doesn't compile.
    fn row(kind: RefusalKind) -> (Refusal, u32, &'static str, &'static str) {
        use RefusalKind as K;
        let wrong = pf_seats::ipc::ApiError::from(pf_seats::BackendError::new(
            "credential_wrong",
            "That isn't jdoe's password.",
        ));
        match kind {
            K::IdentityRequired => (
                Refusal::IdentityRequired,
                0x63,
                "reject_identity_required",
                "the host requires a client identity",
            ),
            K::PairingNotArmed => (
                Refusal::PairingNotArmed,
                0x60,
                "reject_not_armed",
                "pairing is not armed on the host",
            ),
            K::PairingBoundToOtherDevice => (
                Refusal::PairingBoundToOtherDevice,
                0x61,
                "reject_bound_other",
                "the host's pairing window is armed for a different device",
            ),
            K::PairingRateLimited => (
                Refusal::PairingRateLimited,
                0x62,
                "reject_rate_limited",
                "pairing attempts are rate-limited — retry shortly",
            ),
            K::Denied => (
                Refusal::Denied,
                0x64,
                "reject_denied",
                "the request was denied on the host",
            ),
            K::ApprovalTimeout => (
                Refusal::ApprovalTimeout,
                0x65,
                "reject_approval_timeout",
                "nobody approved the request on the host in time",
            ),
            K::Superseded => (
                Refusal::Superseded,
                0x66,
                "reject_superseded",
                "a newer request from this device replaced this one",
            ),
            K::WireVersionMismatch => (
                Refusal::WireVersionMismatch,
                0x67,
                "reject_wire_version",
                "client and host versions do not match",
            ),
            K::AccessExpired => (
                Refusal::AccessExpired,
                0x69,
                "reject_access_expired",
                "your access to this host has expired",
            ),
            K::LaunchNotPermitted => (
                Refusal::LaunchNotPermitted,
                0x6A,
                "reject_launch_not_permitted",
                "this device is not permitted to launch games on the host",
            ),
            K::HostPower => (
                Refusal::HostPower,
                0x6B,
                "reject_host_power",
                "the host is going to sleep or shutting down",
            ),
            K::ProfileUnknown => (
                Refusal::ProfileUnknown,
                0x6C,
                "reject_profile_unknown",
                "that profile is gone from this host — pick another one",
            ),
            K::NoSeat => (
                Refusal::NoSeat,
                0x6D,
                "reject_no_seat",
                "all seats are taken",
            ),
            K::SeatOccupied => (
                Refusal::SeatOccupied,
                0x6E,
                "reject_seat_occupied",
                "someone is already playing as that profile",
            ),
            K::SeatUnavailable => (
                Refusal::SeatUnavailable,
                0x6F,
                "reject_seat_unavailable",
                "that profile's seat isn't available on this host",
            ),
            K::TakenOver => (
                Refusal::TakenOver,
                0x77,
                "reject_taken_over",
                "another device took over this profile",
            ),
            K::Busy => (Refusal::Busy, 0x42, "reject_busy", ""),
            K::InternetListed => (
                Refusal::InternetListed,
                0x60,
                "close_internet_listed",
                "The host now lists this device. Get a PIN for it from the host's Devices \
                     page, then pair with that PIN.",
            ),
            K::InternetPin => (
                Refusal::InternetPin,
                0x60,
                "close_internet_pin",
                "Over the internet, this host only takes a PIN made for this device. Open the \
                     host's link on this device and request access first.",
            ),
            K::ProfileRemoved => (
                Refusal::ProfileRemoved,
                0x6F,
                "close_profile_removed",
                "Your profile was removed by the host's owner.",
            ),
            K::SignedOut => (
                Refusal::SignedOut,
                0x6F,
                "close_lock_signed_out",
                "This device was signed out of this profile.",
            ),
            K::TakenOverBy => (
                Refusal::TakenOverBy("Jane's TV".into()),
                0x77,
                "close_taken_over_by",
                "Jane's TV took over this profile.",
            ),
            K::AtTheDesk => (
                Refusal::AtTheDesk("jdoe".into()),
                0x6F,
                "apierr_account_at_desk",
                "jdoe is signed in at the host itself. Try again once they have signed out.",
            ),
            K::PadNotAllowed => (
                Refusal::PadNotAllowed,
                0x64,
                "close_pad_not_allowed",
                "This device isn't allowed to send a controller to this host. The host's \
                     owner can allow it on the Devices page of the host's web console.",
            ),
            K::LockNotAllowed => (
                Refusal::LockNotAllowed,
                0x6F,
                "close_lock_not_allowed",
                "This device can't open this profile. Ask the host's owner to add it.",
            ),
            K::LockPinNeeded => (Refusal::LockPinNeeded, 0x74, "", ""),
            K::LockPinUpdate => (
                Refusal::LockPinUpdate,
                0x6F,
                "close_lock_pin_update",
                "This profile needs a PIN, and this version of Punktfunk can't send one. \
                     Update Punktfunk on this device.",
            ),
            K::LockPinUnreadable => (
                Refusal::LockPinUnreadable,
                0x74,
                "close_lock_pin_unreadable",
                "Couldn't read the PIN this device sent. Try again.",
            ),
            K::LockPinWrong => (
                Refusal::LockPinWrong,
                0x74,
                "close_lock_pin_wrong",
                "That isn't this profile's PIN.",
            ),
            K::LockPinWait => (
                Refusal::LockPinWait(std::time::Duration::from_secs(30)),
                0x74,
                "close_lock_pin_wait_seconds",
                "Too many wrong PINs. Try again in 30 seconds.",
            ),
            K::LockKeyFailed => (
                Refusal::LockKeyFailed,
                0x74,
                "close_lock_key_failed",
                "Couldn't confirm it's you on this device. Type this profile's PIN.",
            ),
            K::LockFull => (
                Refusal::LockFull,
                0x74,
                "close_lock_full",
                "This profile has all the devices it can take. Ask the host's owner to sign \
                     one out.",
            ),
            K::LockNotSaved => (
                Refusal::LockNotSaved,
                0x6F,
                "close_lock_not_saved",
                "Couldn't sign this device in to this profile. Try again in a moment.",
            ),
            K::UnlockNeedsDirect => (
                Refusal::UnlockNeedsDirect,
                0x6F,
                "close_unlock_needs_direct",
                "This profile opens only over a direct connection to the host, or in the \
                     Punktfunk app.",
            ),
            K::UnlockSilent => (
                Refusal::UnlockSilent,
                0x6F,
                "close_unlock_silent",
                "The host couldn't reach the service that opens this profile. Try again in a \
                     moment.",
            ),
            K::UnlockUnreadable => (
                Refusal::UnlockUnreadable,
                0x74,
                "close_unlock_unreadable",
                "Couldn't read the password this device sent. Try again.",
            ),
            K::UnlockUpdateApp => (
                Refusal::UnlockUpdateApp,
                0x6F,
                "close_unlock_update_app",
                "This profile needs its account password, and this version of Punktfunk can't \
                     send it. Update Punktfunk on this device.",
            ),
            K::UnlockAnswer => (
                Refusal::UnlockAnswer(wrong.said("credential_wrong_windows"), true),
                0x74,
                "apierr_credential_wrong_windows",
                "That isn't jdoe's password.",
            ),
            K::JoinNeedsHdr => (
                Refusal::JoinNeedsHdr,
                0x42,
                "close_join_needs_hdr",
                "Couldn't join the shared screen — it's in HDR, and this device isn't \
                     streaming in HDR. Turn on HDR in this app's settings, or ask whoever \
                     connected first to turn it off.",
            ),
            K::JoinFormat => (
                Refusal::JoinFormat(crate::vdisplay::admission::FormatGap::Depth),
                0x42,
                "close_join_needs_10bit",
                "Couldn't join the shared screen — it streams in 10-bit color, and this \
                     device can't. Connect this device first and let the other one join it.",
            ),
            K::PathChanged => (
                Refusal::PathChanged,
                0x73,
                "close_path_changed",
                "The network changed, so the stream couldn't be resized.",
            ),
            K::PathTooSmall => (
                Refusal::PathTooSmall,
                0x73,
                "close_path_too_small",
                "The stream's packets are too large for this network.",
            ),
            K::SetupFailed => (Refusal::SetupFailed(Said::default()), 0x68, "", ""),
        }
    }

    #[test]
    fn every_refusal_has_a_row() {
        for &kind in Refusal::KINDS {
            let (refusal, code, id, english) = row(kind);
            let named = format!("{refusal:?}");
            let named = named.split('(').next();
            assert_eq!(named, Some(format!("{kind:?}").as_str()), "another's row");
            let (sent, said) = refusal.reads();
            let read = (sent, said.id.as_str(), said.text.as_str());
            assert_eq!(read, (code, id, english), "{kind:?}");
            // A native client gets the words in a frame unless the code alone says them.
            let code_says_it = id.is_empty() || id.starts_with("reject_");
            assert_eq!(said.says_more(code), !code_says_it, "{kind:?}");
        }
    }
}
