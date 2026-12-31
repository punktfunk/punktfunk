//! A title's picture in its frame: its cover, the wide picture that a cover opens into, or what stands
//! in for a picture: the title's mark, else its name set as a cover.
//!
//! Three painters draw one, in the same rectangle: [`Under`] the shadow and what stands in for a
//! picture, [`Picture`] the picture and nothing else, [`Over`] the line along its edge, its badge, its
//! name and the words below. So the picture is a node of its own, which can be drawn in any rectangle.
//!
//! The reduced interface draws no shadow. The focus plate lies outside of all that, round the picture.

use super::cover::{draw_cover, draw_mark, placeholder_face};
use super::{Lead, Look as PillLook, Pill, Size};
use crate::art::pictures::{Named, Wide};
use crate::art::Pic;
use crate::icons::Icon;
use crate::render::{Look, Painter};
use crate::theme::{
    art_sampling, corner, drop_shadow, fill, shaded, shaded_stroke, size, space, stroke, Fonts,
    Frame, Tone, Type, HAIRLINE, HALF_CAP, ONLINE_GREEN,
};
use skia_safe::{gradient, Canvas, Color4f, Point, RRect, Rect, TileMode};
use std::rc::Rc;

/// The shadow under a picture, on a dark field.
const SHADOW: f32 = 0.40;
/// How far that reaches past the picture, design units.
const SHADOW_REACH: f64 = 40.0;
/// A picture's line on a dark field: along its top, and round the rest of it.
const LINE: [f32; 2] = [0.28, 0.07];
/// The same line on a pale field, where it is ink.
const LINE_PALE: [f32; 2] = [0.10, 0.10];
/// The outline of a cover whose picture is on its way, from its top to its foot.
const OUTLINE: [f32; 2] = [0.17, 0.04];
/// The face under a mark or a name: from its upper left to its lower right corner, and its line.
const FACE: [f32; 2] = [0.12, 0.04];
const FACE_LINE: [f32; 2] = [0.12, 0.12];
/// A cover narrower than this sets its name a size smaller, so that a word of ten letters fits.
const NARROW: f64 = 130.0;
/// The most a logo takes of an opened cover, of its width and its height.
const LOGO: [f64; 2] = [0.45, 0.42];
/// The shade under a name that is set on a picture, at the picture's foot, and where that starts.
const NAME_SHADE: [Color4f; 2] = [
    Color4f::new(0.0, 0.0, 0.0, 0.0),
    Color4f::new(0.0, 0.0, 0.0, 0.72),
];
const SHADE_FROM: f32 = 0.45;
/// The dot between two facts, as a share of their ink.
const DOT: f32 = 0.65;
/// The height of a line of words under a cover, em.
pub(crate) const LEADING: f64 = 1.2;

/// A running title's dark green word on its fixed green, on every palette.
const RUNNING_INK: Color4f = Color4f::new(0.024, 0.145, 0.059, 1.0);
/// Any other badge's dark plate, which reads over every picture, and its white.
const BADGE_PLATE: Color4f = Color4f::new(0.024, 0.016, 0.102, 0.72);
const BADGE_INK: Color4f = Color4f::new(1.0, 1.0, 1.0, 0.94);

/// A word on a cover, in its upper left corner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Badge {
    pub(crate) words: String,
    pub(crate) icon: Option<Icon>,
    /// The title runs: the badge is green.
    pub(crate) runs: bool,
}

/// What a cover shows while it is not open.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Front {
    /// Its picture is on its way: an empty frame.
    Waits,
    /// It has none: the title's name, set as a cover.
    Name,
    Picture(Pic),
}

/// When the name and the facts stand under a cover. One that says its name itself has the facts alone
/// there: one that is open, and one whose face is its name ([`Framed::typed`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Words {
    Never,
    /// While it has focus.
    #[default]
    Focus,
    Always,
}

