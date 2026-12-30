//! A live controller test: the controller drawn large, each button lit while held, the sticks
//! tilting and the triggers filling, and the last thing that moved named. Raised by a controller's
//! row on the Controllers tab. [`view`] is what it looks like. The test reads and draws that
//! controller, whichever controller opened it.
//!
//! While it is on top the shell asks the host for [`PadTestState`]s and the host stops
//! turning the pad into menu moves ([`crate::model::ConsoleCmd::PadTest`]), so B shows as a
//! button instead of backing out. Holding B for [`HOLD_TO_LEAVE`] leaves, on the controller
//! under test or on one that drives the console; a remote or keyboard Back leaves at once.

use crate::glyphs::{button_name, GlyphStyle, Hint, HintKey};
use crate::model::PadTestState;
use crate::screens::{Ctx, Outbox, ScreenState};
use crate::widgets::Tag;
use pf_client_core::menu_nav::MenuPulse;
use punktfunk_core::config::GamepadPref;

mod view;

pub(crate) const HOLD_TO_LEAVE: f64 = 1.0;
/// How far from rest, or how far at once, an axis has to move to count as the last input.
const AXIS_NOTICE: f32 = 0.25;

/// What moved last: a button, or an axis and where it went.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum LastInput {
    Pressed(String),
    Axis(String, f32),
}

pub(crate) struct InputTestScreen {
    /// The controller under test: its `PadInfo::id` and its family.
    pub(crate) pad: String,
    pub(crate) kind: GamepadPref,
    /// Its latest reading, which the console hands over once.
    read: PadTestState,
    last: Option<LastInput>,
    /// When B went down, while it stays down.
    b_since: Option<f64>,
}

/// A frame of the test, with the reading the host sent since the last one. A held button with still
/// sticks sends none.
pub(crate) struct Frame(pub(crate) Option<PadTestState>);

impl InputTestScreen {
    pub(crate) fn new(pad: &str, kind: GamepadPref) -> InputTestScreen {
        InputTestScreen {
            pad: pad.to_owned(),
            kind,
            read: PadTestState::default(),
            last: None,
            b_since: None,
        }
    }

    /// The latest reading, at shell time `t`. The line names an axis as it leaves rest and then
    /// follows it: a slow push moves too little per reading to count by the move alone.
    fn take(&mut self, read: PadTestState, t: f64) {
        if let Some(b) = read.held.iter().find(|b| !self.read.held.contains(b)) {
            self.last = Some(LastInput::Pressed(b.clone()));
        }
        for (name, v) in &read.axes {
            let was = self.read.axis(name);
            let left_rest = was.abs() < AXIS_NOTICE && v.abs() >= AXIS_NOTICE;
            let named = matches!(&self.last, Some(LastInput::Axis(n, _)) if n == name);
            if named || left_rest || (v - was).abs() >= AXIS_NOTICE {
                self.last = Some(LastInput::Axis(name.clone(), *v));
            }
        }
        let b_down = read.leave || read.held.iter().any(|b| b == "B");
        self.b_since = b_down.then(|| self.b_since.unwrap_or(t));
        self.read = read;
    }

    /// The family drawn: what the latest reading names itself ([`PadTestState::pref`]), else the
    /// controller's own.
    pub(crate) fn drawn_as(&self) -> GamepadPref {
        self.read.pref.map_or(self.kind, GamepadPref::from_u8)
    }
}

impl ScreenState for InputTestScreen {
    type Msg = Frame;

    /// Leaves once B has been down [`HOLD_TO_LEAVE`].
    fn step(&mut self, Frame(read): Frame, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if let Some(read) = read {
            self.take(read, ctx.t);
        }
        if self.b_since.is_some_and(|b| ctx.t - b >= HOLD_TO_LEAVE) {
            fx.pop();
        }
        None
    }

    fn title(&self) -> String {
        pf_l10n::console::console_pad_test_title().into()
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some("gamepad-2")
    }

    /// The player's tag, dimmed while its place is held. A resting controller has none.
    fn title_tag(&self, ctx: &Ctx) -> Option<Tag> {
        let pad = ctx.pads.iter().find(|p| p.id == self.pad)?;
        Some(Tag {
            held: pad.held.is_some(),
            ..Tag::player(pad.number?)
        })
    }

    /// The test ends on the wire's B, named as the drawn pad engraves it.
    fn title_line(&self, _: &Ctx) -> Option<String> {
        use pf_l10n::console as c;
        let style = GlyphStyle::from_pref(Some(self.drawn_as()));
        let ends = c::console_pad_test_finish_hold(button_name(HintKey::Back, style));
        Some(format!("{} {ends}", c::console_pad_test_blurb()))
    }

    /// Nothing in it takes focus, so it says what it is for and how it ends.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        self.title_line(ctx)
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        vec![Hint::new(
            HintKey::Back,
            pf_l10n::console::console_pad_test_hold_hint(),
        )]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::Nav;
    use crate::testbed::Testbed;
    use crate::view::Hosted;

    type Bed = Testbed<Hosted<InputTestScreen>>;

    fn bed() -> Bed {
        let test = InputTestScreen::new("7", GamepadPref::SteamDeck);
        Testbed::new(Hosted::of(test), &[])
    }

    fn state(held: &[&str], axes: &[(&str, f32)]) -> PadTestState {
        PadTestState {
            held: held.iter().map(|b| (*b).to_string()).collect(),
            axes: axes.iter().map(|(n, v)| ((*n).to_string(), *v)).collect(),
            ..PadTestState::default()
        }
    }

