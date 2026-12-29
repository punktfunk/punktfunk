//! What Controllers looks like: a row of cards that scrolls sideways, on a split board each side's
//! controllers under a heading of their own, and under the row the focused card's line.
//!
//! The row stays put while the focused card stands whole, with its group and heading where they
//! fit. A heading keeps to the part of the row that shows, as long as its group is in view.

use super::{
    card_line, face, fixed_lines, group, others_lines, sides, steam_in_front, told, Face, Msg,
    PlayersScreen, Target,
};
use crate::glyphs::device_icon;
use crate::model::{BtAdapter, OtherDevice, PadTestState};
use crate::platform::Platform;
use crate::render::{Look, Painted, Painter};
use crate::screens::add_controller::{self as add, AddCard};
use crate::screens::map::{side_name, Plays};
use crate::screens::Ctx;
use crate::theme::{
    corner, space, CardState, Fonts, Frame, PanelStroke, Styled, Tone, Type, ERROR,
};
use crate::view::{prelude::*, Drawn};
use crate::widgets::heading::{draw_to, width, Kind, Lead};
use crate::widgets::pad::{art_for, draw_pad, Drawing};
use crate::widgets::{open_tag, tag, Tag, TAG_ON_CARD};
use pf_client_core::menu_nav::{PadBattery, PadInfo};
use pf_client_core::sides::SideId;
use punktfunk_core::config::GamepadPref;
use skia_safe::{colors, Canvas, Color4f, Rect};
use std::cell::RefCell;
use std::rc::Rc;

/// A card's side, design units: square, the host card's corner. In a short side it keeps its
/// width, so its name stays whole, and loses height down to `CARD_MIN`, where its tag, name and
/// line still stand: the drawing gives way.
const CARD: f64 = 300.0;
const CARD_MIN: f64 = 120.0;
const CARD_CORNER: f64 = corner::nest(corner::BLOCK, space::CARD_INSET);
/// The row's top, in from the screen's content.
const ROW_TOP: f64 = 24.0;
/// Key-device silhouette box, dp, on the no-pads card.
const MARK: f64 = 44.0;
/// A card's mark, the `+` or the `?`: ink, as its title is. The no-pads card's stays at its
/// title's rank.
const MARK_INK: Tone = Tone::TEXT;
/// The pad drawing's widest, dp; the room above the card's text clamps it by height.
const ART_W: f64 = 240.0;
/// A side's heading over its controllers on a split board, dp: its height, and the baseline of
/// its one line, the side's name and whom it plays as.
const HEAD_H: f64 = 34.0;
const HEAD_TITLE: f64 = 14.0;

/// The page.
#[derive(Clone, PartialEq)]
pub(crate) struct Board {
    /// On a split screen each side that has a controller, and the controllers on none.
    groups: Vec<Side>,
    /// Every other card.
    cards: Vec<Card>,
    /// The focused card's line under the row, and every line that can stand there.
    line: Option<String>,
    lines: Vec<String>,
    adapter: BtAdapter,
    /// Back closes the Add card before it leaves the page.
    adding: bool,
}

/// A side's controllers under its heading: the side's name, then on the same line whom it plays as
/// on which host, the profile's face leading.
#[derive(Clone, PartialEq)]
struct Side {
    /// `None` for the controllers on no side yet.
    side: Option<SideId>,
    title: &'static str,
    plays: Option<Plays>,
    cards: Vec<Card>,
}

#[derive(Clone, PartialEq)]
struct Card {
    id: String,
    shows: Shows,
}

#[derive(Clone, PartialEq)]
enum Shows {
    Pad {
        name: String,
        pref: GamepadPref,
        number: Option<u8>,
        battery: Option<PadBattery>,
        /// It takes a number with its next press.
        resting: bool,
        state: CardState,
        /// Its line, and which parts of that warn.
        line: Vec<(String, bool)>,
    },
    /// No controller: the key device that drives instead, and where to look when one is missing.
    NoPads {
        platform: Platform,
        line: &'static str,
    },
    Found {
        name: String,
        pref: GamepadPref,
        line: &'static str,
    },
    Add(AddCard),
    Others {
        icon: &'static str,
        title: String,
        line: String,
    },
    Missing,
}

