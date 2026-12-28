//! What the host granted and said: management port, capabilities, grants, access
//! expiry, launch notices and end/reject reasons.

#[cfg(feature = "quic")]
use crate::*;

/// [`punktfunk_connection_pq_pin`]: this connect learned no ML-DSA-87 pin; keep the saved one.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_PQ_PIN_NONE: u8 = 0;
/// The host stated its ML-DSA-87 pin, in its advert or to an earlier version of this app, and no
/// connect ran on it yet. No call returns it; saved ones stay valid.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_PQ_PIN_PENDING: u8 = 1;
/// [`punktfunk_connection_pq_pin`]: this connect ran on the pin.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_PQ_PIN_CONFIRMED: u8 = 2;

/// The host's ML-DSA-87 pin this connect learned: a `PUNKTFUNK_PQ_PIN_*` into `state`, and its
/// 32 bytes into `pin` unless that is `NONE`. Save both beside the host and pass them as
/// `pq_pin_sha256`/`pq_pin_confirmed` next time. Safe any time after connect.
///
/// # Safety
/// `c` is a valid connection handle; `state` is null or writable; `pin` is null or writable for
/// 32 bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_pq_pin(
    c: *const PunktfunkConnection,
    state: *mut u8,
    pin: *mut u8,
) -> PunktfunkStatus {
    use punktfunk_core::client::PqPin;
    with_conn!(c => {
        let (kind, fp) = match c.inner.pq_pin {
            None => (PUNKTFUNK_PQ_PIN_NONE, None),
            Some(PqPin::Pending(fp)) => (PUNKTFUNK_PQ_PIN_PENDING, Some(fp)),
            Some(PqPin::Confirmed(fp)) => (PUNKTFUNK_PQ_PIN_CONFIRMED, Some(fp)),
        };
        // SAFETY: `state` is null or writable for one byte, `pin` null or for 32 (contract).
        unsafe {
            put(state, kind);
            if let Some(fp) = fp {
                put_sha256(pin, fp);
            }
        }
        PunktfunkStatus::Ok
    })
}

/// What a connect through `PunktfunkConnectOpts::invite_server` leaves to save beside the host:
/// the 16-byte token for the next join (`invite_rejoin`) into `rejoin`, and the host's own name
/// into `host_name`, at most 64 bytes and a NUL, empty when it has none. `joined` is false, and
/// nothing else is written, for a connect without an invite. The token lets its holder in:
/// store it as the invite's code is stored. `INVALID_ARG` when `cap` is too small for the name.
///
/// # Safety
/// `c` is a valid connection handle; `joined` is null or writable; `rejoin` is null or writable
/// for 16 bytes; `host_name` is null or writable for `cap` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_joined(
    c: *const PunktfunkConnection,
    joined: *mut bool,
    rejoin: *mut u8,
    host_name: *mut std::os::raw::c_char,
    cap: usize,
) -> PunktfunkStatus {
    with_conn!(c => {
        // SAFETY: this function's contract is `joined_into`'s.
        unsafe { joined_into(c.inner.joined.as_ref(), joined, rejoin, (host_name, cap)) }
    })
}

/// `told` into [`punktfunk_connection_joined`]'s outs.
///
/// # Safety
/// As [`punktfunk_connection_joined`]'s, for each out.
#[cfg(feature = "quic")]
unsafe fn joined_into(
    told: Option<&punktfunk_core::client::Joined>,
    joined: *mut bool,
    rejoin: *mut u8,
    (host_name, cap): (*mut std::os::raw::c_char, usize),
) -> PunktfunkStatus {
    // SAFETY: `joined` is null or writable for one bool, `rejoin` null or for 16 bytes, and
    // `host_name` null or for `cap` (contract). A byte array has alignment 1.
    unsafe {
        put(joined, told.is_some());
        let Some(told) = told else {
            return PunktfunkStatus::Ok;
        };
        put(rejoin.cast(), told.rejoin);
        match host_name.is_null() || crate::write_cstr(host_name, cap, &told.host_name) {
            true => PunktfunkStatus::Ok,
            false => PunktfunkStatus::InvalidArg,
        }
    }
}

/// Host management-API port from `Welcome`. `0` = unknown (do not dial 0; fall
/// back to 47990). Prefer this over mDNS/cached after connect.
///
/// # Safety
/// `c` is a valid connection handle; `port` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_mgmt_port(
    c: *const PunktfunkConnection,
    port: *mut u16,
) -> PunktfunkStatus {
    conn_out!(c, port => c.inner.mgmt_port())
}

