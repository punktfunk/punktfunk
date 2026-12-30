//! A pill in a tree: one of a row of choices, or a value that a screen shows.
//! [`crate::widgets::Pill`] draws it. What a page does is a [`Button`](super::Button).
//!
//! A filter is `Pill { size: Size::Filter, label, chosen, onpress }`: the chosen one is filled with
//! ink. In a row where that fill glides from one to the next (`slides`), it lies under the row, and
//! the chosen pill draws its words alone.
//!
//! One that takes a press has focus on a plate of its own shape. A switch in it glides when the
//! screen has set it over. One that is `off` stands in the weakest ink and takes no focus.

use crate::anim::springs;
use crate::icons::Icon;
use crate::render::{Look, Painted, Painter};
use crate::theme::{surface, Fonts, Frame, Tone};
use crate::view::prelude::*;
use crate::widgets::avatar::draw_pick;
use crate::widgets::{self, Mark, Size, Tag};
use pf_client_core::menu_nav::PadBattery;
use pf_client_core::profiles::ProfilePick;
use skia_safe::{Canvas, Color4f, Rect};

/// What leads the words of a pill.
#[allow(dead_code)] // A component names what it needs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Lead {
    Icon(Icon),
    /// A controller's silhouette.
    Pad(Icon),
    Dot(Color4f),
    /// The face of a remembered profile, or a question mark for none.
    Face(Option<ProfilePick>),
    Tag(Tag),
    Spinner,
}

/// What trails them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Trail {
    /// The pill opens a choice.
    #[cfg_attr(not(test), allow(dead_code))] // No screen has one yet.
    Chevron,
    #[cfg_attr(not(test), allow(dead_code))] // Only the gallery draws it, and the tags.
    Battery(PadBattery),
    Switch(bool),
    #[cfg_attr(not(test), allow(dead_code))]
    Tags(Vec<Tag>),
    /// How many a choice holds.
    #[allow(dead_code)] // No screen counts yet.
    Count(String),
}

#[component]
pub(crate) fn Pill(
    #[props(default = Size::Control)] size: Size,
    #[props(default = widgets::Look::Quiet)] look: widgets::Look,
    #[props(default)] label: String,
    lead: Option<Lead>,
    trail: Option<Trail>,
    /// The words' ink, where the look's own is not it.
    ink: Option<Color4f>,
    /// It is one of a row of choices, and whether it is the chosen one.
    chosen: Option<bool>,
    /// The fill of the chosen one lies under the row, and glides.
    #[props(default)]
    slides: bool,
    #[props(default)] off: bool,
    /// Its size on top of the screen's scale. Its words are set at that size, not scaled to it.
    #[props(default = 1.0)]
    fit: f64,
    id: Option<String>,
    #[props(default)] autofocus: bool,
    /// Set, a press is OK only where this says that the pill has focus, and brings focus there else.
    aims: Option<bool>,
    /// OK, a click or a tap. Without it the pill takes no focus.
    onpress: Option<EventHandler<()>>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let knob = match &trail {
        Some(Trail::Switch(on)) => Some(To(f64::from(u8::from(*on)), springs::FOCUS.kc())),
        _ => None,
    };
    let corner = |p: widgets::Pill| p.corner_at(p.height(1.0)) * fit as f32;
    let pill = Capsule {
        size,
        look,
        label: label.clone(),
        lead,
        trail,
        ink,
        chosen,
        slides,
        off,
        fit,
    };
    let onpress = onpress.filter(|_| !off);
    rsx! {
        paint {
            id,
            autofocus,
            focusable: onpress.map(|_| pill.now(&|_, _, _, _| {}, (0.0, 0.0), corner)),
            label,
            number: knob,
            painter: Painted::new(pill),
            aims: aims.is_some(),
            onpress: move |e: Event<()>| {
                if aims == Some(false) {
                    e.prevent_default();
                }
            },
            onactivate: move |_| onpress.iter().for_each(|f| f.call(())),
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
        }
    }
}

/// The least a pill that [`Shrinks`] is long, in its own heights: an ellipsis and its air, and that beside
/// a lead or a trail. A label of two letters is longer than either.
const LEAST: [f64; 2] = [1.4, 2.0];