fn view(board: Board) -> Element {
    let drawings = use_hook(Drawings::default);
    let Board {
        groups,
        cards,
        line,
        lines,
        adding,
        ..
    } = board;
    for card in groups.iter().flat_map(|g| &g.cards).chain(&cards) {
        if let Shows::Pad { pref, .. } | Shows::Found { pref, .. } = card.shows {
            drawings.parse(pref);
        }
    }
    let head = if groups.is_empty() { 0.0 } else { HEAD_H };
    let last = groups.len().saturating_sub(1);
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            onback: move |_| if adding { send(Msg::CloseAdd) },
            column { height: ROW_TOP }
            scroll {
                sideways: true,
                edge: true,
                gap: space::CARD_GAP,
                follow: Follow::AsNeeded,
                height: head + CARD,
                least: head + CARD_MIN,
                // A step along the row would take focus off the card that the pointer is on.
                onwheel: |e: Event<isize>| e.prevent_default(),
                for (i, side) in groups.into_iter().enumerate() {
                    SideCards {
                        key: "{side.side:?}",
                        side,
                        last: i == last,
                        head,
                        drawings: drawings.clone(),
                    }
                }
                for card in cards {
                    BoardCard { key: "{card.id}", card, head, drawings: drawings.clone() }
                }
            }
            column { height: space::CARD_GAP }
            column { fill: true, edge: true,
                paint { fill: true, painter: Painted::new(Under { line, lines }) }
            }
        }
    }
}

#[component]
fn SideCards(side: Side, last: bool, head: f64, drawings: Drawings) -> Element {
    let Side {
        title,
        plays,
        cards,
        ..
    } = side;
    let heading = Heading {
        title,
        plays,
        cards: cards.len(),
        last,
    };
    let top = Pin {
        x: Align::Start,
        y: Align::Start,
        air: 0.0,
    };
    rsx! {
        column { glides: true,
            paint { pin: top, painter: Painted::new(heading) }
            row { grow: true, gap: space::CARD_GAP,
                for card in cards {
                    BoardCard { key: "{card.id}", card, head, drawings: drawings.clone() }
                }
            }
        }
        // One gap more than between two cards.
        column {}
    }
}

#[component]
fn BoardCard(card: Card, head: f64, drawings: Drawings) -> Element {
    let Card { id, shows } = card;
    let [on, ok, hold] = [(); 3].map(|()| id.clone());
    rsx! {
        column { width: CARD, glides: true,
            column { height: head }
            paint {
                id,
                fill: true,
                grow: true,
                focusable: CARD_CORNER,
                painter: Painted::new(CardFace { shows, drawings }),
                onfocus: move |_| send(Msg::On(on.clone())),
                onactivate: move |_| send(Msg::Open(ok.clone())),
                // A hold (OK held, Y, a long press) opens the card's menu as OK does.
                onsecondary: move |_| send(Msg::Open(hold.clone())),
            }
        }
    }
}

impl Drawn for PlayersScreen {
    type Props = Board;
    const COMPONENT: fn(Board) -> Element = view;

