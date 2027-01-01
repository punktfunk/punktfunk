//! What the map looks like: the screen in small on a sheet, a cell for each side as the window lays
//! the sides out, and under it the row that opens another side. The cells and that row have one
//! corner, stand as far in from the sheet and lie as far apart, and the focus plate stays on their
//! edges.
//!
//! A cell is what its side shows: the picture of what plays there, or the console's field. The screen
//! is as wide as the sheet's card lets it be and 16:9. It is lower where the window is, and higher
//! where a cell could not hold the tags of its people over one line of words.

use super::{pad_of, Input, Map, NewSide, Spot, Stand, State, SCREEN};
use crate::art::Pic;
use crate::glyphs::{GlyphStyle, Hint, HintKey};
use crate::icons;
use crate::render::{Look, Painted, Painter};
use crate::theme::{
    corner, fill, panel, pitch, shaded, space, surface, wash, CardState, Fonts, Frame, PanelStroke,
    Tone, Type, ACCENT, FAILURE_RED, HALF_CAP,
};
use crate::view::kit::{self, light, Sheet};
use crate::view::prelude::*;
use crate::widgets::cover::draw_cover;
use crate::widgets::framed::ramp;
use crate::widgets::sheet::Shape;
use crate::widgets::{dashed_tag, keyboard_tag, tag, tag_ring, Tag, TAG_ON_STREAM};
use pf_client_core::menu_nav::PadInfo;
use pf_client_core::sides::{Rect as Part, SideId, Who};
use pf_l10n::console as c;
use skia_safe::{colors, BlendMode, Canvas, Color4f, Point, RRect, Rect};

/// The panel's width, and the compact one's, dp.
const WIDTH: f64 = 482.0;
const COMPACT_WIDTH: f64 = 390.0;
/// What a side has to have so that the compact panel stands in it, dp.
pub(super) const COMPACT_ROOM: (f64, f64) = (430.0, 380.0);
/// Between the lines and the screen, dp.
const GAP: f64 = space::CONTROL_GAP;
/// Between two cells, and the screen and the row under it, dp.
const CELL_GAP: f64 = 6.0;
/// The tags from a cell's top and side, and from each other, dp. The words stand
/// [`space::CONTROL_GAP`] in.
const TAGS_IN: f64 = 10.0;
const TAG_GAP: f64 = 5.0;
/// A cell's two lines: the first's baseline over the second's, dp.
const LINE_STEP: f64 = 20.0;
/// The "New side" row's height, dp.
const NEW_H: f64 = 46.0;
/// The console's field in small: its ground as a share of its color, and its light, with its middle and
/// how far it reaches in shares of the cell.
const GROUND: f32 = 0.46;
const LIGHT: f32 = 0.6;
const LIGHT_AT: [f32; 2] = [0.5, 0.34];
const LIGHT_REACH: [f32; 2] = [0.46, 0.6];
/// The shade at the foot of a picture, for the words on it, and where it starts.
const SHADE: f32 = 0.78;
const SHADE_FROM: f32 = 0.4;
/// The red over a cell without a picture that is armed to close, and the shade over all of a picture
/// that is.
const ARMED_WASH: f32 = 0.5;
const ARMED_SHADE: f32 = 0.35;
/// Over all of what it stands in.
const OVER: Pin = Pin {
    x: Align::Fill,
    y: Align::Fill,
    air: 0.0,
};
/// The room that the content asked for comes out of a layout's sums this much too low at most, dp.
const HAIR: f64 = 0.01;

/// One side as its cell shows it.
#[derive(Clone, PartialEq)]
pub(super) struct Cell {
    side: SideId,
    /// Its part of [`SCREEN`].
    part: Part,
    /// What it shows, then whose it is, the host a game plays on, or that closing it ends its
    /// stream.
    pub(super) first: String,
    pub(super) second: Option<String>,
    /// Who stands on it, the opener last: a player's number, none for the keyboard.
    pub(super) people: Vec<(Option<u8>, Stand)>,
    plays: bool,
    /// The picture of what plays there, once a console has loaded it.
    pub(super) picture: Option<Pic>,
    /// Closing it waits for a second press.
    armed: bool,
}