    /// The frame at `t`. `true` once it has the screen leave.
    fn feed(bed: &mut Bed, t: f64, read: Option<PadTestState>) -> bool {
        bed.t = t;
        bed.with(|s, ctx, fx| s.tell(Frame(read), ctx, fx));
        matches!(bed.fx.nav.take(), Some(Nav::Pop))
    }

    /// A press or a real stick move becomes the last input; stick noise does not.
    #[test]
    fn the_last_input_is_what_moved() {
        let mut s = bed();
        feed(&mut s, 0.0, Some(state(&["A"], &[])));
        let pressed = Some(LastInput::Pressed("A".into()));
        assert_eq!(s.screen.last, pressed);
        feed(&mut s, 0.1, Some(state(&["A"], &[("LX", 0.1)])));
        assert_eq!(s.screen.last, pressed, "noise");
        feed(&mut s, 0.2, Some(state(&[], &[("LX", 0.8)])));
        assert_eq!(s.screen.last, Some(LastInput::Axis("LX".into(), 0.8)));
    }

    /// A stick pushed slowly is named once it has left rest, with where it stands.
    #[test]
    fn a_slow_push_is_the_last_input() {
        let mut s = bed();
        feed(&mut s, 0.0, Some(state(&["A"], &[])));
        for step in 1..=10u8 {
            feed(
                &mut s,
                0.1,
                Some(state(&[], &[("LX", f32::from(step) / 10.0)])),
            );
        }
        assert_eq!(s.screen.last, Some(LastInput::Axis("LX".into(), 1.0)));
        feed(&mut s, 0.2, Some(state(&["Y"], &[("LX", 0.95)])));
        feed(&mut s, 0.3, Some(state(&[], &[("LX", 0.9)])));
        assert_eq!(s.screen.last, Some(LastInput::Pressed("Y".into())));
    }

    /// B held a second finishes; a tap does not, and letting go restarts the count.
    #[test]
    fn holding_b_finishes() {
        let mut s = bed();
        assert!(!feed(&mut s, 0.0, Some(state(&["B"], &[]))));
        assert!(!feed(&mut s, 0.5, Some(state(&[], &[]))));
        assert!(!feed(&mut s, 0.6, Some(state(&["B"], &[]))));
        let on = feed(&mut s, 1.4, Some(state(&["B"], &[])));
        assert!(!on, "only 0.8 s since B went down again");
        assert!(feed(&mut s, 1.7, Some(state(&["B"], &[]))));
    }

    /// A controller that drives the console ends the test of another one with the same hold,
    /// and shows as nothing on the tested controller.
    #[test]
    fn a_hold_on_the_pad_in_hand_finishes() {
        let mut s = bed();
        let held = PadTestState {
            leave: true,
            ..PadTestState::default()
        };
        feed(&mut s, 0.0, Some(held));
        assert!(!feed(&mut s, 0.9, None));
        assert!(feed(&mut s, 1.0, None));
        assert_eq!(s.screen.last, None);
    }

    /// A pad that sends nothing while B stays down still finishes on the frame clock.
    #[test]
    fn a_silent_hold_finishes() {
        let mut s = bed();
        feed(&mut s, 0.0, Some(state(&["B"], &[])));
        assert!(!feed(&mut s, 0.9, None));
        assert!(feed(&mut s, 1.0, None));
    }

    /// A reading that names its pad draws as that pad; one that names none is the pad of the menu
    /// that opened the test.
    #[test]
    fn a_reading_can_name_its_pad() {
        let mut s = bed();
        assert_eq!(s.screen.drawn_as(), GamepadPref::SteamDeck);
        let sc2 = GamepadPref::SteamController2;
        let mut named = state(&["LPad"], &[]);
        named.pref = Some(sc2.to_u8());
        feed(&mut s, 0.0, Some(named));
        assert_eq!(s.screen.drawn_as(), sc2);
        feed(&mut s, 0.1, Some(state(&[], &[])));
        assert_eq!(s.screen.drawn_as(), GamepadPref::SteamDeck);
    }

    /// A reading is an edit of the picture and moves nothing else; a frame without one, or with the
    /// same one again, is none.
    #[test]
    fn only_a_new_reading_edits_the_view() {
        let mut s = bed();
        s.settle();
        let mut edits = |read| {
            let t = s.t;
            feed(&mut s, t, read);
            s.frames(1);
            let work = s.screen.tree().last();
            (work.edits, work.layouts)
        };
        assert_eq!(edits(None), (0, 0));
        assert_eq!(edits(Some(state(&[], &[("LX", 0.5)]))), (1, 0));
        assert_eq!(edits(Some(state(&[], &[("LX", 0.5)]))), (0, 0));
        assert_eq!(edits(None), (0, 0));
    }

    /// The host has the pad, so what steps here is a remote or a keyboard, and nothing answers it but
    /// Back.
    #[test]
    fn only_back_does_something() {
        use pf_client_core::menu_nav::{MenuDir, MenuEvent};
        let mut s = bed();
        s.frames(1);
        for ev in [
            MenuEvent::Move(MenuDir::Down),
            MenuEvent::Move(MenuDir::Left),
            MenuEvent::Confirm,
            MenuEvent::Secondary,
            MenuEvent::JumpForward,
        ] {
            assert!(s.pad(ev).is_none(), "{ev:?}");
        }
        assert!(s.fx.nav.is_none());
        s.pad(MenuEvent::Back);
        assert!(matches!(s.fx.nav, Some(Nav::Pop)));
    }
}