/// Holds a pill of this `size` in a row that does not scroll. Where the row has no room for all it holds,
/// the pill gives way and its label ends in an ellipsis, the `last` one after all others. In a row that
/// scrolls, or in a column, a pill stands without it: there it keeps its length.
#[component]
pub(crate) fn Shrinks(
    #[props(default = Size::Control)] size: Size,
    /// The pill has a lead or a trail.
    #[props(default)]
    marked: bool,
    #[props(default)] last: bool,
    children: Element,
) -> Element {
    rsx! {
        column { least: LEAST[usize::from(marked)] * size.h(), yields: !last, {children} }
    }
}

/// A pill as a tree holds it.
#[derive(PartialEq)]
struct Capsule {
    size: Size,
    look: widgets::Look,
    label: String,
    lead: Option<Lead>,
    trail: Option<Trail>,
    ink: Option<Color4f>,
    chosen: Option<bool>,
    slides: bool,
    off: bool,
    fit: f64,
}

impl Capsule {
    /// Hands `to` the pill as it is now: with its knob at `knob`, its spinner `t` seconds on and its
    /// face from `face`.
    fn now<T>(
        &self,
        face: &dyn Fn(&Canvas, f64, f64, f64),
        (knob, t): (f64, f64),
        to: impl FnOnce(widgets::Pill) -> T,
    ) -> T {
        let lead = match &self.lead {
            None => widgets::Lead::None,
            Some(Lead::Icon(icon)) => widgets::Lead::Icon(*icon),
            Some(Lead::Pad(icon)) => widgets::Lead::Mark(Mark::Pad(*icon)),
            Some(Lead::Dot(colour)) => widgets::Lead::Mark(Mark::Dot(*colour)),
            Some(Lead::Face(_)) => widgets::Lead::Face(face),
            Some(Lead::Tag(tag)) => widgets::Lead::Tag(*tag),
            Some(Lead::Spinner) => widgets::Lead::Spinner(t),
        };
        let trail = match &self.trail {
            None => widgets::Trail::None,
            Some(Trail::Chevron) => widgets::Trail::Chevron,
            Some(Trail::Battery(charge)) => widgets::Trail::Battery(*charge),
            Some(Trail::Switch(_)) => widgets::Trail::Switch(knob),
            Some(Trail::Tags(tags)) => widgets::Trail::Tags(tags),
            Some(Trail::Count(n)) => widgets::Trail::Count(n),
        };
        let pill = widgets::Pill {
            ink: self.ink,
            ..widgets::Pill::new(self.size, self.look, &self.label)
        };
        to(pill.lead(lead).trail(trail))
    }
}

impl Painter for Capsule {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let size = |pill: widgets::Pill| {
            let words = pill.measure(fonts, k * self.fit) / k;
            (words, pill.height(self.fit))
        };
        let (w, h) = self.now(&|_, _, _, _| {}, (0.0, 0.0), size);
        (w as f32, h as f32)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.lead == Some(Lead::Spinner)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let face = |canvas: &Canvas, x: f64, y: f64, r: f64| {
            if let Some(Lead::Face(pick)) = &self.lead {
                draw_pick(canvas, ui, fonts, pick.as_ref(), x as f32, y as f32, r);
            }
        };
        let (k, now) = (k * self.fit, (look.number.unwrap_or(0.0), look.t));
        self.now(&face, now, |mut pill| {
            let chosen = self.chosen == Some(true);
            if chosen {
                pill.look = widgets::Look::Chosen;
            }
            if !(chosen && self.slides) {
                pill.capsule(canvas, ui, rect, k);
            }
            match (self.chosen, look.on) {
                _ if self.off => pill.ink = Some(ui.ink(Tone::OFF)),
                (None, _) => {}
                (Some(true), _) => pill.ink = Some(surface::on_ink(ui)),
                (_, true) => pill.ink = Some(ui.ink(Tone::FULL)),
                _ => pill.ink = Some(ui.ink(Tone::SECOND)),
            }
            pill.content(canvas, ui, fonts, look.room, k);
        });
    }
}
