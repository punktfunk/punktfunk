//! The pill: one capsule with a lead, a label and a trail. Every capsule the console draws is
//! one: a button, a filter, the controller chip, a badge on a cover, the toast, the hint bar's
//! body, a pill over the stream. And the tag: a player's number on a square, dashed while its
//! player looks elsewhere, ringed where it lands; the dashed place for one; the keyboard's.
//!
//! A [`Pill`] is a value: a [`Size`], a [`Look`], a [`Lead`], a label and a [`Trail`]. It
//! measures its width ([`Pill::measure`]) and paints into a rectangle ([`Pill::paint`]). A pill
//! whose capsule moves apart from its label paints the two apart: [`Pill::capsule`],
//! [`Pill::content`].
//!
//! Every number is a constant here, of a size, a look, a lead or a trail; a caller names them.
//! A label alone is centred in its rectangle. With a lead or a trail it starts after the lead,
//! and a rectangle narrower than [`Pill::measure`] cuts it with an ellipsis.
//!
//! The kit gallery (`gallery.rs`, `kit-pills`) draws each size, look, lead and trail.

use crate::glyphs;
use crate::icons::{self, Icon};
use crate::theme::{
    corner, fill, panel, size, space, stroke, surface, CardState, Fonts, Frame, PanelStroke, Tone,
    Type, ERROR, FLOAT_RAISED, HAIRLINE, HALF_CAP, W,
};
use pf_client_core::menu_nav::PadBattery;
use skia_safe::{Canvas, Color4f, PathEffect, RRect, Rect};

use super::switch;

/// A pill's numbers in design units: its height, its text and its air.
#[derive(Clone, Copy)]
struct Metrics {
    h: f64,
    text: Type,
    /// Air on the label's side.
    air: f64,
    /// An icon's or a mark's box.
    mark: f64,
    /// Air on an icon's side: an icon never fills its box, so its side takes less.
    mark_air: f64,
    /// Between a lead or a trail and the label.
    gap: f64,
}

/// An action, and a pill of its caller's height.
const CONTROL: Metrics = Metrics {
    h: size::BUTTON_H,
    text: Type::CONTROL,
    air: 18.0,
    mark: 16.0,
    mark_air: 18.0,
    gap: space::MARK_GAP,
};
/// A page's first action, and what stands beside it.
const LARGE: Metrics = Metrics {
    h: size::BUTTON_LARGE_H,
    text: Type::ROW,
    air: 24.0,
    mark: 18.0,
    mark_air: 24.0,
    gap: space::MARK_GAP,
};
/// One of a row of choices.
const FILTER: Metrics = Metrics {
    h: size::PILL_H,
    text: Type::STRONG,
    air: 14.0,
    mark: 16.0,
    mark_air: 14.0,
    gap: space::MARK_GAP,
};
/// What the device has: a value it reports, in Medium. A pad's silhouette fills its box.
const CHIP: Metrics = Metrics {
    h: 24.0,
    text: Type {
        size: 12.0,
        weight: W::Medium,
    },
    air: 12.0,
    mark: 15.0,
    mark_air: 12.0,
    gap: space::MARK_GAP,
};
/// A word on a cover.
const BADGE: Metrics = Metrics {
    h: 19.0,
    text: Type::BADGE,
    air: 7.0,
    mark: 12.0,
    mark_air: 6.0,
    gap: 5.0,
};
/// A message on a float, at its caller's height.
const RAISED: Metrics = Metrics {
    h: size::TOAST_H,
    text: Type::STRONG,
    air: 18.0,
    mark: 18.0,
    mark_air: 14.0,
    gap: 10.0,
};
/// Over the stream: one line of Geist, 1.3 em high, in 14 by 8 of air. A pad's mark takes the
/// chip's box and air, so the stream's chip is the console's.
const VIDEO: Metrics = Metrics {
    h: 14.0 * 1.3 + 2.0 * 8.0,
    text: Type {
        size: 14.0,
        weight: W::Medium,
    },
    air: 14.0,
    mark: CHIP.mark,
    mark_air: CHIP.mark_air,
    gap: space::MARK_GAP,
};
/// How strong a pill's plate covers the stream's picture, and a panel's, which holds more words.
const VIDEO_PILL: f32 = 0.66;
const VIDEO_PANEL: f32 = 0.80;
/// How many a choice holds, after its label: its weight and its share of the label's ink.
const COUNT: W = W::Medium;
const COUNT_SHARE: f32 = 0.6;
const COUNT_GAP: f64 = 6.0;
/// A dot's side, a share of its label's size.
const DOT: f64 = 0.55;
/// The chevron's box, design units.
const CHEVRON: f64 = 14.0;
/// The battery's width, design units: its cell and nub.
const BATTERY: f64 = 22.0;
/// A switch keeps this much air on its side and before it, and its label this much on the
/// other side, design units. The label's 20 is not a control's 18: no rule sets it.
const SWITCH_AIR: f64 = 18.0;
const SWITCH_GAP: f64 = 18.0;
const SWITCH_LABEL_AIR: f64 = 20.0;
/// A face fills its box: the pill's height less this much air above and below, design units.
const FACE_INSET: f64 = 8.0;