/// What the view shows of the map: its [`View`]'s props. `clear` is how far down the console's band
/// reaches, dp.
pub(super) fn props(
    map: &Map,
    video: bool,
    glyphs: GlyphStyle,
    clear: f64,
    pads: &[PadInfo],
    k: f64,
) -> ViewProps {
    let f = &map.facts;
    let joined = (f.compact.then_some(f.who)).and_then(|who| match who {
        Who::Pad(pad) => pad_of(pads, pad),
        Who::Keyboard => None,
    });
    let title = match joined {
        Some(p) => match p.number {
            Some(n) => c::console_pad_joined(&p.name, n),
            None => p.name.clone(),
        },
        None => c::console_map_title().to_owned(),
    };
    let about = match f.compact {
        true => Some(c::console_map_pick_side()),
        false => (f.cells.len() == 1).then(c::console_map_about),
    };
    let new = match f.new {
        _ if f.compact => None,
        NewSide::Offered => {
            let lands = map.state == State::At(Spot::New);
            Some(New::Offered(lands.then(|| number(f.who, pads).flatten())))
        }
        NewSide::OneStream => Some(New::OneStream),
        NewSide::Full => None,
    };
    ViewProps {
        title,
        tag: joined.and_then(|p| p.number).map(Tag::player),
        hints: map.hint_row(),
        glyphs,
        compact: f.compact,
        video,
        clear,
        about,
        cells: cells(map, pads, k),
        new,
    }
}

fn cells(map: &Map, pads: &[PadInfo], k: f64) -> Vec<Cell> {
    let f = &map.facts;
    let cell = |cell: &super::Cell| {
        let armed = map.state == State::Armed(cell.facts.side);
        let (first, second) = super::cell_lines(f, cell, armed);
        // A controller without a number has no tag to show.
        let people = super::people(f, cell, map.state).into_iter();
        let plays = cell.facts.plays.as_ref();
        Cell {
            side: cell.facts.side,
            part: cell.facts.part,
            first,
            second,
            people: people
                .filter_map(|(who, stand)| Some((number(who, pads)?, stand)))
                .collect(),
            plays: plays.is_some(),
            picture: plays.and_then(|plays| super::picture(plays, k)),
            armed,
        }
    };
    f.cells.iter().map(cell).collect()
}

/// What the tag of `who` shows: a player's number, or none for the keyboard. Nothing for a controller
/// without a number.
fn number(who: Who, pads: &[PadInfo]) -> Option<Option<u8>> {
    match who {
        Who::Pad(pad) => pad_of(pads, pad)?.number.map(Some),
        Who::Keyboard => Some(None),
    }
}

/// What stands under the screen.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum New {
    /// The row that opens another side. With focus on it, whose side that would be: a player's
    /// number, or none for one without a tag.
    Offered(Option<Option<u8>>),
    /// The device plays one stream at a time, and the line says so.
    OneStream,
}

/// What a spot's node is called.
pub(super) fn id(spot: Spot) -> String {
    match spot {
        Spot::Side(side) => format!("{side:?}"),
        Spot::New => "new".to_owned(),
    }
}

