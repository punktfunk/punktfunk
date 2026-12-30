//! What the controller test looks like: the controller alone, and under it the last thing that moved.

use super::{InputTestScreen, LastInput};
use crate::model::PadTestState;
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{Fonts, Frame, Tone, Type};
use crate::view::{prelude::*, Drawn};
use crate::widgets::pad::{art_for, draw_pad, engraved, Drawing};
use pf_client_core::menu_nav::MenuDir;
use pf_l10n::{client, console};
use punktfunk_core::config::GamepadPref;
use skia_safe::{Canvas, Rect};
use std::rc::Rc;

/// The room for the line that names the last input, the air over and under the controller, and the
/// widest it is drawn: a share of the screen, and dp.
const LINE: f64 = 40.0;
const AIR: f64 = 26.0;
const SHARE: f64 = 0.8;
const WIDEST: f64 = 560.0;

#[component]
pub(crate) fn View(pref: GamepadPref, read: PadTestState, last: Option<LastInput>) -> Element {
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            // Nothing here takes focus, and a step is not refused.
            onmove: |e: Event<MenuDir>| e.prevent_default(),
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
        let wide = (f64::from(rect.width()) * SHARE).min(WIDEST * k);
        let high = f64::from(rect.height()) - (LINE + 2.0 * AIR) * k;
        let scale = (wide / w).min(high / h);
        // Both together stand in the middle.
        let block = h * scale + (AIR + LINE) * k;
        let (cx, mid) = (f64::from(rect.center_x()), f64::from(rect.center_y()));
        let top = mid - block / 2.0;
        let x = cx - w * scale / 2.0;
        draw_pad(
            canvas,
            ui,
            fonts,
            &self.drawing,
            &self.read,
            None,
            x,
            top,
            scale,
            k,
        );
        let y = top + h * scale + (AIR + LINE / 2.0) * k;
        (fonts.at(Type::ROW, k)).mid_centered(canvas, &self.last, cx, y, ui.ink(Tone::FULL));
    }
}