    fn props(&self, ctx: &Ctx) -> Board {
        let bluetooth = ctx.console.bluetooth();
        let others = ctx.console.other_devices();
        let shows = |t: Target| match t {
            Target::Pad(i) => pad(&ctx.pads[i], ctx),
            Target::NoPads => Shows::NoPads {
                platform: ctx.device.platform,
                line: match super::missing(ctx) {
                    None => pf_l10n::console::console_pad_none_line(),
                    Some(_) => pf_l10n::console::console_pad_none_line_see_card(),
                },
            },
            Target::Found(i) => {
                let f = &bluetooth.found[i];
                Shows::Found {
                    name: f.name.clone(),
                    pref: f.pref,
                    line: add::found_line(&f.id, bluetooth.pair.as_ref()),
                }
            }
            Target::Add => Shows::Add(self.add_card(ctx)),
            Target::Others => devices(&others),
            Target::Missing(_) => Shows::Missing,
        };
        let sides = sides(ctx);
        let (mut groups, mut cards) = (Vec::<Side>::new(), Vec::new());
        let mut lines: Vec<String> = fixed_lines().map(Into::into).into();
        for (id, t) in self.cards(ctx) {
            lines.extend(self.facts(t, ctx).map(Into::into));
            let card = Card {
                id,
                shows: shows(t),
            };
            let at = match t {
                Target::Pad(i) => group(ctx, &ctx.pads[i]),
                _ => None,
            };
            let Some(at) = at else {
                cards.push(card);
                continue;
            };
            let facts = sides.get(at);
            let side = facts.map(|f| f.side);
            if let Some(group) = groups.last_mut().filter(|g| g.side == side) {
                group.cards.push(card);
                continue;
            }
            groups.push(Side {
                side,
                title: match facts {
                    Some(f) if ctx.split.is_some_and(|s| s.this == f.side) => {
                        pf_l10n::console::console_board_this_side()
                    }
                    Some(f) => side_name(f.part).unwrap_or_default(),
                    None => pf_l10n::console::console_board_no_side(),
                },
                plays: facts.and_then(|f| f.plays.clone()),
                cards: vec![card],
            });
        }
        Board {
            groups,
            cards,
            line: self.facts(self.focused(ctx), ctx).map(Into::into),
            lines,
            adapter: bluetooth.adapter,
            adding: self.adding.is_some(),
        }
    }

    fn on_change(&self, was: &Board, now: &Board) -> Option<Msg> {
        let searching = [was.adapter, now.adapter].contains(&BtAdapter::Searching);
        let searching = (was.adapter != now.adapter).then_some(searching);
        let under = |board: &Board| {
            let on = |c: &Card| Some(&c.id) == self.on.as_ref();
            let mut groups = board.groups.iter();
            groups.find(|g| g.cards.iter().any(on)).map(|g| g.side)
        };
        let regrouped = under(was) != under(now);
        (searching.is_some() || regrouped).then_some(Msg::Reported {
            searching,
            regrouped,
        })
    }
}

/// A controller's card.
fn pad(p: &PadInfo, ctx: &Ctx) -> Shows {
    let face = face(p, steam_in_front(ctx.pads));
    Shows::Pad {
        name: p.name.clone(),
        pref: p.pref,
        number: p.number,
        battery: p.battery,
        resting: face == Face::Resting,
        state: card_state(p, face, in_use(ctx.pads)),
        line: card_line(p, face, told(p, ctx)),
    }
}

/// The card that every other device is folded into.
fn devices(others: &[OtherDevice]) -> Shows {
    let icon = match others.first().map(|d| d.kind.as_str()) {
        Some("mouse") => "mouse",
        Some("remote") => "tv",
        Some("keyboard") => "keyboard",
        _ => "pointer",
    };
    let (title, line) = others_lines(others);
    Shows::Others { icon, title, line }
}

/// A controller card's state: dimmed resting or held, glowing in its colour when it acted last
/// and `players` controllers are in use. One player alone has nothing to tell apart.
pub(super) fn card_state(p: &PadInfo, face: Face, players: usize) -> CardState {
    match (face, p.number.filter(|_| p.acting && players >= 2)) {
        (Face::Resting, _) => CardState::Resting,
        (Face::Held(_), _) => CardState::Held,
        (_, Some(n)) => CardState::Acting(Tag::player(n).colour),
        (_, None) => CardState::Live,
    }
}

/// Controllers in use: those with a number that are not held.
fn in_use(pads: &[PadInfo]) -> usize {
    (pads.iter())
        .filter(|p| p.number.is_some() && p.held.is_none())
        .count()
}

/// The controllers' drawings, parsed once per family: a card is drawn again on every frame.
#[derive(Clone, Default)]
pub(in crate::screens) struct Drawings(Rc<RefCell<Vec<Drawing>>>);

