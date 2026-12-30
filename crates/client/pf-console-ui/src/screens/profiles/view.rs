//! What the profile chooser looks like: the paired hosts on a line, a sentence, and the circles with
//! Remember under them.

use super::{paired_hosts, Mode, Msg, On, ProfilesScreen, State};
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{fill, spinner, stroke, CardState, Fonts, Frame, Tone, Type, ACCENT, W};
use crate::view::kit::{Notice, Pill, Trail};
use crate::view::{prelude::*, Drawn};
use crate::widgets::avatar::{draw_ask, draw_face};
use crate::widgets::{text_tab, Size, SOFT_EDGE, TAB};
use pf_client_core::profiles::{takeover, ListedProfile, UnlockNeed};
use skia_safe::{Canvas, RRect, Rect};

/// The hosts line: a tab's height, the air beside its label and to the next one, and the air under
/// the line, dp.
const HOST_H: f64 = 38.0;
const HOST_PAD: f64 = 10.0;
const HOST_GAP: f64 = 10.0;
const HOST_AIR: f64 = 20.0;
/// The line over the circles: a sentence, a size over [`Type::BODY`], and its room.
const LINE: Type = Type {
    size: 15.0,
    weight: W::Regular,
};
pub(super) const LINE_H: f64 = 32.0;
/// How far under the line the spinner stands in for the circles, dp.
const SPINNER: f64 = 60.0;
/// The largest circle, the largest cell it stands in, and the air between two of these, dp.
pub(super) const FACE: f64 = 132.0;
const CELL_W: f64 = 196.0;
const CELL_GAP: f64 = 24.0;
/// The air over the circles and under them.
pub(super) const AIR: f64 = 24.0;
/// What stands under a circle: its name and one line, dp.
pub(super) const CAPTION_AIR: f64 = 14.0;
pub(super) const CAPTION: f64 = 52.0;
/// The last-used line's baseline, under the note's, and what it adds to every caption.
const USED_BASE: f64 = 62.0;
pub(super) const USED_H: f64 = 20.0;
/// How far a notch of a wheel scrolls the circles, dp.
const NOTCH: f64 = 80.0;
/// The ring round the current pick: the foreground at this strength.
const CHOSEN_RING: f32 = 0.9;
/// Remember's pill, and the air over and under it.
const REMEMBER_H: f64 = 44.0;
pub(super) const REMEMBER_AIR: [f64; 2] = [8.0, 16.0];

/// One circle and what stands under it.
#[derive(Clone, PartialEq)]
pub(crate) struct Cell {
    /// `None` is Ask every time.
    who: Option<ListedProfile>,
    note: Option<String>,
    /// When its seat was last used, under the note.
    used: Option<String>,
    /// What the host does now.
    chosen: bool,
    /// The share of its ink it keeps.
    share: f32,
    says: String,
}

/// `at` is what has focus, or gets it as it comes.
#[component]
pub(crate) fn View(
    /// Each paired host's key and name.
    hosts: Vec<(String, String)>,
    /// The key of the one whose profiles show.
    shown: String,
    line: Option<String>,
    waits: bool,
    failed: Option<String>,
    faces: Vec<Cell>,
    /// Remember's switch, where there is one.
    remember: Option<bool>,
    at: On,
) -> Element {
    let below = match failed {
        Some(line) => rsx! {
            Notice {
                line,
                buttons: vec![pf_l10n::common::common_retry().to_string()],
                autofocus: at == On::Retry,
                aims: at == On::Retry,
                onpick: |_| send(Msg::Retry),
                onfocus: |_| send(Msg::On(On::Retry)),
            }
        },
        None => rsx! { Circles { faces, waits, remember, at } },
    };
    rsx! {
        column { fill: true, grow: true, least: 0.0, wheel: NOTCH,
            if !hosts.is_empty() {
                // In the middle while all of it fits.
                scroll { sideways: true, edge: true, height: HOST_H, follow: Follow::Current,
                    column { grow: true }
                    row { gap: HOST_GAP,
                        for (key, name) in hosts {
                            HostTab { key: "{key}", shown: key == shown, autofocus: at == On::Host && key == shown, host: key, name }
                        }
                    }
                    column { grow: true }
                }
                column { height: HOST_AIR }
            }
            if let Some(line) = line {
                column { fill: true, edge: true,
                    paint { fill: true, height: LINE_H, painter: Painted::new(Line(line)) }
                }
            }
            {below}
        }
    }
}

