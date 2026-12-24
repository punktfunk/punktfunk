//! `pf-inject` at `crate::inject::*`, plus the host's aim of the injectors' absolute mapping
//! (pen, touch, absolute mouse) at the head a session's capture attached to. The wire
//! normalizes over the streamed frame, so the mapping covers that head, never the whole desktop.
//!
//! Both planes read the host's pad answers here: which Xbox backend a Windows host builds
//! (`windows_xbox_hid`), whether this session's pads play ([`pads_play`]) and whether a pad's
//! state is a person acting ([`pad_moves`]).

pub(crate) use pf_inject::*;

use punktfunk_core::input::GamepadFrame;

#[cfg(test)]
pub(crate) mod fake_pads;
pub(crate) mod pad_backends;
pub(crate) mod pad_kind;
pub(crate) mod pad_router;

/// The head's mode as the pointer warp's extent ([`set_stream_extent`]), in pixels. A display
/// mode never exceeds `u16`; anything that does is not one, so it publishes nothing.
#[cfg(any(target_os = "linux", target_os = "windows"))]
fn head_extent(mode: Option<(u32, u32, u32)>) -> Option<(u16, u16)> {
    let (w, h, _) = mode?;
    Some((u16::try_from(w).ok()?, u16::try_from(h).ok()?))
}

/// Aim absolute input for screen `screen` at the head its capture attached to, at `mode`: the
/// first screen's by name and with a warp, a further one's into its own slot.
#[cfg(target_os = "linux")]
pub(crate) fn aim_at_head(screen: u8, name: Option<String>, mode: Option<(u32, u32, u32)>) {
    let extent = head_extent(mode);
    if screen == 0 {
        // The extent goes first: the output bumps the aim generation, and a warp that reads it
        // must find this head's size.
        set_stream_extent(extent);
        set_stream_output(name);
    } else {
        set_screen_head(screen, name, extent);
    }
}

/// [`aim_at_head`] by CCD target.
#[cfg(target_os = "windows")]
pub(crate) fn aim_at_target(
    screen: u8,
    key: pf_win_display::win_display::CcdTargetKey,
    mode: Option<(u32, u32, u32)>,
) {
    let extent = head_extent(mode);
    if screen == 0 {
        set_stream_extent(extent);
        set_stream_target(Some(key));
    } else {
        set_screen_head(screen, None, extent);
        set_screen_target(screen, Some(key));
    }
}

/// Build Xbox-family pads as HID ([`xbox_windows`]) instead of XUSB ([`gamepad`]). Windows
/// only; decided once per process by [`xbox_backend_hid`] from `PUNKTFUNK_XBOX_BACKEND`, and
/// logged.
///
/// An XUSB pad is shaped as a wired 360 pad: XInput reads it, and its `IG_00` HID view is what
/// makes SDL and Steam notice it arrive. HID plus inbox `xinputhid` is a superset, but without
/// that filter (Windows Server) XInput cannot see the HID pad at all.
///
/// The two backends are mutually exclusive per pad: both would be two controllers for one pair
/// of hands. Read where a pad's kind is resolved ([`pad_kind`]) and where it is built
/// ([`pad_backends`]).
#[cfg(target_os = "windows")]
pub(crate) fn windows_xbox_hid() -> bool {
    static HID: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HID.get_or_init(|| {
        let env = std::env::var("PUNKTFUNK_XBOX_BACKEND").ok();
        let env = env.as_deref();
        let xinputhid = xbox_windows::xinputhid_registered();
        let hid = xbox_backend_hid(env, xinputhid);
        tracing::info!(
            backend = if hid { "hid" } else { "xusb" },
            env = env.unwrap_or(""),
            xinputhid,
            "virtual Xbox pad backend"
        );
        hid
    })
}

/// `PUNKTFUNK_XBOX_BACKEND` (`hid` / `xusb`) wins; unset or unrecognised follows `xinputhid`.
/// Without that filter the HID pad sits on the unfiltered line, where XInput cannot see it.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn xbox_backend_hid(env: Option<&str>, xinputhid: bool) -> bool {
    match env.map(str::trim) {
        Some(v) if v.eq_ignore_ascii_case("xusb") => false,
        Some(v) if v.eq_ignore_ascii_case("hid") => true,
        _ => xinputhid,
    }
}

/// Whether this session's virtual pads play. A macOS pad is box-wide and plays into whichever
/// login session holds the console, so it rests while another one does. A Linux pad stays on
/// another user's desk, marked gamepad-only; Windows follows the console.
pub(crate) fn pads_play() -> bool {
    !cfg!(target_os = "macos") || desk_is_ours()
}

/// Whether this session's virtual pads may move the pointer: its client is `granted` it, and no
/// other user's session holds the desk, which would read a pad's touchpad as its own pointer.
/// Only Linux marks a pad ([`pad_backends::PadBackends::set_gamepad_only`]), so only Linux asks
/// whose desk it is.
pub(crate) fn pads_point(granted: bool) -> bool {
    granted && (!cfg!(target_os = "linux") || desk_is_ours())
}

/// The names of the threads that called [`raise_input_thread`], on every OS.
#[cfg(test)]
pub(crate) static RAISED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Raise the calling thread, which carries a client's input on its way to the game. Input is the
/// first leg of input-to-photon: it runs above a game, as send does. Linux only: Windows raises
/// the whole process for a session instead.
pub(crate) fn raise_input_thread() {
    #[cfg(test)]
    RAISED
        .lock()
        .unwrap()
        .extend(std::thread::current().name().map(String::from));
    #[cfg(target_os = "linux")]
    pf_frame::thread_qos::boost_thread_priority(false);
}

/// Whether pad state `now` is a person acting, for [`crate::sleep_inhibit::note_input`]: the
/// pad's first state, or another one than `last`. A client repeats the state of a pad nobody
/// touches. The attached mask names every pad, so a change there is not this pad's.
pub(crate) fn pad_moves(last: Option<GamepadFrame>, now: GamepadFrame) -> bool {
    last.is_none_or(|last| {
        let active_mask = now.active_mask;
        GamepadFrame {
            active_mask,
            ..last
        } != now
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pad's first state and any other state count; a repeat does not, even when another pad
    /// came or went.
    #[test]
    fn a_pad_that_repeats_its_state_does_not_move() {
        let rest = GamepadFrame {
            active_mask: 0b1,
            ..Default::default()
        };
        assert!(pad_moves(None, rest));
        assert!(!pad_moves(Some(rest), rest));
        let joined = GamepadFrame {
            active_mask: 0b11,
            ..rest
        };
        assert!(!pad_moves(Some(rest), joined), "another pad's arrival");
        assert!(pad_moves(Some(rest), GamepadFrame { ls_x: 1, ..rest }));
    }

    /// The env override wins either way; otherwise HID only where `xinputhid` can promote it.
    #[test]
    fn xbox_backend_follows_xinputhid_unless_overridden() {
        assert!(xbox_backend_hid(None, true));
        assert!(!xbox_backend_hid(None, false), "no xinputhid → XUSB");
        assert!(!xbox_backend_hid(Some(" XUSB "), true));
        assert!(xbox_backend_hid(Some("hid"), false), "operator forces HID");
        assert!(
            !xbox_backend_hid(Some("hdi"), false),
            "a typo follows the machine"
        );
        assert!(xbox_backend_hid(Some(""), true));
    }
}
