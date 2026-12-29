//! A title as a picture: a [`Cover`] by itself, and the [`Title`] that a shelf and a grid take many
//! of. How it looks is in [`crate::widgets::framed`].
//!
//! A screen keeps its titles in one `Rc<[Title]>` and its pictures in [`Shown`], so that a picture that
//! arrives builds no title anew.

use crate::anim::springs;
use crate::art::pictures::Wide;
use crate::art::Shown;
use crate::render::{Align, Look, Numbers, Painted, Painter, Pin, Speed};
use crate::theme::{corner, fade, Fonts, Frame, Tone, Type};
use crate::view::prelude::*;
use crate::widgets::framed::{
    draw_facts, facts_width, logo_room, Badge, Framed, Front, Over, Under, Words, LEADING, TALL,
    WIDE,
};
use skia_safe::{Canvas, Rect};
use std::rc::Rc;

/// What a cover shows of a title, beside its pictures.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Title {
    pub(crate) id: String,
    pub(crate) name: String,
    /// The line under the name, part by part.
    pub(crate) facts: Vec<String>,
    /// A cover of it exists ([`Covers::pictured`](crate::art::Covers::pictured)): its frame is empty
    /// until that is here. A title without one shows its name.
    pub(crate) pictured: bool,
    pub(crate) badge: Option<Badge>,
    pub(crate) off: bool,
}

impl Title {
    pub(super) fn front(&self, covers: &Shown) -> Front {
        match covers.get(&self.id) {
            Some(pic) => Front::Picture(pic),
            None if self.pictured => Front::Waits,
            None => Front::Name,
        }
    }
}

/// How large the wide picture and the logo are on a cover `height` high that is open, px: what a screen
/// asks [`TitleArt::want_opened`](crate::art::pictures::TitleArt::want_opened) for.
pub(crate) fn opened_size(height: f64, k: f64) -> [(i32, i32); 2] {
    let px = |(w, h): (f64, f64)| ((w * k).ceil() as i32, (h * k).ceil() as i32);
    [px((height * WIDE, height)), px(logo_room(height))]
}

/// One title's cover, `height` high. It is a focus target with `id` as its name, and the focus plate
/// stands round it.
///
/// It takes a place 2 to 3, or 16 to 9 once it is `open`, which needs its `wide` picture. A picture that
/// comes later than the cover fades in. The words under it take no room of their own: the screen leaves
/// that, as a [`Shelf`](super::Shelf) and a [`Grid`](super::Grid) do. A button that opens a title's
/// menu is heard by what stands round the covers.
#[component]
pub(crate) fn Cover(
    id: String,
    title: Title,
    front: Front,
    /// What it opens into. Given while it is closed too, that fades out as it closes.
    wide: Option<Wide>,
    height: f64,
    /// Where it is another one than its height gives.
    width: Option<f64>,
    #[props(default)] open: bool,
    /// Its corners are a large cover's.
    #[props(default)]
    large: bool,
    #[props(default)] words: Words,
    /// The name that this picture has on every page that shows it: from one page to the next it then
    /// goes as one picture. Nothing goes yet.
    flies_as: Option<String>,
    /// It has focus, as the screen has it. A press on it is then a pick, and one on any other cover only
    /// brings focus there.
    #[props(default)]
    on: bool,
    /// Without it the cover is no focus target, and neither is that of a title that is off.
    onpick: Option<EventHandler<()>>,
    onfocus: Option<EventHandler<()>>,
    onblur: Option<EventHandler<()>>,
) -> Element {
    let open = open && wide.is_some();
    let shape = if open { WIDE } else { TALL };
    let label = title.name.clone();
    let onpick = onpick.filter(|_| !title.off);
    let framed = Rc::new(Framed {
        name: title.name,
        facts: title.facts,
        front,
        wide,
        open,
        large,
        badge: title.badge,
        off: title.off,
        words,
    });
    let all = Pin {
        x: Align::Fill,
        y: Align::Fill,
        air: 0.0,
    };
    let numbers = Numbers(framed.goals(), Speed::Eased(fade::APPEAR));
    _ = flies_as;
    let round = match open || large {
        true => corner::COVER_LARGE,
        false => corner::COVER,
    };
    let call = |to: Option<EventHandler<()>>| move |_| to.into_iter().for_each(|to| to.call(()));
    rsx! {
        column {
            id,
            label,
            width: width.unwrap_or(height * shape),
            height,
            focusable: onpick.map(|_| round),
            autofocus: on,
            onfocus: call(onfocus),
            onblur: call(onblur),
            onpress: move |e: Event<()>| {
                if !on {
                    e.prevent_default();
                }
            },
            onactivate: call(onpick),
            paint { pin: all, numbers: numbers.clone(), painter: Painted::new(Under(framed.clone())) }
            // The attribute for `flies_as` goes on this node.
            paint { pin: all, numbers: numbers.clone(), painter: Painted::new(framed.picture()) }
            paint { pin: all, numbers, painter: Painted::new(Over(framed)) }
        }
    }
}

/// The `opacity` of a piece that is `off`, or is not.
pub(super) fn strength(off: bool) -> To {
    To(
        if off { Tone::OFF.share().into() } else { 1.0 },
        springs::FOCUS.kc(),
    )
}

/// A line of facts with a dot between each two.
#[component]
pub(crate) fn Facts(
    facts: Vec<String>,
    /// [`Type::VALUE`] on a picture, else [`Type::BODY`].
    #[props(default = Type::VALUE)]
    style: Type,
    #[props(default = Tone::TEXT)] tone: Tone,
) -> Element {
    let painter = Painted::new(Line { facts, style, tone });
    rsx! {
        paint { painter }
    }
}

#[derive(PartialEq)]
struct Line {
    facts: Vec<String>,
    style: Type,
    tone: Tone,
}

impl Painter for Line {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let wide = facts_width(fonts, &self.facts, self.style, k);
        (wide as f32, (self.style.size * LEADING * k) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let at = (f64::from(rect.left), f64::from(rect.center_y()));
        // As the layout has it: one a pixel narrower would cut the last fact.
        let room = f64::from(look.room.width()) + 1.0;
        let ink = ui.ink(self.tone);
        draw_facts(canvas, fonts, &self.facts, self.style, ink, at, room, k);
    }
}