/// The map: a card in the middle of a console or of a stream. The compact one stands at the foot of the
/// window where that shows streams alone.
#[component]
pub(super) fn View(
    title: String,
    tag: Option<Tag>,
    hints: Vec<Hint>,
    glyphs: GlyphStyle,
    compact: bool,
    /// It lies over a stream.
    video: bool,
    clear: f64,
    /// The line over the screen.
    about: Option<&'static str>,
    cells: Vec<Cell>,
    new: Option<New>,
) -> Element {
    let width = if compact { COMPACT_WIDTH } else { WIDTH };
    // A long title widens the card, and not the screen.
    let own = width - 2.0 * space::SHEET_INSET;
    let mut room = use_signal(|| None);
    let mut lines = use_signal(|| [0.0; 2]);
    let (wide, high) = room().unwrap_or((own, f64::INFINITY));
    let above = about.map_or(0.0, |_| lines()[0] + GAP);
    let below = match new {
        None => 0.0,
        Some(New::Offered(_)) => CELL_GAP + NEW_H,
        Some(New::OneStream) => GAP + lines()[1],
    };
    let wide = wide.min(own);
    let full = wide * 9.0 / 16.0;
    let seen = full.min((high - above - below + HAIR).max(0.0));
    let need = least(&cells, (wide, seen));
    let size = (wide, seen.max(need));
    let on = |spot| move |_| send(Input::On(spot));
    let pick = |spot| move |_| send(Input::Pick(spot));
    let press = |key| match key {
        HintKey::Confirm => send(Input::Ok),
        HintKey::Back => send(Input::Back),
        HintKey::Tertiary => send(Input::Close),
        HintKey::Secondary => send(Input::Stack),
        _ => {}
    };
    // They stand where the title does, a little further in than the cells.
    let words = |text, i: usize| {
        rsx! {
            row { fill: true,
                column { width: space::MARK_GAP }
                paint { grow: true, least: 0.0, painter: Painted::new(Words(text)),
                    onroom: move |e: Event<(f64, f64)>| lines.write()[i] = e.data().1,
                }
            }
        }
    };
    let spots = cells.into_iter().map(|cell| {
        let at = cell_rect(Rect::from_wh(size.0 as f32, size.1 as f32), cell.part);
        let spot = Spot::Side(cell.side);
        (cell, at, spot)
    });
    rsx! {
        Sheet {
            title, tag, hints, glyphs, width, clear,
            height: above + full.max(need) + below,
            shape: Shape::Tiles,
            video,
            place: if compact && video { kit::Place::Foot } else { kit::Place::Middle },
            // A press opens the map, which stands at once. The compact one comes unasked.
            at_once: !compact,
            onclose: |()| send(Input::Back),
            onhint: press,
            column { pin: OVER,
                column { height: above }
                column { width: size.0, height: size.1,
                    for (cell, at, spot) in spots.clone() {
                        Place { key: "{id(spot)}", at,
                            paint { pin: OVER, painter: Painted::new(Face(cell)) }
                        }
                    }
                }
            }
            // Dark as the sheet is, so that the focus plate lies over what is painted before it.
            column { pin: OVER, dark: true,
                onroom: move |e: Event<(f64, f64)>| room.set(Some(*e.data())),
                if let Some(text) = about {
                    {words(text, 0)}
                    column { height: GAP }
                }
                column { width: size.0, height: size.1,
                    for (cell, at, spot) in spots {
                        Place { key: "{id(spot)}", at,
                            paint {
                                id: id(spot),
                                pin: OVER,
                                focusable: corner::TILE,
                                outlined: true,
                                onfocus: on(spot),
                                onactivate: pick(spot),
                                painter: Painted::new(cell),
                            }
                        }
                    }
                }
                match new {
                    None => rsx! {},
                    Some(New::Offered(lands)) => rsx! {
                        column { height: CELL_GAP }
                        paint {
                            id: id(Spot::New),
                            fill: true,
                            height: NEW_H,
                            focusable: corner::TILE,
                            flush: true,
                            onfocus: on(Spot::New),
                            onactivate: pick(Spot::New),
                            painter: Painted::new(NewRow(lands)),
                        }
                    },
                    Some(New::OneStream) => rsx! {
                        column { height: GAP }
                        {words(c::console_map_one_stream(), 1)}
                    },
                }
            }
        }
    }
}

