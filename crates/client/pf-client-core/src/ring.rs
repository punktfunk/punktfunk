//! In-stream quick-action ring: input the presenter feeds, commands it asks
//! back, facts the slots draw from, and the 100 % geometry every editor uses.
//! Pin: `design/touch-client-overlay.md`.

use punktfunk_core::hud::{Hdr, StatsSnapshot};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RingInput {
    /// `progress` 0…1; `x`/`y` are window pixels of the twist centroid.
    Turn {
        progress: f32,
        clockwise: bool,
        x: f32,
        y: f32,
    },
    /// The twist reached the commit angle: the ring stays open after the lift.
    Commit,
    /// Lifted short of commit, or wound back after one: the ring winds back in.
    Cancel,
    /// A key or chord: open at `x`/`y`, or close if open.
    Toggle { x: f32, y: f32 },
}

/// Drained by the presenter once per iteration. Host actions ride the console bus, not this enum.
#[derive(Clone, Debug, PartialEq)]
pub enum RingCommand {
    EndStream,
    /// End [`RingFacts::streamed_game`] on the host, then the stream.
    EndGame {
        app_id: String,
        title: String,
    },
    DisconnectLinger,
    CycleStats,
    ToggleMic,
    CycleTouchMode,
    ToggleScrollInvert,
    /// Platform text input, not a Keyboard key.
    Keyboard,
    RequestMode {
        width: u32,
        height: u32,
        refresh_hz: u32,
    },
    /// A custom chord as key NAMES (`ctrl`, `shift`, `escape`); see `overlay_actions::key_vk`.
    Shortcut(Vec<String>),
    /// A synthetic tap of one system button on the host's pad — a
    /// `punktfunk_core::input::gamepad::BTN_*` bit (guide or `MISC1`), the same verb the
    /// session control socket exposes. `MISC1` is the Quick Access action: the embedder
    /// presses what that pad's host device reads as it
    /// (`punktfunk_core::input::gamepad::quick_access_presses`).
    TapButton(u32),
    /// Step [`RingFacts::pad_mouse_target`] to the next controller-mouse mode: off, touchpad,
    /// full.
    CyclePadMouse,
    /// Emulate the next controller type for the rest of this stream
    /// ([`crate::overlay_actions::next_pad_type`]); each pad re-plugs as it.
    CyclePadType,
    /// Flip this client's own speakers ([`punktfunk_core::client::AUDIO_MUTE_LOCAL`]). Never
    /// reaches the host, so a session joined to the same display keeps hearing the game.
    ToggleStreamMute,
    /// Release the captured mouse and keyboard, or capture them again.
    ToggleCapture,
    /// Switch the mouse between capture (relative) and desktop (absolute) mode.
    ToggleMouseMode,
    ToggleFullscreen,
    /// Minimize the window and release capture; the stream keeps running.
    Minimize,
    /// Stop the file send that is running ([`RingFacts::sending`]).
    StopSend,
}

impl RingCommand {
    /// The command a slot sends with no facts and no arming. `None` for a slot that needs
    /// either (End game, a host action, a key combination) or does nothing here.
    pub fn for_slot(slot: &crate::overlay_actions::SlotId) -> Option<RingCommand> {
        use crate::overlay_actions::SlotId as S;
        use punktfunk_core::input::gamepad as wire;
        Some(match slot {
            S::EndStream => RingCommand::EndStream,
            S::DisconnectLinger => RingCommand::DisconnectLinger,
            S::TouchMode => RingCommand::CycleTouchMode,
            S::Keyboard => RingCommand::Keyboard,
            S::Stats => RingCommand::CycleStats,
            S::Mic => RingCommand::ToggleMic,
            S::Guide => RingCommand::TapButton(wire::BTN_GUIDE),
            S::Qam => RingCommand::TapButton(wire::BTN_MISC1),
            S::PadMouse => RingCommand::CyclePadMouse,
            S::PadType => RingCommand::CyclePadType,
            S::StreamMute => RingCommand::ToggleStreamMute,
            S::ReleaseInput => RingCommand::ToggleCapture,
            S::MouseMode => RingCommand::ToggleMouseMode,
            S::Fullscreen => RingCommand::ToggleFullscreen,
            S::Minimize => RingCommand::Minimize,
            S::EndGame
            | S::Host(_)
            | S::Shortcut(_)
            | S::Pad
            | S::SendText
            | S::SwapScreens
            | S::Clipboard => return None,
        })
    }
}

/// 100 % scale, client design units (px on Skia, dp/pt on phones). Shared so editors cannot drift.
pub const RING_RADIUS: f32 = 120.0;
pub const SLOT_DIAMETER: f32 = 56.0;
pub const CENTRE_DIAMETER: f32 = 64.0;

/// Degrees; 0 at 3 o'clock, clockwise. Slot 0 is 12 o'clock.
pub fn slot_angle_deg(k: usize) -> f32 {
    -90.0 + 60.0 * k as f32
}

/// Offset from ring centre; y down.
pub fn slot_offset(k: usize, radius: f32) -> (f32, f32) {
    let (s, c) = slot_angle_deg(k).to_radians().sin_cos();
    (radius * c, radius * s)
}

#[cfg(test)]
mod geometry_tests {
    use super::*;

