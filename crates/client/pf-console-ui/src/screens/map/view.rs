//! What the map looks like: the screen in small on a sheet, a cell for each side as the window lays
//! the sides out, and under it the row that opens another side.
//!
//! The screen keeps 16:9 in the room that the sheet's card leaves it, and grows taller only where a
//! cell could not hold the tags of its people over one line of words.

use super::{pad_of, Input, Map, NewSide, Spot, Stand, State, SCREEN};
use crate::glyphs::{GlyphStyle, Hint, HintKey};
use crate::icons;
use crate::render::{Look, Painted, Painter};
use crate::theme::{
    corner, fill, panel, space, stroke, CardState, Fonts, Frame, PanelStroke, Tone, Type,
    ACCENT_WASH, ERROR, HALF_CAP,
};
use crate::view::kit::{self, Sheet};
use crate::view::prelude::*;
use crate::widgets::sheet::Shape;
use crate::widgets::{dashed_tag, keyboard_tag, tag, tag_ring, Tag, TAG_ON_STREAM};
use pf_client_core::menu_nav::PadInfo;
use pf_client_core::sides::{Rect as Part, SideId, Who};
use pf_l10n::console as c;
use skia_safe::{Canvas, Color4f, RRect, Rect};

/// The panel's width, and the compact one's, dp.
const WIDTH: f64 = 468.0;
const COMPACT_WIDTH: f64 = 392.0;
/// Between the lines, the screen and the row under it, dp.
const GAP: f64 = space::CONTROL_GAP;
/// A cell's air inside the screen and between two cells, dp: a cell's corner, `KEY`, then nests
/// the screen's, `BLOCK`.
const CELL_AIR: f64 = 5.0;
/// A cell's two lines: the first's baseline over the second's, dp.
const LINE_STEP: f64 = 15.0;
/// A wrapped line steps this many of its type's size.
const LEADING: f64 = 1.45;
/// The "New side" row's height, dp: a touch target's least.
const NEW_H: f64 = 44.0;
/// A cell's face: a side that plays, lit; a side armed to close, washed in the error colour.
const LIT: f32 = 0.16;
const ARMED_WASH: f32 = 0.14;
/// The armed cell's rim, dp: wider than the focus rim it lies on.
const ARMED_RIM: f64 = 2.0;
/// The console drawn small in a cell that shows it: three tabs over a row of seven tiles, in
/// shares of the drawing's width. Its width is a share of the cell's, its ink a strength.
const WIRE_W: f32 = 0.82;
const WIRE_TABS: usize = 3;
const WIRE_TILES: usize = 7;
const WIRE_TAB_H: f32 = 0.03;
const WIRE_TILE_H: f32 = 0.086;
const WIRE_GAP: f32 = 0.025;
const WIRE_CORNER: f32 = 0.3;
const WIRE_INK: f32 = 0.08;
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
    first: String,
    second: Option<String>,
    /// Who stands on it, the opener last: a player's number, none for the keyboard.
    pub(super) people: Vec<(Option<u8>, Stand)>,
    plays: bool,
    /// Closing it waits for a second press.
    armed: bool,
    /// The most people on any cell of this size that shows the console. Such cells all draw the
    /// console small in one place, under as many tags as the fullest has.
    crowd: usize,
}

/// What the view shows of the map: its [`View`]'s props. `clear` is how far down the console's band
/// reaches, dp.
pub(super) fn props(map: &Map, glyphs: GlyphStyle, clear: f64, pads: &[PadInfo]) -> ViewProps {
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
        clear,
        about,
        cells: cells(map, pads),
        new,
    }
}