/// Host capability bitfield (`PUNKTFUNK_HOST_CAP_*`) as it stands now. Test
/// `CLIPBOARD` before offering the toggle, `PEN` before sending stylus batches.
/// `CURSOR`, `PEN` and `TEXT_INPUT` move with [`punktfunk_connection_caps_seq`].
/// Safe any time after connect.
///
/// # Safety
/// `c` is a valid connection handle; `caps` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_host_caps(
    c: *const PunktfunkConnection,
    caps: *mut u8,
) -> PunktfunkStatus {
    conn_out!(c, caps => c.inner.host_caps())
}

/// Second host capability byte (`PUNKTFUNK_HOST_CAP2_*`) as it stands now. `TOUCH` moves
/// with [`punktfunk_connection_caps_seq`]. `0` toward a host that never sends the byte.
/// Safe any time after connect.
///
/// # Safety
/// `c` is a valid connection handle; `caps` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_host_caps2(
    c: *const PunktfunkConnection,
    caps: *mut u8,
) -> PunktfunkStatus {
    conn_out!(c, caps => c.inner.host_caps2())
}

/// How often the host changed what this session may do: `0` until the first change, one more
/// after each, as when the stream moves to another compositor. Stays `0` without
/// `PUNKTFUNK_REFORMAT_CAPS`. When it moved, read [`punktfunk_connection_compositor`],
/// [`punktfunk_connection_host_caps`], [`punktfunk_connection_host_caps2`],
/// [`punktfunk_connection_host_touchpad`] and [`punktfunk_connection_host_touchpad_taps`]
/// again, after this. Cheap enough to poll. Safe any time after connect.
///
/// # Safety
/// `c` is a valid connection handle; `seq` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_caps_seq(
    c: *const PunktfunkConnection,
    seq: *mut u32,
) -> PunktfunkStatus {
    conn_out!(c, seq => c.inner.caps_seq())
}

/// `true` when the host presents touchpad frames as a touchpad of its own: test it before
/// [`punktfunk_connection_send_touchpad`]. With the player's Invert scroll direction on, the
/// client keeps its own scroll path, so the host's touchpad is not used: read this again after
/// [`punktfunk_connection_set_invert_scroll`], and when [`punktfunk_connection_caps_seq`] moves.
///
/// # Safety
/// `c` is a valid connection handle; `presents` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_host_touchpad(
    c: *const PunktfunkConnection,
    presents: *mut bool,
) -> PunktfunkStatus {
    conn_out!(c, presents => c.inner.host_presents_touchpad())
}

/// `true` when the host OS turns a tap on that touchpad into a click. A source with no button
/// of its own (a touchscreen) then sends no clicks of its own. When `false` it keeps making its
/// clicks and passes `retract_taps = true`, so the host never adds a second one. `false`
/// whenever [`punktfunk_connection_host_touchpad`] is.
///
/// # Safety
/// `c` is a valid connection handle; `taps` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_host_touchpad_taps(
    c: *const PunktfunkConnection,
    taps: *mut bool,
) -> PunktfunkStatus {
    conn_out!(c, taps => c.inner.host_taps_click())
}

/// `true` when the host serves VR: a headset may ask it for a VR session. Read at connect; a
/// client remembers it per host.
///
/// # Safety
/// `c` is a valid connection handle; `vr` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_host_offers_vr(
    c: *const PunktfunkConnection,
    vr: *mut bool,
) -> PunktfunkStatus {
    conn_out!(c, vr => c.inner.host_offers_vr())
}

/// Live `PUNKTFUNK_GRANT_*` mask (`design/per-client-access.md`). Latest
/// `AccessUpdate` wins; hosts that omit it read `PUNKTFUNK_GRANT_ALL`. Courtesy
/// only — the host enforces. Poll; do not cache for the session.
///
/// # Safety
/// `c` is a valid connection handle; `grants` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_grants(
    c: *const PunktfunkConnection,
    grants: *mut u32,
) -> PunktfunkStatus {
    conn_out!(c, grants => c.inner.access_grants())
}

/// Seconds until access expires. `0` = permanent. While a deadline is set the
/// value never reads `0` (clamps to 1 past expiry until the typed close).
/// Anchored to the client clock at receipt.
///
/// # Safety
/// `c` is a valid connection handle; `secs` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_access_expires_in(
    c: *const PunktfunkConnection,
    secs: *mut u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        let remaining = c.inner.access_expires_in_secs();
        // SAFETY: the caller passes `secs` null or writable for one value.
        unsafe { put(secs, remaining) };
        PunktfunkStatus::Ok
    })
}

