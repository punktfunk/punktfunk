//! What the page that asks who plays looks like: the question in the middle of the screen, a line
//! under it where there is something to say, the circles and Remember. The page scrolls as one where
//! that is more than the screen holds.

use super::{Mode, Msg, On, ProfilesScreen, State};
use crate::render::{Absent, Enter, Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{size, space, stroke, CardState, Fonts, Frame, Tone, Type};
use crate::view::kit::{broken, page_edge, Button, Pill, Statement, StatementPage, Trail};
use crate::view::{prelude::*, Drawn};
use crate::widgets::avatar::{draw_ask, draw_face};
use crate::widgets::Size;
use pf_client_core::profiles::{takeover, ListedProfile, UnlockNeed};
use skia_safe::{Canvas, Rect};
use std::rc::Rc;

/// What a circle and its words have beside the next ones, and the least of it that keeps two focus
/// plates apart.
const CELL_W: f64 = 170.0;
const CELL_LEAST: f64 = 142.0;
/// From a circle to its name.
const CAPTION_AIR: f64 = 14.0;
/// A circle's words: the baselines of its name and of the first line under it, the room of both, what
/// each further line takes, and the most of them that one note goes on over.
const NAME_BASE: f64 = 17.0;
const LINE_BASE: f64 = 36.0;
const CAPTION: f64 = 40.0;
const LINE_H: f64 = 16.0;
const NOTE_LINES: usize = 3;
/// How far a notch of a wheel scrolls the circles.
const NOTCH: f64 = 80.0;
/// The ring round the current pick: the foreground at this strength.
const CHOSEN_RING: f32 = 0.9;
/// Remember's pill, and the air over it.
const REMEMBER_H: f64 = 44.0;
const REMEMBER_AIR: f64 = 48.0;

/// One circle and what stands under it.
#[derive(Clone, PartialEq)]
pub(crate) struct Cell {
    /// `None` is Ask every time.
    who: Option<ListedProfile>,
    /// The notes under its name, two at most: what the host says of it, when its seat was last used,
    /// that it is locked.
    notes: Vec<String>,
    /// What the host does now.
    chosen: bool,
    /// The share of its ink it keeps.
    share: f32,
    says: String,
}

/// `at` is what has focus, or gets it as it comes.
#[component]
pub(crate) fn View(
    /// What the page asks.
    asks: String,
    line: Option<String>,
    waits: bool,
    failed: bool,
    faces: Vec<Cell>,
    /// Remember's switch, where there is one.
    remember: Option<bool>,
    at: On,
) -> Element {
    let none = faces.is_empty();
    let mut room = use_signal(|| None::<(f64, f64)>);
    rsx! {
        column { fill: true, grow: true, least: 0.0, wheel: NOTCH,
            column { fill: true, grow: true, least: 0.0,
                onroom: move |e: Event<(f64, f64)>| room.set(Some(*e.data())),
                // A page with circles is another one than the page that waits for them: the one goes as
                // the other comes, and nothing on either moves.
                for (shows, room) in room().map(|room| ((waits, failed, none), room)) {
                    column {
                        key: "{shows:?}",
                        fill: true,
                        grow: true,
                        least: 0.0,
                        enter: Enter::From(Absent::FADED),
                        exit: Absent::FADED,
                        StatementPage { middle: true, room,
                            Statement { sentence: asks.clone(), line: line.clone(), style: Type::HERO, middle: true, loading: waits,
                                if failed {
                                    Button {
                                        id: "retry",
                                        label: pf_l10n::common::common_retry(),
                                        first: true,
                                        large: true,
                                        autofocus: at == On::Retry,
                                        aims: at == On::Retry,
                                        onpress: |()| send(Msg::Retry),
                                        onfocus: |()| send(Msg::On(On::Retry)),
                                    }
                                }
                            }
                            // Focus waits here for the circles, and nothing shows it. It has the room of a
                            // row of them, so that the question stands about where it does with them.
                            if none && !failed {
                                paint {
                                    fill: true,
                                    height: size::FACE_PAGE + CAPTION_AIR + CAPTION,
                                    bare: true,
                                    focusable: matches!(at, On::Face(_)).then_some(0.0),
                                    autofocus: true,
                                    painter: Painted::new(Nobody),
                                    onactivate: |_| send(Msg::Pick(0)),
                                }
                            }
                            if !none {
                                column { height: space::CARD_GAP }
                                Circles { faces: faces.clone(), wide: room.0 - 2.0 * page_edge(room.0), at }
                            }
                            if let Some(on) = remember {
                                column { height: REMEMBER_AIR }
                                Pill {
                                    id: "remember",
                                    size: Size::Own(REMEMBER_H),
                                    label: pf_l10n::client::profile_remember_device(),
                                    trail: Trail::Switch(on),
                                    onpress: |()| send(Msg::Remember),
                                    onfocus: |()| send(Msg::On(On::Remember)),
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The circles, as many in a row as have room in `wide`.
#[component]
fn Circles(faces: Vec<Cell>, wide: f64, at: On) -> Element {
    // One height for every caption, so the rows stay level.
    let notes = Rc::new(faces.iter().map(|c| c.notes.clone()).collect::<Vec<_>>());
    let cols = (wide + space::GRID_GAP) / (CELL_LEAST + space::GRID_GAP);
    let cols = (cols as usize).clamp(1, faces.len());
    let gaps = space::GRID_GAP * (cols - 1) as f64;
    let width = ((wide - gaps) / cols as f64).min(CELL_W);
    rsx! {
        // Up and Down stay among the circles while a row lies ahead. Left and Right never leave them.
        // By its id the group goes back to the circle that had focus last.
        for cols in [cols] {
            column { key: "{cols}", id: "circles", center: true, gap: space::CARD_GAP, group: Group::Column, line: true,
                for (r, row) in faces.chunks(cols).enumerate() {
                    row { gap: space::GRID_GAP,
                        for (i, cell) in row.iter().enumerate().map(|(c, cell)| (r * cols + c, cell)) {
                            Circle { cell: cell.clone(), i, notes: notes.clone(), width, autofocus: at == On::Face(i) }
                        }
                    }
                }
            }
        }
    }
}

/// Circle `i` over its caption in a cell `width` wide. The caption is as high as the highest of all
/// `notes`.
#[component]
fn Circle(
    cell: Cell,
    i: usize,
    notes: Rc<Vec<Vec<String>>>,
    width: f64,
    autofocus: bool,
) -> Element {
    let face = size::FACE_PAGE;
    rsx! {
        // With a circle its words are in view.
        column { width, center: true, gap: CAPTION_AIR, whole: 0.0,
            paint {
                id: "face {i}",
                width: face,
                height: face,
                focusable: face / 2.0,
                aims: true,
                autofocus,
                label: "{cell.says}",
                painter: Painted::new(Face(cell.clone())),
                onfocus: move |_| send(Msg::On(On::Face(i))),
                onactivate: move |_| send(Msg::Pick(i)),
            }
            paint { width, painter: Painted::new(Caption { cell, notes }) }
        }
    }
}

impl Drawn for ProfilesScreen {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let faces = self.faces();
        let ask = self.ask_tile().then_some(None);
        let cells = faces.iter().map(Some).chain(ask).enumerate();
        ViewProps {
            asks: pf_l10n::client::profile_title(&self.ask.name),
            line: self.line(),
            waits: self.waiting(),
            failed: matches!(self.state, State::Failed(_)),
            faces: cells.map(|(i, who)| self.cell(i, who, ctx)).collect(),
            remember: (self.mode == Mode::Connect && !faces.is_empty()).then_some(self.remember),
            at: self.on,
        }
    }
}

impl ProfilesScreen {
    /// Circle `i`. A face another side plays as is there and not to be had: it rests.
    fn cell(&self, i: usize, who: Option<&ListedProfile>, ctx: &Ctx) -> Cell {
        let chosen = self.current(i);
        let note = who.and_then(|p| self.note(p, ctx));
        // A profile another side plays as here says that side, and no more.
        let used = who
            .filter(|p| self.elsewhere(p, ctx).is_none())
            .and_then(|p| takeover(p).last_used);
        let locked = who.filter(|p| p.unlock != UnlockNeed::None);
        let name = match (who, locked) {
            (None, _) => pf_l10n::console::console_profile_ask_every_time().into(),
            (Some(p), None) => p.display_name.clone(),
            (Some(p), _) => pf_l10n::console::console_profile_locked_a11y(&p.display_name),
        };
        let locked = locked.map(|_| pf_l10n::client::profile_locked().into());
        let name = match chosen {
            true => pf_l10n::console::console_profile_selected_a11y(name),
            false => name,
        };
        let says = [&note, &used]
            .into_iter()
            .flatten()
            .fold(name, |said, line| {
                pf_l10n::console::console_profile_note_a11y(said, line)
            });
        Cell {
            says,
            share: match who.is_some() && !self.playable(i, ctx) {
                true => CardState::Resting.share(self.on == On::Face(i)),
                false => 1.0,
            },
            notes: [note, used, locked].into_iter().flatten().take(2).collect(),
            who: who.cloned(),
            chosen,
        }
    }
}

/// Stands in for the circles while there are none.
#[derive(PartialEq)]
struct Nobody;

impl Painter for Nobody {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, _: &Look) {}
}

/// A profile's picture or initials, and a ring around the current pick.
#[derive(PartialEq)]
struct Face(Cell);

impl Painter for Face {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let Cell {
            who, chosen, share, ..
        } = &self.0;
        let (cx, cy) = (rect.center_x(), rect.center_y());
        let r = f64::from(rect.width()) / 2.0;
        let ui = &ui.dim(*share);
        match who {
            Some(p) => draw_face(
                canvas,
                ui,
                fonts,
                &p.display_name,
                p.accent.as_deref(),
                p.avatar.as_deref(),
                cx,
                cy,
                r,
            ),
            None => draw_ask(canvas, ui, fonts, cx, cy, r),
        }
        if *chosen {
            let ring = (3.0 * k) as f32;
            let mut paint = stroke(ui.fg(CHOSEN_RING), ring);
            paint.set_anti_alias(true);
            canvas.draw_circle((cx, cy), r as f32 + ring * 2.0, &paint);
        }
    }
}

/// A circle's name, in the ink the circle keeps, and its notes where it has some.
#[derive(PartialEq)]
struct Caption {
    cell: Cell,
    /// Those of every circle.
    notes: Rc<Vec<Vec<String>>>,
}

/// `notes` in lines no wider than `room` px.
fn lines(fonts: &Fonts, notes: &[String], room: f64, k: f64) -> Vec<String> {
    let words = fonts.at(Type::FINE, k);
    let each = notes
        .iter()
        .flat_map(|n| broken(&words, n, room, NOTE_LINES));
    each.collect()
}

impl Painter for Caption {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let wide = width.unwrap_or(CELL_LEAST as f32);
        let high = |notes: &Vec<String>| lines(fonts, notes, f64::from(wide) * k, k).len();
        let most = self.notes.iter().map(high).max().unwrap_or(0);
        let more = most.saturating_sub(1) as f64;
        (wide, (CAPTION + more * LINE_H) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, _: Rect, k: f64, look: &Look) {
        let Cell {
            who, notes, share, ..
        } = &self.cell;
        let name = match who {
            Some(p) => p.display_name.as_str(),
            None => pf_l10n::console::console_profile_ask_every_time(),
        };
        let ink = ui.dim(*share).ink(Tone::FULL);
        let room = look.room;
        centred(canvas, fonts, name, Type::TILE, ink, room, NAME_BASE, k);
        let ink = ui.ink(Tone::SECOND);
        let lines = lines(fonts, notes, room.width().into(), k);
        for (i, line) in lines.iter().enumerate() {
            let base = LINE_BASE + i as f64 * LINE_H;
            centred(canvas, fonts, line, Type::FINE, ink, room, base, k);
        }
    }
}

/// One line in the middle of `room`, its baseline `base` dp under the top.
#[allow(clippy::too_many_arguments)]
fn centred(
    canvas: &Canvas,
    fonts: &Fonts,
    words: &str,
    style: Type,
    ink: skia_safe::Color4f,
    room: Rect,
    base: f64,
    k: f64,
) {
    let (w, text) = (f64::from(room.width()), fonts.at(style, k));
    let own = f64::from(text.measure(words)).min(w);
    let x = f64::from(room.center_x()) - own / 2.0;
    // A line that was broken to fit may be a hair wider.
    text.draw_clipped(
        canvas,
        words,
        x,
        f64::from(room.top) + base * k,
        ink,
        w + 0.5,
    );
}