/// A tag's side, design units: in a line of text, on the map and on a stream, on a card.
pub const TAG_IN_TEXT: f64 = 16.0;
pub const TAG_ON_STREAM: f64 = 20.0;
pub const TAG_ON_CARD: f64 = 26.0;
/// A tag's corner and its number's size, shares of its side.
const TAG_CORNER: f64 = 0.28;
const TAG_TYPE: Type = Type {
    size: 0.6,
    weight: W::Bold,
};
/// The keyboard tag's mark, a share of the tag's side.
const KEYBOARD_MARK: f64 = 0.68;
/// Between two tags, design units.
const TAG_GAP: f64 = 4.0;
/// A dashed tag's dash and gap, design units: three dashes to a side.
const TAG_DASH: [f64; 2] = [3.0, 2.0];
/// A landing tag's ring: its air round the tag and its line, design units.
const TAG_RING_GAP: f64 = 2.0;
const TAG_RING: f64 = 1.5;
/// A low battery's dot and the ring of ground round it, shares of the tag's side.
const LOW_DOT: f64 = 0.4;
const LOW_RING: f64 = 0.075;

/// How tall a pill is, and so its text and its air.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Size {
    /// 38: an action.
    Control,
    /// 46: a page's first action, and what stands beside it.
    Large,
    /// 34: one of a row of choices. Its text is second rank.
    Filter,
    /// 24: what the device has, in the title band. Its text is second rank.
    Chip,
    /// 19: a word on a cover. It draws no outline over the art.
    Badge,
    /// A height of its caller's own, design units, with a control's text and air: the toast,
    /// the Remember pill, the hint bar.
    Own(f64),
}

impl Size {
    /// The height, design units. Over video the stream's height stands instead.
    pub const fn h(self) -> f64 {
        match self {
            Size::Control => CONTROL.h,
            Size::Large => LARGE.h,
            Size::Filter => FILTER.h,
            Size::Chip => CHIP.h,
            Size::Badge => BADGE.h,
            Size::Own(h) => h,
        }
    }
}

/// What a pill is made of: what lies under it, its outline and its text's ink.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Look {
    /// In the flow: the rest surface ([`surface::rest`]).
    Quiet,
    /// The one main action of a page: filled with ink ([`surface::first_action`]).
    First,
    /// The chosen one of a row of choices: filled with ink, without a shadow.
    Chosen,
    /// On a cover or on a game's art ([`surface::on_picture`]), with light ink on any palette.
    Picture,
    /// Over the flow, staying put: the float outline, nothing under it.
    Float,
    /// A message that arrives and leaves ([`surface::toast`]).
    Raised,
    /// A colour of the caller's under the float outline, with black or white on it.
    Fill(Color4f),
    /// Over the stream's picture ([`surface::tag`]), with light ink on any palette. One set of
    /// text, air and height over video, whatever the size.
    Video,
}