/// All that hold them hold the same ones.
impl PartialEq for Drawings {
    fn eq(&self, _: &Drawings) -> bool {
        true
    }
}

impl Drawings {
    pub(in crate::screens) fn parse(&self, pref: GamepadPref) {
        let art = art_for(Some(pref));
        let mut all = self.0.borrow_mut();
        if !all.iter().any(|d| std::ptr::eq(d.art, art)) {
            all.push(Drawing::new(art));
        }
    }

    /// Draws a controller of the kind `pref` at rest, `scale` px to a unit of its drawing, from the
    /// corner `at`.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::screens) fn draw(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        pref: GamepadPref,
        at: (f64, f64),
        scale: f64,
        k: f64,
    ) {
        let art = art_for(Some(pref));
        let all = self.0.borrow();
        if let Some(d) = all.iter().find(|d| std::ptr::eq(d.art, art)) {
            let rest = PadTestState::default();
            draw_pad(canvas, ui, fonts, d, &rest, None, at.0, at.1, scale, k);
        }
    }
}

/// The focused card's line. It keeps room for the tallest line of the board.
#[derive(PartialEq)]
struct Under {
    line: Option<String>,
    lines: Vec<String>,
}

impl Painter for Under {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let (words, wide) = (fonts.at(Type::CAPTION, k), width.unwrap_or(f32::MAX));
        let tall = |l: &String| words.leading_height(l, colors::BLACK, f64::from(wide) * k);
        let most = self.lines.iter().map(tall).fold(0.0, f64::max);
        (wide, (most / k) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, r: Rect, k: f64, look: &Look) {
        let Some(line) = &self.line else {
            return;
        };
        let (words, ink) = (fonts.at(Type::CAPTION, k), ui.ink(Tone::THIRD));
        let (x, y) = (f64::from(look.room.left), f64::from(r.top));
        words.leading(canvas, line, ink, x, y, look.room.width().into());
    }
}

/// A side's heading over its cards.
#[derive(PartialEq)]
struct Heading {
    title: &'static str,
    plays: Option<Plays>,
    /// How many cards stand under it.
    cards: usize,
    /// No other heading follows.
    last: bool,
}

/// Whom a side plays as on which host, and whether the profile's face leads it.
fn plays_line(p: &Plays) -> (bool, String) {
    match &p.profile {
        Some(name) => (
            true,
            pf_l10n::console::console_board_plays_as(name, &p.host),
        ),
        None => (false, pf_l10n::console::console_board_plays_on(&p.host)),
    }
}

/// Where a heading stands, px in the row: the name from `x` to `name_end`, then the note as
/// `note` shows it, to `end`.
struct HeadAt {
    x: f64,
    name_end: f64,
    note: Note,
    end: f64,
}

/// How much of a heading's note shows.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Note {
    Off,
    /// The profile's dot alone.
    Dot,
    /// Cut with an ellipsis: at least half of it fits.
    Cut,
    Whole,
}

/// How wide a heading is with its note whole, and the note alone, px.
fn head_width(fonts: &Fonts, h: &Heading, k: f64) -> (f64, f64) {
    let name = width(fonts, Kind::Band, false, h.title, k);
    let note = h.plays.as_ref().map_or(0.0, |p| {
        let (lead, line) = plays_line(p);
        width(fonts, Kind::Group, lead, &line, k)
    });
    let gap = if note > 0.0 {
        space::CONTROL_GAP * k
    } else {
        0.0
    };
    (name + gap + note, note)
}

/// The width of the profile's dot alone, px.
fn dot_width(fonts: &Fonts, k: f64) -> f64 {
    use crate::widgets::heading::{width, Kind};
    width(fonts, Kind::Group, true, "", k) - space::MARK_GAP * k
}

