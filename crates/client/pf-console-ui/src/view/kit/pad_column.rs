//! A column of a page about controllers: a controller, the place of one, or where one is added.
//!
//! The head is washed in the player's colour, with the player's tag in the corner and the battery across
//! from it. The drawing stands in the middle of the room that the children leave. They stand at the foot,
//! [`space::LIST_INSET`] in as the rows of a card do, and without a drawing they have the whole column.
//!
//! The column fills what it stands in, as a column of a [`ColumnsPage`](super::ColumnsPage) does. What
//! else stands in one: [`PadName`] over the rows of a controller, [`ColumnSays`] in the middle of a
//! column without one, [`ColumnWaits`] at the head of one that waits, [`ColumnNotes`] between them,
//! [`PadRow`] for a controller that can be added, and [`SideHead`] over the columns of one side of a
//! split window.

use super::rows::{fitted, mark, ROW_PAD};
use super::statement::Words;
use super::PadArt;
use crate::anim::springs;
use crate::glyphs::battery_pip;
use crate::icons::Icon;
use crate::render::{Look, Painted, Painter};
use crate::theme::{
    corner, fill, shaded, shaded_stroke, size, space, spinner, surface, wash as fills, CardState,
    Fonts, Frame, PanelStroke, Styled, Tone, Type, ERROR,
};
use crate::view::prelude::*;
use crate::widgets::avatar::draw_face;
use crate::widgets::{open_tag, tag, Tag};
use pf_client_core::menu_nav::PadBattery;
use punktfunk_core::config::GamepadPref;
use skia_safe::{gradient, Canvas, Color4f, Matrix, Point, RRect, Rect, TileMode};

/// The side of the tag, how far it stands in, and how wide the battery is, design units.
const TAG: f64 = 34.0;
const TAG_AIR: f64 = 18.0;
const BATTERY: f64 = 22.0;
/// How far down the wash goes, and how wide it is to each side, a share of the column.
const WASH_H: f64 = 330.0;
const WASH_W: f64 = 0.95;
/// Its strength at the head, on the way and at its end, and where each of those is.
const WASH: [f32; 3] = [0.34, 0.10, 0.0];
const WASH_AT: [f32; 3] = [0.0, 0.55, 1.0];
/// The share of it that a column keeps which is not in use.
const WASH_QUIET: f32 = 0.35;
/// The line of the current column: a share of the foreground, and how wide it is.
const CURRENT: f32 = 0.24;
const CURRENT_LINE: f64 = 1.2;
/// The widest the drawing is.
const ART_W: f64 = 240.0;

#[component]
pub(crate) fn PadColumn(
    /// Whose column it is.
    player: Option<Tag>,
    /// No player has it yet and the next press gives it a number: the tag's place is dashed.
    #[props(default)]
    open: bool,
    battery: Option<PadBattery>,
    art: Option<GamepadPref>,
    #[props(default = CardState::Live)] state: CardState,
    /// What has focus is in it: a bright line inside its edge.
    #[props(default)]
    current: bool,
    children: Element,
) -> Element {
    let quiet = !matches!(state, CardState::Live | CardState::Acting(_));
    let player = player.map(|t| Tag {
        held: t.held || quiet,
        ..t
    });
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            padding: space::LIST_INSET,
            ground: true,
            // Another column with more rows moves the name and the rows of this one.
            moves_children: true,
            paint {
                pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
                number: To(f64::from(u8::from(current)), springs::FOCUS.kc()),
                painter: Painted::new(Ground { player, open, battery, state, quiet }),
            }
            if art.is_some() {
                PadArt { pref: art, width: ART_W, grow: true, off: quiet }
            }
            {children}
        }
    }
}

/// The column itself with what stands in the corners of its head. Its number is how far it is the
/// current one.
#[derive(PartialEq)]
struct Ground {
    player: Option<Tag>,
    open: bool,
    battery: Option<PadBattery>,
    state: CardState,
    quiet: bool,
}