#[component]
fn HostTab(host: String, name: String, shown: bool, autofocus: bool) -> Element {
    let own = host.clone();
    rsx! {
        paint {
            id: "host {host}",
            focusable: HOST_H / 2.0,
            aims: true,
            autofocus,
            label: "{name}",
            painter: Painted::new(Tab { name, shown }),
            onfocus: move |_| send(Msg::Host(host.clone())),
            onactivate: move |_| send(Msg::Shelf(own.clone())),
        }
    }
}

/// The circles, and Remember right under them.
#[component]
fn Circles(faces: Vec<Cell>, waits: bool, remember: Option<bool>, at: On) -> Element {
    let mut wide = use_signal(|| None);
    let mut high = use_signal(|| None);
    let foot = remember.map_or(0.0, |_| REMEMBER_H + REMEMBER_AIR.iter().sum::<f64>());
    let count = faces.len();
    // One height for every caption, so the rows stay level.
    let used = faces.iter().any(|c| c.used.is_some());
    let caption = CAPTION + if used { USED_H } else { 0.0 };
    let room = wide().zip(high()).filter(|_| count > 0);
    let places =
        room.map(|(wide, high): (f64, f64)| Places::of((wide, high - foot), count, caption));
    rsx! {
        column { fill: true, grow: true, least: 0.0,
            onroom: move |e: Event<(f64, f64)>| high.set(Some(e.data().1)),
            // How wide it is between the margins that every screen shares.
            column { fill: true, edge: true,
                onroom: move |e: Event<(f64, f64)>| wide.set(Some(e.data().0)),
            }
            // Focus waits here for the circles, and nothing shows it.
            if count == 0 {
                paint {
                    fill: true,
                    height: 2.0 * SPINNER,
                    bare: true,
                    focusable: matches!(at, On::Face(_)).then_some(0.0),
                    autofocus: true,
                    painter: Painted::new(Blank { waits }),
                    onactivate: |_| send(Msg::Pick(0)),
                }
            }
            for p in places {
                scroll {
                    grow: remember.is_none(),
                    least: 0.0,
                    edge: true,
                    follow: Follow::Centre,
                    soft: p.soft,
                    column { height: AIR }
                    // Up and Down stay among the circles while a row lies ahead, hidden or not. Left and
                    // Right never leave them. By its id the group goes back to the circle that had focus
                    // last, on whichever host.
                    for (cols, faces) in [(p.cols, &faces)] {
                        column { key: "{cols}", id: "circles", fill: true, center: true, gap: p.gap, group: Group::Column, line: true,
                            for (r, row) in faces.chunks(cols).enumerate() {
                                row { width: p.width, gap: CELL_GAP,
                                    for (i, cell) in row.iter().enumerate().map(|(c, cell)| (r * cols + c, cell)) {
                                        Circle { cell: cell.clone(), i, face: p.face, width: p.cell, caption, autofocus: at == On::Face(i) }
                                    }
                                }
                            }
                        }
                    }
                    column { height: AIR }
                }
                if let Some(on) = remember {
                    column { fill: true, center: true,
                        column { height: REMEMBER_AIR[0] }
                        Pill {
                            id: "remember",
                            size: Size::Own(REMEMBER_H),
                            label: pf_l10n::client::profile_remember_device(),
                            trail: Trail::Switch(on),
                            onpress: |()| send(Msg::Remember),
                            onfocus: |()| send(Msg::On(On::Remember)),
                        }
                        column { height: REMEMBER_AIR[1] }
                    }
                }
            }
        }
    }
}

