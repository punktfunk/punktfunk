//! A live controller test: the card's controller drawn large, each button lit while held, the
//! sticks tilting and the triggers filling, and the last thing that moved named. Raised from a
//! pad card's menu on the Controllers tab, whose cards draw the same pad at rest ([`draw_pad`]).
//! The test reads and draws that card's controller, whichever controller opened the menu.
//!
//! While it is on top the shell asks the host for [`PadTestState`]s and the host stops
//! turning the pad into menu moves ([`crate::model::ConsoleCmd::PadTest`]), so B shows as a
//! button instead of backing out. Holding B for [`HOLD_TO_LEAVE`] leaves, on the controller
//! under test or on one that drives the console; a remote or keyboard Back leaves at once.

use crate::glyphs::{button_name, GlyphStyle, Hint, HintKey};
use crate::model::PadTestState;
use crate::pointer::Pointer;
use crate::screens::{Ctx, Outbox, ScreenView};
use crate::theme::{Fonts, Tone, Type, W};
use crate::widgets::blurb;
use crate::widgets::pad::{art_for, draw_pad, engraved, Drawing};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use punktfunk_core::config::GamepadPref;
use skia_safe::{Canvas, Rect};

pub(crate) const HOLD_TO_LEAVE: f64 = 1.0;
/// How far from rest, or how far at once, an axis has to move to count as the last input.
const AXIS_NOTICE: f32 = 0.25;
/// The line that names the last input: a sentence, a size over [`Type::BODY`].
const LAST: Type = Type {
    size: 15.0,
    weight: W::Regular,
};

/// What moved last: a button, or an axis and where it went.
#[derive(Clone, PartialEq, Debug)]
enum LastInput {
    Pressed(String),
    Axis(String, f32),
}

pub(crate) struct InputTestScreen {
    state: PadTestState,
    last: Option<LastInput>,
    /// When B went down, while it stays down.
    b_since: Option<f64>,
    /// The controller under test, as its `PadInfo::id`. `None`: whichever drives the console.
    pub(crate) pad: Option<String>,
    /// The family of the controller under test, where the test names one.
    pub(crate) kind: Option<GamepadPref>,
    /// The family drawn, set by the shell each frame: the reading's own, else `kind`, else
    /// the driving pad's.
    pub(crate) pref: Option<GamepadPref>,
    /// The drawing for `pref`, parsed once per controller rather than every frame.
    drawing: Option<Drawing>,
    pub(crate) done: bool,
}

impl InputTestScreen {
    /// The test of controller `pad`, its `PadInfo::id` and family. `None` tests whichever
    /// controller drives the console.
    pub(crate) fn new(pad: Option<(&str, GamepadPref)>) -> InputTestScreen {
        InputTestScreen {
            state: PadTestState::default(),
            last: None,
            b_since: None,
            pad: pad.map(|(id, _)| id.to_owned()),
            kind: pad.map(|(_, kind)| kind),
            pref: None,
            drawing: None,
            done: false,
        }
    }

    /// The host's latest reading, at shell time `t`. The line names an axis as it leaves rest and
    /// then follows it: a slow push moves too little per reading to count by the move alone.
    pub(crate) fn set_state(&mut self, state: PadTestState, t: f64) {
        if let Some(b) = state.held.iter().find(|b| !self.state.held.contains(b)) {
            self.last = Some(LastInput::Pressed(b.clone()));
        }
        for (name, v) in &state.axes {
            let was = self.state.axis(name);
            let left_rest = was.abs() < AXIS_NOTICE && v.abs() >= AXIS_NOTICE;
            let named = matches!(&self.last, Some(LastInput::Axis(n, _)) if n == name);
            if named || left_rest || (v - was).abs() >= AXIS_NOTICE {
                self.last = Some(LastInput::Axis(name.clone(), *v));
            }
        }
        let b_down = state.leave || state.held.iter().any(|b| b == "B");
        self.b_since = if b_down {
            Some(self.b_since.unwrap_or(t))
        } else {
            None
        };
        self.state = state;
        self.tick(t);
    }

    /// The kind the latest reading names itself ([`PadTestState::pref`]), over the driving pad's.
    pub(crate) fn own_pref(&self) -> Option<GamepadPref> {
        self.state.pref.map(GamepadPref::from_u8)
    }

    /// Finishes once B has been down [`HOLD_TO_LEAVE`]. Runs every frame: a held button with
    /// still sticks sends no new reading.
    pub(crate) fn tick(&mut self, t: f64) {
        if self.b_since.is_some_and(|since| t - since >= HOLD_TO_LEAVE) {
            self.done = true;
        }
    }
}

