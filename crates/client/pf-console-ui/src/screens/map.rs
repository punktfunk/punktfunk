//! The map: the screen in small, in the kit's sheet. One cell per side, laid out as the window
//! lays the sides out, each saying what it shows and who is on it, and "New side" under them.
//! It opens on the likeliest move: with one side on "New side", with two on the other side,
//! with more on the opener's own. Only the controller that opened it steers it.
//!
//! [`step`] is the whole of what a press does, and pure. The run loop feeds the map the menu
//! events of the controller that opened it and executes each [`MapAction`] on its `Sides` and
//! the sides' streams. The compact map is the same panel for a controller that comes into use
//! during a split: cells only, OK only, until it answers.
//!
//! [`Split`] is what every console knows of the sides: the board groups by it. Design:
//! `design/controllers-and-players.md` §8.4 to §8.6 in the planning repo.

use crate::anim::approach;
use crate::el::{El, Id, Tree};
use crate::glyphs::{Hint, HintKey};
use crate::icons;
use crate::pointer::{Pointer, PointerKind};
use crate::theme::{
    corner, fade, fill, panel, space, stroke, CardState, Fonts, Frame, PanelStroke, Tone, Type,
    ACCENT_WASH, ERROR, HALF_CAP,
};
use crate::widgets::sheet::{self, Sheet};
use crate::widgets::{dashed_tag, keyboard_tag, tag, tag_ring, Tag, TAG_ON_STREAM};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, PadInfo};
pub use pf_client_core::sides::MapAction;
use pf_client_core::sides::{Rect as Part, SideId, Sides, Who};
use pf_l10n::console as c;
use skia_safe::{Canvas, Color4f, RRect, Rect};

/// The screen the map lays the sides out on, px: the screen in small keeps 16:9.
pub(crate) const SCREEN: (u32, u32) = (1600, 900);
/// The panel's width, and the compact one's, dp.
const WIDTH: f64 = 468.0;
const COMPACT_WIDTH: f64 = 392.0;
/// A cell's air inside the screen and between two cells, dp: a cell's corner, `KEY`, then nests
/// the screen's, `BLOCK`.
const CELL_AIR: f64 = 5.0;
/// A cell's two lines: the first's baseline over the second's, dp.
const LINE_STEP: f64 = 15.0;
/// A wrapped line under the title steps this many of its type's size.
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

/// What a side plays: its host, the game when the host names one, and the profile it plays as.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plays {
    pub host: String,
    pub game: Option<String>,
    pub profile: Option<String>,
    /// The host's pin, and the id of the profile the side dialed as: what a side on the same
    /// host is told of it.
    pub fp_hex: String,
    pub profile_id: Option<String>,
}

/// One side as the consoles see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SideFacts {
    pub side: SideId,
    /// Its part of [`SCREEN`].
    pub part: Part,
    /// The controllers on it, by the platform's handle: a pad's [`PadInfo::id`].
    pub pads: Vec<u32>,
    pub keyboard: bool,
    /// `None` while it shows the console.
    pub plays: Option<Plays>,
}

/// The sides, as the run loop tells each console, and the side this console draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Split {
    pub this: SideId,
    pub sides: Vec<SideFacts>,
}

impl Split {
    /// The sides of `sides`, `this` the console's own, `plays` what each side streams.
    pub(crate) fn of(
        sides: &Sides,
        this: SideId,
        plays: impl Fn(SideId) -> Option<Plays>,
    ) -> Split {
        let sides = (sides.rects(SCREEN.0, SCREEN.1))
            .map(|(side, part)| SideFacts {
                side,
                part,
                pads: sides.pads(side).collect(),
                keyboard: sides.keyboard() == side,
                plays: plays(side),
            })
            .collect();
        Split { this, sides }
    }

    /// More than one side: the board groups and the map moves people.
    pub(crate) fn split(&self) -> bool {
        self.sides.len() > 1
    }

    /// The other sides that stream from the host pinned `fp`, each with the profile id it
    /// dialed as.
    pub(crate) fn others_on<'a>(
        &'a self,
        fp: &'a str,
    ) -> impl Iterator<Item = (SideId, Option<&'a str>)> + 'a {
        (self.sides.iter())
            .filter(|f| f.side != self.this)
            .filter_map(move |f| {
                let plays = f.plays.as_ref().filter(|p| p.fp_hex == fp)?;
                Some((f.side, plays.profile_id.as_deref()))
            })
    }
}

/// The player numbers of the controllers that closing a side put on `new`'s own side, from
/// `old`, the sides before. `pads` names each controller's number.
pub(crate) fn landed(old: &Split, new: &Split, pads: &[PadInfo]) -> Vec<u8> {
    let Some(here) = new.sides.iter().find(|f| f.side == new.this) else {
        return Vec::new();
    };
    let closed = (old.sides.iter()).filter(|f| !new.sides.iter().any(|n| n.side == f.side));
    (closed.flat_map(|f| f.pads.iter()))
        .filter(|pad| here.pads.contains(pad))
        .filter_map(|&pad| pad_of(pads, pad)?.number)
        .collect()
}