impl Painter for Ground {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (round, kf) = (corner::CARD as f32, k as f32);
        let stands =
            |state| _ = surface::card(canvas, ui, rect, round, PanelStroke::Edge, state, kf);
        match self.state {
            CardState::Offered => stands(CardState::Offered),
            _ => surface::rest(canvas, ui, rect, corner::CARD, k),
        }
        if let Some(player) = self.player {
            let share = if self.quiet { WASH_QUIET } else { 1.0 };
            wash(canvas, rect, player.colour, share * ui.opacity, k);
        }
        if let CardState::Acting(_) = self.state {
            stands(self.state);
        }
        let current = look.number.unwrap_or(0.0) as f32;
        if current > 0.01 {
            let w = ((CURRENT_LINE * k) as f32).max(1.0);
            let mut line = shaded_stroke(w);
            line.set_color4f(ui.fg(CURRENT * current), None);
            let c = round * kf - w / 2.0;
            canvas.draw_rrect(
                RRect::new_rect_xy(rect.with_inset((w / 2.0, w / 2.0)), c, c),
                &line,
            );
        }
        let (side, air) = ((TAG * k) as f32, (TAG_AIR * k) as f32);
        let square = Rect::from_xywh(rect.left + air, rect.top + air, side, side);
        match self.player {
            Some(player) => tag(canvas, ui, fonts, player, square),
            None if self.open => open_tag(canvas, ui, square, k),
            None => {}
        }
        if let Some(battery) = self.battery {
            let x = f64::from(rect.right - air) - BATTERY * k;
            let cy = square.center_y().into();
            battery_pip(canvas, ui, x, cy, BATTERY * k, k, battery);
        }
    }
}

/// `colour` over the head of the column in `rect`, `share` of its strength: an ellipse around the
/// middle of the top.
fn wash(canvas: &Canvas, rect: Rect, colour: Color4f, share: f32, k: f64) {
    let shades = WASH.map(|a| Color4f {
        a: a * share,
        ..colour
    });
    let wide = WASH_W as f32 * rect.width();
    let mut to = Matrix::scale((wide, (WASH_H * k) as f32));
    to.post_translate((rect.center_x(), rect.top));
    let mut paint = shaded();
    paint.set_shader(gradient::shaders::radial_gradient(
        (Point::new(0.0, 0.0), 1.0),
        &gradient::Gradient::new(
            gradient::Colors::new(&shades, Some(&WASH_AT), TileMode::Clamp, None),
            gradient::Interpolation::default(),
        ),
        Some(&to),
    ));
    let c = (corner::CARD * k) as f32;
    canvas.draw_rrect(RRect::new_rect_xy(rect, c, c), &paint);
}

/// The height of a controller's name with the line under it and of a name alone, and the middle of the
/// name and of the line from the top, design units. Then from one line to the next, where a part of it
/// has no room beside the others.
const NAME_H: f64 = 64.0;
const ALONE_H: f64 = 40.0;
const NAME_DOWN: f64 = 14.0;
const LINE_DOWN: f64 = 40.0;
const LINE_H: f64 = 18.0;
/// Between two parts of a line.
const DOT: &str = " \u{b7} ";

/// A controller's name over the line that says how it stands. Each part of the `line` says whether it
/// warns. A name too long for the column is smaller, and a part that has no room starts a line of its own.
/// It is as high as the highest of the names with the lines `beside` it, so that the rows under all of
/// them start at one height.
///
/// With an `id` it is a focus target: of a controller that nothing can be done with, so that focus still
/// reaches its column. OK is refused there by `onpick`.
#[component]
pub(crate) fn PadName(
    name: String,
    #[props(default)] line: Vec<(String, bool)>,
    #[props(default)] beside: Vec<Vec<(String, bool)>>,
    /// In the middle of its width.
    #[props(default)]
    middle: bool,
    id: Option<String>,
    onfocus: Option<EventHandler<()>>,
    onpick: Option<EventHandler<()>>,
) -> Element {
    let label = id.as_ref().map(|_| name.clone());
    rsx! {
        paint {
            focusable: id.as_ref().map(|_| corner::BLOCK),
            id,
            label,
            fill: true,
            flush: true,
            painter: Painted::new(Named { name, line, beside, middle }),
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
            onactivate: move |_| onpick.iter().for_each(|f| f.call(())),
        }
    }
}

#[derive(PartialEq)]
struct Named {
    name: String,
    line: Vec<(String, bool)>,
    beside: Vec<Vec<(String, bool)>>,
    middle: bool,
}