/// A place in the drawn screen, `at` from its corner, dp.
#[component]
fn Place(at: Rect, children: Element) -> Element {
    rsx! {
        column { pin: OVER,
            column { height: f64::from(at.top) }
            row { height: f64::from(at.height()),
                column { width: f64::from(at.left) }
                column { width: f64::from(at.width()), {children} }
            }
        }
    }
}

/// How high a screen has to be so that each of `cells` holds its tags over one line of words where the
/// screen is `size` large.
fn least(cells: &[Cell], (w, h): (f64, f64)) -> f64 {
    let screen = Rect::from_wh(w as f32, h as f32);
    let needs = cells.iter().map(|cell| {
        let r = cell_rect(screen, cell.part);
        let tags = tag_places(cell.people.len(), r, 1.0).last();
        let under = tags.map_or(TAGS_IN, |t| f64::from(t.bottom - r.top) + TAG_GAP);
        let own = under + Type::STRONG.size + space::CONTROL_GAP;
        (own + CELL_GAP) / (f64::from(cell.part.h) / f64::from(SCREEN.1)) - CELL_GAP
    });
    needs.fold(0.0, f64::max)
}

/// The cell of the side with `part` inside the drawn `screen`, [`CELL_GAP`] from its neighbours, dp.
fn cell_rect(screen: Rect, part: Part) -> Rect {
    let gap = CELL_GAP as f32;
    let (sx, sy) = (screen.width() + gap, screen.height() + gap);
    let at = |v: u32, of: u32, s: f32| v as f32 / of as f32 * s;
    let (x, y) = (at(part.x, SCREEN.0, sx), at(part.y, SCREEN.1, sy));
    let (w, h) = (at(part.w, SCREEN.0, sx), at(part.h, SCREEN.1, sy));
    Rect::from_xywh(screen.left + x, screen.top + y, w - gap, h - gap)
}

/// `n` tags in rows from `r`'s top left: a row breaks before a tag would come too near the side.
fn tag_places(n: usize, r: Rect, k: f64) -> impl Iterator<Item = Rect> {
    let (air, one, gap) = (TAGS_IN * k, TAG_ON_STREAM * k, TAG_GAP * k);
    let room = f64::from(r.width()) - 2.0 * air + gap;
    let per_row = ((room / (one + gap)).floor() as usize).max(1);
    (0..n).map(move |i| {
        let (row, col) = ((i / per_row) as f64, (i % per_row) as f64);
        let x = f64::from(r.left) + air + col * (one + gap);
        let y = f64::from(r.top) + air + row * (one + gap);
        Rect::from_xywh(x as f32, y as f32, one as f32, one as f32)
    })
}