/// Where a side lies, as a person names it. `None` for a side that is the whole screen.
pub(crate) fn side_name(part: Part) -> Option<&'static str> {
    let across = (part.w < SCREEN.0).then_some(part.x == 0);
    let down = (part.h < SCREEN.1).then_some(part.y == 0);
    Some(match (down, across) {
        (None, None) => return None,
        (None, Some(true)) => c::console_side_left(),
        (None, Some(false)) => c::console_side_right(),
        (Some(true), None) => c::console_side_top(),
        (Some(false), None) => c::console_side_bottom(),
        (Some(true), Some(true)) => c::console_side_top_left(),
        (Some(true), Some(false)) => c::console_side_top_right(),
        (Some(false), Some(true)) => c::console_side_bottom_left(),
        (Some(false), Some(false)) => c::console_side_bottom_right(),
    })
}

/// Where the map's focus is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    Side(SideId),
    New,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    At(Spot),
    /// Closing this side, which plays, waits for a second press.
    Armed(SideId),
}

/// A press, as the map reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Input {
    Move(MenuDir),
    Ok,
    /// X: close the focused side.
    Close,
    /// Y: stack two sides, or turn them back.
    Stack,
    Back,
    /// A click or a touch: focus there, then OK.
    Pick(Spot),
}

/// The row under the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NewSide {
    Offered,
    /// The device offers no more sides: the row is absent.
    Full,
    /// The device plays one stream at a time: the row says so.
    OneStream,
}

/// One side as the map's cell shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Cell {
    pub facts: SideFacts,
    /// The opener may close it ([`Sides::may_close`]).
    pub closable: bool,
}

/// What [`step`] reads: the sides as the rules stand for the opener, read from `Sides` when the
/// map opens and each time the sides change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Facts {
    pub who: Who,
    pub compact: bool,
    pub cells: Vec<Cell>,
    /// The side the opener is on; `None` for a controller that has none yet.
    pub yours: Option<SideId>,
    pub new: NewSide,
}

impl Facts {
    fn of(sides: &Sides, split: &Split, who: Who, compact: bool) -> Facts {
        let yours = match who {
            Who::Pad(pad) => sides.side_of(pad),
            Who::Keyboard => Some(sides.keyboard()),
        };
        let cells = (split.sides.iter())
            .map(|f| Cell {
                facts: f.clone(),
                closable: !compact && sides.may_close(f.side, who),
            })
            .collect();
        let new = match (sides.full(), sides.count()) {
            (false, _) => NewSide::Offered,
            (true, 1) => NewSide::OneStream,
            (true, _) => NewSide::Full,
        };
        Facts {
            who,
            compact,
            cells,
            yours,
            new,
        }
    }

    fn cell(&self, side: SideId) -> Option<&Cell> {
        self.cells.iter().find(|c| c.facts.side == side)
    }

    /// With two sides, one control stacks them and turns them back.
    fn two(&self) -> bool {
        !self.compact && self.cells.len() == 2
    }

    /// Two sides, one above the other.
    fn stacked(&self) -> bool {
        self.two() && self.cells[0].facts.part.x == self.cells[1].facts.part.x
    }

    fn offers_new(&self) -> bool {
        !self.compact && self.new == NewSide::Offered
    }

    /// The likeliest move: with one side "New side", with two the other side, with more the
    /// opener's own. The compact map starts on the first side.
    fn likeliest(&self) -> Spot {
        let first = Spot::Side(self.cells[0].facts.side);
        let own = self.yours.map_or(first, Spot::Side);
        match self.cells.len() {
            _ if self.compact => first,
            1 if self.offers_new() => Spot::New,
            2 => (self.cells.iter())
                .find(|c| Some(c.facts.side) != self.yours)
                .map_or(own, |c| Spot::Side(c.facts.side)),
            _ => own,
        }
    }

    /// A spot's place on [`SCREEN`]; "New side" is a band under it.
    fn place(&self, spot: Spot) -> Option<Rect> {
        let r = match spot {
            Spot::Side(side) => self.cell(side)?.facts.part,
            Spot::New => Part {
                x: 0,
                y: SCREEN.1 + 1,
                w: SCREEN.0,
                h: 1,
            },
        };
        Some(Rect::from_xywh(
            r.x as f32, r.y as f32, r.w as f32, r.h as f32,
        ))
    }

    /// The spot the stick reaches from `from` going `dir`, ranked as the element tree ranks.
    fn toward(&self, from: Spot, dir: MenuDir) -> Option<Spot> {
        let at = self.place(from)?;
        let new = self.offers_new().then_some(Spot::New);
        let spots = (self.cells.iter().map(|c| Spot::Side(c.facts.side))).chain(new);
        spots
            .filter(|s| *s != from)
            .filter_map(|s| crate::el::score(at, self.place(s)?, dir).map(|rank| (rank, s)))
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(_, s)| s)
    }
}