/// Where each part of a `line` starts in `room` px, with the dot before it, and on which line.
fn parts(line: &[(String, bool)], words: &Styled, room: f64) -> Vec<(f64, usize)> {
    let (mut x, mut on) = (0.0, 0);
    let dot = f64::from(words.measure(DOT));
    let mut at = Vec::new();
    for (i, (said, _)) in line.iter().enumerate() {
        let wide = f64::from(words.measure(said));
        if i > 0 && x + dot + wide > room {
            (x, on) = (0.0, on + 1);
        } else if i > 0 {
            x += dot;
        }
        at.push((x, on));
        x += wide;
    }
    at
}

impl Painter for Named {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let wide = width.unwrap_or(0.0);
        let room = (f64::from(wide) - 2.0 * ROW_PAD) * k;
        let words = fonts.at(Type::CAPTION, k);
        // The line that the last part of each stands on. A name alone has none.
        let last = |line| Some(parts(line, &words, room).last()?.1);
        let all = self.beside.iter().chain([&self.line]);
        let h = match all.filter_map(|line| last(line)).max() {
            Some(more) => NAME_H + more as f64 * LINE_H,
            None => ALONE_H,
        };
        (wide, h as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let top = f64::from(rect.top);
        let x = f64::from(rect.left) + ROW_PAD * k;
        let end = f64::from(rect.right) - ROW_PAD * k;
        let line = fonts.at(Type::CAPTION, k);
        // A name needs less air at its end than the value of a row.
        let room = end - x + ROW_PAD / 2.0 * k;
        let fits = |s: &Type| f64::from(fonts.at(*s, k).measure(&self.name)) <= room;
        let larger = [Type::NAME, Type::TILE].into_iter().find(fits);
        let style = larger.unwrap_or(Type::ROW);
        let words = fonts.at(style, k);
        let wide = f64::from(words.measure(&self.name)).min(room);
        let at = if self.middle {
            (x + end - wide) / 2.0
        } else {
            x
        };
        fitted(
            canvas,
            &words,
            &self.name,
            at,
            top + NAME_DOWN * k,
            ui.ink(Tone::FULL),
            wide,
        );
        let quiet = ui.ink(Tone::THIRD);
        let parts = parts(&self.line, &line, end - x);
        for ((said, warns), (at, on)) in self.line.iter().zip(parts) {
            let cy = top + (LINE_DOWN + on as f64 * LINE_H) * k;
            if at > 0.0 {
                let dot = x + at - f64::from(line.measure(DOT));
                line.mid(canvas, DOT, dot, cy, quiet);
            }
            let ink = if *warns { ERROR } else { quiet };
            fitted(canvas, &line, said, x + at, cy, ink, end - x - at);
        }
    }
}

/// The square of a mark in a column, its icon, and its corner, design units.
const MARK: f64 = 56.0;
const MARK_ICON: f64 = 24.0;
/// Under the mark, and between a name and its line: with a mark, and without one.
const MARK_FOOT: f64 = 16.0;
const SAID_GAP: [f64; 2] = [6.0, 10.0];

/// What a column says that has no controller: a name and a line, in the middle of its width. With an
/// `icon` it offers something, and stands in a dashed square. Without one it is a player's place, which
/// is weak while it `comes` after another.
#[component]
pub(crate) fn ColumnSays(
    icon: Option<Icon>,
    name: String,
    line: Option<String>,
    #[props(default)] comes: bool,
) -> Element {
    let (style, tone, gap) = match icon.is_some() {
        true => (Type::NAME, Tone::FULL, SAID_GAP[0]),
        false => (
            Type::TITLE,
            if comes { Tone::THIRD } else { Tone::FULL },
            SAID_GAP[1],
        ),
    };
    let (under, quiet) = match icon.is_some() {
        true => (Type::CAPTION, Tone::THIRD),
        false => (Type::BODY, Tone::SECOND),
    };
    rsx! {
        column { fill: true, center: true,
            if let Some(icon) = icon {
                paint { fill: true, height: MARK, painter: Painted::new(Offers(icon)) }
                column { height: MARK_FOOT }
            }
            row { fill: true, Words { words: name, style, tone, middle: true } }
            if let Some(line) = line {
                column { height: gap }
                row { fill: true, Words { words: line, style: under, tone: quiet, middle: true } }
            }
        }
    }
}