/// One title as its painters have it. Each of their nodes takes [`Self::goals`] as its numbers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Framed {
    pub(crate) name: String,
    pub(crate) facts: Vec<String>,
    pub(crate) front: Front,
    /// What stands on the cover until a picture is there, by its token
    /// ([`draw_mark`]). A title without one waits, or shows its name.
    pub(crate) mark: Option<String>,
    /// The title's wide picture, also while the cover is not open: it fades out as that closes.
    pub(crate) wide: Option<Wide>,
    pub(crate) open: bool,
    /// Its corners are a large cover's while it is not open too.
    pub(crate) large: bool,
    pub(crate) badge: Option<Badge>,
    pub(crate) off: bool,
    pub(crate) words: Words,
}

/// The most room the logo has on a picture `high`, across and down.
pub(crate) fn logo_room(high: f64) -> (f64, f64) {
    (high * WIDE * LOGO[0], high * LOGO[1])
}

/// The shapes of a cover: how wide one is for its height, closed and open.
pub(crate) const TALL: f64 = 2.0 / 3.0;
pub(crate) const WIDE: f64 = 16.0 / 9.0;

/// How far a cover's own picture has come, how far it is open, how far its logo has come, how far its
/// face is its name, 0–1 each.
#[derive(Clone, Copy)]
struct Stage {
    come: f32,
    open: f32,
    logo: f32,
    typed: f32,
}

impl Stage {
    fn of(look: &Look) -> Stage {
        let at = |i: usize| {
            look.numbers
                .get(i)
                .map_or(0.0, |n| n.pos.clamp(0.0, 1.0) as f32)
        };
        Stage {
            come: at(0),
            open: at(1),
            logo: at(2),
            typed: at(3),
        }
    }

    /// Nothing of it changes in the next frame: its look is worth keeping.
    fn rests(self) -> bool {
        [self.come, self.open, self.logo, self.typed]
            .iter()
            .all(|n| n.fract() == 0.0)
    }

    /// How much there is of the words of a closed cover and of those of an open one, 0–1 each, where both
    /// are `shown` so strong. They say the same in the same place, so the ones are gone before the others
    /// show. A cover that closes as focus leaves it does not say its name again.
    fn words(self, shown: f32) -> [f32; 2] {
        let by = 2.0 * self.open;
        [shown - by, shown * (by - 1.0)].map(|share| share.max(0.0))
    }

    /// How much there is of the name under a closed cover and of the one on its face, in the same way.
    fn named(self) -> [f32; 2] {
        let by = 2.0 * self.typed;
        [1.0 - by, by - 1.0].map(|share| share.max(0.0))
    }

    fn bits(self) -> [u32; 4] {
        [self.come, self.open, self.logo, self.typed].map(f32::to_bits)
    }
}

/// `ui` for what is off, or stands so `strong`.
fn dimmed(ui: &Frame, off: bool, strong: f32) -> Option<Frame> {
    let by = strong * if off { Tone::OFF.share() } else { 1.0 };
    (by < 1.0).then(|| ui.dim(by))
}

/// The corners of a cover, design units: closed and open.
fn corners(large: bool) -> [f64; 2] {
    let closed = if large {
        corner::COVER_LARGE
    } else {
        corner::COVER
    };
    [closed, corner::COVER_LARGE]
}

/// `rect` with the corner between those two, `open` of the way.
fn rounded(rect: Rect, corners: [f64; 2], open: f32, k: f64) -> RRect {
    let corner = corners[0] + (corners[1] - corners[0]) * f64::from(open);
    let round = (corner * k) as f32;
    RRect::new_rect_xy(rect, round, round)
}

impl Framed {
    /// The numbers its nodes take to where they belong, 0 or 1 each ([`Stage`]). A picture that is
    /// there from the start stands at once, and one that comes later fades in.
    pub(crate) fn goals(&self) -> Vec<f64> {
        let logo = matches!(&self.wide, Some(w) if matches!(w.name, Named::Logo(Some(_))));
        let front = matches!(self.front, Front::Picture(_));
        [front, self.open, logo, self.typed()]
            .map(|on| f64::from(u8::from(on)))
            .into()
    }