/// Circle `i`, `face` dp across, over its caption in a cell `width` dp wide.
#[component]
fn Circle(cell: Cell, i: usize, face: f64, width: f64, caption: f64, autofocus: bool) -> Element {
    rsx! {
        column { width, center: true, gap: CAPTION_AIR,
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
            paint { width, height: caption, painter: Painted::new(Caption(cell)) }
        }
    }
}

/// How the circles stand, dp.
#[derive(Clone, Copy)]
pub(super) struct Places {
    cols: usize,
    /// A row's width, a cell's, and a circle's diameter.
    width: f64,
    cell: f64,
    face: f64,
    /// Between two rows.
    gap: f64,
    /// How deep the ends fade.
    pub(super) soft: f64,
}

impl Places {
    /// `count` circles in `room`. Every row's name and note stand whole: the circles shrink, down to
    /// half size, before the grid scrolls.
    pub(super) fn of((wide, high): (f64, f64), count: usize, caption: f64) -> Places {
        let cols = ((wide + CELL_GAP) / (CELL_W + CELL_GAP)).floor() as usize;
        let cols = cols.clamp(1, count);
        let gaps = CELL_GAP * (cols - 1) as f64;
        let cell = ((wide - gaps) / cols as f64).min(CELL_W);
        let rows = count.div_ceil(cols) as f64;
        let under = CAPTION_AIR + caption;
        let least = 2.0 * AIR + (rows - 1.0) * CELL_GAP;
        let face = ((high - least) / rows - under).max(FACE / 2.0);
        let face = face.min(FACE).min(cell * 0.8);
        let tall = face + under;
        let (mut gap, mut soft) = (CELL_GAP, SOFT_EDGE);
        // While rows lie hidden, the next row peeks half a soft edge past the whole ones, at either
        // end: the gap between rows takes up the rest. The edge is no deeper than the room beside a
        // centred cell, so a focused cell stands clear of it.
        if rows * tall + least > high {
            let whole = ((high - AIR + CELL_GAP) / (tall + CELL_GAP))
                .floor()
                .max(1.0);
            let rest = high - AIR - whole * tall;
            gap = ((rest - SOFT_EDGE / 2.0) / whole).max(0.0);
            let below = rest - (whole - 1.0) * gap;
            soft = soft.min(below).min((high - tall) / 2.0).max(0.0);
        }
        Places {
            cols,
            width: cell * cols as f64 + gaps,
            cell,
            face,
            gap,
            soft,
        }
    }
}

impl Drawn for ProfilesScreen {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let hosts = paired_hosts(ctx.hosts).filter(|_| self.mode == Mode::Games);
        let hosts = hosts.map(|h| (h.key.clone(), h.name.clone())).collect();
        let faces = self.faces();
        let ask = self.ask_tile().then_some(None);
        let cells = faces.iter().map(Some).chain(ask).enumerate();
        ViewProps {
            hosts,
            shown: self.ask.key.clone(),
            line: self.line(),
            waits: self.waiting(),
            failed: match &self.state {
                State::Failed(why) => {
                    Some(pf_l10n::console::console_profile_load_failed_reason(why))
                }
                _ => None,
            },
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
        let name = match who {
            None => pf_l10n::console::console_profile_ask_every_time().into(),
            Some(p) if p.unlock == UnlockNeed::None => p.display_name.clone(),
            Some(p) => pf_l10n::console::console_profile_locked_a11y(&p.display_name),
        };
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
            who: who.cloned(),
            note,
            used,
            chosen,
        }
    }
}

/// A host's name, in full ink while its profiles show.
#[derive(PartialEq)]
struct Tab {
    name: String,
    shown: bool,
}