    #[test]
    fn slots_sit_at_twelve_two_four_six_eight_and_ten() {
        let (x0, y0) = slot_offset(0, 100.0);
        assert!(
            x0.abs() < 1e-3 && (y0 + 100.0).abs() < 1e-3,
            "12 o'clock is up: {x0} {y0}"
        );
        let (x3, y3) = slot_offset(3, 100.0);
        assert!(
            x3.abs() < 1e-3 && (y3 - 100.0).abs() < 1e-3,
            "6 o'clock is down"
        );
        let (x1, y1) = slot_offset(1, 100.0);
        assert!(x1 > 0.0 && y1 < 0.0, "2 o'clock is up and right");
        for k in 0..6 {
            assert!((slot_angle_deg(k) - (-90.0 + 60.0 * k as f32)).abs() < 1e-6);
        }
    }

    #[test]
    fn a_slot_that_needs_facts_or_arming_has_no_plain_command() {
        use crate::overlay_actions::SlotId as S;
        assert_eq!(
            RingCommand::for_slot(&S::Minimize),
            Some(RingCommand::Minimize)
        );
        assert_eq!(
            RingCommand::for_slot(&S::ReleaseInput),
            Some(RingCommand::ToggleCapture)
        );
        for slot in [
            S::EndGame,
            S::Host("power.sleep".into()),
            S::Shortcut("s1".into()),
        ] {
            assert_eq!(RingCommand::for_slot(&slot), None, "{slot:?}");
        }
    }
}

/// What the statistics overlay last read of the stream. `None` is not known yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Measured {
    /// The picture is on the screen in HDR.
    pub hdr: bool,
    pub bitrate_kbps: Option<u32>,
    pub latency_us: Option<u32>,
}

impl From<&StatsSnapshot> for Measured {
    fn from(s: &StatsSnapshot) -> Measured {
        Measured {
            hdr: s.hdr == Hdr::Hdr,
            // A window without a picture measured no rate.
            bitrate_kbps: (s.bytes > 0).then(|| (s.mbps() * 1000.0) as u32),
            latency_us: s.latency_us(),
        }
    }
}

/// Per-frame session facts the slots show and gate on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RingFacts {
    /// Empty means the platform default ring.
    pub overlay_actions: String,
    /// Touch-model name: `trackpad` / `pointer` / `touch` / `off`.
    pub touch_mode: String,
    pub invert_scroll: bool,
    /// The host takes touch input (`HOST_CAP2_TOUCH`); `CycleTouchMode` skips the `touch` model
    /// without it.
    pub host_accepts_touch: bool,
    pub stats_tier: String,
    pub mic_available: bool,
    pub mic_muted: bool,
    /// Why the speakers are silent: `punktfunk_core::client::AUDIO_MUTE_LOCAL` |
    /// `AUDIO_MUTE_HOST`. The slot toggles the local bit; the overlay names both.
    pub audio_mute: u8,
    /// Wire pads the controller-mouse toggle acts on: the pad that opened the ring, else every
    /// live pad. `0` = no controller.
    pub pad_mouse_target: u16,
    /// The controller-mouse mode every target pad shares; a mixed set reads as off.
    pub pad_mouse: punktfunk_core::input::PadMouseMode,
    /// The host grants pointer input; controller mouse needs it.
    pub pointer_granted: bool,
    /// The stream sits in a desktop window: Fullscreen and Minimize act on it.
    pub windowed: bool,
    /// This client captures the mouse and keyboard: Release input and Mouse mode act on it.
    pub pointer_capture: bool,
    /// The controller type the host emulates; `Auto` = each pad as itself.
    pub pad_type: punktfunk_core::config::GamepadPref,
    /// Live `(w, h, hz)`. `native_mode` is the Welcome native.
    pub mode: (u32, u32, u32),
    pub native_mode: (u32, u32, u32),
    /// How many mode requests the host has turned down in this session.
    pub mode_refusals: u32,
    pub measured: Measured,
    /// Host identity for pre-fetched actions; `fp_hex` is the pinned fingerprint.
    pub addr: String,
    pub mgmt_port: u16,
    pub fp_hex: String,
    pub host_name: String,
    /// `(app_id, title)` of the game this device launched that this stream plays
    /// ([`crate::library::RunningGame::streamed_here`]). `None` offers no End game.
    pub streamed_game: Option<(String, String)>,
    /// A file send to the host is running: the sheet offers to stop it.
    pub sending: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::hud::Summary;

    /// The first window of a stream has measured nothing, and a tone-mapped picture is no HDR one.
    #[test]
    fn a_stream_says_only_what_it_measured() {
        let mut s = StatsSnapshot {
            window_ms: 1000,
            hdr: Hdr::ToneMapped,
            ..StatsSnapshot::default()
        };
        assert_eq!(Measured::from(&s), Measured::default());
        s.hdr = Hdr::Hdr;
        s.bytes = 4_750_000;
        s.e2e = Summary {
            n: 60,
            p50_us: 6_200,
            ..Summary::default()
        };
        let all = Measured {
            hdr: true,
            bitrate_kbps: Some(38_000),
            latency_us: Some(6_200),
        };
        assert_eq!(Measured::from(&s), all);
    }
}