/// A line of small print over or under the screen, in as many lines as it needs.
#[derive(PartialEq)]
struct Words(&'static str);

impl Words {
    fn lines(&self, fonts: &Fonts, wide: f32, k: f64) -> Vec<String> {
        let line = fonts.at(Type::BODY, k);
        crate::screens::licenses::wrap(self.0, wide, |t| line.measure(t))
    }
}

impl Painter for Words {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let wide = width.map_or(f32::INFINITY, |w| (f64::from(w) * k) as f32);
        let steps = self.lines(fonts, wide, k).len().saturating_sub(1);
        let size = Type::BODY.size;
        (0.0, (size + steps as f64 * size * pitch::BODY) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let line = fonts.at(Type::BODY, k);
        let (x, wide) = (f64::from(look.room.left), look.room.width());
        for (i, text) in self.lines(fonts, wide, k).iter().enumerate() {
            let step = i as f64 * line.size() * pitch::BODY;
            let base = f64::from(rect.top) + line.size() * (0.5 + HALF_CAP) + step;
            line.draw_clipped(canvas, text, x, base, ui.ink(Tone::SECOND), f64::from(wide));
        }
    }
}

/// Where one cell's tags and words stand, px.
pub(super) struct Laid {
    pub(super) tags: Vec<Rect>,
    /// The first line's baseline, then the lines under it and theirs.
    pub(super) first: f64,
    pub(super) second: Vec<(String, f64)>,
    /// From the first line's top to the last line's baseline.
    pub(super) words: Rect,
}

impl Cell {
    /// Lays the cell out in `r`: tags in rows from its top, words at its foot. The second line gives
    /// way before the words would meet the tags.
    pub(super) fn lay(&self, fonts: &Fonts, r: Rect, k: f64) -> Laid {
        let tags: Vec<Rect> = tag_places(self.people.len(), r, k).collect();
        let air = space::CONTROL_GAP * k;
        let (strong, step) = (Type::STRONG.size * k, LINE_STEP * k);
        let foot = f64::from(r.bottom) - air;
        let under = match tags.last() {
            None => f64::from(r.top) + TAGS_IN * k,
            Some(last) => f64::from(last.bottom) + TAG_GAP * k,
        };
        let mut second = self.wrapped(fonts, r.width() - 2.0 * air as f32, k);
        if foot - second.len() as f64 * step - strong < under {
            second.clear();
        }
        let first = foot - second.len() as f64 * step;
        let words = Rect::from_ltrb(
            r.left + air as f32,
            (first - strong) as f32,
            r.right - air as f32,
            foot as f32,
        );
        let baseline = |i: usize| first + (i + 1) as f64 * step;
        Laid {
            tags,
            first,
            second: (second.into_iter().enumerate())
                .map(|(i, line)| (line, baseline(i)))
                .collect(),
            words,
        }
    }

    /// The lines under the first. A warning wraps; a name stays one line.
    fn wrapped(&self, fonts: &Fonts, wide: f32, k: f64) -> Vec<String> {
        let line = fonts.at(Type::FINE, k);
        match &self.second {
            Some(words) if self.armed => {
                crate::screens::licenses::wrap(words, wide, |t| line.measure(t))
            }
            words => words.iter().cloned().collect(),
        }
    }
}

/// What a side shows, under the focus: the picture of what plays there, a plain face without one, or
/// the console's field. One armed to close is red.
#[derive(PartialEq)]
struct Face(Cell);

impl Painter for Face {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, r: Rect, k: f64, _: &Look) {
        let Face(cell) = self;
        let round = (corner::TILE * k) as f32;
        let rr = RRect::new_rect_xy(r, round, round);
        #[cfg(test)]
        crate::theme::shapes::drawn(canvas, r, round);
        match &cell.picture {
            Some(Pic(picture)) => draw_cover(canvas, picture, r, rr, ui.opacity),
            None if cell.plays => {
                canvas.draw_rrect(rr, &fill(ui.fg(wash::KEY)));
            }
            None => field(canvas, ui, rr),
        }
        if cell.armed {
            let mut red = fill(FAILURE_RED);
            let mut share = ARMED_WASH;
            if cell.picture.is_some() {
                // As light and dark as it was, so that it is red whatever its own colors are.
                red.set_blend_mode(BlendMode::Color);
                share = 1.0;
            }
            red.set_alpha_f(share * ui.opacity);
            canvas.draw_rrect(rr, &red);
        }
        if cell.picture.is_some() {
            let ends = (Point::new(0.0, r.top), Point::new(0.0, r.bottom));
            let mut shade = shaded();
            let top = if cell.armed { ARMED_SHADE } else { 0.0 };
            let dark = [top, SHADE].map(|a| Color4f {
                a: a * ui.opacity,
                ..colors::BLACK
            });
            shade.set_shader(ramp(ends, &dark, Some(&[SHADE_FROM, 1.0])));
            canvas.draw_rrect(rr, &shade);
        }
    }
}

