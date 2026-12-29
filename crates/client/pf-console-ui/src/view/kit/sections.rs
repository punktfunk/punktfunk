//! The sections of a page: at its left, under each other, or `across` over its rows where the
//! page is narrow.
//!
//! Only the current section is a focus target, so the list is one stop: a step into it goes to the
//! section that shows, and a step aside leads into its rows. Along the list a step changes the
//! section. One up from the first leads to what lies over the page, and one down from the last
//! goes nowhere. The screen owns which one is current. Its shoulder buttons are a jump, which it
//! hears at the node around sections and rows.
//!
//! The words of a section stand on the page's margin, and its fill hangs [`HANG`] out from there:
//! a page starts the list that much left of its margin.

use super::rows::{fitted, ROW_PAD};
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter};
use crate::theme::{corner, fill, size, space, wash, Fonts, Frame, Tone, Type};
use crate::view::prelude::*;
use pf_client_core::menu_nav::MenuDir;
use skia_safe::{Canvas, RRect, Rect};

/// How far a section's fill reaches past its words, at either side, design units.
pub(crate) const HANG: f64 = ROW_PAD;
/// The same for a section in a strip, the space between two there, and from the page's side to the
/// first one.
const STRIP_HANG: f64 = 13.0;
const STRIP_GAP: f64 = 4.0;
const STRIP_SIDE: f64 = 14.0;

#[component]
pub(crate) fn Sections(
    /// What a step finds the current one by ([`Focus::On`](crate::screens::Focus)).
    id: Option<String>,
    labels: Vec<String>,
    /// The current one.
    at: usize,
    #[props(default)] across: bool,
    /// Another section, or a press on the current one.
    ontab: EventHandler<usize>,
    /// OK on the current one, which leads into its rows.
    onpick: EventHandler<()>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let last = labels.len().saturating_sub(1);
    let step = move |e: Event<MenuDir>| {
        let to = match (*e.data(), across) {
            // The rows are a step aside, though some of them lie further down.
            (MenuDir::Down, false) if at == last => return e.prevent_default(),
            (MenuDir::Up, false) | (MenuDir::Left, true) => at.checked_sub(1),
            (MenuDir::Down, false) => Some(at + 1),
            (MenuDir::Right, true) => Some(at + 1).filter(|to| *to <= last),
            _ => None,
        };
        if let Some(to) = to {
            e.prevent_default();
            ontab.call(to);
        }
    };
    let round = if across {
        size::PILL_H / 2.0
    } else {
        corner::CONTROL
    };
    let sections = labels.into_iter().enumerate().map(|(i, label)| {
        let on = i == at;
        rsx! {
            paint {
                key: "{i}",
                id: id.clone().filter(|_| on),
                fill: !across,
                focusable: on.then_some(round),
                flush: true,
                label: "{label}",
                painter: Painted::new(Section { label, on, across }),
                onmove: step,
                onactivate: move |_| onpick.call(()),
                onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
                // One is pressed and needs no focus for it, so a hover moves none.
                onpointer: move |e: Event<Touched>| match e.data().kind {
                    PointerKind::Press => ontab.call(i),
                    PointerKind::Move => e.prevent_default(),
                    _ => {}
                },
            }
        }
    });
    if across {
        return rsx! {
            scroll {
                sideways: true,
                height: size::PILL_H,
                gap: STRIP_GAP,
                follow: Follow::Current,
                column { width: STRIP_SIDE - STRIP_GAP }
                {sections}
                column { width: STRIP_SIDE - STRIP_GAP }
            }
        };
    }
    rsx! {
        column { fill: true, gap: space::LIST_ROW_GAP, {sections} }
    }
}

#[derive(PartialEq)]
struct Section {
    label: String,
    on: bool,
    across: bool,
}

impl Section {
    fn look(&self) -> (Type, f64, f64) {
        match self.across {
            true => (Type::STRONG, STRIP_HANG, size::PILL_H / 2.0),
            false => (Type::ROW, HANG, corner::CONTROL),
        }
    }
}

impl Painter for Section {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let (style, hang, _) = self.look();
        let own = f64::from(fonts.at(style, k).measure(&self.label)) / k + 2.0 * hang;
        match self.across {
            true => (own as f32, size::PILL_H as f32),
            false => (width.unwrap_or(own as f32), size::SECTION_H as f32),
        }
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (style, hang, round) = self.look();
        if self.on {
            let c = (round * k) as f32;
            canvas.draw_rrect(RRect::new_rect_xy(rect, c, c), &fill(ui.fg(wash::CHOSEN)));
        }
        let ink = ui.ink(if self.on { Tone::FULL } else { Tone::THIRD });
        let (x, cy) = (f64::from(look.room.left) + hang * k, rect.center_y().into());
        let room = f64::from(look.room.right) - hang * k - x;
        fitted(canvas, &fonts.at(style, k), &self.label, x, cy, ink, room);
    }
}