/// Lays heading `h` out over its `group` (left, right). Its room starts at the greater of the
/// group's left and `bounds`' left, and ends `CONTROL_GAP` before the next heading, or with
/// none at `bounds`' right, never past it. The side's name stands whole or the heading is not
/// drawn. The note shows with an ellipsis while at least half of it fits; under that the
/// profile's dot stands alone where it fits, else the name alone. A group out of view has none.
fn place_head(
    fonts: &Fonts,
    h: &Heading,
    (left, right): (f64, f64),
    bounds: (f64, f64),
    k: f64,
) -> Option<HeadAt> {
    let gap = space::CONTROL_GAP * k;
    let x = left.max(bounds.0);
    // The next group starts two card gaps on.
    let next = right + (2.0 * space::CARD_GAP) * k - gap;
    let room = if h.last { bounds.1 } else { next.min(bounds.1) };
    let name_end = x + width(fonts, Kind::Band, false, h.title, k);
    if right <= bounds.0 || name_end > room {
        return None;
    }
    let from = name_end + gap;
    let (_, full) = head_width(fonts, h, k);
    let profile = h.plays.as_ref().is_some_and(|p| p.profile.is_some());
    let dot = dot_width(fonts, k);
    let (note, end) = if full == 0.0 {
        (Note::Off, name_end)
    } else if from + full <= room {
        (Note::Whole, from + full)
    } else if from + full / 2.0 <= room {
        (Note::Cut, room)
    } else if profile && from + dot <= room {
        (Note::Dot, from + dot)
    } else {
        (Note::Off, name_end)
    };
    Some(HeadAt {
        x,
        name_end,
        note,
        end,
    })
}

impl Heading {
    /// Where it stands, for a group that starts at `left` in a row that shows in `view`.
    fn place(&self, fonts: &Fonts, ui: &Frame, left: f64, view: Rect, k: f64) -> Option<HeadAt> {
        let right = left + self.across() * k;
        let bounds = (
            f64::from(view.left) + ui.edge(k),
            f64::from(view.right) - space::CONTROL_GAP * k,
        );
        place_head(fonts, self, (left, right), bounds, k)
    }

    /// How wide its cards are together, dp.
    fn across(&self) -> f64 {
        self.cards as f64 * (CARD + space::CARD_GAP) - space::CARD_GAP
    }
}

impl Painter for Heading {
    /// As wide as its cards, along which it goes, or as itself: the row makes room for all of that.
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let own = head_width(fonts, self, k).0 / k;
        (self.across().max(own) as f32, HEAD_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, r: Rect, k: f64, look: &Look) {
        let Some(at) = self.place(fonts, ui, look.room.left.into(), look.view, k) else {
            return;
        };
        let base = f64::from(r.top) + HEAD_TITLE * k;
        let name = (at.x, f64::INFINITY);
        draw_to(
            canvas,
            ui,
            fonts,
            Kind::Band,
            None,
            self.title,
            name,
            base,
            k,
        );
        let Some(p) = self.plays.as_ref().filter(|_| at.note != Note::Off) else {
            return;
        };
        let (lead, line) = plays_line(p);
        let line = if at.note == Note::Dot {
            String::new()
        } else {
            line
        };
        let face = |canvas: &Canvas, f: Rect| {
            let (cx, cy, r) = (f.center_x(), f.center_y(), f64::from(f.width()) / 2.0);
            let name = p.profile.as_deref().unwrap_or_default();
            crate::widgets::avatar::draw_face(canvas, ui, fonts, name, None, None, cx, cy, r);
        };
        let lead = lead.then_some(&face as Lead);
        // Only a cut note ends at its room: a whole one is not cut by a rounding.
        let right = if at.note == Note::Cut {
            at.end
        } else {
            f64::INFINITY
        };
        let note = (at.name_end + space::CONTROL_GAP * k, right);
        draw_to(canvas, ui, fonts, Kind::Group, lead, &line, note, base, k);
    }
}

/// A card on the row: a controller drawn at rest under its number's tag, with its name and its
/// line, or for any other card an icon, a title and a line.
#[derive(PartialEq)]
struct CardFace {
    shows: Shows,
    drawings: Drawings,
}

