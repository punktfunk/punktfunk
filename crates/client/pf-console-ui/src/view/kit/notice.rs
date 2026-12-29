//! A notice: what a screen says where its content would be, and up to two buttons under it.
//! [`crate::widgets::notice`] draws it.
//!
//! It stands in the middle of the room its screen leaves, or alone on a screen as a takeover's
//! does, and fades in as it comes and out as it leaves.

use super::button::Button;
use crate::render::{Look, Painted, Painter};
use crate::theme::{space, Fonts, Frame};
use crate::view::prelude::*;
use crate::widgets::notice::{self, Lead, Stand, BUTTON_AIR};
use skia_safe::{Canvas, Rect};

/// The notice. An empty title or line takes no room.
#[component]
pub(crate) fn Notice(
    #[props(default = Lead::None)] lead: Lead,
    #[props(default)] title: String,
    #[props(default)] line: String,
    /// [`Stand::Screen`] has no buttons: the legend names what they would.
    #[props(default = Stand::Region)]
    stand: Stand,
    /// Without it the notice comes and goes with what is around it alone.
    #[props(default = true)]
    fades: bool,
    #[props(default)] buttons: Vec<String>,
    /// The first button takes focus as the notice comes.
    #[props(default)]
    autofocus: bool,
    /// What the first button's node is called.
    id: Option<String>,
    /// Set, a press on a button is OK only where it has focus ([`Button`]).
    aims: Option<bool>,
    /// OK, a click or a tap on a button.
    onpick: Option<EventHandler<usize>>,
    /// Focus arrived on a button.
    onfocus: Option<EventHandler<usize>>,
) -> Element {
    let lone = buttons.is_empty();
    let whole = stand == Stand::Screen;
    rsx! {
        column {
            grow: true,
            least: 0.0,
            center: true,
            enter: fades.then_some(Enter::From(Absent::FADED)),
            exit: fades.then_some(Absent::FADED),
            if !whole {
                column { grow: true }
            }
            // Over buttons the words keep their height: where the room is too low, the buttons run out
            // under it.
            paint {
                fill: true,
                grow: whole,
                least: lone.then_some(0.0),
                painter: Painted::new(Copy { lead, title, line, stand, lone }),
            }
            if !lone {
                column { height: BUTTON_AIR }
                row { gap: space::CONTROL_GAP,
                    for (i, label) in buttons.into_iter().enumerate() {
                        Button {
                            key: "{i}",
                            label,
                            id: id.clone().filter(|_| i == 0),
                            autofocus: autofocus && i == 0,
                            aims,
                            onpress: move |()| onpick.iter().for_each(|f| f.call(i)),
                            onfocus: move |()| onfocus.iter().for_each(|f| f.call(i)),
                        }
                    }
                }
            }
            if !whole {
                column { grow: true }
            }
        }
    }
}

/// The lead, the title and the line.
#[derive(PartialEq)]
struct Copy {
    lead: Lead,
    title: String,
    line: String,
    stand: Stand,
    /// No button follows.
    lone: bool,
}

impl Copy {
    fn notice(&self) -> notice::Notice<'_> {
        notice::Notice {
            lead: self.lead,
            title: &self.title,
            line: &self.line,
            buttons: &[],
        }
    }
}

impl Painter for Copy {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let w = width.unwrap_or(0.0);
        let (ui, wide) = (Frame::default(), f64::from(w) * k);
        let high = notice::height(fonts, &ui, &self.notice(), self.stand, wide, k);
        (w, (high / k) as f32)
    }

    fn reads_clock(&self, _: bool) -> bool {
        matches!(self.lead, Lead::Spinner)
    }

    /// Where a spinner has too little room for its words, it stands alone.
    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let whole = self.notice();
        let wide = f64::from(look.room.width());
        let high = notice::height(fonts, ui, &whole, self.stand, wide, k);
        let cut = high > f64::from(rect.height()) + 1.0;
        let n = match self.lone && cut && self.reads_clock(false) {
            true => notice::Notice {
                title: "",
                line: "",
                ..whole
            },
            false => whole,
        };
        notice::draw(canvas, ui, fonts, &n, self.stand, look.room, k, look.t);
    }
}