/// What one press does to the map in `state`: its next state and what the run loop does. Every
/// action but [`MapAction::Stack`] closes the map.
pub(crate) fn step(state: State, input: Input, f: &Facts) -> (State, Option<MapAction>) {
    let at = match state {
        State::At(spot) => spot,
        State::Armed(side) => Spot::Side(side),
    };
    let stay = (State::At(at), None);
    match input {
        Input::Back if f.compact => stay,
        Input::Back => (State::At(at), Some(MapAction::Cancel)),
        Input::Move(dir) => (State::At(f.toward(at, dir).unwrap_or(at)), None),
        Input::Pick(spot) => step(State::At(spot), Input::Ok, f),
        Input::Ok => match at {
            Spot::New if f.offers_new() => (state, Some(MapAction::Open(f.who))),
            Spot::New => stay,
            Spot::Side(side) if Some(side) == f.yours => (state, Some(MapAction::Cancel)),
            Spot::Side(side) => (state, Some(MapAction::Move(f.who, side))),
        },
        Input::Close => {
            let cell = match at {
                Spot::Side(side) => f.cell(side).filter(|c| c.closable),
                Spot::New => None,
            };
            match (state, cell) {
                (_, None) => stay,
                (State::Armed(side), Some(_)) => (state, Some(MapAction::Close(side))),
                (_, Some(c)) if c.facts.plays.is_some() => (State::Armed(c.facts.side), None),
                (_, Some(c)) => (state, Some(MapAction::Close(c.facts.side))),
            }
        }
        Input::Stack if f.two() => (State::At(at), Some(MapAction::Stack)),
        Input::Stack => stay,
    }
}

/// The map open in a console, or the compact map over the window. The run loop owns a compact
/// one: [`Map::compact`], [`Map::menu`], and [`crate::Console::draw_map`] to draw it.
pub struct Map {
    facts: Facts,
    state: State,
    /// The cells' and the button's focus plate, and their hit boxes.
    tree: Tree,
    /// The hint row's boxes, px, as last drawn.
    hints: Vec<(HintKey, Rect)>,
    /// The card, px, as last drawn: a press outside it is Back.
    card: Rect,
    /// How far the compact map has risen into place, 0 to 1.
    rise: f64,
    /// Each cell as last drawn, px, and where its parts stood.
    #[cfg(test)]
    laid: Vec<(Rect, Laid)>,
}

impl Map {
    /// The map for `who`, on the likeliest move.
    pub(crate) fn open(sides: &Sides, split: &Split, who: Who) -> Map {
        Map::new(Facts::of(sides, split, who, false))
    }

    /// The compact map for controller `pad`, which came into use during a split and has no
    /// side yet. `plays` is what each side streams. Feed it only `pad`'s menu events; it
    /// answers [`MapAction::Move`] and nothing else.
    pub fn compact(sides: &Sides, pad: u32, plays: impl Fn(SideId) -> Option<Plays>) -> Map {
        let split = Split::of(sides, sides.keyboard(), plays);
        Map::new(Facts::of(sides, &split, Who::Pad(pad), true))
    }

    /// The sides changed under the compact map.
    pub fn refresh(&mut self, sides: &Sides, plays: impl Fn(SideId) -> Option<Plays>) {
        let split = Split::of(sides, sides.keyboard(), plays);
        self.update(sides, &split);
    }

    fn new(facts: Facts) -> Map {
        let state = State::At(facts.likeliest());
        Map {
            facts,
            state,
            tree: Tree::new(),
            hints: Vec::new(),
            card: Rect::new_empty(),
            rise: 0.0,
            #[cfg(test)]
            laid: Vec::new(),
        }
    }

    /// The sides changed while the map is open: its cells follow, and focus stays where it was
    /// while that is still there.
    pub(crate) fn update(&mut self, sides: &Sides, split: &Split) {
        self.facts = Facts::of(sides, split, self.facts.who, self.facts.compact);
        let gone = match self.state {
            State::At(Spot::Side(side)) | State::Armed(side) => self.facts.cell(side).is_none(),
            State::At(Spot::New) => !self.facts.offers_new(),
        };
        if gone {
            self.state = State::At(self.facts.likeliest());
        }
    }

    /// Who the map is open for.
    pub fn who(&self) -> Who {
        self.facts.who
    }

    /// One press. `Some` is what the run loop does; any action but [`MapAction::Stack`] means
    /// the map is done.
    pub(crate) fn input(&mut self, input: Input) -> Option<MapAction> {
        let (state, action) = step(self.state, input, &self.facts);
        self.state = state;
        action
    }