impl Painter for Tab {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let words = f64::from(fonts.at(TAB, k).measure(&self.name)) / k;
        ((words + 2.0 * HOST_PAD) as f32, HOST_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, _: Rect, k: f64, look: &Look) {
        let ink = ui.ink(if self.shown { Tone::FULL } else { Tone::SECOND });
        text_tab(canvas, fonts, &self.name, look.room, TAB.size * k, ink);
    }
}

#[derive(PartialEq)]
struct Line(String);

impl Painter for Line {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, _: Rect, k: f64, look: &Look) {
        centred(
            canvas,
            fonts,
            &self.0,
            LINE,
            ui.ink(Tone::SECOND),
            look.room,
            20.0,
            k,
        );
    }
}

/// The room of the circles while there are none, with a spinner while the host is asked.
#[derive(PartialEq)]
struct Blank {
    waits: bool,
}

impl Painter for Blank {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.waits
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, _: Rect, k: f64, look: &Look) {
        if self.waits {
            let (x, y) = (look.room.center_x(), f64::from(look.room.top) + SPINNER * k);
            spinner(canvas, ui, x.into(), y, 14.0 * k, look.t);
        }
    }
}

/// A profile's picture or initials, a ring around the current pick and a padlock on a locked one.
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
        if who.as_ref().is_some_and(|p| p.unlock != UnlockNeed::None) {
            draw_lock(canvas, ui, cx, cy, r as f32);
        }
    }
}

/// A circle's name, in the ink the circle keeps, and its one line where it has one, readable.
#[derive(PartialEq)]
struct Caption(Cell);

impl Painter for Caption {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, _: Rect, k: f64, look: &Look) {
        let Cell {
            who,
            note,
            used,
            share,
            ..
        } = &self.0;
        let name = match who {
            Some(p) => p.display_name.as_str(),
            None => pf_l10n::console::console_profile_ask_every_time(),
        };
        let ink = ui.dim(*share).ink(Tone::FULL);
        centred(canvas, fonts, name, Type::TILE, ink, look.room, 20.0, k);
        let ink = ui.ink(Tone::SECOND);
        for (line, base) in [(note, 42.0), (used, USED_BASE)] {
            if let Some(line) = line {
                centred(canvas, fonts, line, Type::BODY, ink, look.room, base, k);
            }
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
    text.draw_clipped(canvas, words, x, f64::from(room.top) + base * k, ink, w);
}

/// The badge of a locked profile: a padlock on an accent disc at the lower right of the circle
/// of radius `r` at `cx, cy`.
fn draw_lock(canvas: &Canvas, ui: &Frame, cx: f32, cy: f32, r: f32) {
    let rb = r * 0.27;
    let (bx, by) = (cx + r * 0.68, cy + r * 0.68);
    let mut disc = fill(ui.accent(ACCENT));
    disc.set_anti_alias(true);
    canvas.draw_circle((bx, by), rb, &disc);
    let ink = ui.on_accent();
    let (w, h) = (rb * 0.96, rb * 0.74);
    let body = Rect::from_xywh(bx - w / 2.0, by - h * 0.25, w, h);
    let mut paint = fill(ink);
    paint.set_anti_alias(true);
    canvas.draw_rrect(RRect::new_rect_xy(body, rb * 0.14, rb * 0.14), &paint);
    let (l, rt) = (bx - w * 0.3, bx + w * 0.3);
    let mut shackle = skia_safe::PathBuilder::new();
    shackle.move_to((l, body.top));
    shackle.line_to((l, by - rb * 0.32));
    shackle.cubic_to(
        (l, by - rb * 0.72),
        (rt, by - rb * 0.72),
        (rt, by - rb * 0.32),
    );
    shackle.line_to((rt, body.top));
    let mut line = stroke(ink, rb * 0.18);
    line.set_anti_alias(true);
    canvas.draw_path(&shackle.detach(), &line);
}