    /// Its face is its name in type: it has no picture, and no mark to show for one.
    pub(crate) fn typed(&self) -> bool {
        self.front == Front::Name && self.mark.is_none()
    }

    /// A face is drawn in place of its picture: the mark or the name.
    pub(crate) fn drawn(&self) -> bool {
        match self.front {
            _ if self.open => false,
            Front::Name => true,
            Front::Waits => self.mark.is_some(),
            Front::Picture(_) => false,
        }
    }

    pub(crate) fn picture(&self) -> Picture {
        Picture {
            front: match &self.front {
                Front::Picture(pic) => Some(pic.clone()),
                Front::Waits | Front::Name => None,
            },
            wide: self.wide.as_ref().map(|w| w.picture.clone()),
            corners: corners(self.large),
            off: self.off,
            shade: self.open && self.shades(),
        }
    }

    /// Its name in type stands on its wide picture.
    fn shades(&self) -> bool {
        matches!(&self.wide, Some(w) if w.name == Named::Set)
    }

    /// How much of a frame with something in it there is.
    fn there(&self, at: Stage) -> f32 {
        match self.front {
            _ if self.mark.is_some() => 1.0,
            Front::Waits => at.open,
            Front::Name => 1.0,
            Front::Picture(_) => at.come.max(at.open),
        }
    }

    /// Its mark or its name stands as a cover, and nothing covers that whole.
    fn bare(&self, at: Stage) -> bool {
        let covered = match self.front {
            Front::Name => at.open,
            Front::Waits | Front::Picture(_) if self.mark.is_none() => 1.0,
            Front::Waits | Front::Picture(_) => at.come.max(at.open),
        };
        covered < 1.0
    }

    /// The face that stands in for a picture, with the mark on it, or with the name, `named` of its
    /// strength.
    fn stand_in(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rr: RRect, named: f32, k: f64) {
        let rect = *rr.rect();
        let mut face = shaded();
        let ends = (
            Point::new(rect.left, rect.top),
            Point::new(rect.right, rect.bottom),
        );
        face.set_shader(ramp(ends, &FACE.map(|a| ui.fg(a)), None));
        canvas.draw_rrect(rr, &face);
        line(canvas, ui, rr, FACE_LINE, 0.0, k);
        if let Some(mark) = &self.mark {
            draw_mark(canvas, mark, rect, k, ui.ink(Tone::TEXT));
            return;
        }
        let pad = space::COVER_NAME * k;
        let room = f64::from(rect.width()) - 2.0 * pad;
        let small = f64::from(rect.width()) < NARROW * k;
        let style = if small { Type::CONTROL } else { Type::TILE };
        let (weight, size) = (style.weight, style.size * k);
        let ink = ui.dim(named).ink(Tone::FULL);
        let high = fonts.title_height(&self.name, weight, size, ink, room);
        let (x, y) = (
            f64::from(rect.left) + pad,
            f64::from(rect.bottom) - pad - high,
        );
        fonts.title(canvas, &self.name, weight, size, ink, x, y, room);
    }

    /// The logo at the lower left of an open cover, or the name in its place.
    fn name_on_picture(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        come: f32,
        k: f64,
    ) {
        let pad = (space::CARD_INSET * k) as f32;
        let (left, foot) = (rect.left + pad, rect.bottom - pad);
        match self.wide.as_ref().map(|w| &w.name) {
            Some(Named::Logo(Some(logo))) => {
                let (w, h) = (logo.0.width() as f32, logo.0.height() as f32);
                let (most_w, most_h) = logo_room(f64::from(rect.height()));
                let s = (most_w as f32 / w).min(most_h as f32 / h);
                let at = Rect::from_ltrb(left, foot - h * s, left + w * s, foot);
                let mut paint = shaded();
                paint.set_alpha_f(come * ui.opacity);
                let sampling = art_sampling();
                (canvas).draw_image_rect_with_sampling_options(&logo.0, None, at, sampling, &paint);
                #[cfg(test)]
                {
                    let on = canvas.local_to_device_as_3x3().map_rect(at).0;
                    let drawn = (self.name.clone(), on, come * ui.opacity);
                    LOGOS.with_borrow_mut(|all| all.push(drawn));
                }
            }
            Some(Named::Set) => {
                let light = ui.on_dark();
                let ink = light.as_ref().unwrap_or(ui).ink(Tone::FULL);
                let room = f64::from(rect.width() - 2.0 * pad);
                let style = fonts.at(Type::SECTION, k);
                style.draw_clipped(canvas, &self.name, left.into(), foot.into(), ink, room);
            }
            Some(Named::Logo(None) | Named::Drawn) | None => {}
        }
    }

