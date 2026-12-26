//! The sort and view pills: the sorts on the leading edge behind an arrows mark, the views
//! on the trailing behind an eye. The age filter, where the titles have ratings, and Search as a
//! magnifier end the row: each opens a screen rather than applying a state.
//!
//! OK applies the focused one. Under each group lies an accent capsule that slides to the pill
//! it applies. The settings are the state, so this row and Settings never disagree. A window
//! too narrow for the row scrolls it sideways.

use super::games::Zone;
use super::view::LINE_PAST;
use super::{Msg, Titles};
use crate::anim::springs;
use crate::collate::SortKey;
use crate::icons::{self, Icon};
use crate::library::LibraryView;
use crate::render::{Look, Painted, Painter};
use crate::theme::{Fonts, Frame, Tone, ACCENT_FILL};
use crate::view::kit;
use crate::view::prelude::*;
use crate::widgets::{self, Pill, Size};
use pf_client_core::library::AgeRating;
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
/// title search or the age filter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Choice {
    Sort(SortKey),
    View(LibraryView),
    Search,
    /// The limit that applies. `None` is any rating.
    Age(Option<AgeRating>),
}

impl Choice {
    /// Every choice over `titles`. The age filter comes and goes with their ratings, so it is
    /// last and every other choice keeps its place. [`Bar`] draws it before Search.
    pub(super) fn all(titles: &Titles) -> Vec<Choice> {
        let sorts = SortKey::ALL.iter().map(|&s| Choice::Sort(s));
        let views = LibraryView::ALL.iter().map(|&v| Choice::View(v));
        let age = (!titles.limits.is_empty()).then_some(Choice::Age(titles.age));
        (sorts.chain(views).chain([Choice::Search]).chain(age)).collect()
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Choice::Sort(s) => s.label(),
            Choice::View(v) => v.label(),
            Choice::Search => pf_l10n::client::lib_search(),
            Choice::Age(limit) => {
                limit.map_or_else(pf_l10n::client::lib_age_rating, AgeRating::name)
            }
        }
    }
}

/// The row of `all`. `applied` are the places in it of the sort's pill and the arrangement's, and
/// `on` that of the one with focus.
#[component]
pub(super) fn Bar(all: Vec<Choice>, applied: [usize; 2], on: Option<usize>) -> Element {
    let sorts = SortKey::ALL.len();
    let search = sorts + LibraryView::ALL.len();
    let pills = |from: usize, to: usize| {
        let all = all.clone();
        (from..to).map(move |i| {
            // The magnifier says it alone.
            let (label, lead) = match all[i] {
                Choice::Search => ("", Some(kit::Lead::Icon(Icon(lucide::SEARCH)))),
                choice => (choice.label(), None),
            };
            let opens = matches!(all[i], Choice::Age(_));
            rsx! {
                kit::Pill {
                    key: "{i}",
                    id: "pill {i}",
                    size: Size::Filter,
                    label,
                    lead,
                    trail: opens.then_some(kit::Trail::Chevron),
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
            row {
                height: BAR_H,
                center: true,
                gap: PILL_GAP,
                {pills(search + 1, all.len())}
                {pills(search, search + 1)}
            }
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

    /// The capsule's left and right side `at` pills on from the first, as [`Self::span`] has them.
    /// Each is a curve through the pills, so that no side jolts where a wider one begins.
    fn capsule(&self, fonts: &Fonts, k: f64, at: f64) -> [f64; 2] {
        let last = self.labels.len() - 1;
        let sides: Vec<[f64; 2]> = (0..=last).map(|i| self.span(fonts, k, i).into()).collect();
        let i = (at.max(0.0) as usize).min(last.saturating_sub(1));
        let (next, w) = ((i + 1).min(last), at - i as f64);
        [0, 1].map(|side| {
            let p = |i: usize| sides[i][side];
            let slope = |i: usize| {
                let (a, b) = (i.saturating_sub(1), (i + 1).min(last));
                (p(b) - p(a)) / (b - a).max(1) as f64
            };
            let way = p(next) - p(i);
            let (bend, turn) = (slope(i), slope(i) + slope(next) - 2.0 * way);
            p(i) + w * (bend + w * ((way - bend - turn) + w * turn))
        })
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
        let sides = self.capsule(fonts, k, look.number.unwrap_or(0.0));
        let [left, right] = sides.map(|side| (x + side) as f32);
        let high = (Size::Filter.h() * k) as f32;
        let capsule = Rect::from_xywh(left, cy - high / 2.0, right - left, high);
        Pill::new(
            Size::Filter,
            widgets::Look::Fill(ui.accent(ACCENT_FILL)),
            "",
        )
        .capsule(canvas, ui, capsule, k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::Spring;
    use crate::motionprobe::{Rules, DT};

    /// The capsule slides from pill to pill, past the ones between, and nothing on its way jolts.
    /// It lands where a drawn pill stands, a little past it at first. A press on another pill on the
    /// way takes it there from where it is.
    #[test]
    fn the_capsule_slides_to_the_pill_that_applies() {
        let (fonts, k) = (crate::theme::test_fonts(&[]), 1.35);
        let labels: Vec<_> = SortKey::ALL.iter().map(|s| s.label()).collect();
        let last = labels.len() - 1;
        let under = Under {
            mark: Icon(lucide::EYE),
            labels,
        };
        for i in 0..=last {
            let (left, right) = under.span(&fonts, k, i);
            let [a, b] = under.capsule(&fonts, k, i as f64);
            assert!((a - left).abs() + (b - right).abs() < 0.001, "at pill {i}");
        }
        let (mut spring, mut rules) = (Spring::rest(0.0), Rules::new(k, false, 0.5));
        let mut far = 0.0f64;
        for (to, frames) in [(last, 60), (1, 40), (last, 700)] {
            for _ in 0..frames {
                spring.step_spec(to as f64, springs::FOCUS, DT);
                let [left, right] = under.capsule(&fonts, k, spring.pos);
                let at = Rect::from_ltrb(left as f32, 0.0, right as f32, 32.0);
                let broken = rules.frame([("capsule".to_string(), at, 1.0)]);
                assert!(broken.is_empty(), "{broken:?} at {}", spring.pos);
                far = far.max(right);
            }
        }
        let end = under.span(&fonts, k, last).1;
        assert!(far > end + 1.0, "{far} px, and the last pill ends at {end}");
    }
}
