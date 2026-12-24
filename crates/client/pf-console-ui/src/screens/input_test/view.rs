//! What the controller test looks like: how it ends, the controller, and the last thing that moved.

use super::{InputTestScreen, LastInput};
use crate::glyphs::{button_name, GlyphStyle, HintKey};
use crate::model::PadTestState;
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{Fonts, Frame, Tone, Type, W};
use crate::view::kit::Blurb;
use crate::view::{prelude::*, Drawn};
use crate::widgets::pad::{art_for, draw_pad, engraved, Drawing};
use pf_client_core::menu_nav::MenuDir;
use pf_l10n::{client, console};
use punktfunk_core::config::GamepadPref;
use skia_safe::{Canvas, Rect};
use std::rc::Rc;

/// The line that names the last input: a sentence, a size over [`Type::BODY`].
const LAST: Type = Type {
    size: 15.0,
    weight: W::Regular,
};
/// The room for that line, the air over and under the controller, and the widest it is drawn: a
/// share of the screen, and dp.
const LINE: f64 = 40.0;
const AIR: f64 = 16.0;
const SHARE: f64 = 0.8;
const WIDEST: f64 = 760.0;

#[component]
pub(crate) fn View(pref: GamepadPref, read: PadTestState, last: Option<LastInput>) -> Element {
    // The test ends on the wire's B, named as the drawn pad engraves it.
    let b = button_name(HintKey::Back, GlyphStyle::from_pref(Some(pref)));
    let words = [
        console::console_pad_test_blurb(),
        &console::console_pad_test_finish_hold(b),
    ];
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            // Nothing here takes focus, and a step is not refused.
            onmove: |e: Event<MenuDir>| e.prevent_default(),
            Blurb { words: words.join(" ") }
            for pref in [pref] {
                Pad { key: "{pref:?}", pref, read: read.clone(), last: last.clone() }
            }
        }
    }
}

impl Drawn for InputTestScreen {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, _: &Ctx) -> ViewProps {
        ViewProps {
            pref: self.drawn_as(),
            read: self.read.clone(),
            last: self.last.clone(),
        }
    }
}

/// The controller, whose drawing is parsed once.
#[component]
fn Pad(pref: GamepadPref, read: PadTestState, last: Option<LastInput>) -> Element {
    let drawing = use_hook(|| Rc::new(Drawing::new(art_for(Some(pref)))));
    let last = match last {
        Some(LastInput::Pressed(b)) => {
            console::console_pad_test_last_pressed(engraved(drawing.art, &b))
        }
        Some(LastInput::Axis(name, v)) => client::pad_test_last_input(format!("{name} {v:+.2}")),
        None => console::console_pad_test_prompt().into(),
    };
    rsx! {
        paint { fill: true, grow: true, painter: Painted::new(Live { drawing, read, last }) }
    }
}

struct Live {
    drawing: Rc<Drawing>,
    read: PadTestState,
    last: String,
}

impl PartialEq for Live {
    fn eq(&self, other: &Live) -> bool {
        Rc::ptr_eq(&self.drawing, &other.drawing)
            && (&self.read, &self.last) == (&other.read, &other.last)
    }
}

impl Painter for Live {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (w, h) = (f64::from(self.drawing.art.w), f64::from(self.drawing.art.h));
        let (cx, top) = (f64::from(rect.center_x()), f64::from(rect.top) + AIR * k);
        let wide = (f64::from(rect.width()) * SHARE).min(WIDEST * k);
        let high = f64::from(rect.height()) - (LINE + 2.0 * AIR) * k;
        let scale = (wide / w).min(high / h);
        // The test's pad lies on the screen, not on a card: the face it flattens onto is its own.
        let (face, x) = (Some(ui.card_face(0.12)), cx - w * scale / 2.0);
        draw_pad(
            canvas,
            ui,
            fonts,
            &self.drawing,
            &self.read,
            face,
            x,
            top,
            scale,
            k,
        );
        let last = fonts.at(LAST, k);
        let x = cx - f64::from(last.measure(&self.last)) / 2.0;
        let y = top + h * scale + (AIR + LINE / 2.0) * k;
        last.draw(canvas, &self.last, x, y, ui.ink(Tone::SECOND));
    }
}
