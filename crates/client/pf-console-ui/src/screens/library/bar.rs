//! The sort and view pills: the sorts on the leading edge behind an arrows mark, the views
//! on the trailing behind an eye, and Search last as a magnifier: it opens a screen rather
//! than applying a state.
//!
//! OK applies the focused one. Under each group lies an accent capsule that slides to the pill
//! it applies. The settings are the state, so this row and Settings never disagree. A window
//! too narrow for the row scrolls it sideways.

use super::games::Zone;
use super::view::LINE_PAST;
use super::Msg;
use crate::anim::springs;
use crate::collate::SortKey;
use crate::icons::{self, Icon};
use crate::library::LibraryView;
use crate::render::{Look, Painted, Painter};
use crate::theme::{Fonts, Frame, Tone, ACCENT_FILL};
use crate::view::kit;
use crate::view::prelude::*;
use crate::widgets::{self, Pill, Size};
use pf_client_core::lucide;
use skia_safe::{Canvas, Rect};

/// Row height, design units: a pill and its air.
pub(super) const BAR_H: f64 = 48.0;
const PILL_GAP: f64 = 6.0;
/// A group's mark.
const MARK: f64 = 18.0;
const MARK_GAP: f64 = 10.0;
/// Least air between the two groups.
const GROUP_GAP: f64 = 24.0;

/// One choice in the bar, drawn as a pill: a sort, an arrangement, or the way into a
/// title search.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Choice {
    Sort(SortKey),
    View(LibraryView),
    Search,
}

impl Choice {
    /// Every choice in row order.
    pub(crate) fn all() -> Vec<Choice> {
        let sorts = SortKey::ALL.iter().map(|&s| Choice::Sort(s));
        let views = LibraryView::ALL.iter().map(|&v| Choice::View(v));
        sorts.chain(views).chain([Choice::Search]).collect()
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Choice::Sort(s) => s.label(),
            Choice::View(v) => v.label(),
            Choice::Search => pf_l10n::client::lib_search(),
        }
    }
}

/// The row. `applied` are the places in it of the sort's pill and the arrangement's, and `on` that
/// of the one with focus.
#[component]
pub(super) fn Bar(applied: [usize; 2], on: Option<usize>) -> Element {
    let all = Choice::all();
    let (sorts, search) = (SortKey::ALL.len(), all.len() - 1);
    let pills = |from: usize, to: usize| {
        let all = all.clone();
        (from..to).map(move |i| {
            // The magnifier says it alone.
            let (label, lead) = match all[i] {
                Choice::Search => ("", Some(kit::Lead::Icon(Icon(lucide::SEARCH)))),
                choice => (choice.label(), None),
            };
            rsx! {
                kit::Pill {
                    key: "{i}",
                    id: "pill {i}",
                    size: Size::Filter,
                    label,
                    lead,
                    chosen: applied.contains(&i),
                    autofocus: on == Some(i),
                    onpress: |()| send(Msg::Open),
                    onfocus: move |()| send(Msg::Reached(Zone::Bar(i), 0)),
                }
            }
        })
    };
    let group = |mark, from: usize, to: usize, at: usize| {
        let labels = all[from..to].iter().map(|c| c.label()).collect();
        rsx! {
            row {
                height: BAR_H,
                center: true,
                gap: PILL_GAP,
                paint {
                    pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
                    painter: Painted::new(Under { mark: Icon(mark), labels }),
                    number: To((at - from) as f64, springs::FOCUS.kc()),
                }
                column { width: MARK + MARK_GAP - PILL_GAP }
                {pills(from, to)}
            }
        }
    };
    rsx! {
        scroll {
            sideways: true,
            follow: Follow::Current,
            beyond: LINE_PAST,
            center: true,
            height: BAR_H,
            {group(lucide::ARROW_UP_DOWN, 0, sorts, applied[0])}
            column { grow: true, least: GROUP_GAP }
            {group(lucide::EYE, sorts, search, applied[1])}
            column { width: GROUP_GAP }
            {pills(search, search + 1)}
        }
    }
}

/// What lies under a group: its mark, and the capsule at the applied one of its pills, or on the
/// way there past the ones between.
#[derive(PartialEq)]
struct Under {
    mark: Icon,
    labels: Vec<&'static str>,
}

impl Under {
    /// The left and right side of pill `i`, px from the group's left.
    fn span(&self, fonts: &Fonts, k: f64, i: usize) -> (f64, f64) {
        let wide = |label: &&'static str| {
            Pill::new(Size::Filter, widgets::Look::Quiet, label).measure(fonts, k)
        };
        let before: f64 = self
            .labels
            .iter()
            .take(i)
            .map(|l| wide(l) + PILL_GAP * k)
            .sum();
        let left = (MARK + MARK_GAP) * k + before;
        (left, left + self.labels.get(i).map_or(0.0, wide))
    }
}

impl Painter for Under {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (x, cy) = (f64::from(look.room.left), rect.center_y());
        let size = (MARK * k) as f32;
        let ink = ui.ink(Tone::THIRD);
        icons::draw_icon(
            canvas,
            self.mark,
            x as f32 + size / 2.0,
            cy,
            size,
            k as f32,
            ink,
        );
        let last = self.labels.len() - 1;
        let at = look.number.unwrap_or(0.0).clamp(0.0, last as f64);
        let (from, way) = (at.floor() as usize, at.fract());
        let (a, b) = (
            self.span(fonts, k, from),
            self.span(fonts, k, (from + 1).min(last)),
        );
        let mix = |a: f64, b: f64| (x + a + (b - a) * way) as f32;
        let high = (Size::Filter.h() * k) as f32;
        let (top, foot) = (cy - high / 2.0, cy + high / 2.0);
        let capsule = Rect::from_ltrb(mix(a.0, b.0), top, mix(a.1, b.1), foot);
        Pill::new(
            Size::Filter,
            widgets::Look::Fill(ui.accent(ACCENT_FILL)),
            "",
        )
        .capsule(canvas, ui, capsule, k);
    }
}
