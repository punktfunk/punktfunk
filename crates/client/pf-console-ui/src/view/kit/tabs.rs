//! The sections of a screen, as a strip of tabs over its rows.
//!
//! Only the current tab is a focus target, so the strip is one stop: a step into it goes to the
//! section that shows, and a step down leaves it. Left and right change the section and come round
//! at the ends. The plate goes with focus, which goes over to the new current tab.
//!
//! The screen owns which section is current. Its shoulder buttons are a jump, which it hears at the
//! node around strip and rows.

use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter};
use crate::theme::{Fonts, Frame, Tone};
use crate::view::prelude::*;
use crate::widgets::{text_tab, PILL_CORNER, PILL_GAP, PILL_PAD_X, TAB, TAB_LEAST};
use crate::widgets::{TAB_PILL_H, TAB_PILL_TOP, TAB_STRIP_H};
use pf_client_core::menu_nav::MenuDir;
use skia_safe::{Canvas, Rect};

/// The strip, with the text of its first label on the margin. The current label is always in view.
#[component]
pub(crate) fn Tabs(
    /// What a step finds the current tab by ([`Focus::On`](crate::screens::Focus)).
    id: Option<String>,
    labels: Vec<String>,
    /// The current one.
    at: usize,
    /// Another section, or a press on the current one.
    ontab: EventHandler<usize>,
    /// OK on the current tab, which leads into its rows.
    onpick: EventHandler<()>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let count = labels.len();
    let step = move |e: Event<MenuDir>| match *e.data() {
        MenuDir::Left => ontab.call((at + count - 1) % count),
        MenuDir::Right => ontab.call((at + 1) % count),
        _ => {}
    };
    rsx! {
        scroll {
            sideways: true,
            edge: true,
            height: TAB_STRIP_H,
            gap: PILL_GAP,
            follow: Follow::Current,
            carousel: true,
            tight: Tight { least: TAB_LEAST, hang: PILL_PAD_X },
            for (i, label) in labels.into_iter().enumerate() {
                // A press takes the whole height of the strip: the words are small for a finger. A
                // label is pressed and needs no focus for it, so a hover moves none.
                column {
                    key: "{i}",
                    onpointer: move |e: Event<Touched>| match e.data().kind {
                        PointerKind::Press => ontab.call(i),
                        PointerKind::Move => e.prevent_default(),
                        _ => {}
                    },
                    column { height: TAB_PILL_TOP }
                    column {
                        id: id.clone().filter(|_| i == at),
                        height: TAB_PILL_H,
                        padding: PILL_PAD_X,
                        focusable: (i == at).then_some(PILL_CORNER),
                        label: "{label}",
                        onmove: step,
                        onactivate: move |_| onpick.call(()),
                        onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
                        paint { grow: true, painter: Painted::new(Tab { label, on: i == at }) }
                    }
                }
            }
        }
    }
}

/// A label, bold in the middle of its node, in full ink while its section is current.
#[derive(PartialEq)]
struct Tab {
    label: String,
    on: bool,
}

impl Painter for Tab {
    /// As wide as its words. It takes the height that is left.
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        (fonts.at(TAB, k).measure(&self.label) / k as f32, 0.0)
    }

    /// The words stand in the unrounded place: a node on whole pixels is up to half a pixel off it.
    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, _: Rect, k: f64, look: &Look) {
        let ink = ui.ink(if self.on { Tone::FULL } else { Tone::SECOND });
        text_tab(canvas, fonts, &self.label, look.room, TAB.size * k, ink);
    }
}
