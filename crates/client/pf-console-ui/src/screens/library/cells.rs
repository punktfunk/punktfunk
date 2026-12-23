//! The grid of titles: the launchers' rows and the games' rows, each under its heading, drawn by a
//! component that holds only the rows in view.
//!
//! A step goes by [`GridShape`]: it counts in titles, so a short row keeps the column focus came
//! from, and a page lands on a row nobody has drawn. The tree only shows where that is.
//!
//! The grid is one line of the Games screen and scrolls with the others in the screen's own list.
//! The screen places it there and tells it what shows ([`Host::within`]).

use super::card;
use crate::anim::{ENTER_RISE, ENTER_SCALE};
use crate::grid::{grid_col_hint, grid_step, GridDir, GridShape, StepResult};
use crate::library::LibraryGame;
use crate::render::{Look, Painted, Painter};
use crate::theme::{corner, CardState, Fonts, Frame};
use crate::view::prelude::*;
use crate::view::Host;
use crate::widgets::heading;
use pf_client_core::menu_nav::MenuPulse;
use skia_safe::{Canvas, Image, Rect};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Msg {
    Go(GridDir),
    /// A pointer brought focus to this title.
    Reached(usize),
    /// A tap on the title with focus.
    Open,
    /// This part of the grid needs these of its rows.
    Needs(usize, Span),
}

/// Where the grid is, beside its cursor: that is the screen's, as the coverflow goes by it too.
#[derive(Default)]
pub(super) struct State {
    /// Columns the last frame drew. `None` until then: nobody can know the count.
    pub(super) cols: Option<usize>,
    /// Last chosen column, carried across vertical moves ([`grid_col_hint`]).
    pub(super) col: usize,
    /// The rows each part last asked for. A cell, as the screen's lines borrow it when they do.
    held: std::cell::Cell<[Span; 2]>,
}

impl State {
    /// The pulse is a move's.
    pub(super) fn step(
        &mut self,
        msg: Msg,
        cursor: &mut i32,
        shape: GridShape,
    ) -> Option<MenuPulse> {
        match msg {
            Msg::Go(dir) => match grid_step(*cursor, shape, self.col, dir) {
                StepResult::Moved(to) => {
                    self.col = grid_col_hint(shape, self.col, dir, to);
                    *cursor = to;
                    return Some(MenuPulse::Move);
                }
                StepResult::Boundary => return Some(MenuPulse::Boundary),
            },
            Msg::Reached(i) if i < shape.len => {
                *cursor = i as i32;
                self.col = shape.cell_of(i).1;
            }
            Msg::Needs(part, rows) => self.hold(part, rows),
            Msg::Reached(_) | Msg::Open => {}
        }
        None
    }

    /// Part `part` needs `rows`.
    pub(super) fn hold(&self, part: usize, rows: Span) {
        let mut held = self.held.get();
        held[part] = rows;
        self.held.set(held);
    }

    /// The rows of part `part`, `count` long, for the component to hold: what shows, and those
    /// round row `on`, where that is one of them.
    pub(super) fn rows(&self, part: usize, count: usize, on: Option<usize>) -> Vec<usize> {
        let held = self.held.get()[part];
        held.with(on.unwrap_or(held.from), count).collect()
    }
}

/// The node title `i` is drawn at.
pub(super) fn cell_id(i: usize) -> String {
    i.to_string()
}

/// Rows under one heading.
#[derive(Clone, PartialEq)]
pub(super) struct Part {
    pub(super) heading: Heading,
    /// How high the heading's band is, design units.
    pub(super) head: f64,
    /// How many rows there are, and those it holds.
    pub(super) count: usize,
    pub(super) rows: Vec<(usize, Vec<Entry>)>,
}

#[derive(Clone, PartialEq)]
pub(super) struct Entry {
    pub(super) title: usize,
    pub(super) face: Painted,
    /// How many steps after the first it arrives, while the grid does.
    pub(super) steps: Option<usize>,
}

/// Design units.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Sizes {
    pub(super) width: f64,
    pub(super) cell: (f64, f64),
    /// Between two columns, and between two rows.
    pub(super) gap: (f64, f64),
}

impl ViewProps {
    /// The titles it holds a card for, in the order of their nodes.
    pub(super) fn titles(&self) -> Vec<usize> {
        let rows = self.parts.iter().flat_map(|p| &p.rows);
        rows.flat_map(|r| &r.1).map(|c| c.title).collect()
    }
}