fn cells(map: &Map, pads: &[PadInfo]) -> Vec<Cell> {
    let f = &map.facts;
    let mut cells: Vec<Cell> = (f.cells.iter())
        .map(|cell| {
            let armed = map.state == State::Armed(cell.facts.side);
            let (first, second) = super::cell_lines(f, cell, armed);
            // A controller without a number has no tag to show.
            let people = super::people(f, cell, map.state).into_iter();
            Cell {
                side: cell.facts.side,
                part: cell.facts.part,
                first,
                second,
                people: people
                    .filter_map(|(who, stand)| Some((number(who, pads)?, stand)))
                    .collect(),
                plays: cell.facts.plays.is_some(),
                armed,
                crowd: 0,
            }
        })
        .collect();
    let crowd = |of: &Cell| {
        let alike = |o: &&Cell| !o.plays && (o.part.w, o.part.h) == (of.part.w, of.part.h);
        let people = cells.iter().filter(alike).map(|o| o.people.len());
        people.max().unwrap_or(0)
    };
    let crowds: Vec<usize> = cells.iter().map(crowd).collect();
    for (cell, crowd) in cells.iter_mut().zip(crowds) {
        cell.crowd = crowd;
    }
    cells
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

/// The map: over a console a card in its middle, and the compact one at the foot of a picture.
#[component]
pub(super) fn View(
    title: String,
    tag: Option<Tag>,
    hints: Vec<Hint>,
    glyphs: GlyphStyle,
    compact: bool,
    clear: f64,
    /// The line over the screen.
    about: Option<&'static str>,
    cells: Vec<Cell>,
    new: Option<New>,
) -> Element {
    let width = if compact { COMPACT_WIDTH } else { WIDTH };
    // A long title widens the card, and not the screen.
    let own = width - 2.0 * space::CARD_INSET;
    let mut room = use_signal(|| None);
    let mut lines = use_signal(|| [0.0; 2]);
    let (wide, high) = room().unwrap_or((own, f64::INFINITY));
    let above = about.map_or(0.0, |_| lines()[0] + GAP);
    let below = match new {
        None => 0.0,
        Some(New::Offered(_)) => GAP + NEW_H,
        Some(New::OneStream) => GAP + lines()[1],
    };
    let full = wide.min(own) * 9.0 / 16.0;
    let seen = full.min((high - above - below + HAIR).max(0.0));
    let need = least(&cells, (wide.min(seen * 16.0 / 9.0), seen));
    let tall = seen.max(need);
    let size = (wide.min(tall * 16.0 / 9.0), tall);
    let on = |spot| move |_| send(Input::On(spot));
    let pick = |spot| move |_| send(Input::Pick(spot));
    let press = |key| match key {
        HintKey::Confirm => send(Input::Ok),
        HintKey::Back => send(Input::Back),
        HintKey::Tertiary => send(Input::Close),
        HintKey::Secondary => send(Input::Stack),
        _ => {}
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
            shape: Shape::Card,
            video: compact,
            place: if compact { kit::Place::Foot } else { kit::Place::Middle },
            // A press opens the map, which stands at once. The compact one comes unasked, and rises.
            at_once: !compact,
            onclose: |()| send(Input::Back),
            onhint: press,
            column { pin: OVER,
                column { height: above }
                row { fill: true, height: size.1,
                    column { grow: true }
                    column { width: size.0, height: size.1,
                        paint { pin: OVER, painter: Painted::new(Screen) }
                        for (cell, at, spot) in spots.clone() {
                            Place { key: "{id(spot)}", at,
                                paint { pin: OVER, painter: Painted::new(Face(cell)) }
                            }
                        }
                    }
                    column { grow: true }
                }
            }
            // Dark as the sheet is, so that the focus plate lies over what is painted before it.
            column { pin: OVER, dark: true,
                onroom: move |e: Event<(f64, f64)>| room.set(Some(*e.data())),
                if let Some(text) = about {
                    paint { fill: true, painter: Painted::new(Words(text)),
                        onroom: move |e: Event<(f64, f64)>| lines.write()[0] = e.data().1,
                    }
                    column { height: GAP }
                }
                row { fill: true, height: size.1,
                    column { grow: true }
                    column { width: size.0, height: size.1,
                        for (cell, at, spot) in spots {
                            Place { key: "{id(spot)}", at,
                                paint {
                                    id: id(spot),
                                    pin: OVER,
                                    focusable: corner::KEY,
                                    outlined: true,
                                    onfocus: on(spot),
                                    onactivate: pick(spot),
                                    painter: Painted::new(cell),
                                }
                            }
                        }
                    }
                    column { grow: true }
                }
                column { height: GAP }
                match new {
                    None => rsx! {},
                    Some(New::Offered(lands)) => rsx! {
                        paint {
                            id: id(Spot::New),
                            fill: true,
                            height: NEW_H,
                            focusable: corner::BLOCK,
                            onfocus: on(Spot::New),
                            onactivate: pick(Spot::New),
                            painter: Painted::new(NewRow(lands)),
                        }
                    },
                    Some(New::OneStream) => rsx! {
                        paint { fill: true, painter: Painted::new(Words(c::console_map_one_stream())),
                            onroom: move |e: Event<(f64, f64)>| lines.write()[1] = e.data().1,
                        }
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
        let air = space::MARK_GAP;
        let own = air + tags_h(cell.people.len(), r, 1.0) + CELL_AIR + Type::STRONG.size + air;
        (own + CELL_AIR) / (f64::from(cell.part.h) / f64::from(SCREEN.1)) + CELL_AIR
    });
    needs.fold(0.0, f64::max)
}

/// The cell of the side with `part` inside the drawn `screen`, its air on every side, dp.
fn cell_rect(screen: Rect, part: Part) -> Rect {
    let air = CELL_AIR as f32;
    let inner = screen.with_inset((air, air));
    let (sx, sy) = (inner.width() + air, inner.height() + air);
    let at = |v: u32, of: u32, s: f32| v as f32 / of as f32 * s;
    let (x, y) = (at(part.x, SCREEN.0, sx), at(part.y, SCREEN.1, sy));
    let (w, h) = (at(part.w, SCREEN.0, sx), at(part.h, SCREEN.1, sy));
    Rect::from_xywh(inner.left + x, inner.top + y, w - air, h - air)
}

/// `n` tags in rows from `r`'s top left: a row breaks before a tag would cross the cell's air.
fn tag_places(n: usize, r: Rect, k: f64) -> impl Iterator<Item = Rect> {
    let (air, one, gap) = (space::MARK_GAP * k, TAG_ON_STREAM * k, CELL_AIR * k);
    let room = f64::from(r.width()) - 2.0 * air + gap;
    let per_row = ((room / (one + gap)).floor() as usize).max(1);
    (0..n).map(move |i| {
        let (row, col) = ((i / per_row) as f64, (i % per_row) as f64);
        let x = f64::from(r.left) + air + col * (one + gap);
        let y = f64::from(r.top) + air + row * (one + gap);
        Rect::from_xywh(x as f32, y as f32, one as f32, one as f32)
    })
}

/// The height `n` tags' rows take in `r`.
fn tags_h(n: usize, r: Rect, k: f64) -> f64 {
    let last = tag_places(n, r, k).last().map(|t| t.bottom);
    last.map_or(0.0, |b| f64::from(b - r.top) - space::MARK_GAP * k)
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
        (0.0, (size + steps as f64 * size * LEADING) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let line = fonts.at(Type::BODY, k);
        let (x, wide) = (f64::from(look.room.left), look.room.width());
        for (i, text) in self.lines(fonts, wide, k).iter().enumerate() {
            let step = i as f64 * line.size() * LEADING;
            let base = f64::from(rect.top) + line.size() * (0.5 + HALF_CAP) + step;
            line.draw_clipped(canvas, text, x, base, ui.ink(Tone::SECOND), f64::from(wide));
        }
    }
}

/// The outline of the drawn screen.
#[derive(PartialEq)]
struct Screen;

impl Painter for Screen {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        let block = corner::BLOCK as f32;
        panel(canvas, ui, rect, block, None, PanelStroke::Edge, k as f32);
    }
}

/// Where one cell's tags, words and console drawing stand, px.
pub(super) struct Laid {
    pub(super) tags: Vec<Rect>,
    /// The first line's baseline, then the lines under it and theirs.
    pub(super) first: f64,
    pub(super) second: Vec<(String, f64)>,
    /// From the first line's top to the last line's baseline.
    pub(super) words: Rect,
    /// The console drawn small, on a side that shows the console and has room for it.
    pub(super) wire: Option<Rect>,
}

impl Cell {
    /// Lays the cell out in `r`: tags in rows from its top, words at its foot, and, on a side that
    /// shows the console, the console drawn small between them where it fits. The second line gives
    /// way before the words would meet the tags.
    pub(super) fn lay(&self, fonts: &Fonts, r: Rect, k: f64) -> Laid {
        let tags: Vec<Rect> = tag_places(self.people.len(), r, k).collect();
        let (air, strong, step) = (space::MARK_GAP * k, Type::STRONG.size * k, LINE_STEP * k);
        let foot = f64::from(r.bottom) - air;
        let under = match tags.last() {
            None => f64::from(r.top) + air,
            Some(last) => f64::from(last.bottom) + CELL_AIR * k,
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
        let wire = (!self.plays).then(|| {
            let from = f64::from(r.top) + air + tags_h(self.crowd, r, k) + air;
            let to = foot - step - strong - air;
            let w = r.width() * WIRE_W;
            let h = f64::from((WIRE_TAB_H + WIRE_GAP + WIRE_TILE_H) * w);
            let top = (from + to - h) / 2.0;
            let at = Rect::from_xywh(r.center_x() - w / 2.0, top as f32, w, h as f32);
            (h <= to - from).then_some(at)
        });
        let baseline = |i: usize| first + (i + 1) as f64 * step;
        Laid {
            tags,
            first,
            second: (second.into_iter().enumerate())
                .map(|(i, line)| (line, baseline(i)))
                .collect(),
            words,
            wire: wire.flatten(),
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

/// The cell under the focus: a side that shows the console holds the console drawn small where
/// [`Cell::lay`] found room, a side that plays is lit, one armed to close is washed in the error
/// colour.
#[derive(PartialEq)]
struct Face(Cell);

impl Painter for Face {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, r: Rect, k: f64, _: &Look) {
        let Face(cell) = self;
        let wash = match (cell.armed, cell.plays) {
            (true, _) => Color4f {
                a: ARMED_WASH * ui.opacity,
                ..ERROR
            },
            (false, true) => ui.fg(LIT),
            (false, false) => ui.accent(ACCENT_WASH),
        };
        let key = corner::KEY as f32;
        panel(canvas, ui, r, key, Some(wash), PanelStroke::Edge, k as f32);
        let Some(wire) = cell.lay(fonts, r, k).wire else {
            return;
        };
        let w = wire.width();
        let (tab_h, tile_h, gap) = (WIRE_TAB_H * w, WIRE_TILE_H * w, WIRE_GAP * w);
        let ink = fill(ui.fg(WIRE_INK));
        let round = WIRE_CORNER * tab_h;
        let row = |n: usize, y: f32, h: f32| {
            let one = (w - gap * (n - 1) as f32) / n as f32;
            for i in 0..n {
                let x = wire.left + i as f32 * (one + gap);
                let at = Rect::from_xywh(x, y, one, h);
                canvas.draw_rrect(RRect::new_rect_xy(at, round, round), &ink);
            }
        };
        row(WIRE_TABS, wire.top, tab_h);
        row(WIRE_TILES, wire.top + tab_h + gap, tile_h);
    }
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
            ERROR
        } else {
            ui.ink(Tone::SECOND)
        };
        for (line, at) in &laid.second {
            two.draw_clipped(canvas, line, x, *at, quiet, w);
        }
        one.draw_clipped(canvas, &self.first, x, laid.first, ui.ink(Tone::FULL), w);
        if self.armed {
            let w = (ARMED_RIM * k) as f32;
            let round = (corner::KEY * k) as f32 - w / 2.0;
            let rim = rect.with_inset((w / 2.0, w / 2.0));
            let rim = RRect::new_rect_xy(rim, round, round);
            canvas.draw_rrect(rim, &stroke(ERROR, w));
        }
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
        let (kf, block) = (k as f32, corner::BLOCK as f32);
        if self.0.is_none() {
            panel(canvas, ui, r, block, None, PanelStroke::EdgeDashed, kf);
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