    /// The name and the facts under it, `shown` of their strength, without what of them is `lent`
    /// ([`Look::lent`]). Without the name the facts are as low.
    #[allow(clippy::too_many_arguments)]
    fn words_below(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        shown: f32,
        lent: [bool; 3],
        at: Stage,
        k: f64,
    ) {
        let (x, room) = (f64::from(rect.left), f64::from(rect.width()));
        let top = f64::from(rect.bottom) + space::COVER_WORDS * k;
        let high = |style: Type| style.size * LEADING * k;
        let ([closed, open], [named, _]) = (at.words(shown), at.named());
        if closed > 0.0 {
            let ui = &ui.dim(closed);
            if named > 0.0 && !lent[0] {
                let name = fonts.at(Type::STRONG, k);
                let base = top + high(Type::STRONG) / 2.0 + name.size() * HALF_CAP;
                let ink = ui.dim(named).ink(Tone::FULL);
                name.draw_clipped(canvas, &self.name, x, base, ink, room);
            }
            let next = top + high(Type::STRONG) + space::LINE_GAP * k;
            let at = (x, next + high(Type::FINE) / 2.0);
            let ink = ui.ink(Tone::SECOND);
            if !lent[1] {
                draw_facts(canvas, fonts, &self.facts, Type::FINE, ink, at, room, k);
            }
        }
        if open > 0.0 && !lent[1] {
            let ui = &ui.dim(open);
            let at = (x, top + high(Type::BODY) / 2.0);
            let ink = ui.ink(Tone::SECOND);
            draw_facts(canvas, fonts, &self.facts, Type::BODY, ink, at, room, k);
        }
    }
}

/// What lies under a title's picture: its shadow, and until it has one its mark, an empty frame or its
/// name.
#[derive(PartialEq)]
pub(crate) struct Under(pub(crate) Rc<Framed>);

impl Painter for Under {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn fades(&self) -> bool {
        true
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (framed, at) = (&*self.0, Stage::of(look));
        let off = dimmed(ui, framed.off, 1.0);
        let ui = off.as_ref().unwrap_or(ui);
        let (there, bare) = (framed.there(at), framed.bare(at));
        let draw = |canvas: &Canvas, ui: &Frame| {
            let rr = rounded(rect, corners(framed.large), at.open, k);
            if !ui.reduced_ui && there > 0.0 {
                let corner = rr.simple_radii().x / k as f32;
                drop_shadow(canvas, ui, rect, corner, k as f32, SHADOW * there);
            }
            if bare {
                let ui = &ui.dim(at.words(1.0)[0]);
                framed.stand_in(canvas, ui, fonts, rr, at.named()[1], k);
            } else if there < 1.0 {
                line(canvas, ui, rr, OUTLINE, rect.height(), k);
            }
        };
        let reach = (SHADOW_REACH * k).ceil() as f32;
        let words = bare.then_some((&framed.mark, &framed.name));
        let key = ("under", words, framed.large, at.bits(), kept_as(ui, k));
        let area = rect.with_outset((reach, reach));
        let whole = |canvas: &Canvas| draw(canvas, ui);
        if !at.rests() || !crate::kept::draw(canvas, key, area, look.strength, whole) {
            draw(canvas, look.faded(ui).as_ref().unwrap_or(ui));
        }
    }
}

/// What a picture that is kept depends on beside what it shows.
fn kept_as(ui: &Frame, k: f64) -> impl std::hash::Hash {
    let ink = (ui.ink(Tone::FULL).to_bytes(), ui.shadow(1.0).to_bits());
    (ink, ui.reduced_ui, k.to_bits())
}