impl ScreenView for InputTestScreen {
    /// Only a remote or keyboard reaches here while the test is on: its Back leaves.
    fn menu(&mut self, ev: MenuEvent, _ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if ev == MenuEvent::Back {
            fx.pop();
        }
        None
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![Hint::new(
            HintKey::Back,
            pf_l10n::console::console_pad_test_hold_hint(),
        )]
    }

    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        _dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        use pf_l10n::console as c;
        let ui = ctx.ui;
        // The test ends on the wire's B, named as the drawn pad engraves it.
        let style = self
            .pref
            .map_or(GlyphStyle::Letters, |p| GlyphStyle::from_pref(Some(p)));
        let blurb_text = format!(
            "{} {}",
            c::console_pad_test_blurb(),
            c::console_pad_test_finish_hold(button_name(HintKey::Back, style))
        );
        let below = blurb(canvas, ui, fonts, &blurb_text, rect, k);
        let art = art_for(self.pref);
        if !self
            .drawing
            .as_ref()
            .is_some_and(|d| std::ptr::eq(d.art, art))
        {
            self.drawing = Some(Drawing::new(art));
        }
        let Some(drawing) = &self.drawing else { return };
        let line = 40.0 * k;
        let gap = 16.0 * k;
        let avail_w = (f64::from(rect.width()) * 0.8).min(760.0 * k);
        let avail_h = f64::from(rect.bottom - below.top) - line - 2.0 * gap;
        let scale = (avail_w / f64::from(art.w)).min(avail_h / f64::from(art.h));
        let (w, h) = (f64::from(art.w) * scale, f64::from(art.h) * scale);
        let x = f64::from(rect.center_x()) - w / 2.0;
        let top = f64::from(below.top) + gap;
        // The test's pad lies on the screen, not on a card: the face it flattens onto is its own.
        let face = Some(ui.card_face(0.12));
        draw_pad(
            canvas,
            ui,
            fonts,
            drawing,
            &self.state,
            face,
            x,
            top,
            scale,
            k,
        );
        let last = match &self.last {
            Some(LastInput::Pressed(b)) => c::console_pad_test_last_pressed(engraved(art, b)),
            Some(LastInput::Axis(name, v)) => {
                pf_l10n::client::pad_test_last_input(format!("{name} {v:+.2}"))
            }
            None => c::console_pad_test_prompt().into(),
        };
        let text = fonts.at(LAST, k);
        let tw = f64::from(text.measure(&last));
        let y = top + h + gap + line * 0.5;
        let cx = f64::from(rect.center_x());
        text.draw(canvas, &last, cx - tw / 2.0, y, ui.ink(Tone::SECOND));
    }

    fn title(&self) -> String {
        pf_l10n::console::console_pad_test_title().into()
    }

    /// The whole screen is the test: no tap falls through to the backdrop.
    fn pointer(&mut self, _p: Pointer, _ctx: &mut Ctx, _fx: &mut Outbox) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(held: &[&str], axes: &[(&str, f32)]) -> PadTestState {
        PadTestState {
            held: held.iter().map(|b| (*b).to_string()).collect(),
            axes: axes.iter().map(|(n, v)| ((*n).to_string(), *v)).collect(),
            ..PadTestState::default()
        }
    }

    /// A press or a real stick move becomes the last input; stick noise does not.
    #[test]
    fn the_last_input_is_what_moved() {
        let mut s = InputTestScreen::new(None);
        s.set_state(state(&["A"], &[]), 0.0);
        let pressed = Some(LastInput::Pressed("A".into()));
        assert_eq!(s.last, pressed);
        s.set_state(state(&["A"], &[("LX", 0.1)]), 0.1);
        assert_eq!(s.last, pressed, "noise");
        s.set_state(state(&[], &[("LX", 0.8)]), 0.2);
        assert_eq!(s.last, Some(LastInput::Axis("LX".into(), 0.8)));
    }

    /// A stick pushed slowly is named once it has left rest, with where it stands.
    #[test]
    fn a_slow_push_is_the_last_input() {
        let mut s = InputTestScreen::new(None);
        s.set_state(state(&["A"], &[]), 0.0);
        for step in 1..=10u8 {
            s.set_state(state(&[], &[("LX", f32::from(step) / 10.0)]), 0.1);
        }
        assert_eq!(s.last, Some(LastInput::Axis("LX".into(), 1.0)));
        s.set_state(state(&["Y"], &[("LX", 0.95)]), 0.2);
        s.set_state(state(&[], &[("LX", 0.9)]), 0.3);
        assert_eq!(s.last, Some(LastInput::Pressed("Y".into())));
    }

    /// B held a second finishes; a tap does not, and letting go restarts the count.
    #[test]
    fn holding_b_finishes() {
        let mut s = InputTestScreen::new(None);
        s.set_state(state(&["B"], &[]), 0.0);
        s.set_state(state(&[], &[]), 0.5);
        s.set_state(state(&["B"], &[]), 0.6);
        s.set_state(state(&["B"], &[]), 1.4);
        assert!(!s.done, "only 0.8 s since B went down again");
        s.set_state(state(&["B"], &[]), 1.7);
        assert!(s.done);
    }

    /// A controller that drives the console ends the test of another one with the same hold,
    /// and shows as nothing on the tested controller.
    #[test]
    fn a_hold_on_the_pad_in_hand_finishes() {
        let mut s = InputTestScreen::new(Some(("7", GamepadPref::SteamDeck)));
        let held = PadTestState {
            leave: true,
            ..PadTestState::default()
        };
        s.set_state(held, 0.0);
        s.tick(0.9);
        assert!(!s.done);
        s.tick(1.0);
        assert!(s.done);
        assert_eq!(s.last, None);
    }

    /// A pad that sends nothing while B stays down still finishes on the frame clock.
    #[test]
    fn a_silent_hold_finishes() {
        let mut s = InputTestScreen::new(None);
        s.set_state(state(&["B"], &[]), 0.0);
        s.tick(0.9);
        assert!(!s.done);
        s.tick(1.0);
        assert!(s.done);
    }

    /// A reading that names its pad draws as that pad; one that names none follows the driving
    /// pad.
    #[test]
    fn a_reading_can_name_its_pad() {
        let mut s = InputTestScreen::new(None);
        assert_eq!(s.own_pref(), None);
        let sc2 = GamepadPref::SteamController2;
        let mut named = state(&["LPad"], &[]);
        named.pref = Some(sc2.to_u8());
        s.set_state(named, 0.0);
        assert_eq!(s.own_pref(), Some(sc2));
        s.set_state(state(&[], &[]), 0.1);
        assert_eq!(s.own_pref(), None);
    }
}
