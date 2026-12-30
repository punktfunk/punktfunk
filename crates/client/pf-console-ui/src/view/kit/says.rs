//! A page whose list has nothing to show yet: a mark, one sentence about the host, and what to do.

use super::{Button, Statement, StatementPage};
use crate::icons::{by_name, draw_icon};
use crate::render::{Look, Painted, Painter};
use crate::theme::{fill, wash, Fonts, Frame, Tone, Type, Width, ACCENT};
use crate::view::prelude::*;
use skia_safe::{Canvas, RRect, Rect};

/// The mark's side, design units, and its corner and its icon as shares of that.
const MARK: f64 = 76.0;
const CORNER: f64 = 0.27;
const ICON: f64 = 0.46;

/// One button of a [`SaysPage`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Act {
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
    /// Its icon, by name.
    pub(crate) icon: Option<&'static str>,
}

/// `sentence` in the middle of the page under its mark, a line, and the buttons, the first of them the
/// page's first action.
#[component]
pub(crate) fn SaysPage(
    /// The mark's icon, by name.
    icon: &'static str,
    /// The mark is grey: what it stands for sleeps.
    #[props(default)]
    quiet: bool,
    sentence: String,
    line: Option<String>,
    /// It is a wait, and `line` says for what.
    #[props(default)]
    waits: bool,
    acts: Vec<Act>,
    /// The button that has focus.
    on: Option<usize>,
    onpress: EventHandler<usize>,
    onfocus: EventHandler<usize>,
) -> Element {
    let mut width = use_signal(|| 0.0);
    let onroom = move |e: Event<(f64, f64)>| {
        if *width.peek() != e.data().0 {
            width.set(e.data().0);
        }
    };
    let narrow = Width::of(width()) == Width::Narrow;
    rsx! {
        column { fill: true, grow: true, least: 0.0, onroom,
            StatementPage { middle: true,
                Statement {
                    stacked: narrow,
                    sentence,
                    line,
                    style: Type::NAME,
                    middle: true,
                    loading: waits,
                    mark: Painted::new(IconMark { icon, quiet }),
                    mark_size: MARK,
                    for (i, act) in acts.into_iter().enumerate() {
                        Button {
                            key: "{act.id}",
                            id: act.id,
                            label: act.label,
                            icon: act.icon.and_then(by_name),
                            first: i == 0,
                            large: true,
                            autofocus: on == Some(i),
                            onpress: move |()| onpress.call(i),
                            onfocus: move |()| onfocus.call(i),
                        }
                    }
                }
            }
        }
    }
}

/// A square in the accent with an icon on it, or a grey one.
#[derive(PartialEq)]
pub(crate) struct IconMark {
    pub(crate) icon: &'static str,
    pub(crate) quiet: bool,
}

impl Painter for IconMark {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn fades(&self) -> bool {
        true
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, look: &Look) {
        let faded = look.faded(ui);
        let ui = faded.as_ref().unwrap_or(ui);
        let (face, ink) = match self.quiet {
            false => (ui.accent(ACCENT), ui.on_accent()),
            true => (ui.fg(wash::TAB), ui.ink(Tone::SECOND)),
        };
        let side = rect.width();
        let round = side * CORNER as f32;
        canvas.draw_rrect(RRect::new_rect_xy(rect, round, round), &fill(face));
        if let Some(icon) = by_name(self.icon) {
            let at = rect.center();
            draw_icon(canvas, icon, at.x, at.y, side * ICON as f32, k as f32, ink);
        }
    }
}