/// The sentence the host sent with its mid-session rejection, NUL-terminated, into
/// the caller's buffer; empty when it sent none — render the client's own wording
/// for the code then. Ask alongside [`punktfunk_connection_end_reject`]. A 512-byte
/// buffer is ample: the wire caps this at 256.
///
/// Already stripped of control characters and capped by the core; a host cannot make
/// this longer or make it move a terminal's cursor.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for `cap` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_end_reject_said(
    c: *const PunktfunkConnection,
    out: *mut c_char,
    cap: usize,
) -> PunktfunkStatus {
    with_conn!(c => {
        if out.is_null() || cap == 0 {
            return PunktfunkStatus::NullPointer;
        }
        let said = c.inner.end_reject_said().unwrap_or_default();
        // SAFETY: `out` is writable for `cap` bytes, per this function's contract.
        if !unsafe { write_cstr(out, cap, said) } {
            return PunktfunkStatus::InvalidArg;
        }
        PunktfunkStatus::Ok
    })
}

/// The profile the host resolved this session to, NUL-terminated, into the caller's buffer;
/// empty from a host without profiles. A buffer of [`PUNKTFUNK_PROFILE_ID_MAX`] + 1 bytes fits
/// every id.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for `cap` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_profile(
    c: *const PunktfunkConnection,
    out: *mut c_char,
    cap: usize,
) -> PunktfunkStatus {
    with_conn!(c => {
        if out.is_null() || cap == 0 {
            return PunktfunkStatus::NullPointer;
        }
        let profile = c.inner.profile().unwrap_or_default();
        // SAFETY: `out` is writable for `cap` bytes, per this function's contract.
        if !unsafe { write_cstr(out, cap, profile) } {
            return PunktfunkStatus::InvalidArg;
        }
        PunktfunkStatus::Ok
    })
}

/// `true` when this session started on a screen another device opened and sized. As the session
/// started: that device may leave later. `false` from a host that does not say.
///
/// # Safety
/// `c` is a valid connection handle; `shared` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_shares_screen(
    c: *const PunktfunkConnection,
    shared: *mut bool,
) -> PunktfunkStatus {
    use punktfunk_core::quic::v2::hello::ScreenEcho;
    conn_out!(c, shared => c.inner.screen() == Some(&ScreenEcho::Shared))
}

/// [`punktfunk_connection_screen_role`]: no role, or a host that does not say.
pub const PUNKTFUNK_SCREEN_ROLE_NONE: u8 = 0;
/// [`punktfunk_connection_screen_role`]: the only screen; the host's monitors are off.
pub const PUNKTFUNK_SCREEN_ROLE_ONLY: u8 = 1;
/// [`punktfunk_connection_screen_role`]: the main screen beside the host's monitors.
pub const PUNKTFUNK_SCREEN_ROLE_MAIN: u8 = 2;
/// [`punktfunk_connection_screen_role`]: one more screen beside the host's monitors.
pub const PUNKTFUNK_SCREEN_ROLE_SECOND: u8 = 3;
/// [`punktfunk_connection_screen_role_reason`]: as asked, or a host that does not say.
pub const PUNKTFUNK_SCREEN_ROLE_REASON_AS_ASKED: u8 = 0;
/// [`punktfunk_connection_screen_role_reason`]: this device may not choose its screen there.
pub const PUNKTFUNK_SCREEN_ROLE_REASON_NOT_ALLOWED: u8 = 1;
/// [`punktfunk_connection_screen_role_reason`]: an earlier session decided the monitors.
pub const PUNKTFUNK_SCREEN_ROLE_REASON_MONITORS_HELD: u8 = 2;
/// [`punktfunk_connection_screen_role_reason`]: the monitor asked for is off, taken or missing.
pub const PUNKTFUNK_SCREEN_ROLE_REASON_UNAVAILABLE: u8 = 3;
/// [`punktfunk_connection_screen_role_reason`]: the host's desktop has no monitors.
pub const PUNKTFUNK_SCREEN_ROLE_REASON_NO_MONITORS: u8 = 4;

/// The role this session got among the host's screens, `PUNKTFUNK_SCREEN_ROLE_*`. As the
/// session started.
///
/// # Safety
/// `c` is a valid connection handle; `role` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_screen_role(
    c: *const PunktfunkConnection,
    role: *mut u8,
) -> PunktfunkStatus {
    conn_out!(c, role => c.inner.role().and_then(|r| r.role).map_or(0, |r| r.to_u8()))
}