/// A picture that fills whatever rectangle it is drawn in, cut about its middle, with round corners. A
/// cover's own and the wide one that it opens into are one of these: `wide` lies over `front`, as far as
/// the cover is open.
#[derive(Debug, PartialEq)]
pub(crate) struct Picture {
    pub(crate) front: Option<Pic>,
    pub(crate) wide: Option<Pic>,
    /// Its corner, design units: closed and open.
    pub(crate) corners: [f64; 2],
    pub(crate) off: bool,
    /// A name in type stands on it ([`name_shade`]).
    pub(crate) shade: bool,
}

impl Picture {
    /// One that stands by itself, with sharp corners. Its node has 1 as its first number.
    pub(crate) fn alone(pic: Pic) -> Picture {
        Picture {
            front: Some(pic),
            wide: None,
            corners: [0.0; 2],
            off: false,
            shade: false,
        }
    }

    /// The shade under its name, on the way from page to page: [`Over`] has it everywhere else.
    pub(crate) fn shade_aloft(&self, canvas: &Canvas, ui: &Frame, rect: Rect, k: f64) {
        if self.shade {
            canvas.save();
            canvas.clip_rrect(rounded(rect, self.corners, 1.0, k), None, true);
            name_shade(canvas, ui, rect);
            canvas.restore();
        }
    }
}

/// A name in type stands on the foot of the picture in `rect`, which is darker there.
fn name_shade(canvas: &Canvas, ui: &Frame, rect: Rect) {
    let mut shade = shaded();
    let ends = (Point::new(0.0, rect.top), Point::new(0.0, rect.bottom));
    let colors = NAME_SHADE.map(|c| Color4f {
        a: c.a * ui.opacity,
        ..c
    });
    shade.set_shader(ramp(ends, &colors, Some(&[SHADE_FROM, 1.0])));
    canvas.draw_rect(rect, &shade);
}