/// What leads the label.
#[derive(Clone, Copy, Default)]
pub enum Lead<'a> {
    #[default]
    None,
    /// A Lucide mark in the label's ink. With no label it is the whole pill, which is round.
    Icon(Icon),
    /// A small mark.
    Mark(Mark<'a>),
    /// A round face, painted by its caller at its centre and radius, px.
    Face(&'a dyn Fn(&Canvas, f64, f64, f64)),
    /// A player's number.
    Tag(Tag),
    /// The spinner, at this many seconds.
    Spinner(f64),
}

/// A small mark that leads a label.
#[derive(Clone, Copy)]
pub enum Mark<'a> {
    /// A device's silhouette in the label's ink ([`glyphs::pad_mark`]).
    Pad(Icon),
    /// A dot of this colour. It fills its box, so its side takes the label's air.
    Dot(Color4f),
    /// A mark painted by its caller, centred on the point it is given, px.
    Paint(&'a dyn Fn(&Canvas, f64, f64)),
}

/// What trails the label.
#[derive(Clone, Copy, Default)]
pub enum Trail<'a> {
    #[default]
    None,
    /// A chevron down: the pill opens a choice.
    Chevron,
    /// A pad's charge ([`glyphs::battery_pip`]).
    Battery(PadBattery),
    /// A switch, its knob at this place, 0 off to 1 on.
    Switch(f64),
    /// Player numbers, one tag each.
    Tags(&'a [Tag]),
    /// How many the choice holds.
    Count(&'a str),
}

/// A player's number and the player's colour, and whether its controller's battery is low.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tag {
    pub number: u8,
    pub colour: Color4f,
    /// A red dot on the tag's corner.
    pub low: bool,
    /// Its controller dropped out of a game and the number waits: the tag keeps a held
    /// card's share of its ink.
    pub held: bool,
}

impl Tag {
    /// Player `number` in the colour the player rules give it.
    pub fn player(number: u8) -> Tag {
        let [r, g, b] = pf_client_core::players::colour(number).map(|v| f32::from(v) / 255.0);
        Tag {
            number,
            colour: Color4f { r, g, b, a: 1.0 },
            low: false,
            held: false,
        }
    }
}

/// One capsule. Build it with [`Pill::new`] and the methods after it.
#[derive(Clone, Copy)]
pub struct Pill<'a> {
    pub size: Size,
    pub look: Look,
    pub label: &'a str,
    pub lead: Lead<'a>,
    pub trail: Trail<'a>,
    /// The label's ink where the caller's state picks it, not the look: a filter at rest,
    /// focused or chosen. `None` takes the look's.
    pub ink: Option<Color4f>,
}

