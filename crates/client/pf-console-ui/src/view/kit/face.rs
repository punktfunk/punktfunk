//! A person: a circle with their picture, or with their initials on their colour. Nothing else in the
//! interface is round.

use super::cover::strength;
use crate::render::{Look, Painted, Painter};
use crate::theme::{size, Fonts, Frame, Type};
use crate::view::prelude::*;
use crate::widgets::avatar::{draw_disc, letters};
use skia_safe::{Canvas, Rect};

/// A person's face, `size` across: [`size::FACE`] in a bar, [`size::FACE_SHEET`] in a sheet,
/// [`size::FACE_PAGE`] on a page that asks who it is. With `onpick` it is a focus target, unless it is `off`.
#[component]
pub(crate) fn Face(
    id: Option<String>,
    /// Their name, for its initials and for a screen reader.
    name: String,
    /// Their colour, as a profile has it: `#rrggbb`.
    accent: Option<String>,
    /// The picture's URL, one that the console has loaded.
    picture: Option<String>,
    #[props(default = size::FACE)] size: f64,
    /// Focus is on it as the page opens.
    #[props(default)]
    on: bool,
    #[props(default)] off: bool,
    onpick: Option<EventHandler<()>>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let call = |to: Option<EventHandler<()>>| move |_| to.into_iter().for_each(|to| to.call(()));
    rsx! {
        paint {
            id,
            label: name.clone(),
            width: size,
            height: size,
            opacity: strength(off),
            crossfades: true,
            focusable: onpick.filter(|_| !off).map(|_| size / 2.0),
            outset: crate::theme::space::CHIP_OUTSET,
            autofocus: on,
            painter: Painted::new(Round { name, accent, picture }),
            onfocus: call(onfocus),
            onactivate: call(onpick),
        }
    }
}

#[derive(PartialEq)]
struct Round {
    name: String,
    accent: Option<String>,
    picture: Option<String>,
}

impl Painter for Round {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let r = f64::from(rect.width()) / 2.0;
        let (accent, picture) = (self.accent.as_deref(), self.picture.as_deref());
        let (cx, cy) = (rect.center_x(), rect.center_y());
        let Some(ink) = draw_disc(canvas, ui, accent, picture, cx, cy, r) else {
            return;
        };
        let style = match 2.0 * r / k {
            across if across < size::FACE_SHEET => Type::INITIALS,
            across if across < size::FACE_PAGE => Type::INITIALS_SHEET,
            _ => Type::INITIALS_PAGE,
        };
        let (cx, cy) = (f64::from(cx), f64::from(cy));
        (fonts.at(style, k)).mid_centered(canvas, &letters(&self.name), cx, cy, ink);
    }
}