#[cfg(test)]
thread_local! {
    /// How large each picture is that was drawn since a test last took these, and the place that it filled.
    pub(crate) static DREW: std::cell::RefCell<Vec<(skia_safe::ISize, Rect)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Whose logo each is that was drawn since a test last took these, its place on the screen, and how
    /// strong it was.
    pub(crate) static LOGOS: std::cell::RefCell<Vec<(String, Rect, f32)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

impl Painter for Picture {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn fades(&self) -> bool {
        true
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, look: &Look) {
        let at = Stage::of(look);
        let strength = ui.opacity * if self.off { Tone::OFF.share() } else { 1.0 };
        let front = self
            .front
            .as_ref()
            .filter(|_| at.come > 0.0 && at.open < 1.0);
        let wide = self.wide.as_ref().filter(|_| at.open > 0.0);
        if front.is_none() && wide.is_none() {
            return;
        }
        #[cfg(test)]
        for (pic, there) in [(front, 1.0 - at.open), (wide, at.open)] {
            if let Some(pic) = pic.filter(|_| there > 0.5) {
                DREW.with_borrow_mut(|all| all.push((pic.0.dimensions(), rect)));
            }
        }
        let draw = |canvas: &Canvas, strength: f32| {
            let rr = rounded(rect, self.corners, at.open, k);
            for (pic, share) in [(front, at.come), (wide, at.open)] {
                if let Some(pic) = pic {
                    draw_cover(canvas, &pic.0, rect, rr, share * strength);
                }
            }
        };
        let whole = |canvas: &Canvas| draw(canvas, strength);
        let ids = [front, wide].map(|p| p.map(|p| p.0.unique_id()));
        let round = self.corners.map(f64::to_bits);
        let key = ("picture", ids, round, strength.to_bits(), k.to_bits());
        if !at.rests() || !crate::kept::draw(canvas, key, rect, look.strength, whole) {
            draw(canvas, strength * look.strength);
        }
    }
}

/// What lies on a title's picture: the line along its edge, its name where it is open, its badge. The
/// words below it are here too.
#[derive(PartialEq)]
pub(crate) struct Over(pub(crate) Rc<Framed>);

impl Painter for Over {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn fades(&self) -> bool {
        true
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (framed, at) = (&*self.0, Stage::of(look));
        let off = dimmed(ui, framed.off, look.strength);
        let ui = off.as_ref().unwrap_or(ui);
        let rr = rounded(rect, corners(framed.large), at.open, k);
        let named = at.words(1.0)[1];
        if named > 0.0 {
            let ui = &ui.dim(named);
            canvas.save();
            canvas.clip_rrect(rr, None, true);
            if framed.shades() && !look.lent[2] {
                name_shade(canvas, ui, rect);
            }
            if !look.lent[0] {
                framed.name_on_picture(canvas, ui, fonts, rect, at.logo, k);
            }
            canvas.restore();
        }
        let there = framed.there(at);
        if there > 0.0 && !framed.bare(at) {
            let round = rr.simple_radii().y;
            line(canvas, ui, rr, edge(ui).map(|a| a * there), round, k);
        }
        if let Some(badge) = &framed.badge {
            badge.paint(canvas, ui, fonts, rect, k);
        }
        let shown = match framed.words {
            Words::Never => 0.0,
            Words::Focus => look.focus as f32,
            Words::Always => 1.0,
        };
        framed.words_below(canvas, ui, fonts, rect, shown, look.lent, at, k);
    }
}

impl Badge {
    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, cover: Rect, k: f64) {
        let air = (space::COVER_BADGE * k) as f32;
        self.paint_in(canvas, ui, fonts, cover.with_inset((air, air)), false, k);
    }

    /// In the upper left corner of `room`, or in the right one, at its `end`.
    pub(crate) fn paint_in(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        room: Rect,
        end: bool,
        k: f64,
    ) {
        let (plate, ink) = match self.runs {
            true => (ONLINE_GREEN, RUNNING_INK),
            false => (BADGE_PLATE, BADGE_INK),
        };
        let own = |c: Color4f| Color4f {
            a: c.a * ui.opacity,
            ..c
        };
        let mut pill = Pill::new(Size::Badge, PillLook::Fill(own(plate)), &self.words);
        pill = pill.ink(own(ink));
        if let Some(icon) = self.icon {
            pill = pill.lead(Lead::Icon(icon));
        }
        let high = size::BADGE_H * k;
        // Its ends are half circles, so it is as much wider as it is higher than the pill's own.
        let wide = pill.measure(fonts, k) + high - pill.height(k);
        let wide = wide.min(room.width().into()) as f32;
        let left = if end { room.right - wide } else { room.left };
        let at = Rect::from_xywh(left, room.top, wide, high as f32);
        pill.paint(canvas, ui, fonts, at, k);
    }
}

/// The frame of a cover that is yet to come, with nothing in it.
pub(crate) fn waits(canvas: &Canvas, ui: &Frame, rect: Rect, k: f64) {
    let round = (corner::COVER * k) as f32;
    let rr = RRect::new_rect_xy(rect, round, round);
    line(canvas, ui, rr, OUTLINE, rect.height(), k);
}

/// One of several covers that overlap: an opaque card that has the line and the shadow of a cover, with
/// `pic` on it, `come` of its strength.
pub(crate) fn one_of_many(
    canvas: &Canvas,
    ui: &Frame,
    pic: Option<&Pic>,
    come: f32,
    rect: Rect,
    corner: f64,
    k: f64,
) {
    let round = (corner * k) as f32;
    let rr = RRect::new_rect_xy(rect, round, round);
    if !ui.reduced_ui {
        // As far as its size has it, beside a cover's own.
        let share = rect.height() / size::SHELF_H as f32;
        drop_shadow(canvas, ui, rect, round / share, share, SHADOW);
    }
    canvas.draw_rrect(rr, &fill(placeholder_face(ui)));
    if let Some(pic) = pic.filter(|_| come > 0.0) {
        draw_cover(canvas, &pic.0, rect, rr, come * ui.opacity);
    }
    line(canvas, ui, rr, edge(ui), round, k);
}