/// The console's field in small: dark, with a light in its upper middle. Its color is deeper than the
/// accent, which is as light as a word has to be.
fn field(canvas: &Canvas, ui: &Frame, rr: RRect) {
    let accent = ui.accent(ACCENT);
    let deep = |by: f32, a: f32| Color4f {
        r: accent.r.powf(1.5) * by,
        g: accent.g.powf(1.5) * by,
        b: accent.b.powf(1.5) * by,
        a: accent.a * a,
    };
    canvas.draw_rrect(rr, &fill(deep(GROUND, 1.0)));
    let mut paint = shaded();
    let color = deep(1.0, LIGHT);
    paint.set_shader(light(*rr.rect(), LIGHT_AT, LIGHT_REACH, color));
    canvas.draw_rrect(rr, &paint);
}

/// Over the focus: who is on the cell at its top, what it shows at its foot. The opener's tag is
/// dashed on its own side while the focus is away, and ringed where the focus stands.
impl Painter for Cell {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let laid = self.lay(fonts, rect, k);
        for ((number, stand), at) in self.people.iter().zip(laid.tags) {
            match (number, stand) {
                (Some(n), Stand::Away) => dashed_tag(canvas, ui, fonts, Tag::player(*n), at, k),
                (Some(n), _) => tag(canvas, ui, fonts, Tag::player(*n), at),
                (None, Stand::Away) => {
                    keyboard_tag(canvas, &ui.dim(CardState::Held.share(false)), at, k)
                }
                (None, _) => keyboard_tag(canvas, ui, at, k),
            }
            if *stand == Stand::Lands {
                tag_ring(canvas, ui, at, k);
            }
        }
        // Cells of one size cut a name at the same letter, wherever their sides are rounded to.
        let wide = laid.words.width() + look.room.width() - rect.width();
        let (x, w) = (f64::from(laid.words.left), f64::from(wide));
        let (one, two) = (fonts.at(Type::STRONG, k), fonts.at(Type::FINE, k));
        let quiet = if self.armed {
            surface::danger(ui)
        } else {
            ui.ink(Tone::SECOND)
        };
        for (line, at) in &laid.second {
            two.draw_clipped(canvas, line, x, *at, quiet, w);
        }
        one.draw_clipped(canvas, &self.first, x, laid.first, ui.ink(Tone::FULL), w);
    }
}

/// The "New side" row: offered, so dashed while the focus is away; its mark and its label
/// centred, and beside the label the tag of whoever has the focus on it.
#[derive(PartialEq)]
struct NewRow(Option<Option<u8>>);

impl Painter for NewRow {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, NEW_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, r: Rect, k: f64, _: &Look) {
        let (kf, round) = (k as f32, corner::TILE as f32);
        if self.0.is_none() {
            panel(canvas, ui, r, round, None, PanelStroke::EdgeDashed, kf);
        }
        let label = fonts.at(Type::CONTROL, k);
        let text = c::console_map_new_side();
        let (mark, gap) = (Type::CONTROL.size * k, space::MARK_GAP * k);
        let tag_side = TAG_ON_STREAM * k;
        let number = self.0.flatten();
        let text_w = f64::from(label.measure(text));
        let tail = number.map_or(0.0, |_| gap + tag_side);
        let left = f64::from(r.center_x()) - (mark + gap + text_w + tail) / 2.0;
        let (cy, ink) = (f64::from(r.center_y()), ui.ink(Tone::FULL));
        let at = ((left + mark / 2.0) as f32, cy as f32);
        icons::draw_icon(canvas, icons::PLUS, at.0, at.1, mark as f32, kf, ink);
        let x = left + mark + gap;
        label.mid(canvas, text, x, cy, ink);
        if let Some(n) = number {
            let (x, y) = (x + text_w + gap, cy - tag_side / 2.0);
            let side = tag_side as f32;
            let at = Rect::from_xywh(x as f32, y as f32, side, side);
            tag(canvas, ui, fonts, Tag::player(n), at);
            tag_ring(canvas, ui, at, k);
        }
    }
}
