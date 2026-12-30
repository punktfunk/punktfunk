//! What a session may do on the compositor its stream runs on. The Welcome is filled from a
//! [`LiveCaps`], and so is every update after the box moves the stream to another compositor.
//!
//! The stream thread knows the compositor, so it alone makes a value after the handshake
//! ([`CapsLane`]). The control task takes it and hands it on: to its own resize and rate gates
//! ([`ModeGates`]), the clipboard, the input thread, and the client ([`ToldCaps`]).

use crate::vdisplay::Compositor;
use punktfunk_core::config::CompositorPref;
use punktfunk_core::quic::v2::features::FeatureSet;
use punktfunk_core::quic::v2::registry::{
    FEATURE_LIVE_CAPS, FEATURE_TOUCHPAD, FEATURE_TOUCHPAD_TAPS,
};
use punktfunk_core::quic::{
    apply_live, SessionCaps, HOST_CAP2_TOUCH, HOST_CAP_CURSOR, HOST_CAP_PEN, HOST_CAP_TEXT_INPUT,
};

/// The capabilities the session's compositor decides, before the client's own offer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LiveCaps {
    /// `None` for a source that runs on no compositor.
    pub(crate) compositor: Option<Compositor>,
    /// The display keeps its mode while the session streams it ([`mode_is_fixed`]).
    pub(crate) mode_fixed: bool,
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

/// Whether a session on `compositor` and `route` keeps the mode its display has. The game's own
/// output does, unless its gamescope takes another mode at runtime
/// ([`gamescope_resizes`](crate::vdisplay::gamescope_resizes)).
pub(crate) fn mode_is_fixed(
    compositor: Option<Compositor>,
    route: Option<&crate::vdisplay::GamescopeRoute>,
) -> bool {
    compositor.is_some_and(|c| c.output().is_the_game())
        && !crate::vdisplay::gamescope_resizes(route)
}

impl LiveCaps {
    /// What a session on `compositor` and gamescope's `route` may do, by the compositor's row and
    /// the injector that runs. Input must point at `compositor` already.
    pub(crate) fn on(
        compositor: Option<Compositor>,
        route: Option<&crate::vdisplay::GamescopeRoute>,
        cursor_forward: bool,
    ) -> LiveCaps {
        LiveCaps {
            mode_fixed: mode_is_fixed(compositor, route),
            ..LiveCaps::of(compositor, cursor_forward, Injector::answers())
        }
    }

