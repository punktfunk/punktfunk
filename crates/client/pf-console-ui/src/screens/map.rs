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

use super::Outbox;
use crate::art::Pic;
use crate::glyphs::{Hint, HintKey};
use crate::pointer::{Pointer, PointerKind};
use crate::shell::BOTTOM_BAND;
use crate::theme::{Fonts, Frame};
use crate::view::Host;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, PadInfo};
use pf_client_core::profiles::ProfilePick;
pub use pf_client_core::sides::MapAction;
use pf_client_core::sides::{Rect as Part, SideId, Sides, Who};
use pf_l10n::console as c;
use skia_safe::{Canvas, Rect};
use std::collections::HashMap;

mod view;

/// The screen the map lays the sides out on, px: the screen in small keeps 16:9.
pub(crate) const SCREEN: (u32, u32) = (1600, 900);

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

/// The host that one side is on, and who plays on each paired host, for a side whose picks the
/// device does not store. They start as what the device has stored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Picks {
    /// The id of the host's record. `None` until the side knows the hosts.
    pub host: Option<String>,
    /// By the host's fingerprint. `None` is "Always ask".
    pub people: HashMap<String, Option<ProfilePick>>,
}

/// The sides, as the run loop tells each console, and the side this console draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Split {
    pub this: SideId,
    pub sides: Vec<SideFacts>,
    /// What this side picked for itself. `None` where it goes by what the device has stored.
    pub picks: Option<Picks>,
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
        Split {
            this,
            sides,
            picks: None,
        }
    }

    /// This side is the one that has been open longest. The device stores its picks and no other
    /// side's.
    pub(crate) fn stores(&self) -> bool {
        self.sides.iter().all(|f| self.this <= f.side)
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
    /// The mouse came there.
    On(Spot),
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

    /// The spot the stick reaches from `from` going `dir`, ranked as the tree ranks its own.
    fn toward(&self, from: Spot, dir: MenuDir) -> Option<Spot> {
        let at = self.place(from)?;
        let new = self.offers_new().then_some(Spot::New);
        let spots = (self.cells.iter().map(|c| Spot::Side(c.facts.side))).chain(new);
        spots
            .filter(|s| *s != from)
            .filter_map(|s| crate::render::score(at, self.place(s)?, dir).map(|rank| (rank, s)))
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
        Input::On(spot) => (State::At(spot), None),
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
    /// The compact one stands in a side that shows the console ([`Self::stands`]).
    on_console: bool,
    host: Host<view::ViewProps>,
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
        let mut host = Host::new(view::View);
        host.tree().land_in_place();
        Map {
            facts,
            state,
            on_console: false,
            host,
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
    /// button, and outside the card is Back. The mouse takes focus along, and a wheel or a drag does
    /// no more than that.
    pub(crate) fn point(&mut self, mut p: Pointer) -> Option<MapAction> {
        if p.kind == PointerKind::Back {
            return self.input(Input::Back);
        }
        // What took a press hears of its end.
        let presses = [
            PointerKind::Press,
            PointerKind::Release,
            PointerKind::Cancel,
        ];
        if !presses.contains(&p.kind) {
            p.kind = PointerKind::Move;
        }
        let shown = self.host.shown().clone()?;
        let Map {
            facts, state, host, ..
        } = self;
        let mut did = None;
        host.pointer(shown, p, &mut Outbox::default(), |input: Input, _| {
            let (to, action) = step(*state, input, facts);
            *state = to;
            did = did.or(action);
            None
        });
        did
    }

    /// The card, px, where the last frame drew it.
    #[cfg(test)]
    pub(crate) fn card(&mut self) -> Rect {
        self.host.tree().modal_rect().expect("a card")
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

    /// Where in `area`, px, of a window the map stands, of one whose last [`BOTTOM_BAND`] is left out.
    /// The compact one stands in a side that shows the console and has room for it, else at the foot of
    /// the picture. Another map has all of its side.
    pub(crate) fn stands(&mut self, area: Rect, k: f64) -> Rect {
        if !self.facts.compact {
            return area;
        }
        let (sx, sy) = (
            f64::from(area.width()) / f64::from(SCREEN.0),
            (f64::from(area.height()) + BOTTOM_BAND * k) / f64::from(SCREEN.1),
        );
        let place = |part: Part| {
            let [x, y, w, h] = [part.x, part.y, part.w, part.h].map(f64::from);
            let (at, size) = ((x * sx, y * sy), (w * sx, h * sy));
            Rect::from_xywh(at.0 as f32, at.1 as f32, size.0 as f32, size.1 as f32)
                .with_offset((area.left, area.top))
        };
        let holds = |r: &Rect| {
            let (w, h) = view::COMPACT_ROOM;
            f64::from(r.width()) >= w * k && f64::from(r.height()) >= h * k
        };
        let consoles = self.facts.cells.iter().filter(|c| c.facts.plays.is_none());
        let console = consoles.map(|c| place(c.facts.part)).find(holds);
        self.on_console = console.is_some();
        console.unwrap_or(area)
    }

    /// Brings the component and its focus to the map's state. Takes what [`Self::draw`] does.
    fn show(
        &mut self,
        ui: &Frame,
        area: Rect,
        top: f32,
        pads: &[PadInfo],
        k: f64,
    ) -> view::ViewProps {
        let video = match self.facts.compact {
            true => !self.on_console,
            false => top <= area.top,
        };
        let clear = f64::from(top - area.top) / k;
        let props = view::props(self, video, ui.glyphs, clear, pads, k);
        let focus = match self.state {
            State::At(spot) => spot,
            State::Armed(side) => Spot::Side(side),
        };
        self.host.show(props.clone());
        // The state says where focus is, so what the tree says of its way there is no news.
        let mut fx = Outbox::default();
        self.host
            .focus(&view::id(focus), &mut fx, |_: Input, _| None);
        props
    }

    /// Whether [`Self::draw`] would draw something else than it last did.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn needs_frame(
        &mut self,
        ui: &Frame,
        fonts: &Fonts,
        area: Rect,
        top: f32,
        pads: &[PadInfo],
        k: f64,
    ) -> bool {
        self.show(ui, area, top, pads, k);
        self.host.tree().needs_frame(ui, fonts, area, k)
    }

    /// Draws the map in `area`, px: in a console's part as a modal sheet, or over a stream, where the
    /// compact one rises into place. A card that would cover the band over `top`, px, stands under it.
    /// Over a stream there is no such band, and `top` is that of `area`. `pads` names the controllers
    /// and their numbers.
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
        let props = self.show(ui, area, top, pads, k);
        let after = |_: &mut Host<_>, _: Input| props.clone();
        let (host, first) = (&mut self.host, props.clone());
        Host::frame(host, |h| h, first, canvas, ui, fonts, area, k, dt, after);
    }
}

/// The picture of what `plays`, where a console has loaded it at the scale `k`.
pub(crate) fn picture(plays: &Plays, k: f64) -> Option<Pic> {
    let title = title_of(plays)?;
    crate::art::shared_cover(&plays.fp_hex, &title, k).map(Pic)
}

/// The id of the game that `plays`, as its host's library has it: the host says what it runs for this
/// device.
#[cfg(all(not(test), feature = "desktop", any(target_os = "linux", windows)))]
fn title_of(plays: &Plays) -> Option<String> {
    let game = plays.game.as_ref()?;
    let ours = pf_client_core::library::running(&plays.fp_hex).into_iter();
    let ours: Vec<_> = ours.filter(|g| g.streamed_here()).collect();
    // Two sides can play on one host, so the name says which game is this side's.
    let named = ours.iter().find(|g| g.title == *game);
    let only = (ours.len() == 1).then(|| &ours[0]);
    named.or(only)?.app_id.clone()
}

/// A test names a cover as its game is called.
#[cfg(test)]
fn title_of(plays: &Plays) -> Option<String> {
    plays.game.clone()
}

/// Elsewhere nothing asks a host what it runs.
#[cfg(not(any(test, all(feature = "desktop", any(target_os = "linux", windows)))))]
fn title_of(_: &Plays) -> Option<String> {
    None
}

/// The controller with this handle.
fn pad_of(pads: &[PadInfo], handle: u32) -> Option<&PadInfo> {
    let id = handle.to_string();
    pads.iter().find(|p| p.id == id)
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

/// Who stands on a cell, the opener last.
fn people(f: &Facts, cell: &Cell, state: State) -> Vec<(Who, Stand)> {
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
    who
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

/// A cell's words: what it shows, then the host a game plays on, whose it is, or that closing it ends
/// its stream.
fn cell_lines(f: &Facts, cell: &Cell, armed: bool) -> (String, Option<String>) {
    let plays = cell.facts.plays.as_ref();
    let first = match plays {
        Some(p) => p.game.clone().unwrap_or_else(|| p.host.clone()),
        None => c::console_map_side_menu().to_owned(),
    };
    let second = if armed {
        Some(c::console_map_ends_stream().to_owned())
    } else if let Some(p) = plays.filter(|p| p.game.is_some()) {
        Some(p.host.clone())
    } else {
        (f.yours == Some(cell.facts.side)).then(|| c::console_map_your_side().to_owned())
    };
    (first, second)
}

#[cfg(test)]
mod tests;