    /// A menu event of the controller that opened the map.
    pub fn menu(&mut self, ev: MenuEvent) -> Option<MapAction> {
        let input = match ev {
            MenuEvent::Move(dir) => Input::Move(dir),
            MenuEvent::Confirm => Input::Ok,
            MenuEvent::Back => Input::Back,
            MenuEvent::Tertiary => Input::Close,
            MenuEvent::Secondary => Input::Stack,
            _ => return None,
        };
        self.input(input)
    }

    /// A click or a touch, px as last drawn: a cell or "New side" is picked, a hint is its
    /// button, and outside the card is Back.
    pub(crate) fn pointer(&mut self, p: Pointer) -> Option<MapAction> {
        if p.kind == PointerKind::Back {
            return self.input(Input::Back);
        }
        if !p.press() {
            if let Some(spot) = self.spot_at(p) {
                self.state = State::At(spot);
            }
            return None;
        }
        let hint = self.hints.iter().find(|(_, r)| p.hits(*r)).map(|h| h.0);
        let input = match hint {
            Some(HintKey::Confirm) => Input::Ok,
            Some(HintKey::Back) => Input::Back,
            Some(HintKey::Tertiary) => Input::Close,
            Some(HintKey::Secondary) => Input::Stack,
            Some(_) => return None,
            None => match self.spot_at(p) {
                Some(spot) => Input::Pick(spot),
                None if p.hits(self.card) => return None,
                None => Input::Back,
            },
        };
        self.input(input)
    }

    fn spot_at(&self, p: Pointer) -> Option<Spot> {
        let id = self.tree.hit(p.x as f32, p.y as f32)?;
        if id == new_id() {
            return Some(Spot::New);
        }
        (self.facts.cells.iter())
            .map(|c| c.facts.side)
            .find(|s| cell_id(*s) == id)
            .map(Spot::Side)
    }

    /// The keys the map answers to where its focus is.
    fn hint_row(&self) -> Vec<Hint> {
        let f = &self.facts;
        let mut hints = Vec::new();
        let ok = match self.state {
            State::At(Spot::New) if f.offers_new() => Some(c::console_map_open_side()),
            State::At(Spot::Side(side)) if Some(side) != f.yours => {
                Some(c::console_map_play_here())
            }
            _ => None,
        };
        hints.extend(ok.map(|label| Hint::new(HintKey::Confirm, label)));
        let close = match self.state {
            State::Armed(side) => Some(armed_text(f.cell(side))),
            State::At(Spot::Side(side)) => (f.cell(side))
                .filter(|c| c.closable)
                .map(|_| c::console_map_close_side().to_owned()),
            State::At(Spot::New) => None,
        };
        hints.extend(close.map(|label| Hint::new(HintKey::Tertiary, label)));
        if f.two() {
            let stack = match f.stacked() {
                true => c::console_map_side_by_side(),
                false => c::console_map_stack(),
            };
            hints.push(Hint::new(HintKey::Secondary, stack));
        }
        if !f.compact {
            hints.push(Hint::new(HintKey::Back, pf_l10n::common::common_back()));
        }
        hints
    }