impl Painter for CardFace {
    /// The row says how large it is.
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, r: Rect, k: f64, _: &Look) {
        let state = match &self.shows {
            Shows::Pad { state, .. } => *state,
            Shows::Found { .. } | Shows::Add(_) => CardState::Offered,
            Shows::NoPads { .. } | Shows::Others { .. } | Shows::Missing => CardState::Live,
        };
        // "Not showing?" is a way to help, not a thing on the row: the quiet edge.
        let edge = match self.shows {
            Shows::Missing => PanelStroke::QUIET,
            _ => PanelStroke::Edge,
        };
        let ui = &crate::theme::card(canvas, ui, r, CARD_CORNER as f32, edge, state, k as f32);
        let on = On {
            canvas,
            ui,
            fonts,
            r,
            k,
        };
        match &self.shows {
            Shows::Pad {
                name,
                pref,
                number,
                battery,
                resting,
                line,
                ..
            } => {
                self.art(&on, *pref);
                // The number's tag, or the dashed place a number takes; the battery on the tag's
                // centre line.
                let square = on.tag();
                match number {
                    Some(n) => tag(canvas, ui, fonts, Tag::player(*n), square),
                    None if *resting => open_tag(canvas, ui, square, k),
                    None => {}
                }
                if let Some(b) = battery {
                    let x = f64::from(r.right) - (space::CARD_INSET + 22.0) * k;
                    let cy = square.center_y().into();
                    crate::glyphs::battery_pip(canvas, ui, x, cy, 22.0 * k, k, *b);
                }
                on.title(Type::TILE, name, Tone::FULL);
                let ink = |warn: bool| if warn { ERROR } else { ui.ink(Tone::SECOND) };
                let parts: Vec<_> = (line.iter()).map(|(s, w)| (s.as_str(), ink(*w))).collect();
                let (words, at) = (fonts.at(Type::CAPTION, k), (on.left(), on.base()));
                draw_parts(canvas, words, &parts, at, ui.ink(Tone::SECOND), on.wide());
            }
            Shows::NoPads { platform, line } => {
                let (mark, ink) = (device_icon(None, *platform), ui.ink(Tone::SECOND));
                crate::glyphs::pad_mark(canvas, mark, on.left(), on.mark(), MARK * k, k, ink);
                on.title(
                    Type::NAME,
                    pf_l10n::console::console_pad_none_title(),
                    Tone::SECOND,
                );
                on.line(line, Tone::THIRD);
            }
            Shows::Found { name, pref, line } => {
                self.art(&on, *pref);
                open_tag(canvas, ui, on.tag(), k);
                on.title(Type::TILE, name, Tone::FULL);
                on.line(line, Tone::SECOND);
            }
            Shows::Add(add) => on.add(add),
            Shows::Others { icon, title, line } => on.plain(icon, title, line),
            Shows::Missing => on.plain(
                "circle-help",
                pf_l10n::console::console_pad_grants_card_title(),
                pf_l10n::console::console_pad_grants_card_line(),
            ),
        }
    }
}

impl CardFace {
    /// A controller of the kind `pref`: it fills the room above the text block, centred.
    fn art(&self, on: &On, pref: GamepadPref) {
        let (art, k) = (art_for(Some(pref)), on.k);
        let room = on.base() - 44.0 * k - on.top();
        let scale = (ART_W * k / f64::from(art.w)).min(room / f64::from(art.h));
        let (w, h) = (f64::from(art.w) * scale, f64::from(art.h) * scale);
        let at = (
            f64::from(on.r.center_x()) - w / 2.0,
            on.top() + (room - h) / 2.0,
        );
        (self.drawings).draw(on.canvas, on.ui, on.fonts, pref, at, scale, k);
    }
}

/// A card that is being drawn: where its parts stand on it, px.
struct On<'a> {
    canvas: &'a Canvas,
    /// Dimmed as the card's state has it.
    ui: &'a Frame,
    fonts: &'a Fonts,
    r: Rect,
    k: f64,
}