/// An icon in a dashed square, in the middle of its width. As wide as the column it moves with that
/// smoothly.
#[derive(PartialEq)]
struct Offers(Icon);

impl Painter for Offers {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (round, dashed) = (corner::TILE as f32, PanelStroke::EdgeDashed);
        let half = ((MARK / 2.0 * k) as f32, rect.height() / 2.0);
        let square = Rect::from_ltrb(
            rect.center_x() - half.0,
            rect.center_y() - half.1,
            rect.center_x() + half.0,
            rect.center_y() + half.1,
        );
        surface::panel(canvas, ui, square, round, None, dashed, k as f32);
        let x = f64::from(rect.center_x()) - MARK_ICON / 2.0 * k;
        let cy = f64::from(rect.center_y());
        mark(canvas, self.0, x, cy, MARK_ICON, k, ui.ink(Tone::SECOND));
    }
}

/// The height of the head of a column that waits, its spinner, and between that and its words, design
/// units. Then the middle of the name and of the line, from the head's own.
const WAITS_H: f64 = 64.0;
const WAITS: f64 = 22.0;
const WAITS_UP: f64 = 11.0;
const WAITS_DOWN: f64 = 13.0;

/// The head of a column that waits for something: a spinner, and what it waits for over a line.
#[component]
pub(crate) fn ColumnWaits(name: String, line: String) -> Element {
    rsx! {
        paint { fill: true, height: WAITS_H, painter: Painted::new(Waiting { name, line }) }
    }
}

#[derive(PartialEq)]
struct Waiting {
    name: String,
    line: String,
}

impl Painter for Waiting {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, _: bool) -> bool {
        true
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (x, cy) = (
            f64::from(rect.left) + ROW_PAD * k,
            f64::from(rect.center_y()),
        );
        let r = WAITS / 2.0 * k;
        spinner(canvas, ui, x + r, cy, r, look.t);
        let x = x + (WAITS + ROW_PAD) * k;
        let room = f64::from(rect.right) - ROW_PAD * k - x;
        let (name, line) = (fonts.at(Type::NAME, k), fonts.at(Type::CAPTION, k));
        fitted(
            canvas,
            &name,
            &self.name,
            x,
            cy - WAITS_UP * k,
            ui.ink(Tone::FULL),
            room,
        );
        fitted(
            canvas,
            &line,
            &self.line,
            x,
            cy + WAITS_DOWN * k,
            ui.ink(Tone::SECOND),
            room,
        );
    }
}

/// Between two notes, and over and under all of them, design units.
const NOTE_GAP: f64 = 7.0;
const NOTE_AIR: f64 = 10.0;

/// Small print across a column, each of the `lines` a paragraph. What is not to be read first is
/// `quiet`.
#[component]
pub(crate) fn ColumnNotes(lines: Vec<String>, #[props(default)] quiet: bool) -> Element {
    let tone = if quiet { Tone::THIRD } else { Tone::SECOND };
    rsx! {
        if !lines.is_empty() {
            column { height: NOTE_AIR }
            row { fill: true,
                column { width: ROW_PAD }
                column { grow: true, least: 0.0, gap: NOTE_GAP,
                    for (i, words) in lines.into_iter().enumerate() {
                        row { key: "{i}", fill: true, Words { words, style: Type::CAPTION, tone } }
                    }
                }
                column { width: ROW_PAD }
            }
            column { height: NOTE_AIR }
        }
    }
}

/// The row of a controller that can be added: its height, the square of its icon with the space around
/// it, and the middles of its two lines from its own, design units.
const PAD_ROW_H: f64 = 64.0;
const PAD_ROW_MARK: f64 = 40.0;
const PAD_ROW_AIR: f64 = 12.0;
const PAD_ROW_ICON: f64 = 20.0;
const PAD_ROW_LINES: f64 = 10.0;

/// A controller that is not one of the columns yet, at the foot of the one that adds it: its name over
/// what OK does or how far that has come. While that is under way it is `busy`.
#[component]
pub(crate) fn PadRow(
    id: String,
    name: String,
    line: String,
    icon: Icon,
    #[props(default)] busy: bool,
    onpick: EventHandler<()>,
    onfocus: EventHandler<()>,
) -> Element {
    rsx! {
        paint {
            id,
            fill: true,
            height: PAD_ROW_H,
            focusable: corner::BLOCK,
            flush: true,
            label: "{name}, {line}",
            painter: Painted::new(Found { name, line, icon, busy }),
            onactivate: move |_| onpick.call(()),
            onfocus: move |_| onfocus.call(()),
        }
    }
}

