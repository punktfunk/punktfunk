//! A row of covers that scrolls sideways, under the heading its screen gives it. The cover in focus
//! opens to its title's wide picture where the screen has that, and the others move aside.
//!
//! The covers near the one in focus are built, and the ends of the row are kept free by two spacers as
//! wide as the covers that are not: a row of thousands costs what a row of [`NEAR`] does.

use super::{Cover, Title};
use crate::art::pictures::Wide;
use crate::art::Shown;
use crate::render::{Follow, Look, Painted, Painter};
use crate::theme::{size, space, Fonts, Frame, EDGE_INSET};
use crate::view::prelude::*;
use crate::widgets::framed::{waits, Words, TALL};
use skia_safe::{Canvas, Rect};
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

/// Covers built on either side of the one in focus: more than fit on half of the widest screen.
const NEAR: usize = 24;
/// What is built changes once focus has gone this many covers, not with every one.
const STEP: usize = 8;

/// The covers a row of `len` builds while it stands at `at`.
fn near(at: usize, len: usize) -> Range<usize> {
    let from = at / STEP * STEP;
    from.saturating_sub(NEAR).min(len)..(from + STEP + NEAR).min(len)
}

/// The name of the cover of `title` on the shelf `id`, for a screen that puts focus there.
pub(crate) fn on_shelf(id: &str, title: &str) -> String {
    format!("{id} {title}")
}

/// A row of covers. `children` is its heading.
///
/// The screen says which of its titles has focus, by `on`, as it heard it from `onfocus`. Focus on
/// another shelf, or on nothing here, is `None`: an open cover then closes.
#[component]
pub(crate) fn Shelf(
    /// Names the row among the others of its screen, and with a title's id a cover ([`on_shelf`]).
    id: String,
    titles: Rc<[Title]>,
    covers: Shown,
    on: Option<usize>,
    /// The wide pictures that are here, by their title's id. Without one, no cover opens. The one that
    /// focus leaves is still among them for a moment, so that it fades out.
    #[props(default)]
    wide: Vec<(String, Wide)>,
    #[props(default = size::SHELF_H)] height: f64,
    #[props(default = space::SHELF_GAP)] gap: f64,
    #[props(default)] words: Words,
    /// [`Cover`]'s, for the one in focus.
    flies_as: Option<String>,
    /// What stands before the first cover, a focus target of the screen's own.
    lead: Option<Element>,
    onpick: EventHandler<usize>,
    onfocus: EventHandler<usize>,
    onblur: Option<EventHandler<usize>>,
    children: Element,
) -> Element {
    // Where the row stands while focus is elsewhere.
    let stands = use_hook(|| Rc::new(Cell::new(0)));
    if let Some(on) = on {
        stands.set(on);
    }
    let built = near(stands.get(), titles.len());
    let (before, after) = (built.start, titles.len() - built.end);
    let pitch = height * TALL + gap;
    // With the gap that the row puts beside it, a spacer is as wide as its covers with theirs.
    let spacer = |covers: usize| pitch * covers as f64 - gap;
    let cover = |i: usize| {
        let title = titles[i].clone();
        let picture = wide.iter().find(|(id, _)| *id == title.id);
        rsx! {
            Cover {
                key: "{title.id}",
                id: on_shelf(&id, &title.id),
                front: title.front(&covers),
                wide: picture.map(|(_, wide)| wide.clone()),
                open: on == Some(i),
                on: on == Some(i),
                title,
                height,
                words,
                flies_as: flies_as.clone().filter(|_| on == Some(i)),
                onpick: move |()| onpick.call(i),
                onfocus: move |()| onfocus.call(i),
                onblur: move |()| onblur.iter().for_each(|to| to.call(i)),
            }
        }
    };
    let under = match words {
        Words::Never => 0.0,
        _ => size::COVER_FOOT,
    };
    rsx! {
        column { whole: 0.0, edge: true,
            {children}
            scroll {
                sideways: true,
                moves_children: true,
                follow: Follow::Current,
                // Up to the screen's own edge.
                beyond: EDGE_INSET,
                height,
                gap,
                {lead}
                if before > 0 {
                    paint {
                        width: spacer(before),
                        height,
                        painter: Painted::new(Ahead { pitch, gap }),
                    }
                }
                {built.map(cover)}
                if after > 0 {
                    paint {
                        width: spacer(after),
                        height,
                        painter: Painted::new(Ahead { pitch, gap }),
                    }
                }
            }
            column { height: under }
        }
    }
}

/// The covers of a row that are not built, a finger may have thrown it that far: their frames, empty.
#[derive(PartialEq)]
struct Ahead {
    pitch: f64,
    gap: f64,
}

impl Painter for Ahead {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        let mut shows = canvas.local_clip_bounds().unwrap_or(rect);
        if !shows.intersect(rect) {
            return;
        }
        let pitch = (self.pitch * k) as f32;
        let wide = ((self.pitch - self.gap) * k) as f32;
        let first = ((shows.left - rect.left) / pitch).floor();
        let mut left = rect.left + first * pitch;
        while left < shows.right {
            let cover = Rect::from_xywh(left, rect.top, wide, rect.height());
            waits(canvas, ui, cover, k);
            left += pitch;
        }
    }
}