#[component]
pub(super) fn View(sizes: Sizes, parts: Vec<Part>) -> Element {
    ran();
    rsx! {
        column {
            width: sizes.width,
            recoil: Recoil::Drawn,
            for (n, part) in parts.into_iter().enumerate() {
                paint {
                    key: "{n}",
                    fill: true,
                    height: part.head,
                    painter: Painted::new(part.heading),
                }
                window {
                    count: part.count,
                    extent: sizes.cell.1,
                    gap: sizes.gap.1,
                    onrange: move |e: Event<Span>| send(Msg::Needs(n, *e.data())),
                    for (at, cells) in part.rows {
                        Line { key: "{at}", at, cells, sizes }
                    }
                }
            }
            column { height: sizes.gap.1 }
        }
    }
}

/// One row.
#[component]
fn Line(at: usize, cells: Vec<Entry>, sizes: Sizes) -> Element {
    ran();
    rsx! {
        row {
            at,
            gap: sizes.gap.0,
            for cell in cells {
                paint {
                    key: "{cell.title}",
                    id: cell_id(cell.title),
                    width: sizes.cell.0,
                    height: sizes.cell.1,
                    focusable: corner::COVER,
                    aims: true,
                    painter: cell.face,
                    enter: cell.steps.map(Enter::Cell),
                    onfocus: move |_| send(Msg::Reached(cell.title)),
                    onactivate: |_| send(Msg::Open),
                }
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How often a component of the grid ran on this test's thread.
    pub(super) static RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn ran() {
    #[cfg(test)]
    RUNS.set(RUNS.get() + 1);
}

/// A title's card.
#[derive(Clone)]
pub(super) struct Cell {
    pub(super) games: Arc<Vec<LibraryGame>>,
    pub(super) game: usize,
    pub(super) art: Option<Image>,
    /// The line under the title ([`card::meta`]).
    pub(super) meta: String,
    /// The cover's height, design units.
    pub(super) cover: f64,
    /// The captions' width where that is wider than the card, design units, else 0.
    pub(super) caption: f64,
    /// It rests on a hidden shelf, there to bring back and not to play.
    pub(super) resting: bool,
    /// The grid has not started to arrive.
    pub(super) waits: bool,
}

impl PartialEq for Cell {
    /// A list is equal to itself alone: a new one may differ in any title.
    fn eq(&self, other: &Cell) -> bool {
        let rest = |c: &Cell| (c.game, c.cover, c.caption, c.resting, c.waits);
        let art = |c: &Cell| c.art.as_ref().map(Image::unique_id);
        Arc::ptr_eq(&self.games, &other.games)
            && rest(self) == rest(other)
            && art(self) == art(other)
            && self.meta == other.meta
    }
}

impl Painter for Cell {
    /// Its row says how large it is.
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let Some(game) = self.games.get(self.game).filter(|_| !self.waits) else {
            return;
        };
        let came = look.arrived;
        let grown = (ENTER_SCALE + (1.0 - ENTER_SCALE) * came.travel) as f32;
        let (cx, cy) = (rect.center_x(), rect.center_y());
        let rise = ((1.0 - came.travel) * ENTER_RISE * k) as f32;
        canvas.save();
        canvas.translate((cx, cy + rise));
        canvas.scale((grown, grown));
        canvas.translate((-cx, -cy));
        let state = match self.resting {
            true => CardState::Resting,
            false => CardState::Live,
        };
        let card = card::Card {
            game,
            art: self.art.as_ref(),
            title: &game.title,
            meta: &self.meta,
            focused: look.on,
            caption_w: self.caption * k,
        };
        let ink = came.fade as f32 * state.share(look.on);
        card.paint(canvas, ui, fonts, rect, self.cover * k, k, ink);
        canvas.restore();
    }
}

/// The words over a part, if it has any, on a baseline so far under its band's top, design units.
#[derive(Clone, PartialEq)]
pub(super) struct Heading(pub(super) Option<&'static str>, pub(super) f64);

impl Painter for Heading {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let Some(words) = self.0 else {
            return;
        };
        let (x, y) = (f64::from(rect.left), f64::from(rect.top) + self.1 * k);
        heading::draw(canvas, ui, fonts, heading::Kind::Band, None, words, x, y, k);
    }
}

/// Stands focus on title `on`, or nowhere in the grid. The caller moved it, so nobody hears of it.
pub(super) fn stand(view: &mut Host<ViewProps>, on: Option<usize>) {
    let found = on.is_some_and(|i| view.tree().focus_on(&cell_id(i), &mut |_, _| false));
    if !found {
        view.tree().leave();
    }
}