/// Why this session's role is not the one its connect asked for,
/// `PUNKTFUNK_SCREEN_ROLE_REASON_*`. As the session started.
///
/// # Safety
/// `c` is a valid connection handle; `reason` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_screen_role_reason(
    c: *const PunktfunkConnection,
    reason: *mut u8,
) -> PunktfunkStatus {
    conn_out!(c, reason => c.inner.role().map_or(0, |r| r.reason.to_u8()))
}

/// The host's sentence when this session's launch did not give the player their game,
/// NUL-terminated, into the caller's buffer; empty otherwise. The latest verdict wins, so
/// poll it. A 256-byte buffer is ample: the wire caps this at 200.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for `cap` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_launch_notice(
    c: *const PunktfunkConnection,
    out: *mut c_char,
    cap: usize,
) -> PunktfunkStatus {
    with_conn!(c => {
        if out.is_null() || cap == 0 {
            return PunktfunkStatus::NullPointer;
        }
        let outcome = c.inner.launch_outcome();
        let notice = outcome
            .as_ref()
            .and_then(|o| o.notice())
            .unwrap_or_default();
        // SAFETY: `out` is writable for `cap` bytes, per this function's contract.
        if !unsafe { write_cstr(out, cap, notice) } {
            return PunktfunkStatus::InvalidArg;
        }
        PunktfunkStatus::Ok
    })
}

/// [`punktfunk_connection_start_status`]: no stage named; the client keeps its own waiting line.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_START_STARTING: u8 = 0;
/// [`punktfunk_connection_start_status`]: the host closes the Steam on its own screen.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_START_CLOSING_STEAM: u8 = 1;
/// [`punktfunk_connection_start_status`]: Steam is starting.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_START_STEAM: u8 = 2;
/// [`punktfunk_connection_start_status`]: Steam downloads an update.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_START_UPDATING_STEAM: u8 = 3;
/// [`punktfunk_connection_start_status`]: Steam installs the update it downloaded.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_START_INSTALLING_STEAM_UPDATE: u8 = 4;
/// [`punktfunk_connection_start_status`]'s percent when the host cannot tell.
#[cfg(feature = "quic")]
pub const PUNKTFUNK_START_PERCENT_UNKNOWN: u8 = 255;

/// What the host last said it waits on before the first picture: a `PUNKTFUNK_START_*` stage
/// into `stage`, and how far it has come, 0–100 or [`PUNKTFUNK_START_PERCENT_UNKNOWN`], into
/// `percent`. `PUNKTFUNK_START_STARTING` until the host says, and from a host too old to. Poll it
/// until the first frame; show nothing after.
///
/// # Safety
/// `c` is a valid connection handle; `stage` and `percent` are each null or writable for one
/// byte.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_start_status(
    c: *const PunktfunkConnection,
    stage: *mut u8,
    percent: *mut u8,
) -> PunktfunkStatus {
    with_conn!(c => {
        let s = c.inner.start_status().unwrap_or_default();
        // SAFETY: this function's contract makes each pointer null or writable for one byte.
        unsafe {
            put(stage, s.stage as u8);
            put(percent, s.percent.unwrap_or(PUNKTFUNK_START_PERCENT_UNKNOWN));
        }
        PunktfunkStatus::Ok
    })
}

/// [`punktfunk_connection_launch_notice`] by message: the host message the sentence is the
/// English of, then the sentence, then each placeholder as `name<TAB>value`, one per line,
/// NUL-terminated, into the caller's buffer; empty when the launch needs no words. The id is
/// empty from a host that names none. A 1200-byte buffer is ample: the wire caps the id at 64
/// bytes, the sentence at 200 and each of at most 3 placeholders at 64 + 200.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for `cap` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_launch_message(
    c: *const PunktfunkConnection,
    out: *mut c_char,
    cap: usize,
) -> PunktfunkStatus {
    with_conn!(c => {
        if out.is_null() || cap == 0 {
            return PunktfunkStatus::NullPointer;
        }
        let outcome = c.inner.launch_outcome();
        let said = match outcome.as_ref().filter(|o| o.notice().is_some()) {
            Some(o) => launch_message_lines(o),
            None => String::new(),
        };
        // SAFETY: `out` is writable for `cap` bytes, per this function's contract.
        if !unsafe { write_cstr(out, cap, &said) } {
            return PunktfunkStatus::InvalidArg;
        }
        PunktfunkStatus::Ok
    })
}