/// The line round a picture on this field.
fn edge(ui: &Frame) -> [f32; 2] {
    match ui.ink.scrim.r > 0.5 {
        true => LINE_PALE,
        false => LINE,
    }
}

/// The layout may give a line a hair less than it asked for, px.
pub(crate) const HAIR: f64 = 0.5;

/// The leading `facts` that `fit` together, each as a whole and in their order. A line of facts has those
/// and leaves out the rest: a fact is never cut.
pub(crate) fn leading(facts: &[String], fit: impl Fn(&[String]) -> bool) -> &[String] {
    let most = (1..=facts.len()).rev().find(|n| fit(&facts[..*n]));
    &facts[..most.unwrap_or(0)]
}

/// The [`leading`] ones that [`draw_facts`] has in `room` px.
pub(crate) fn drawn_facts<'f>(
    fonts: &Fonts,
    facts: &'f [String],
    style: Type,
    room: f64,
    k: f64,
) -> &'f [String] {
    leading(facts, |some| {
        facts_width(fonts, some, style, k) <= room + HAIR
    })
}

/// `facts` in one line from `at`, its left end and its middle, with a dot between each two: the
/// [`leading`] ones that `room` px hold.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_facts(
    canvas: &Canvas,
    fonts: &Fonts,
    facts: &[String],
    style: Type,
    ink: Color4f,
    at: (f64, f64),
    room: f64,
    k: f64,
) {
    let facts = drawn_facts(fonts, facts, style, room, k);
    let style = fonts.at(style, k);
    let (gap, dot) = (space::FACT_GAP * k, size::FACT_DOT * k);
    let base = at.1 + style.size() * HALF_CAP;
    let mut x = at.0;
    for (i, fact) in facts.iter().enumerate() {
        if i > 0 {
            let mark = Color4f {
                a: ink.a * DOT,
                ..ink
            };
            let mid = ((x + gap + dot / 2.0) as f32, at.1 as f32);
            canvas.draw_circle(mid, (dot / 2.0) as f32, &fill(mark));
            x += 2.0 * gap + dot;
        }
        style.draw(canvas, fact, x, base, ink);
        x += f64::from(style.measure(fact));
    }
}

/// How wide [`draw_facts`] draws `facts` with room for all of them, px.
pub(crate) fn facts_width(fonts: &Fonts, facts: &[String], style: Type, k: f64) -> f64 {
    let words = facts
        .iter()
        .map(|f| f64::from(fonts.at(style, k).measure(f)));
    let between = (2.0 * space::FACT_GAP + size::FACT_DOT) * k;
    words.sum::<f64>() + between * facts.len().saturating_sub(1) as f64
}

/// The line round a frame, just inside its edge: `top` strong along its top, and `rest` from `down` px
/// under that on.
fn line(canvas: &Canvas, ui: &Frame, rr: RRect, [top, rest]: [f32; 2], down: f32, k: f64) {
    let width = (HAIRLINE * k) as f32;
    let inside = rr.with_inset((width / 2.0, width / 2.0));
    if top == rest {
        canvas.draw_rrect(inside, &stroke(ui.fg(top), width));
        return;
    }
    let from = rr.rect().top;
    let mut paint = shaded_stroke(width);
    let ends = (Point::new(0.0, from), Point::new(0.0, from + down));
    paint.set_shader(ramp(ends, &[ui.fg(top), ui.fg(rest)], None));
    canvas.draw_rrect(inside, &paint);
}

/// A straight run of colours between two points, evenly or `at` these shares of the way.
pub(crate) fn ramp(
    ends: (Point, Point),
    colors: &[Color4f],
    at: Option<&[f32]>,
) -> Option<skia_safe::Shader> {
    gradient::shaders::linear_gradient(
        ends,
        &gradient::Gradient::new(
            gradient::Colors::new(colors, at, TileMode::Clamp, None),
            gradient::Interpolation::default(),
        ),
        None,
    )
}
