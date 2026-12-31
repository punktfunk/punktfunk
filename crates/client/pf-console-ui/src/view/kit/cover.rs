//! A title as a picture: a [`Cover`] by itself, and the [`Title`] that a shelf and a grid take many
//! of. How it looks is in [`crate::widgets::framed`].
//!
//! A screen keeps its titles in one `Rc<[Title]>` and its pictures in [`Shown`], so that a picture that
//! arrives builds no title anew.

use super::aloft::{lends, OnCover};
use crate::anim::{springs, Spring};
use crate::art::pictures::{Named, Wide};
use crate::art::Shown;
use crate::render::{Align, Enter, Look, Numbers, Painted, Painter, Pin, Speed};
use crate::theme::{corner, fade, Fonts, Frame, Tone};
use crate::view::prelude::*;
use crate::widgets::framed::{
    logo_room, Badge, Framed, Front, Over, Picture, Under, Words, TALL, WIDE,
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
    /// until that is here. A title without one shows its name, and one with a mark that in either case.
    pub(crate) pictured: bool,
    /// [`Framed::mark`].
    pub(crate) mark: Option<String>,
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

/// The key of a title's wide picture ([`crate::render::Attr::FliesAs`]), by that of its cover: they are two
/// images.
pub(super) fn wide_key(cover: &str) -> String {
    format!("{cover}, wide")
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
    /// The name that the title's cover has on every page that shows it: from one page to the next it then
    /// goes as one picture. So do the wide picture of an open one ([`wide_key`]) and the words of either
    /// ([`lends`]), each under a name of its own. A page has a name once. A drawn face and a header stay with
    /// their tile.
    flies_as: Option<String>,
    /// How it arrives with its page.
    enter: Option<Enter>,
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
        mark: title.mark,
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
    let flies_as = flies_as.filter(|_| !framed.drawn());
    let lent = flies_as.as_deref().map(lends);
    let words = lent.clone().map(|keys| {
        rsx! {
            OnCover { framed: framed.clone(), height, keys }
        }
    });
    let flies_as = match framed.wide.as_ref().filter(|_| open).map(|w| &w.name) {
        Some(Named::Drawn) => None,
        Some(Named::Logo(_) | Named::Set) => flies_as.map(|key| wide_key(&key)),
        None => flies_as,
    };
    let goals = framed.goals();
    let picture = Flown(framed.picture(), goals.clone());
    let numbers = Numbers(goals, Speed::Eased(fade::APPEAR));
    let round = match open || large {
        true => corner::COVER_LARGE,
        false => corner::COVER,
    };
    let call = |to: Option<EventHandler<()>>| move |_| to.into_iter().for_each(|to| to.call(()));
    rsx! {
        column {
            id,
            label,
            enter,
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
            paint {
                pin: all,
                numbers: numbers.clone(),
                painter: Painted::new(Under(framed.clone())),
                lands_with: flies_as.clone(),
            }
            // This node draws the picture and nothing else, so it can fly by itself.
            paint {
                pin: all,
                cut: round,
                flies_as: flies_as.clone(),
                numbers: numbers.clone(),
                painter: Painted::new(picture),
            }
            paint {
                pin: all,
                numbers,
                painter: Painted::new(Over(framed)),
                lands_with: flies_as,
                lends: lent,
            }
            {words}
        }
    }
}

/// A picture that can fly from one page to the next, and the goals of its node's numbers. A picture in
/// the air has no node, so it has no numbers: it is drawn as it is at those goals.
#[derive(PartialEq)]
pub(super) struct Flown(pub(super) Picture, pub(super) Vec<f64>);

impl Painter for Flown {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        self.0.measure(fonts, k, width)
    }

    fn fades(&self) -> bool {
        self.0.fades()
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let goals: Vec<Spring> = self.1.iter().copied().map(Spring::rest).collect();
        let aloft = look.numbers.is_empty();
        let numbers = match look.numbers {
            [] => &goals,
            own => own,
        };
        let look = Look { numbers, ..*look };
        self.0.paint(canvas, ui, fonts, rect, k, &look);
        if aloft {
            self.0.shade_aloft(canvas, ui, rect, k);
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
