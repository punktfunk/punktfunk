//! What a session may do on the compositor its stream runs on. The Welcome is filled from a
//! [`LiveCaps`].

use crate::vdisplay::Compositor;
use punktfunk_core::config::CompositorPref;
use punktfunk_core::quic::v2::features::FeatureSet;
use punktfunk_core::quic::v2::registry::{FEATURE_TOUCHPAD, FEATURE_TOUCHPAD_TAPS};
use punktfunk_core::quic::{HOST_CAP2_TOUCH, HOST_CAP_CURSOR, HOST_CAP_PEN, HOST_CAP_TEXT_INPUT};

/// The capabilities the session's compositor decides, before the client's own offer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LiveCaps {
    /// `None` for a source that runs on no compositor.
    pub(crate) compositor: Option<Compositor>,
    /// The client may draw the pointer ([`super::handshake::cursor_forward`]).
    pub(crate) cursor_forward: bool,
    pub(crate) pen: bool,
    pub(crate) touchpad: bool,
    pub(crate) touchpad_taps: bool,
    pub(crate) text: bool,
    pub(crate) touch: bool,
}

/// What the injector answers for the backend that runs.
#[derive(Clone, Copy)]
struct Injector {
    pen: bool,
    touchpad: bool,
    touchpad_taps: bool,
    /// The compositor has said it reads uinput devices. A headless one reads none, and a
    /// device made for it would swallow its input.
    reads_uinput: bool,
    text: bool,
    touch: bool,
}

impl Injector {
    fn answers() -> Injector {
        Injector {
            pen: crate::inject::pen_supported(),
            touchpad: crate::inject::touchpad_supported(),
            touchpad_taps: crate::inject::touchpad_taps(),
            reads_uinput: crate::inject::uinput_reach_known(),
            text: crate::inject::text_input_supported(),
            touch: crate::inject::touch_supported(),
        }
    }
}

/// Whether `compositor` reads the uinput tablet pen batches land on: its row says. One that
/// reads none (gamescope) has its clients send the pen as touch. No compositor counts as one
/// that reads it.
pub(crate) fn pen_reaches(compositor: Option<Compositor>) -> bool {
    compositor.is_none_or(|c| c.pen_reaches())
}

impl LiveCaps {
    /// What a session on `compositor` may do, by the compositor's row and the injector that
    /// runs. Input must point at `compositor` already.
    pub(crate) fn on(compositor: Option<Compositor>, cursor_forward: bool) -> LiveCaps {
        LiveCaps::of(compositor, cursor_forward, Injector::answers())
    }

    /// [`Self::on`] for the injector's answers `i`. The touchpad goes where the pen goes, and
    /// its taps never without it.
    fn of(compositor: Option<Compositor>, cursor_forward: bool, i: Injector) -> LiveCaps {
        let uinput = pen_reaches(compositor) && i.reads_uinput;
        let touchpad = i.touchpad && uinput;
        LiveCaps {
            compositor,
            cursor_forward,
            pen: i.pen && uinput,
            touchpad,
            touchpad_taps: i.touchpad_taps && touchpad,
            text: i.text,
            touch: i.touch,
        }
    }

    /// The Welcome's word for [`Self::compositor`].
    pub(crate) fn pref(&self) -> CompositorPref {
        self.compositor.map(|c| c.as_pref()).unwrap_or_default()
    }

    /// These capabilities as bits of `Welcome::host_caps`.
    pub(crate) fn host_caps(&self) -> u8 {
        [
            (self.text, HOST_CAP_TEXT_INPUT),
            (self.cursor_forward, HOST_CAP_CURSOR),
            (self.pen, HOST_CAP_PEN),
        ]
        .iter()
        .filter(|(on, _)| *on)
        .fold(0, |bits, (_, bit)| bits | bit)
    }

    /// These capabilities as bits of `Welcome::host_caps2`.
    pub(crate) fn host_caps2(&self) -> u8 {
        if self.touch {
            HOST_CAP2_TOUCH
        } else {
            0
        }
    }

    /// These capabilities as features the host offers.
    pub(crate) fn features(&self) -> FeatureSet {
        [
            (self.touchpad, FEATURE_TOUCHPAD),
            (self.touchpad_taps, FEATURE_TOUCHPAD_TAPS),
        ]
        .iter()
        .filter(|(on, _)| *on)
        .fold(FeatureSet::default(), |set, (_, bit)| set.with(*bit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Compositor::*;

    const ALL: Injector = Injector {
        pen: true,
        touchpad: true,
        touchpad_taps: true,
        reads_uinput: true,
        text: true,
        touch: true,
    };

    fn caps(compositor: Option<Compositor>, i: Injector) -> LiveCaps {
        LiveCaps::of(compositor, false, i)
    }

    /// The pen and the touchpad go to every compositor but gamescope, and only once it has said
    /// it reads uinput. Text and touch are the injector's to answer.
    #[test]
    fn each_compositor_gets_the_capabilities_its_row_and_injector_give() {
        let desktops = [
            None,
            Some(Kwin),
            Some(Mutter),
            Some(Wlroots),
            Some(Hyprland),
            Some(Niri),
            Some(Umbriel),
            Some(Mango),
            Some(Windows),
        ];
        for c in desktops {
            let got = caps(c, ALL);
            assert!(
                got.pen && got.touchpad && got.touchpad_taps,
                "{c:?}: {got:?}"
            );
            let unread = Injector {
                reads_uinput: false,
                ..ALL
            };
            let got = caps(c, unread);
            assert!(!got.pen && !got.touchpad && !got.touchpad_taps, "{c:?}");
            assert!(
                got.text && got.touch,
                "{c:?}: text and touch need no uinput"
            );
        }
        let got = caps(Some(Gamescope), ALL);
        assert!(!got.pen && !got.touchpad && !got.touchpad_taps);
        assert!(got.text && got.touch);
        // wlroots has no touch protocol, and libei types no text.
        let wlroots = caps(
            Some(Wlroots),
            Injector {
                touch: false,
                ..ALL
            },
        );
        assert!(!wlroots.touch && wlroots.text);
        let libei = caps(Some(Mutter), Injector { text: false, ..ALL });
        assert!(!libei.text && libei.touch);
        let no_pad = caps(
            Some(Kwin),
            Injector {
                touchpad: false,
                ..ALL
            },
        );
        assert!(no_pad.pen && !no_pad.touchpad && !no_pad.touchpad_taps);
    }
}