    /// Draws the map in `area`, px: in a console's part as a modal sheet, or the compact one
    /// over the window, rising into place. A modal card that would cover the band over `top`,
    /// px, stands under it. `pads` names the controllers and their numbers.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        area: Rect,
        top: f32,
        pads: &[PadInfo],
        k: f64,
        dt: f64,
    ) {
        let compact = self.facts.compact;
        self.rise = match ui.reduce_motion || !compact {
            true => 1.0,
            false => approach(self.rise, 1.0, dt, fade::APPEAR),
        };
        let joined = (compact.then_some(self.facts.who)).and_then(|who| match who {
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
        let hints = self.hint_row();
        let mut s = Sheet {
            title: Some(&title),
            tag: joined.and_then(|p| p.number).map(Tag::player),
            hints: &hints,
            width: if compact { COMPACT_WIDTH } else { WIDTH },
            height: 0.0,
            look: match compact {
                true => sheet::Look::Video {
                    rise: self.rise as f32,
                },
                false => sheet::Look::Modal,
            },
            shape: sheet::Shape::Card,
        };
        let gap = space::CONTROL_GAP * k;
        let line = fonts.at(Type::BODY, k);
        let about = match compact {
            true => Some(c::console_map_pick_side()),
            false => (self.facts.cells.len() == 1).then(c::console_map_about),
        };
        // The line wraps on the content's width, which the line's height does not change.
        let (room_w, _) = sheet::room(fonts, ui, area, &s, k);
        let about: Vec<String> = about.map_or_else(Vec::new, |text| {
            crate::screens::licenses::wrap(text, room_w as f32, |t| line.measure(t))
        });
        let step = line.size() * LEADING;
        let above = match about.len() {
            0 => 0.0,
            n => line.size() + (n - 1) as f64 * step + gap,
        };
        let below = match self.facts.new {
            _ if compact => 0.0,
            NewSide::Offered => gap + NEW_H * k,
            NewSide::OneStream => gap + line.size(),
            NewSide::Full => 0.0,
        };
        // The screen keeps 16:9 in the room the sheet gives it, no wider than the card's own
        // width gives (a long title widens the card, not the screen), and grows taller where a
        // cell could not hold its tags over one line of words.
        let (facts, state) = (&self.facts, self.state);
        let own_w = (s.width - 2.0 * space::CARD_INSET) * k;
        let fit = |s: &Sheet, area: Rect| {
            let (room_w, room_h) = sheet::room(fonts, ui, area, s, k);
            let wide = room_w.min(own_w);
            let screen_h = (wide * 9.0 / 16.0).min(room_h - above - below).max(0.0);
            let screen = Rect::from_wh(room_w.min(screen_h * 16.0 / 9.0) as f32, screen_h as f32);
            let need = (facts.cells.iter())
                .map(|cell| {
                    let part = cell.facts.part;
                    let r = cell_rect(screen, part, k);
                    let n = people(facts, cell, state, pads).len();
                    let h = least_h(n, r, k);
                    let (air, share) = (CELL_AIR * k, f64::from(part.h) / f64::from(SCREEN.1));
                    (h + air) / share + air
                })
                .fold(0.0, f64::max);
            (room_w, screen_h.max(need))
        };
        let mut area = area;
        let (mut room_w, mut screen_h) = fit(&s, area);
        s.height = (above + screen_h + below) / k;
        let card_h = sheet::height(fonts, ui, area, &s, k);
        if !compact && (area.height() - card_h) / 2.0 < top - area.top {
            area.top = top;
            (room_w, screen_h) = fit(&s, area);
            s.height = (above + screen_h + below) / k;
        }
        let screen_w = room_w.min(screen_h * 16.0 / 9.0);
        let focus = match self.state {
            State::At(Spot::New) => new_id(),
            State::At(Spot::Side(side)) | State::Armed(side) => cell_id(side),
        };
        self.tree.land_in_place();
        self.tree.set_focus(Some(focus));
        let tree = &mut self.tree;
        let mut laid_all = Vec::with_capacity(facts.cells.len());
        let (card, hint_rects) = sheet::draw(canvas, ui, fonts, area, &s, k, |ui, content| {
            for (i, text) in about.iter().enumerate() {
                let base =
                    f64::from(content.top) + line.size() * (0.5 + HALF_CAP) + i as f64 * step;
                let (x, w) = (f64::from(content.left), f64::from(content.width()));
                line.draw_clipped(canvas, text, x, base, ui.ink(Tone::SECOND), w);
            }
            let left = f64::from(content.left) + (room_w - screen_w) / 2.0;
            let top = f64::from(content.top) + above;
            let screen = Rect::from_xywh(left as f32, top as f32, screen_w as f32, screen_h as f32);
            let block = corner::BLOCK as f32;
            panel(canvas, ui, screen, block, None, PanelStroke::Edge, k as f32);
            // The tree places its leaves from the content's corner.
            let local = |r: Rect| r.with_offset((-content.left, -content.top));
            let mut root = El::column();
            let rects: Vec<Rect> = (facts.cells.iter())
                .map(|cell| cell_rect(screen, cell.facts.part, k))
                .collect();
            for (cell, &r) in facts.cells.iter().zip(&rects) {
                let wire = wire_tags(facts, state, pads, &rects, r, k);
                let laid = lay(fonts, facts, cell, state, pads, r, k, wire);
                face(canvas, ui, cell, state, r, &laid, k);
                laid_all.push((r, laid.clone()));
                let id = cell_id(cell.facts.side);
                let paint = move |canvas: &Canvas, _: Rect| {
                    draw_cell(canvas, ui, fonts, pads, state, cell, &laid, k);
                };
                let corner = (corner::KEY * k) as f32;
                let el = El::paint(paint).id(id).focusable(corner).flush();
                root = root.child(el.place(local(r)));
            }
            let row = Rect::from_xywh(
                content.left,
                screen.bottom + gap as f32,
                content.width(),
                (NEW_H * k) as f32,
            );
            match facts.new {
                _ if compact => {}
                NewSide::Offered => {
                    let lands = (state == State::At(Spot::New)).then_some(facts.who);
                    let paint = move |canvas: &Canvas, r: Rect| {
                        new_row(canvas, ui, fonts, lands, pads, r, k);
                    };
                    let corner = (corner::BLOCK * k) as f32;
                    let el = El::paint(paint).id(new_id()).focusable(corner);
                    root = root.child(el.place(local(row)));
                }
                NewSide::OneStream => {
                    let base = f64::from(row.top) + line.size() * (0.5 + HALF_CAP);
                    let (x, w) = (f64::from(row.left), f64::from(row.width()));
                    let says = c::console_map_one_stream();
                    line.draw_clipped(canvas, says, x, base, ui.ink(Tone::SECOND), w);
                }
                NewSide::Full => {}
            }
            let frame = tree.layout(root, content);
            tree.paint_focus(canvas, ui, frame, k as f32, dt);
            // Armed, the cell's rim is the error colour's, over the focus's.
            if let State::Armed(side) = state {
                let cell = facts.cell(side).map(|c| cell_rect(screen, c.facts.part, k));
                if let Some(r) = cell {
                    let w = (ARMED_RIM * k) as f32;
                    let rr = RRect::new_rect_xy(r.with_inset((w / 2.0, w / 2.0)), 0.0, 0.0);
                    let c = (corner::KEY * k) as f32 - w / 2.0;
                    let rr = RRect::new_rect_xy(rr.rect(), c, c);
                    canvas.draw_rrect(rr, &stroke(ERROR, w));
                }
            }
        });
        self.tree.tick(dt as f32);
        (self.card, self.hints) = (card, hint_rects);
        #[cfg(test)]
        {
            self.laid = laid_all;
        }
        #[cfg(not(test))]
        drop(laid_all);
    }
}

/// What the close hint says while it is armed: the game it ends; with none, the cell's own
/// line says it ends the stream.
fn armed_text(cell: Option<&Cell>) -> String {
    let game = cell
        .and_then(|c| c.facts.plays.as_ref())
        .and_then(|p| p.game.as_deref());
    match game {
        Some(game) => c::console_map_end_armed(game),
        None => pf_l10n::client::ring_press_again().to_owned(),
    }
}

fn cell_id(side: SideId) -> Id {
    Id::new(&format!("map-{side:?}"), 0)
}

fn new_id() -> Id {
    Id::new("map-new", 0)
}

fn pad_of(pads: &[PadInfo], handle: u32) -> Option<&PadInfo> {
    let id = handle.to_string();
    pads.iter().find(|p| p.id == id)
}

/// A side's cell inside the drawn `screen`, px, its air on every side.
fn cell_rect(screen: Rect, part: Part, k: f64) -> Rect {
    let air = (CELL_AIR * k) as f32;
    let inner = screen.with_inset((air, air));
    let (sx, sy) = (inner.width() + air, inner.height() + air);
    let at = |v: u32, of: u32, s: f32| v as f32 / of as f32 * s;
    let (x, y) = (at(part.x, SCREEN.0, sx), at(part.y, SCREEN.1, sy));
    let (w, h) = (at(part.w, SCREEN.0, sx), at(part.h, SCREEN.1, sy));
    Rect::from_xywh(inner.left + x, inner.top + y, w - air, h - air)
}

/// A cell's face, under the focus: a side that shows the console holds the console drawn
/// small where [`lay`] found room, a side that plays is lit, one armed to close is washed in
/// the error colour.
fn face(canvas: &Canvas, ui: &Frame, cell: &Cell, state: State, r: Rect, laid: &Laid, k: f64) {
    let wash = match (state == State::Armed(cell.facts.side), &cell.facts.plays) {
        (true, _) => Color4f {
            a: ARMED_WASH * ui.opacity,
            ..ERROR
        },
        (false, Some(_)) => ui.fg(LIT),
        (false, None) => ui.accent(ACCENT_WASH),
    };
    let key = corner::KEY as f32;
    panel(canvas, ui, r, key, Some(wash), PanelStroke::Edge, k as f32);
    let Some(wire) = laid.wire else {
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

/// Where one cell's tags, words and console drawing stand, px.
#[derive(Clone, Debug)]
pub(crate) struct Laid {
    /// Each person's tag, how that person stands, and where the tag stands.
    pub tags: Vec<(Who, Stand, Rect)>,
    /// The first line and its baseline, then the lines under it and theirs.
    pub first: (String, f64),
    pub second: Vec<(String, f64)>,
    /// From the first line's top to the last line's baseline.
    pub words: Rect,
    /// The console drawn small, on a side that shows the console and has room for it.
    pub wire: Option<Rect>,
}

/// Who stands on a cell, the opener last, each with a player number or the keyboard. A pad
/// with no number has no tag to show.
fn people(f: &Facts, cell: &Cell, state: State, pads: &[PadInfo]) -> Vec<(Who, Stand)> {
    let side = cell.facts.side;
    let focused = state == State::Armed(side) || state == State::At(Spot::Side(side));
    let mut who: Vec<(Who, Stand)> = (cell.facts.pads.iter())
        .map(|&pad| Who::Pad(pad))
        .chain(cell.facts.keyboard.then_some(Who::Keyboard))
        .filter(|w| *w != f.who)
        .map(|w| (w, Stand::Here))
        .collect();
    if focused {
        who.push((f.who, Stand::Lands));
    } else if f.yours == Some(side) {
        who.push((f.who, Stand::Away));
    }
    who.retain(|(w, _)| match w {
        Who::Pad(pad) => pad_of(pads, *pad).is_some_and(|p| p.number.is_some()),
        Who::Keyboard => true,
    });
    who
}

/// `n` tags in rows from `r`'s top left: a row breaks before a tag would cross the cell's air.
fn tag_places(n: usize, r: Rect, k: f64) -> Vec<Rect> {
    let (air, one, gap) = (space::MARK_GAP * k, TAG_ON_STREAM * k, CELL_AIR * k);
    let room = f64::from(r.width()) - 2.0 * air + gap;
    let per_row = ((room / (one + gap)).floor() as usize).max(1);
    (0..n)
        .map(|i| {
            let (row, col) = ((i / per_row) as f64, (i % per_row) as f64);
            let x = f64::from(r.left) + air + col * (one + gap);
            let y = f64::from(r.top) + air + row * (one + gap);
            Rect::from_xywh(x as f32, y as f32, one as f32, one as f32)
        })
        .collect()
}

/// The height `n` tags' rows take in `r`, px.
fn tags_h(n: usize, r: Rect, k: f64) -> f64 {
    let last = tag_places(n, r, k).last().map(|t| t.bottom);
    last.map_or(0.0, |b| f64::from(b - r.top) - space::MARK_GAP * k)
}

/// The least height a cell `r` wide holds `n` tags over one line of words in, px.
fn least_h(n: usize, r: Rect, k: f64) -> f64 {
    let air = space::MARK_GAP * k;
    air + tags_h(n, r, k) + CELL_AIR * k + Type::STRONG.size * k + air
}

/// The tags' height the console drawing measures its room under, for a side that shows the
/// console: the most of any console cell of `r`'s size, so cells of one size place it alike.
fn wire_tags(
    f: &Facts,
    state: State,
    pads: &[PadInfo],
    rects: &[Rect],
    r: Rect,
    k: f64,
) -> Option<f64> {
    let alike =
        |o: &Rect| (o.width() - r.width()).abs() < 1.0 && (o.height() - r.height()).abs() < 1.0;
    let console = f
        .cells
        .iter()
        .zip(rects)
        .filter(|(c, o)| c.facts.plays.is_none() && alike(o));
    console
        .map(|(c, o)| tags_h(people(f, c, state, pads).len(), *o, k))
        .reduce(f64::max)
}

/// Lays out one cell `r`: tags in rows from its top, words at its foot, and, on a side that
/// shows the console, the console drawn small between them where it fits under `wire_tags` of
/// tags and two lines of words. The second line gives way before the words would meet the tags.
#[allow(clippy::too_many_arguments)]
fn lay(
    fonts: &Fonts,
    f: &Facts,
    cell: &Cell,
    state: State,
    pads: &[PadInfo],
    r: Rect,
    k: f64,
    wire_tags: Option<f64>,
) -> Laid {
    let who = people(f, cell, state, pads);
    let places = tag_places(who.len(), r, k);
    let mut tag_box = Rect::new_empty();
    for p in &places {
        tag_box.join(p);
    }
    let tags = who
        .into_iter()
        .zip(places)
        .map(|((w, s), p)| (w, s, p))
        .collect();
    let (air, strong, step) = (space::MARK_GAP * k, Type::STRONG.size * k, LINE_STEP * k);
    let foot = f64::from(r.bottom) - air;
    let under = match tag_box.is_empty() {
        true => f64::from(r.top) + air,
        false => f64::from(tag_box.bottom) + CELL_AIR * k,
    };
    let (first, mut second) = cell_text(fonts, f, cell, state, r, k);
    if foot - second.len() as f64 * step - strong < under {
        second.clear();
    }
    let first_at = foot - second.len() as f64 * step;
    let second = (second.into_iter().enumerate())
        .map(|(i, l)| (l, first_at + (i + 1) as f64 * step))
        .collect();
    let words = Rect::from_ltrb(
        r.left + air as f32,
        (first_at - strong) as f32,
        r.right - air as f32,
        foot as f32,
    );
    let wire = wire_tags
        .filter(|_| cell.facts.plays.is_none())
        .and_then(|th| {
            let room_top = f64::from(r.top) + air + th + air;
            let room_foot = foot - step - strong - air;
            let w = r.width() * WIRE_W;
            let h = f64::from((WIRE_TAB_H + WIRE_GAP + WIRE_TILE_H) * w);
            (h <= room_foot - room_top).then(|| {
                let top = (room_top + room_foot - h) / 2.0;
                Rect::from_xywh(r.center_x() - w / 2.0, top as f32, w, h as f32)
            })
        });
    Laid {
        tags,
        first: (first, first_at),
        second,
        words,
        wire,
    }
}

/// One cell as [`lay`] placed it: who is on it at its top, what it shows at its foot, over
/// the focus. The opener's tag is dashed on its own side while the focus is away, and ringed
/// where the focus stands.
#[allow(clippy::too_many_arguments)]
fn draw_cell(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    pads: &[PadInfo],
    state: State,
    cell: &Cell,
    laid: &Laid,
    k: f64,
) {
    for &(w, stand, at) in &laid.tags {
        match w {
            Who::Pad(pad) => {
                let Some(n) = pad_of(pads, pad).and_then(|p| p.number) else {
                    continue;
                };
                match stand {
                    Stand::Away => dashed_tag(canvas, ui, fonts, Tag::player(n), at, k),
                    _ => tag(canvas, ui, fonts, Tag::player(n), at),
                }
            }
            Who::Keyboard if stand == Stand::Away => {
                keyboard_tag(canvas, &ui.dim(CardState::Held.share(false)), at, k)
            }
            Who::Keyboard => keyboard_tag(canvas, ui, at, k),
        }
        if stand == Stand::Lands {
            tag_ring(canvas, ui, at, k);
        }
    }
    let armed = state == State::Armed(cell.facts.side);
    let (x, w) = (f64::from(laid.words.left), f64::from(laid.words.width()));
    let (one, two) = (fonts.at(Type::STRONG, k), fonts.at(Type::FINE, k));
    let second_ink = if armed { ERROR } else { ui.ink(Tone::SECOND) };
    for (line, at) in &laid.second {
        two.draw_clipped(canvas, line, x, *at, second_ink, w);
    }
    let (first, at) = &laid.first;
    one.draw_clipped(canvas, first, x, *at, ui.ink(Tone::FULL), w);
}

/// Where the opener's tag stands on a cell, beside the players on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stand {
    Here,
    /// On its own side, the focus elsewhere.
    Away,
    /// Where the focus stands.
    Lands,
}

/// The "New side" row: offered, so dashed while the focus is away; its mark and its label
/// centred, and the tag of `lands` beside the label while the focus is on it.
fn new_row(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    lands: Option<Who>,
    pads: &[PadInfo],
    r: Rect,
    k: f64,
) {
    if lands.is_none() {
        let block = corner::BLOCK as f32;
        panel(
            canvas,
            ui,
            r,
            block,
            None,
            PanelStroke::EdgeDashed,
            k as f32,
        );
    }
    let label = fonts.at(Type::CONTROL, k);
    let text = c::console_map_new_side();
    let (mark, gap) = (Type::CONTROL.size * k, space::MARK_GAP * k);
    let tag_side = TAG_ON_STREAM * k;
    let number = match lands {
        Some(Who::Pad(pad)) => pad_of(pads, pad).and_then(|p| p.number),
        _ => None,
    };
    let text_w = f64::from(label.measure(text));
    let tail = number.map_or(0.0, |_| gap + tag_side);
    let mut x = f64::from(r.center_x()) - (mark + gap + text_w + tail) / 2.0;
    let cy = f64::from(r.center_y());
    let ink = ui.ink(Tone::FULL);
    let at = (x + mark / 2.0) as f32;
    icons::draw_icon(
        canvas,
        icons::PLUS,
        at,
        cy as f32,
        mark as f32,
        k as f32,
        ink,
    );
    x += mark + gap;
    label.mid(canvas, text, x, cy, ink);
    if let Some(n) = number {
        let x = x + text_w + gap;
        let at = Rect::from_xywh(
            x as f32,
            (cy - tag_side / 2.0) as f32,
            tag_side as f32,
            tag_side as f32,
        );
        tag(canvas, ui, fonts, Tag::player(n), at);
        tag_ring(canvas, ui, at, k);
    }
}

/// A cell's words as drawn in `r`: the first line, then the lines under it. A warning wraps;
/// a name stays one line.
fn cell_text(
    fonts: &Fonts,
    f: &Facts,
    cell: &Cell,
    state: State,
    r: Rect,
    k: f64,
) -> (String, Vec<String>) {
    let armed = state == State::Armed(cell.facts.side);
    let (first, second) = cell_lines(f, cell, armed);
    let w = r.width() - 2.0 * (space::MARK_GAP * k) as f32;
    let two = fonts.at(Type::FINE, k);
    let second = match second {
        Some(line) if armed => crate::screens::licenses::wrap(&line, w, |t| two.measure(t)),
        Some(line) => vec![line],
        None => Vec::new(),
    };
    (first, second)
}

/// A cell's words: what it shows, then whose it is, the host a game plays on, or that closing
/// it ends its stream.
fn cell_lines(f: &Facts, cell: &Cell, armed: bool) -> (String, Option<String>) {
    let plays = cell.facts.plays.as_ref();
    let first = match plays {
        Some(p) => p.game.clone().unwrap_or_else(|| p.host.clone()),
        None => c::console_map_side_menu().to_owned(),
    };
    let second = if armed {
        Some(c::console_map_ends_stream().to_owned())
    } else if f.yours == Some(cell.facts.side) {
        Some(c::console_map_your_side().to_owned())
    } else {
        plays.filter(|p| p.game.is_some()).map(|p| p.host.clone())
    };
    (first, second)
}

#[cfg(test)]
mod tests;