impl On<'_> {
    fn left(&self) -> f64 {
        f64::from(self.r.left) + space::CARD_INSET * self.k
    }

    fn top(&self) -> f64 {
        f64::from(self.r.top) + space::CARD_INSET * self.k
    }

    fn wide(&self) -> f64 {
        f64::from(self.r.width()) - 2.0 * space::CARD_INSET * self.k
    }

    /// The baseline of its line, the last thing on it.
    fn base(&self) -> f64 {
        f64::from(self.r.bottom) - space::CARD_INSET * self.k
    }

    /// The middle of its mark.
    fn mark(&self) -> f64 {
        self.top() + 16.0 * self.k
    }

    /// The square of its tag.
    fn tag(&self) -> Rect {
        let side = (TAG_ON_CARD * self.k) as f32;
        Rect::from_xywh(self.left() as f32, self.top() as f32, side, side)
    }

    fn title(&self, style: Type, words: &str, tone: Tone) {
        let (x, y) = (self.left(), self.base() - 22.0 * self.k);
        let font = self.fonts.at(style, self.k);
        font.draw_clipped(self.canvas, words, x, y, self.ui.ink(tone), self.wide());
    }

    fn line(&self, words: &str, tone: Tone) {
        let font = self.fonts.at(Type::CAPTION, self.k);
        let (x, y) = (self.left(), self.base());
        font.draw_clipped(self.canvas, words, x, y, self.ui.ink(tone), self.wide());
    }

    /// An icon, a title and a line: a card that is not a pad.
    fn plain(&self, icon: &str, title: &str, line: &str) {
        if let Some(icon) = crate::icons::by_name(icon) {
            let (side, k, ink) = (MARK * 0.62 * self.k, self.k as f32, self.ui.ink(MARK_INK));
            let (x, y) = ((self.left() + side / 2.0) as f32, self.mark() as f32);
            crate::icons::draw_icon(self.canvas, icon, x, y, side as f32, k, ink);
        }
        self.title(Type::NAME, title, Tone::FULL);
        self.line(line, Tone::THIRD);
    }

    /// Under the icon, above the title: the warning before OK, or while it searches what each
    /// family's pair button is called. A search line that would reach the title is left out. The
    /// warning always stands: in a short card it rises toward the top, and where it reaches the
    /// icon's place the icon gives way.
    fn add(&self, add: &AddCard) {
        let k = self.k;
        let (words, ink) = (self.fonts.at(Type::CAPTION, k), self.ui.ink(Tone::SECOND));
        let (x, wide) = (self.left(), self.wide());
        let (top, floor) = (self.top() + 52.0 * k, self.base() - (22.0 + 28.0) * k);
        let tall = |said: &str| words.leading_height(said, ink, wide);
        let warn = add.warn.map(|w| (w, (floor - tall(w)).min(top)));
        let under_icon = self.mark() + (MARK * 0.62 / 2.0 + space::MARK_GAP) * k;
        let icon = match warn {
            Some((_, y)) if y < under_icon => "",
            _ => add.icon,
        };
        self.plain(icon, add.title, add.line);
        if let Some((warn, y)) = warn {
            words.leading(self.canvas, warn, ink, x, y.max(self.top()), wide);
        } else if add.howto {
            let mut y = top;
            for said in &add::howto() {
                if y + tall(said) > floor {
                    break;
                }
                y += words.leading(self.canvas, said, ink, x, y, wide) + 6.0 * k;
            }
        }
    }
}

/// `parts` on one line from `x` at `base`, a dot in `dot` between them, cut at `max_w`.
fn draw_parts(
    canvas: &Canvas,
    text: Styled,
    parts: &[(&str, Color4f)],
    (x, base): (f64, f64),
    dot: Color4f,
    max_w: f64,
) {
    const SEPARATOR: &str = " \u{b7} ";
    let mut at = x;
    for (i, (said, ink)) in parts.iter().enumerate() {
        if i > 0 {
            text.draw_clipped(canvas, SEPARATOR, at, base, dot, x + max_w - at);
            at += f64::from(text.measure(SEPARATOR));
        }
        if at >= x + max_w {
            return;
        }
        text.draw_clipped(canvas, said, at, base, *ink, x + max_w - at);
        at += f64::from(text.measure(said));
    }
}

#[cfg(test)]
mod tests;