#[derive(PartialEq)]
struct Found {
    name: String,
    line: String,
    icon: Icon,
    busy: bool,
}

impl Painter for Found {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.busy
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (cy, side) = (f64::from(rect.center_y()), PAD_ROW_MARK * k);
        let x = f64::from(rect.left) + PAD_ROW_AIR * k;
        let square = Rect::from_xywh(x as f32, (cy - side / 2.0) as f32, side as f32, side as f32);
        let c = (corner::CONTROL * k) as f32;
        canvas.draw_rrect(
            RRect::new_rect_xy(square, c, c),
            &fill(ui.fg(fills::CHOSEN)),
        );
        let icon = x + (side - PAD_ROW_ICON * k) / 2.0;
        mark(
            canvas,
            self.icon,
            icon,
            cy,
            PAD_ROW_ICON,
            k,
            ui.ink(Tone::SECOND),
        );
        let x = x + side + ROW_PAD * k;
        let mut end = f64::from(rect.right) - ROW_PAD * k;
        if self.busy {
            let r = size::SPINNER / 2.0 * k;
            spinner(canvas, ui, end - r, cy, r, look.t);
            end -= 2.0 * r + PAD_ROW_AIR * k;
        }
        let (name, line) = (fonts.at(Type::ROW, k), fonts.at(Type::NOTE, k));
        let by = PAD_ROW_LINES * k;
        fitted(
            canvas,
            &name,
            &self.name,
            x,
            cy - by,
            ui.ink(Tone::FULL),
            end - x,
        );
        fitted(
            canvas,
            &line,
            &self.line,
            x,
            cy + by,
            ui.ink(Tone::SECOND),
            end - x,
        );
    }
}

/// The height of a side's heading, the middles of its two lines, the face before the second and the
/// space after that, design units.
const SIDE_H: f64 = 44.0;
const SIDE_NAME: f64 = 9.0;
const SIDE_LINE: f64 = 33.0;
const SIDE_FACE: f64 = 20.0;

/// The heading over the columns of one side of a split window: the side's name, and under it whom it
/// `plays` as, with their face before that where they have a `person`'s name.
///
/// It is as wide as its columns. While those go by under the edge of the screen it stays in view, as
/// long as they reach that far.
#[component]
pub(crate) fn SideHead(name: String, person: Option<String>, plays: Option<String>) -> Element {
    rsx! {
        paint { fill: true, height: SIDE_H, painter: Painted::new(Side { name, person, plays }) }
    }
}

#[derive(PartialEq)]
struct Side {
    name: String,
    person: Option<String>,
    plays: Option<String>,
}

impl Painter for Side {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (name, line) = (fonts.at(Type::STRONG, k), fonts.at(Type::NOTE, k));
        let at = |y: f64| f64::from(rect.top) + y * k;
        let end = f64::from(rect.right.min(look.view.right)) - ROW_PAD * k;
        // Its own words go no further than its last column.
        let own = f64::from(name.measure(&self.name));
        let last = f64::from(rect.right) - ROW_PAD * k - own;
        let shows = f64::from(look.view.left) + ROW_PAD * k;
        let mut x = (f64::from(rect.left) + ROW_PAD * k).max(shows.min(last));
        fitted(
            canvas,
            &name,
            &self.name,
            x,
            at(SIDE_NAME),
            ui.ink(Tone::FULL),
            end - x,
        );
        let Some(plays) = &self.plays else {
            return;
        };
        if let Some(person) = &self.person {
            let r = SIDE_FACE / 2.0 * k;
            let (cx, cy) = ((x + r) as f32, at(SIDE_LINE) as f32);
            draw_face(canvas, ui, fonts, person, None, None, cx, cy, r);
            x += 2.0 * r + space::MARK_GAP * k;
        }
        fitted(
            canvas,
            &line,
            plays,
            x,
            at(SIDE_LINE),
            ui.ink(Tone::THIRD),
            end - x,
        );
    }
}
