//! A switch on its own, as a node that takes focus. A row and a pill have one of their own
//! ([`End::Switch`](super::End), [`Trail::Switch`](super::Trail)).

use crate::anim::springs;
use crate::render::{Look, Painted, Painter};
use crate::theme::{size, Fonts, Frame};
use crate::view::prelude::*;
use crate::widgets;
use skia_safe::{Canvas, Rect};

/// `label` is what a screen reader says for it. Its knob glides once the screen has set it over.
#[component]
pub(crate) fn Switch(
    label: String,
    on: bool,
    #[props(default)] off: bool,
    id: Option<String>,
    #[props(default)] autofocus: bool,
    onpress: EventHandler<()>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    rsx! {
        paint {
            id,
            autofocus,
            focusable: (!off).then_some(size::SWITCH_H / 2.0),
            label,
            number: To(f64::from(u8::from(on)), springs::FOCUS.kc()),
            painter: Painted::new(Track { on, off }),
            onactivate: move |_| onpress.call(()),
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
        }
    }
}

#[derive(PartialEq)]
struct Track {
    on: bool,
    /// It cannot be used now.
    off: bool,
}

impl Painter for Track {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (size::SWITCH_W as f32, size::SWITCH_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, look: &Look) {
        let at = (f64::from(rect.right), f64::from(rect.center_y()));
        let knob = look.number.unwrap_or(f64::from(u8::from(self.on)));
        widgets::switch(canvas, ui, at, knob, !self.off, k);
    }
}
