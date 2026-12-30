//! A row of covers that scrolls sideways, under the heading its screen gives it. The cover in focus
//! opens to its title's wide picture where the screen has that, and the others move aside.
//!
//! The covers near the one in focus are built, and those near what a finger scrolled into view. A spacer
//! as wide as the covers that are not keeps each place free: a row of thousands costs what a row of
//! [`NEAR`] does.

use super::page::{take, Area};
use super::{Cover, Title};
use crate::art::pictures::Wide;
use crate::art::Shown;
use crate::render::{Enter, Follow, Look, Painted, Painter};
use crate::theme::{
    size, space, Fonts, Frame, Tone, Type, EDGE_INSET, EDGE_INSET_NARROW, NARROW_UNDER,
};
use crate::view::prelude::*;
use crate::widgets::framed::{waits, Words, TALL};
use skia_safe::{Canvas, Rect};
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

/// Covers built on either side of the one in focus, and of the first one that shows: more than fit on
/// the widest screen.
const NEAR: usize = 24;
/// How high a cover is on a narrow screen, design units: where covers open ([`size::SHELF_OPEN_H`]), on
/// any other shelf ([`size::SHELF_H`]), and on a lower one.
const NARROW_H: [f64; 3] = [169.0, 186.0, 162.0];
/// The heading, with the air down to the covers, design units.
const HEADING_H: f64 = 30.0;
/// Between the heading and its note.
const NOTE_GAP: f64 = 10.0;
/// What is built changes once focus has gone this many covers, not with every one.
const STEP: usize = 8;

/// [`NARROW_H`] for a shelf that is `height` high elsewhere.
fn narrow_height(height: f64) -> f64 {
    let kind = [size::SHELF_OPEN_H, size::SHELF_H]
        .iter()
        .position(|h| height >= *h);
    height.min(NARROW_H[kind.unwrap_or(2)])
}

/// How high the covers are of a shelf that is `height` high, on a page `width` wide.
pub(crate) fn cover_height(height: f64, width: f64) -> f64 {
    match width < NARROW_UNDER {
        true => narrow_height(height),
        false => height,
    }
}

/// The covers a row of `len` builds near the one at `at`.
fn near(at: usize, len: usize) -> Range<usize> {
    let from = at / STEP * STEP;
    from.saturating_sub(NEAR).min(len)..(from + STEP + NEAR).min(len)
}

/// Covers that follow each other in a row, and whether they are built or their place is kept.
type Run = (Range<usize>, bool);

/// All of a row of `len` that builds the covers near both of `at`.
fn runs(at: [usize; 2], len: usize) -> Vec<Run> {
    let [a, b] = [at[0].min(at[1]), at[0].max(at[1])].map(|at| near(at, len));
    // Where the two meet, the second goes on from the first.
    let b = b.start.max(a.end)..b.end;
    let runs = [
        (0..a.start, false),
        (a.clone(), true),
        (a.end..b.start, false),
        (b.clone(), true),
        (b.end..len, false),
    ];
    let filled = runs.into_iter().filter(|(run, _)| !run.is_empty());
    filled.collect()
}

/// The name of the cover of `title` on the shelf `id`, for a screen that puts focus there.
pub(crate) fn on_shelf(id: &str, title: &str) -> String {
    format!("{id} {title}")
}

/// A row of covers under its `heading`, or under what `children` has in place of one. It fills the width
/// that its page gives it, and its covers go on past that to the screen's own edge. On a narrow screen
/// they are smaller and stand closer.
///
/// The screen says which of its titles has focus, by `on`, as it heard it from `onfocus`. Focus on
/// another shelf, or on nothing here, is `None`: an open cover then closes.
#[component]
pub(crate) fn Shelf(
    /// Names the row among the others of its screen, and with a title's id a cover ([`on_shelf`]).
    id: String,
    heading: Option<String>,
    /// After the heading and quieter: why these titles are here.
    note: Option<String>,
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
    /// What stands before the first cover, as high as the covers ([`cover_height`]), each a focus
    /// target of the screen's own.
    lead: Option<Element>,
    /// How many covers that takes the place of: these arrive after it.
    #[props(default)]
    before: usize,
    /// Without it the row keeps its place and draws its frames empty: one of many, far from what
    /// shows.
    #[props(default = true)]
    built: bool,
    onpick: EventHandler<usize>,
    onfocus: EventHandler<usize>,
    onblur: Option<EventHandler<usize>>,
    children: Element,
) -> Element {
    let mut area = use_signal(Area::default);
    let narrow = area().known() && area().w < NARROW_UNDER - 2.0 * EDGE_INSET_NARROW;
    let (height, gap) = match narrow {
        true => (narrow_height(height), gap.min(space::GRID_GAP_NARROW)),
        false => (height, gap),
    };
    // Where the row stands while focus is elsewhere.
    let stands = use_hook(|| Rc::new(Cell::new(0)));
    if let Some(on) = on {
        stands.set(on);
    }
    // The first cover that shows, to a [`STEP`]: a finger leaves focus behind.
    let mut shows = use_signal(|| 0);
    let runs = match built {
        true => runs([stands.get(), shows()], titles.len()),
        false => vec![(0..titles.len(), false)],
    };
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
                enter: Enter::Cover(before + i),
                flies_as: flies_as.clone().filter(|_| on == Some(i)),
                onpick: move |()| onpick.call(i),
                onfocus: move |()| onfocus.call(i),
                onblur: move |()| onblur.iter().for_each(|to| to.call(i)),
            }
        }
    };
    let run = |(covers, built): Run| -> Vec<Element> {
        if built {
            return covers.map(cover).collect();
        }
        // Other covers make it another node: one that stays glides to its new place, and lies over
        // covers that are new there.
        vec![rsx! {
            paint {
                key: "{covers.start} {covers.end}",
                width: spacer(covers.len()),
                height,
                painter: Painted::new(Ahead { pitch, gap }),
            }
        }]
    };
    let under = match words {
        Words::Never => 0.0,
        _ => size::COVER_FOOT,
    };
    rsx! {
        column { whole: 0.0, fill: true, onroom: move |e| take(&mut area, &e),
            if let Some(heading) = heading {
                column { height: HEADING_H,
                    row { gap: NOTE_GAP, center: true,
                        text { style: Type::ROW, tone: Tone::TEXT, "{heading}" }
                        if let Some(note) = note {
                            text { style: Type::NOTE, tone: Tone::THIRD, "{note}" }
                        }
                    }
                }
            }
            {children}
            scroll {
                sideways: true,
                moves_children: true,
                follow: Follow::Current,
                // Up to the screen's own edge.
                beyond: EDGE_INSET,
                height,
                gap,
                onscrolled: move |e: Event<f64>| {
                    // What leads the row is as wide as a cover or two, and an open cover is no wider.
                    let at = (e.data().max(0.0) / pitch) as usize / STEP * STEP;
                    if shows() != at {
                        shows.set(at);
                    }
                },
                {lead}
                {runs.into_iter().flat_map(run)}
            }
            column { height: under }
        }
    }
}

/// Covers of a row that are not built, as wide as they all are: their frames, empty.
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