/// The lines [`punktfunk_connection_launch_message`] writes for a launch verdict.
#[cfg(feature = "quic")]
fn launch_message_lines(o: &punktfunk_core::quic::LaunchOutcome) -> String {
    message_lines(&o.message_id, &o.message, &o.message_params)
}

/// [`message_lines`] for what a host said with a refusal; empty when it said nothing.
#[cfg(feature = "quic")]
pub(crate) fn refusal_lines(said: &punktfunk_core::quic::Refused) -> String {
    if said.reason.is_empty() && said.reason_id.is_empty() {
        return String::new();
    }
    message_lines(&said.reason_id, &said.reason, &said.reason_params)
}

/// A host message as lines: its id, its English, then `name<TAB>value` for each placeholder.
/// A field is the host's text, so a separator inside one reads as a space.
#[cfg(feature = "quic")]
fn message_lines(id: &str, english: &str, params: &[(String, String)]) -> String {
    let flat = |s: &str| s.replace(['\n', '\t'], " ");
    let mut said = format!("{}\n{}", flat(id), flat(english));
    for (name, value) in params {
        said.push_str(&format!("\n{}\t{}", flat(name), flat(value)));
    }
    said
}

/// [`punktfunk_connection_end_reject_said`] by message, in
/// [`punktfunk_connection_launch_message`]'s lines: the host message the sentence is the
/// English of, the sentence, then each placeholder as `name<TAB>value`; empty when the host
/// said nothing. A 1024-byte buffer is ample: the wire caps the id at 64 bytes, the sentence
/// at 256 and each of at most 2 placeholders at 64 + 200.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for `cap` bytes.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_end_reject_message(
    c: *const PunktfunkConnection,
    out: *mut c_char,
    cap: usize,
) -> PunktfunkStatus {
    with_conn!(c => {
        if out.is_null() || cap == 0 {
            return PunktfunkStatus::NullPointer;
        }
        let said = c.inner.end_reject_words().map(refusal_lines).unwrap_or_default();
        // SAFETY: `out` is writable for `cap` bytes, per this function's contract.
        if !unsafe { write_cstr(out, cap, &said) } {
            return PunktfunkStatus::InvalidArg;
        }
        PunktfunkStatus::Ok
    })
}

/// Mid-session typed rejection (`PUNKTFUNK_STATUS_REJECTED_*`); `0` = none.
/// Ask after `Closed`, before free. Connect-time rejections come from connect.
///
/// # Safety
/// `c` is a valid connection handle; `status` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_end_reject(
    c: *const PunktfunkConnection,
    status: *mut i32,
) -> PunktfunkStatus {
    with_conn!(c => {
        let value = match c.inner.end_reject() {
            Some(reason) => {
                punktfunk_core::error::PunktfunkError::Rejected(reason, Default::default()).status() as i32
            }
            None => 0,
        };
        // SAFETY: the caller passes `status` null or writable for one value.
        unsafe { put(status, value) };
        PunktfunkStatus::Ok
    })
}

#[cfg(all(test, feature = "quic"))]
mod tests {
    use super::{joined_into, launch_message_lines, refusal_lines, PunktfunkStatus};
    use punktfunk_core::quic::{LaunchOutcome, LaunchOutcomeKind, Refused, StartStage};

    /// A join's token and name reach the caller; a connect without an invite writes neither.
    #[test]
    fn a_joined_host_is_handed_out_once_it_joined() {
        let write = |told: Option<&punktfunk_core::client::Joined>, cap: usize| {
            let (mut joined, mut rejoin) = (true, [1u8; 16]);
            let mut name = [b'x' as std::os::raw::c_char; 65];
            // SAFETY: each out is a live local, `name` longer than any `cap` passed.
            let out = unsafe {
                let name = (name.as_mut_ptr(), cap);
                joined_into(told, &mut joined, rejoin.as_mut_ptr(), name)
            };
            (out, joined, rejoin, name.map(|c| c.to_ne_bytes()[0]))
        };
        let told = punktfunk_core::client::Joined {
            rejoin: [9; 16],
            host_name: "Desk".into(),
        };
        let (status, joined, rejoin, name) = write(Some(&told), 65);
        assert_eq!((status, joined), (PunktfunkStatus::Ok, true));
        assert_eq!((rejoin, &name[..5]), ([9; 16], &b"Desk\0"[..]));
        assert_eq!(write(Some(&told), 4).0, PunktfunkStatus::InvalidArg);
        let (status, joined, rejoin, name) = write(None, 65);
        assert_eq!((status, joined), (PunktfunkStatus::Ok, false));
        assert_eq!((rejoin, name[0]), ([1; 16], b'x'));
    }