    /// [`Self::on`] for the injector's answers `i`. The touchpad goes where the pen goes, and
    /// its taps never without it.
    fn of(compositor: Option<Compositor>, cursor_forward: bool, i: Injector) -> LiveCaps {
        let uinput = pen_reaches(compositor) && i.reads_uinput;
        let touchpad = i.touchpad && uinput;
        LiveCaps {
            compositor,
            mode_fixed: false,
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

/// What the client holds of the session's capabilities: the Welcome's, then each update's.
#[derive(Clone, Copy)]
pub(crate) struct ToldCaps {
    /// The client follows updates (`FEATURE_LIVE_CAPS`).
    follows: bool,
    /// The features the client offered: an update sets no other.
    offered: FeatureSet,
    held: SessionCaps,
}

impl ToldCaps {
    /// A client that `offered` its features and holds `welcome`: the Welcome's values and the
    /// features granted.
    pub(crate) fn new(welcome: SessionCaps, offered: FeatureSet) -> ToldCaps {
        ToldCaps {
            follows: welcome.features.has(FEATURE_LIVE_CAPS),
            offered,
            held: welcome,
        }
    }

    /// The update that brings the client to `caps`. `None` for a client that holds them already,
    /// and for one that takes no updates.
    pub(crate) fn update(&mut self, caps: &LiveCaps) -> Option<SessionCaps> {
        if !self.follows {
            return None;
        }
        let live = SessionCaps {
            compositor: caps.pref(),
            host_caps: caps.host_caps(),
            host_caps2: caps.host_caps2(),
            features: caps.features().intersect(self.offered),
        };
        let held = (
            self.held.host_caps,
            self.held.host_caps2,
            self.held.features,
        );
        let (host_caps, host_caps2, features) = apply_live(held, &live);
        let now = SessionCaps {
            compositor: live.compositor,
            host_caps,
            host_caps2,
            features,
        };
        (now != self.held).then(|| {
            self.held = now;
            now
        })
    }

    /// Whether the client may say who draws the pointer. One that takes no updates may at any
    /// time: without the cursor channel nothing reads it.
    pub(crate) fn takes_cursor_mode(&self) -> bool {
        !self.follows || self.held.host_caps & HOST_CAP_CURSOR != 0
    }

    /// The uinput devices the client may drive, as bits of [`SinkOffers`].
    pub(crate) fn sinks(&self) -> u8 {
        let pen = self.held.host_caps & HOST_CAP_PEN != 0;
        let touchpad = self.held.features.has(FEATURE_TOUCHPAD);
        (u8::from(pen) * SINK_PEN) | (u8::from(touchpad) * SINK_TOUCHPAD)
    }
}

/// The [`SINK_PEN`] and [`SINK_TOUCHPAD`] the client may drive. The control task writes it and
/// the input thread reads it on each wake.
pub(crate) type SinkOffers = std::sync::Arc<std::sync::atomic::AtomicU8>;
pub(crate) const SINK_PEN: u8 = 1;
pub(crate) const SINK_TOUCHPAD: u8 = 2;

/// Which mode asks a session takes, by the compositor it streams from. The other terms hold for
/// the whole session.
#[derive(Clone, Copy)]
pub(crate) struct ModeGates {
    /// The device's display slot follows its mode, so a resize would be another display.
    pub(crate) per_client_mode: bool,
    /// The session mirrors a monitor, whose mode is not its own.
    pub(crate) mirrors: bool,
    /// The headset's driver sets the size.
    pub(crate) vr: bool,
}

impl ModeGates {
    /// Whether a resize on `compositor` is taken ([`super::stream::reconfig_allowed`]), its
    /// display's mode fixed or not, and whether its rate may be a fraction
    /// ([`super::handshake::runs_exact_rate`]).
    pub(crate) fn on(&self, compositor: Option<Compositor>, mode_fixed: bool) -> (bool, bool) {
        (
            !self.vr
                && super::stream::reconfig_allowed(mode_fixed, self.per_client_mode, self.mirrors),
            super::handshake::runs_exact_rate(compositor, self.mirrors),
        )
    }
}

/// The stream thread's end of the capability lane to the control task.
#[derive(Clone)]
pub(crate) struct CapsLane {
    tx: tokio::sync::mpsc::UnboundedSender<LiveCaps>,
    /// The last value sent. Held across a send, so a late uinput answer cannot overtake a
    /// newer value.
    last: std::sync::Arc<std::sync::Mutex<LiveCaps>>,
}

impl CapsLane {
    pub(crate) fn new() -> (CapsLane, tokio::sync::mpsc::UnboundedReceiver<LiveCaps>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let last = Default::default();
        (CapsLane { tx, last }, rx)
    }

    /// Hand `caps` to the control task. One that has ended takes nothing.
    pub(crate) fn send(&self, caps: LiveCaps) {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        *last = caps;
        let _ = self.tx.send(caps);
    }

    /// Send `after` in place of `sent`, unless it is the same or a newer value has gone out since.
    #[cfg(any(target_os = "linux", test))]
    fn amend(&self, sent: &LiveCaps, after: LiveCaps) {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if *last == *sent && after != *sent {
            *last = after;
            let _ = self.tx.send(after);
        }
    }

    /// Amend `sent` once a compositor whose row takes the pen has said it reads uinput devices.
    #[cfg(target_os = "linux")]
    pub(crate) fn ask_uinput(&self, sent: LiveCaps) {
        self.amend_once_read(
            sent,
            crate::inject::uinput_reach_known,
            crate::inject::uinput_reaches,
            |c| LiveCaps {
                mode_fixed: c.mode_fixed,
                ..LiveCaps::on(c.compositor, None, c.cursor_forward)
            },
        );
    }

    /// [`Self::ask_uinput`] over what is `known` without asking, the `ask`, and the value `now`.
    /// Another probe can have had the answer since `sent` was made, so a known yes amends at
    /// once. The ask blocks up to two seconds and runs on a thread of its own.
    #[cfg(any(target_os = "linux", test))]
    fn amend_once_read(
        &self,
        sent: LiveCaps,
        known: fn() -> bool,
        ask: fn() -> bool,
        now: fn(&LiveCaps) -> LiveCaps,
    ) {
        if !pen_reaches(sent.compositor) {
            return;
        }
        if known() {
            return self.amend(&sent, now(&sent));
        }
        let lane = self.clone();
        let asked = std::thread::Builder::new()
            .name("punktfunk1-uinput-ask".into())
            .spawn(move || {
                if ask() {
                    lane.amend(&sent, now(&sent));
                }
            });
        if let Err(error) = asked {
            tracing::warn!(%error, "uinput ask did not start");
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use punktfunk_core::quic::{HOST_CAP2_SCROLL, HOST_CAP_CLIPBOARD};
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

    /// A session on a desktop, or on Game Mode, where every injector answers yes.
    pub(crate) fn on(compositor: Compositor, cursor_forward: bool) -> LiveCaps {
        LiveCaps {
            mode_fixed: mode_is_fixed(Some(compositor), None),
            ..LiveCaps::of(Some(compositor), cursor_forward, ALL)
        }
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
            Some(Aqueous),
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

    /// The Welcome of a session with `caps`, to a client that `offered` its features.
    pub(crate) fn welcome(caps: &LiveCaps, offered: FeatureSet) -> SessionCaps {
        SessionCaps {
            compositor: caps.pref(),
            host_caps: HOST_CAP_CLIPBOARD | caps.host_caps(),
            host_caps2: HOST_CAP2_SCROLL | caps.host_caps2(),
            features: caps.features().with(FEATURE_LIVE_CAPS).intersect(offered),
        }
    }

    /// What a client holds after a Welcome on `from` and a switch to `to` is what a Welcome on
    /// `to` says, and an unchanged value is no update.
    #[test]
    fn an_update_leaves_the_client_as_a_welcome_there_would() {
        let offered = FeatureSet::default()
            .with(FEATURE_LIVE_CAPS)
            .with(FEATURE_TOUCHPAD);
        for (from, to) in [(Gamescope, Kwin), (Kwin, Gamescope)] {
            let (from, to) = (on(from, from == Kwin), on(to, to == Kwin));
            let mut told = ToldCaps::new(welcome(&from, offered), offered);
            assert_eq!(told.update(&from), None, "the Welcome said it");
            let update = told.update(&to).expect("the compositor moved");
            assert_eq!(update, welcome(&to, offered));
            assert!(!update.features.has(FEATURE_TOUCHPAD_TAPS), "not offered");
            assert_eq!(told.update(&to), None, "said once");
            assert_eq!(told.takes_cursor_mode(), to.cursor_forward);
            assert_eq!(told.sinks() != 0, to.pen);
        }
    }

    /// A client that takes no updates gets none, and its devices stay as its Welcome said.
    #[test]
    fn a_client_without_the_feature_hears_nothing() {
        let desk = on(Kwin, true);
        let offered = desk.features();
        let mut told = ToldCaps::new(welcome(&desk, offered), offered);
        assert_eq!(told.sinks(), SINK_PEN | SINK_TOUCHPAD);
        assert_eq!(told.update(&on(Gamescope, false)), None);
        assert_eq!(told.sinks(), SINK_PEN | SINK_TOUCHPAD);
        assert!(told.takes_cursor_mode());
    }

    /// A resize follows the display and a fraction of a hertz the compositor. A display slot per
    /// mode, a mirrored monitor and a headset refuse the resize on every compositor.
    #[test]
    fn the_mode_gates_follow_the_compositor_and_keep_the_sessions_own_terms() {
        let open = ModeGates {
            per_client_mode: false,
            mirrors: false,
            vr: false,
        };
        assert!(!open.on(Some(Gamescope), true).0, "its mode is fixed");
        assert!(open.on(Some(Gamescope), false).0, "it takes a new one");
        assert_eq!(open.on(Some(Kwin), false), (true, true));
        assert_eq!(open.on(None, false), (true, true));
        for held in [
            ModeGates {
                per_client_mode: true,
                ..open
            },
            ModeGates {
                mirrors: true,
                ..open
            },
            ModeGates { vr: true, ..open },
        ] {
            for c in [Some(Gamescope), Some(Kwin), None] {
                assert!(!held.on(c, false).0, "{c:?}");
            }
        }
    }

    /// Only the game's own output keeps its mode, and a gamescope somebody else started always.
    #[test]
    fn only_a_gamescope_that_takes_no_mode_is_fixed() {
        use crate::vdisplay::GamescopeRoute::Attach;
        let attach = Attach {
            node: "auto".into(),
        };
        assert!(mode_is_fixed(Some(Gamescope), Some(&attach)));
        assert!(mode_is_fixed(Some(Gamescope), None));
        assert!(!mode_is_fixed(Some(Kwin), None));
        assert!(!mode_is_fixed(None, None));
    }

    /// The compositor's yes reaches the client whether this session's ask heard it or another
    /// probe did after the value was made. A no and a compositor without the pen amend nothing.
    #[test]
    fn a_yes_heard_by_another_probe_amends_what_was_sent() {
        fn read(c: &LiveCaps) -> LiveCaps {
            on(c.compositor.expect("a compositor"), c.cursor_forward)
        }
        let unread = |c| {
            let i = Injector {
                reads_uinput: false,
                ..ALL
            };
            caps(Some(c), i)
        };
        let yes: fn() -> bool = || true;
        let no: fn() -> bool = || false;
        for (compositor, known, ask, amends) in [
            (Kwin, yes, no, true),
            (Kwin, no, yes, true),
            (Kwin, no, no, false),
            (Gamescope, yes, yes, false),
        ] {
            let (lane, mut rx) = CapsLane::new();
            let sent = unread(compositor);
            lane.send(sent);
            lane.amend_once_read(sent, known, ask, read);
            drop(lane);
            let heard: Vec<_> = std::iter::from_fn(|| rx.blocking_recv()).collect();
            let want = [sent, on(compositor, false)];
            assert_eq!(heard, want[..1 + usize::from(amends)], "{compositor:?}");
        }
    }

    /// A late uinput answer amends the value it was asked for, and not a newer one.
    #[test]
    fn a_late_answer_never_overtakes_a_newer_value() {
        let (lane, mut rx) = CapsLane::new();
        let (desk, answered, game) = (
            caps(
                Some(Kwin),
                Injector {
                    reads_uinput: false,
                    ..ALL
                },
            ),
            on(Kwin, false),
            on(Gamescope, false),
        );
        lane.send(desk);
        lane.amend(&desk, answered);
        lane.send(game);
        lane.amend(&answered, desk);
        let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(sent, [desk, answered, game]);
    }
}