impl<'a> Pill<'a> {
    pub fn new(size: Size, look: Look, label: &'a str) -> Pill<'a> {
        Pill {
            size,
            look,
            label,
            lead: Lead::None,
            trail: Trail::None,
            ink: None,
        }
    }

    pub fn lead(self, lead: Lead<'a>) -> Pill<'a> {
        Pill { lead, ..self }
    }

    pub fn trail(self, trail: Trail<'a>) -> Pill<'a> {
        Pill { trail, ..self }
    }

    pub fn ink(self, ink: Color4f) -> Pill<'a> {
        Pill {
            ink: Some(ink),
            ..self
        }
    }

    /// The size's numbers; a raised look speaks as a message, and over video one set stands.
    fn metrics(&self) -> Metrics {
        let sized = match self.size {
            Size::Control => CONTROL,
            Size::Large => LARGE,
            Size::Filter => FILTER,
            Size::Chip => CHIP,
            Size::Badge => BADGE,
            Size::Own(h) => Metrics { h, ..CONTROL },
        };
        match self.look {
            Look::Raised => Metrics {
                h: sized.h,
                ..RAISED
            },
            Look::Video => VIDEO,
            _ => sized,
        }
    }

    /// The pill's height, px.
    pub fn height(&self, k: f64) -> f64 {
        self.metrics().h * k
    }

    /// The pill's width, px: its lead, label and trail with their air. A pill with no label
    /// is its lead and its trail with one gap between them, and round with no trail.
    pub fn measure(&self, fonts: &Fonts, k: f64) -> f64 {
        let (m, bare) = (self.metrics(), self.label.is_empty());
        let trail = self.trail_box(&m, fonts, k);
        if bare && trail.is_none() {
            return m.h * k;
        }
        let text = f64::from(fonts.at(m.text, k).measure(self.label));
        let lead = self
            .lead_box(&m)
            .map_or(self.label_air(&m), |(air, side, gap)| air + side + gap);
        let trail = trail.map_or(m.air, |(gap, side, air)| {
            side + air + if bare { 0.0 } else { gap }
        });
        text + (lead + trail) * k
    }

    /// The capsule and what it holds, in `r`, px.
    pub fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, r: Rect, k: f64) {
        self.capsule(canvas, ui, r, k);
        self.content(canvas, ui, fonts, r, k);
    }

    /// The capsule alone: what lies under it and its outline.
    pub fn capsule(&self, canvas: &Canvas, ui: &Frame, r: Rect, k: f64) {
        let corner = self.corner(r, k);
        let plate = f64::from(corner);
        let (under, line) = match self.look {
            Look::Quiet => return surface::rest(canvas, ui, r, plate, k),
            Look::First => return surface::first_action(canvas, ui, r, plate, k),
            Look::Chosen => {
                let c = corner * k as f32;
                canvas.draw_rrect(RRect::new_rect_xy(r, c, c), &fill(ui.ink(Tone::FULL)));
                return;
            }
            Look::Picture => return surface::on_picture(canvas, ui, r, plate, k),
            Look::Raised => return surface::toast(canvas, ui, r, plate, k),
            Look::Video => return surface::tag(canvas, ui, r, plate, VIDEO_PILL, k),
            Look::Fill(under) if self.size == Size::Badge => {
                let c = corner * k as f32;
                canvas.draw_rrect(RRect::new_rect_xy(r, c, c), &fill(under));
                return;
            }
            Look::Fill(under) => (Some(under), PanelStroke::FLOAT),
            Look::Float => (None, PanelStroke::FLOAT),
        };
        panel(canvas, ui, r, corner, under, line, k as f32);
    }

    /// The lead, the label and the trail, without the capsule.
    pub fn content(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, r: Rect, k: f64) {
        let on_picture = matches!(self.look, Look::Picture | Look::Video);
        let light = ui.on_dark().filter(|_| on_picture);
        let ui = light.as_ref().unwrap_or(ui);
        let m = self.metrics();
        let ink = self.ink.unwrap_or_else(|| self.look_ink(ui));
        let cy = f64::from(r.center_y());
        let (lead, trail) = (self.lead_box(&m), self.trail_box(&m, fonts, k));
        if self.label.is_empty() && trail.is_none() {
            if let Some((_, side, _)) = lead {
                let at = f64::from(r.center_x()) - side * k / 2.0;
                self.paint_lead(canvas, ui, fonts, (at, cy), side * k, k, ink);
            }
            return;
        }
        let text = fonts.at(m.text, k);
        let tw = f64::from(text.measure(self.label));
        let (left, right) = (f64::from(r.left), f64::from(r.right));
        if lead.is_none() && trail.is_none() && tw <= right - left - 2.0 * m.air * k + 0.5 {
            let cx = f64::from(r.center_x());
            text.mid_centered(canvas, self.label, cx, cy, ink);
            return;
        }
        let x = match lead {
            Some((air, side, gap)) => {
                let at = left + air * k;
                self.paint_lead(canvas, ui, fonts, (at, cy), side * k, k, ink);
                at + (side + gap) * k
            }
            None => left + self.label_air(&m) * k,
        };
        let end = match trail {
            Some((gap, side, air)) => {
                let at = right - (air + side) * k;
                self.paint_trail(canvas, ui, fonts, (at, cy), side * k, k, ink);
                at - gap * k
            }
            None => right - m.air * k,
        };
        if self.label.is_empty() {
            return;
        }
        let room = end - x;
        if tw <= room + 0.5 {
            text.mid(canvas, self.label, x, cy, ink);
        } else {
            let baseline = cy + text.size() * HALF_CAP;
            text.draw_clipped(canvas, self.label, x, baseline, ink, room);
        }
    }

    fn look_ink(&self, ui: &Frame) -> Color4f {
        match (self.look, self.size) {
            (Look::Fill(c), _) => ui.on(c),
            (Look::First | Look::Chosen, _) => surface::on_ink(ui),
            (Look::Raised, _) => ui.ink(Tone::FULL),
            (Look::Video, _) => ui.ink(Tone::TEXT),
            (_, Size::Chip | Size::Filter) => ui.ink(Tone::SECOND),
            _ => ui.ink(Tone::TEXT),
        }
    }

    /// The capsule's corner, design units: half its height, or with a tag the tag's corner
    /// grown by the air round the tag, so the two curves share a centre.
    fn corner(&self, r: Rect, k: f64) -> f32 {
        self.corner_at(f64::from(r.height()) / k)
    }

    /// [`Pill::corner`] in a rectangle `h` design units high.
    pub(crate) fn corner_at(&self, h: f64) -> f32 {
        if self.tagged() {
            let side = tag_side(h);
            return corner::nest(TAG_CORNER * side, (h - side) / 2.0) as f32;
        }
        (h / 2.0) as f32
    }

    fn tagged(&self) -> bool {
        matches!(self.lead, Lead::Tag(_)) || matches!(self.trail, Trail::Tags([_, ..]))
    }

    /// The air before a label that nothing leads, design units.
    fn label_air(&self, m: &Metrics) -> f64 {
        match self.trail {
            Trail::Switch(_) => SWITCH_LABEL_AIR,
            _ => m.air,
        }
    }

    /// The lead's air on its side, its box and the gap before the label, design units.
    fn lead_box(&self, m: &Metrics) -> Option<(f64, f64, f64)> {
        Some(match self.lead {
            Lead::None => return None,
            Lead::Icon(_) | Lead::Spinner(_) | Lead::Mark(Mark::Pad(_) | Mark::Paint(_)) => {
                (m.mark_air, m.mark, m.gap)
            }
            Lead::Mark(Mark::Dot(_)) => (m.air, m.text.size * DOT, m.gap),
            Lead::Face(_) => (m.air, m.h - 2.0 * FACE_INSET, m.gap),
            Lead::Tag(_) => {
                let side = tag_side(m.h);
                ((m.h - side) / 2.0, side, m.gap)
            }
        })
    }

    /// The gap after the label, the trail's box and the air on its side, design units.
    fn trail_box(&self, m: &Metrics, fonts: &Fonts, k: f64) -> Option<(f64, f64, f64)> {
        Some(match self.trail {
            Trail::None => return None,
            Trail::Tags([]) => return None,
            Trail::Chevron => (m.gap, CHEVRON, m.air),
            Trail::Battery(_) => (m.gap, BATTERY, m.air),
            Trail::Switch(_) => (SWITCH_GAP, size::SWITCH_W, SWITCH_AIR),
            Trail::Count(n) => {
                let words = fonts.at(counted(m), k);
                (COUNT_GAP, f64::from(words.measure(n)) / k, m.air)
            }
            Trail::Tags(tags) => {
                let side = tag_side(m.h);
                let n = tags.len() as f64;
                (m.gap, n * side + (n - 1.0) * TAG_GAP, (m.h - side) / 2.0)
            }
        })
    }

    /// The lead in a box of `side` px whose left edge is `x`, centred on `cy`.
    #[allow(clippy::too_many_arguments)]
    fn paint_lead(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        (x, cy): (f64, f64),
        side: f64,
        k: f64,
        ink: Color4f,
    ) {
        let cx = x + side / 2.0;
        match self.lead {
            Lead::None => {}
            Lead::Icon(icon) => icons::draw_icon(
                canvas,
                icon,
                cx as f32,
                cy as f32,
                side as f32,
                k as f32,
                ink,
            ),
            Lead::Mark(Mark::Pad(icon)) => glyphs::pad_mark(canvas, icon, x, cy, side, k, ink),
            Lead::Mark(Mark::Dot(c)) => {
                canvas.draw_circle((cx as f32, cy as f32), (side / 2.0) as f32, &fill(c));
            }
            Lead::Mark(Mark::Paint(f)) => f(canvas, cx, cy),
            Lead::Face(f) => f(canvas, cx, cy, side / 2.0),
            Lead::Tag(t) => tag(canvas, ui, fonts, t, square(x, cy, side)),
            Lead::Spinner(t) => surface::spinner_in(canvas, ink, (cx, cy), side / 2.0, t),
        }
    }

    /// The trail in a box of `side` px whose left edge is `x`, centred on `cy`. `ink` is the
    /// label's.
    #[allow(clippy::too_many_arguments)]
    fn paint_trail(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        (x, cy): (f64, f64),
        side: f64,
        k: f64,
        ink: Color4f,
    ) {
        match self.trail {
            Trail::None => {}
            Trail::Chevron => {
                let ink = self.ink.unwrap_or(ui.ink(Tone::SECOND));
                let (cx, chevron) = ((x + side / 2.0) as f32, icons::CHEVRON_DOWN);
                icons::draw_icon(canvas, chevron, cx, cy as f32, side as f32, k as f32, ink);
            }
            Trail::Battery(b) => glyphs::battery_pip(canvas, ui, x, cy, side, k, b),
            Trail::Switch(glide) => switch(canvas, ui, (x + side, cy), glide, true, k),
            Trail::Count(n) => {
                let ink = Color4f {
                    a: ink.a * COUNT_SHARE,
                    ..ink
                };
                fonts
                    .at(counted(&self.metrics()), k)
                    .mid(canvas, n, x, cy, ink);
            }
            Trail::Tags(tags) => {
                let one = tag_side(self.metrics().h) * k;
                for (i, t) in tags.iter().enumerate() {
                    let at = x + i as f64 * (one + TAG_GAP * k);
                    tag(canvas, ui, fonts, *t, square(at, cy, one));
                }
            }
        }
    }
}

/// The style of a count beside a label of this size.
fn counted(m: &Metrics) -> Type {
    Type {
        weight: COUNT,
        ..m.text
    }
}

/// What lies under a panel over the stream's picture, its corner `c` px. It touches no pixel past
/// its rectangle.
pub(crate) fn video_plate(canvas: &Canvas, ui: &Frame, r: Rect, c: f32, k: f64) {
    surface::tag(canvas, ui, r, f64::from(c) / k, VIDEO_PANEL, k);
}

/// The tag a pill `h` design units high holds: a line's in a short pill, a stream's in a tall.
fn tag_side(h: f64) -> f64 {
    if h < 30.0 {
        TAG_IN_TEXT
    } else {
        TAG_ON_STREAM
    }
}

fn square(x: f64, cy: f64, side: f64) -> Rect {
    Rect::from_xywh(x as f32, (cy - side / 2.0) as f32, side as f32, side as f32)
}

/// A fixed colour at the frame's opacity, as the frame's own colours are.
fn faded(c: Color4f, ui: &Frame) -> Color4f {
    Color4f {
        a: c.a * ui.opacity,
        ..c
    }
}

/// A player's number on a square of the player's colour, `r` the square, px: its corner 0.28
/// of its side, the number Bold at 0.6 of it in black or white ([`Frame::on`]). A dimmed frame
/// dims the square too, and a held tag dims as a held card does. A low battery puts a red dot on
/// the top right corner.
pub fn tag(canvas: &Canvas, ui: &Frame, fonts: &Fonts, t: Tag, r: Rect) {
    let held;
    let ui = if t.held {
        held = ui.dim(CardState::Held.share(false));
        &held
    } else {
        ui
    };
    let side = f64::from(r.width());
    let c = (TAG_CORNER * side) as f32;
    canvas.draw_rrect(RRect::new_rect_xy(r, c, c), &fill(faded(t.colour, ui)));
    #[cfg(test)]
    crate::theme::shapes::drawn(canvas, r, c);
    number(canvas, fonts, t.number, r, ui.on(t.colour));
    if t.low {
        let (dot, at) = ((LOW_DOT * side) as f32, (r.right, r.top));
        canvas.draw_circle(
            at,
            dot / 2.0 + (LOW_RING * side) as f32,
            &fill(ui.shade(1.0)),
        );
        canvas.draw_circle(at, dot / 2.0, &fill(faded(ERROR, ui)));
    }
}

/// Where a player stands while looking elsewhere: the tag's square dashed in the player's
/// colour, the number in it in that colour, nothing filled.
pub fn dashed_tag(canvas: &Canvas, ui: &Frame, fonts: &Fonts, t: Tag, r: Rect, k: f64) {
    let side = f64::from(r.width());
    let c = (TAG_CORNER * side) as f32;
    let colour = faded(t.colour, ui);
    let mut edge = stroke(colour, (HAIRLINE * k) as f32);
    let dash = TAG_DASH.map(|d| (d * k) as f32);
    edge.set_path_effect(PathEffect::dash(&dash, 0.0));
    let inner = (HAIRLINE * k / 2.0) as f32;
    canvas.draw_rrect(
        RRect::new_rect_xy(r.with_inset((inner, inner)), c, c),
        &edge,
    );
    number(canvas, fonts, t.number, r, colour);
}

/// The ring round the tag in `r` of a player landing where the focus stands, in the focus's
/// ink.
pub fn tag_ring(canvas: &Canvas, ui: &Frame, r: Rect, k: f64) {
    let gap = (TAG_RING_GAP * k) as f32;
    let ring = r.with_outset((gap, gap));
    let c = (TAG_CORNER * f64::from(r.width())) as f32 + gap;
    let line = stroke(ui.ink(Tone::FULL), (TAG_RING * k) as f32);
    canvas.draw_rrect(RRect::new_rect_xy(ring, c, c), &line);
}

/// The place a number takes once its controller is in use: the tag's square, dashed and empty.
pub fn open_tag(canvas: &Canvas, ui: &Frame, r: Rect, k: f64) {
    let corner = TAG_CORNER * f64::from(r.width()) / k;
    panel(
        canvas,
        ui,
        r,
        corner as f32,
        None,
        PanelStroke::EdgeDashed,
        k as f32,
    );
}

/// The keyboard's place where tags stand: the tag's square on a float's wash and outline, with
/// the keyboard's mark. The keyboard, the mouse, touch and a remote are one such tag.
pub fn keyboard_tag(canvas: &Canvas, ui: &Frame, r: Rect, k: f64) {
    let side = f64::from(r.width());
    let corner = TAG_CORNER * side / k;
    let wash = Some(ui.shade(FLOAT_RAISED));
    panel(
        canvas,
        ui,
        r,
        corner as f32,
        wash,
        PanelStroke::FLOAT,
        k as f32,
    );
    let (cx, cy) = (r.center_x(), r.center_y());
    let mark = (side * KEYBOARD_MARK) as f32;
    let ink = ui.ink(Tone::TEXT);
    icons::draw_icon(canvas, icons::KEYBOARD, cx, cy, mark, k as f32, ink);
}

/// A tag's number `n`, centred in its square `r`, px, Bold at 0.6 of its side.
fn number(canvas: &Canvas, fonts: &Fonts, n: u8, r: Rect, ink: Color4f) {
    let size = TAG_TYPE.size * f64::from(r.width());
    let mut buf = [0u8; 3];
    let (cx, cy) = (f64::from(r.center_x()), f64::from(r.center_y()));
    (fonts.at(Type { size, ..TAG_TYPE }, 1.0)).mid_centered(
        canvas,
        digits(n, &mut buf),
        cx,
        cy,
        ink,
    );
}

/// `n` in decimal, written into `buf`: a tag's number with no allocation.
fn digits(mut n: u8, buf: &mut [u8; 3]) -> &str {
    let mut at = buf.len();
    loop {
        at -= 1;
        buf[at] = b'0' + n % 10;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    std::str::from_utf8(&buf[at..]).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A number is written whole, with no leading zero.
    #[test]
    fn a_tag_writes_its_number() {
        let mut buf = [0u8; 3];
        assert_eq!(digits(0, &mut buf), "0");
        assert_eq!(digits(4, &mut buf), "4");
        assert_eq!(digits(255, &mut buf), "255");
    }

    /// A pill is as wide as its parts: the button's label with a control's air on each side,
    /// a lead's box in place of one side's air, and a label alone round when it is empty.
    #[test]
    fn a_pill_measures_its_parts() {
        let fonts = crate::theme::build_fonts().unwrap();
        let label = "Customize";
        let text = f64::from(fonts.at(Type::CONTROL, 2.0).measure(label));
        let button = Pill::new(Size::Control, Look::Quiet, label);
        assert!((button.measure(&fonts, 2.0) - (text + 2.0 * 36.0)).abs() < 1e-9);
        let chevron = button.trail(Trail::Chevron);
        let with = text + 2.0 * (18.0 + 8.0 + CHEVRON + 18.0);
        assert!((chevron.measure(&fonts, 2.0) - with).abs() < 1e-9);
        let search = Pill::new(Size::Filter, Look::Quiet, "")
            .lead(Lead::Icon(Icon(pf_client_core::lucide::SEARCH)));
        assert_eq!(search.measure(&fonts, 1.5), search.height(1.5));
        let chip = Pill::new(Size::Chip, Look::Float, "")
            .lead(Lead::Mark(Mark::Pad(icons::PAD_DUALSENSE)))
            .trail(Trail::Battery(PadBattery {
                percent: 60,
                charging: false,
            }));
        let parts = 2.0 * (12.0 + 15.0 + 8.0 + BATTERY + 12.0);
        assert!((chip.measure(&fonts, 2.0) - parts).abs() < 1e-9);
    }

    /// A pill that holds a tag is a rounded rectangle whose corner follows the tag's.
    #[test]
    fn a_tag_sets_the_corner() {
        let tags = [Tag::player(1)];
        let chip = Pill::new(Size::Chip, Look::Float, "Pad").trail(Trail::Tags(&tags));
        let r = Rect::from_xywh(0.0, 0.0, 120.0, 24.0);
        assert!((chip.corner(r, 1.0) - 8.48).abs() < 1e-4);
        let bare = Pill::new(Size::Chip, Look::Float, "Pad");
        assert_eq!(bare.corner(r, 1.0), 12.0);
    }
}