    /// Each `PUNKTFUNK_START_*` stage is the wire byte of the stage it names. The `match` has no
    /// wildcard, so a stage without a constant stops the build.
    #[test]
    fn start_stage_constants_are_the_wire_bytes() {
        for byte in 0..=u8::MAX {
            let stage = StartStage::from_u8(byte);
            let constant = match stage {
                StartStage::Starting => super::PUNKTFUNK_START_STARTING,
                StartStage::ClosingSteam => super::PUNKTFUNK_START_CLOSING_STEAM,
                StartStage::StartingSteam => super::PUNKTFUNK_START_STEAM,
                StartStage::UpdatingSteam => super::PUNKTFUNK_START_UPDATING_STEAM,
                StartStage::InstallingSteamUpdate => super::PUNKTFUNK_START_INSTALLING_STEAM_UPDATE,
            };
            assert_eq!(constant, stage as u8, "{stage:?}");
        }
    }

    /// A refusal reads as a launch verdict does; one the host said nothing with is empty.
    #[test]
    fn a_refusal_is_its_message_then_its_placeholders() {
        let said = Refused {
            reason: "The monitor DP-9 isn't connected.".into(),
            ..Default::default()
        };
        let worded = said
            .clone()
            .worded("close_monitor_missing", &[("monitor", "DP-9")]);
        assert_eq!(
            refusal_lines(&worded),
            "close_monitor_missing\nThe monitor DP-9 isn't connected.\nmonitor\tDP-9"
        );
        assert_eq!(refusal_lines(&said), "\nThe monitor DP-9 isn't connected.");
        assert_eq!(refusal_lines(&Refused::default()), "");
    }

    /// Each C role and reason is the wire byte of the variant it names. The matches have no
    /// wildcard, so a variant without a C name stops the build.
    #[test]
    fn screen_role_values_are_the_wires() {
        use super::*;
        use punktfunk_core::quic::v2::hello::{Role, RoleReason};
        assert_eq!(Role::from_u8(PUNKTFUNK_SCREEN_ROLE_NONE), None);
        for byte in 0..=u8::MAX {
            if let Some(role) = Role::from_u8(byte) {
                let constant = match role {
                    Role::Only => PUNKTFUNK_SCREEN_ROLE_ONLY,
                    Role::Main => PUNKTFUNK_SCREEN_ROLE_MAIN,
                    Role::Second => PUNKTFUNK_SCREEN_ROLE_SECOND,
                };
                assert_eq!(constant, byte, "{role:?}");
            }
            if let Some(reason) = RoleReason::from_u8(byte) {
                let constant = match reason {
                    RoleReason::AsAsked => PUNKTFUNK_SCREEN_ROLE_REASON_AS_ASKED,
                    RoleReason::NotAllowed => PUNKTFUNK_SCREEN_ROLE_REASON_NOT_ALLOWED,
                    RoleReason::MonitorsHeld => PUNKTFUNK_SCREEN_ROLE_REASON_MONITORS_HELD,
                    RoleReason::Unavailable => PUNKTFUNK_SCREEN_ROLE_REASON_UNAVAILABLE,
                    RoleReason::NoMonitors => PUNKTFUNK_SCREEN_ROLE_REASON_NO_MONITORS,
                };
                assert_eq!(constant, byte, "{reason:?}");
            }
        }
    }

    #[test]
    fn a_launch_verdict_is_its_message_then_its_placeholders() {
        let said = LaunchOutcome::new(LaunchOutcomeKind::Failed, "Quail closed at once.").worded(
            "launch_closed_at_once",
            &[("title", "Quail"), ("seconds", "4")],
        );
        assert_eq!(
            launch_message_lines(&said),
            "launch_closed_at_once\nQuail closed at once.\ntitle\tQuail\nseconds\t4"
        );
        let bare = LaunchOutcome::new(LaunchOutcomeKind::Refused, "Nothing to run.");
        assert_eq!(launch_message_lines(&bare), "\nNothing to run.");
        // A separator in the host's text cannot start another field.
        let mut hostile = said;
        hostile.message_params[0].1 = "a\nb\tc".into();
        assert!(launch_message_lines(&hostile).contains("title\ta b c"));
    }
}
