//! What the ring looks like: the picture under it dims, six discs spiral out of a seventh, and a
//! label under them says what the highlighted one is. The stream's menu takes the place of the discs:
//! a sheet with what plays at its top, tabs under that, and the tiles of the current one.
//!
//! One painter draws all seven discs, from how far the ring is open and how far each disc is lit
//! ([`Look::arrived`], [`Look::numbers`]). It also says where each of them is, so a press meets it
//! while it still moves. The ring's editor shows the same [`Dial`] on a card.

use super::spec::Spec;
use super::state::{Choice, Item, Msg, Tab, CENTRE};
use crate::anim::springs;
use crate::art::Pic;
use crate::glyphs::{keycap_text, GlyphStyle, Hint, HintKey};
use crate::icons::Icon;
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter};
use crate::theme::{
    corner, fade, fill, glow_ring, is_short, rim_light, ring_scrim, size, soft_shadow, space,
    stroke, Fonts, Frame, Tone, Type, Width, W,
};
use crate::view::kit::{self, End, Facts, Pill, Place, Row, Sheet, Tabs, TileSpec};
use crate::view::prelude::*;
use crate::widgets::cover::draw_cover;
use crate::widgets::sheet::Shape;
use crate::widgets::{self, Size, TAB_STRIP_H};
use pf_client_core::lucide;
use pf_client_core::menu_nav::MenuEvent;
use pf_client_core::overlay_actions::SlotId;
use pf_l10n::client as c;
use pf_l10n::{common, console};
use skia_safe::{Canvas, Color4f, Point, RRect, Rect};

/// Design units at 100 %; the scale of a frame multiplies every metric.
pub(crate) const RADIUS: f32 = pf_client_core::ring::RING_RADIUS;
pub(crate) const SLOT_D: f32 = pf_client_core::ring::SLOT_DIAMETER;
const CENTRE_D: f32 = pf_client_core::ring::CENTRE_DIAMETER;
/// The label's height: the stream's pill, a line of 14 at 1.3 em in 8 of air. The editor sizes
/// its stage by this so the label is not clipped.
pub(crate) const LABEL_H: f32 = 14.0 * 1.3 + 2.0 * 8.0;
/// Air between the ring, or its label, and the window's edge.
const RING_AIR: f32 = 16.0;
/// How far under its place the label comes from.
const LABEL_RISE: f64 = 8.0;
/// The menu's width.
const MENU_W: f64 = 736.0;
/// The picture of what plays, at the top of the menu, and from it to the words beside it.
const HEAD_PICTURE: (f64, f64) = (92.0, 52.0);
const HEAD_GAP: f64 = 14.0;
/// From the middle of the head up to the middle of its name, and down to that of its host.
const HEAD_NAME_UP: f64 = 10.0;
const HEAD_HOST_DOWN: f64 = 13.0;
/// What is known of the picture stands in a line of its own on a narrow screen.
const HEAD_LINE: f64 = 26.0;
/// How many rows of tiles the menu has room for. It has that on each of its tabs, so that it is as
/// high on all of them, and what is more than that scrolls.
const ROWS: f64 = 2.0;
const ROWS_NARROW: f64 = 3.0;
/// Slot k lags the previous one by this fraction of the twist so the ring unwinds visibly.
const SLOT_LAG: f32 = 0.06;
/// Over all of what it stands in.
const OVER: Pin = Pin {
    x: Align::Fill,
    y: Align::Fill,
    air: 0.0,
};

/// Where the middle of a ring stands that was opened at `at` in a window of `size`, px. The label
/// hangs under the bottom slot, so the foot keeps room for it too.
pub(super) fn mid(at: (f32, f32), size: (f32, f32), scale: f32) -> (f32, f32) {
    let margin = (RADIUS + SLOT_D / 2.0 + RING_AIR) * scale;
    let below = (RADIUS + SLOT_D + LABEL_H + RING_AIR) * scale;
    (
        at.0.clamp(margin, (size.0 - margin).max(margin)),
        at.1.clamp(margin, (size.1 - below).max(margin)),
    )
}

/// The ring over a stream.
#[component]
pub(super) fn View(
    /// Closed, it winds in and is gone.
    open: bool,
    /// How far a twist has it open. Without one it opens and closes by itself.
    twist: Option<f64>,
    discs: Discs,
    /// How far each disc is to be lit, 0–1.
    lit: Vec<f64>,
    /// Its middle, px, and pixels to a design unit.
    mid: (f32, f32),
    k: f64,
    label: Option<String>,
    /// The menu is over the discs. It is given while the ring is open.
    sheet: bool,
    menu: Option<Menu>,
) -> Element {
    let still = discs.still;
    let behind = Absent {
        speed: moving(still, Speed::Eased(fade::APPEAR)),
        ..Absent::FADED
    };
    let at = (f64::from(mid.0) / k, f64::from(mid.1) / k);
    rsx! {
        column { pin: OVER, shown: open, held: twist, enter: opens(still),
            paint { pin: OVER, painter: Painted::new(Scrim(mid)) }
            column { pin: OVER, shown: !sheet, exit: behind,
                Dial { discs, lit, label, at,
                    ontouch: |e: Event<Touched>| {
                        if e.data().kind == PointerKind::Press {
                            send(Msg::Press(e.data().part));
                        }
                    },
                }
            }
        }
        if let Some(menu) = menu {
            StreamMenu { menu, still }
        }
    }
}

/// The stream's menu, as [`State`](super::state::State) has it.
#[derive(Clone, PartialEq)]
pub(super) struct Menu {
    /// The screen's size, design units.
    pub(super) screen: (f64, f64),
    pub(super) glyphs: GlyphStyle,
    pub(super) head: Head,
    /// What is known of the stream's picture.
    pub(super) facts: Vec<String>,
    pub(super) tabs: Vec<Tab>,
    pub(super) tab: usize,
    pub(super) tiles: Vec<(Item, TileSpec)>,
    /// The choices of the tile that is open, and where they stand.
    pub(super) list: Option<(Place, Vec<Choice>)>,
}

impl Menu {
    /// How high the sheet's content is, design units.
    fn height(&self) -> f64 {
        let narrow = self.narrow();
        let (rows, tile) = match (narrow, is_short(self.screen.1)) {
            (true, _) => (ROWS_NARROW, size::TILE_H),
            (false, true) => (ROWS, size::TILE_FLAT_H),
            (false, false) => (ROWS, size::TILE_H),
        };
        let line = if narrow { HEAD_LINE } else { 0.0 };
        let head = HEAD_PICTURE.1 + line + space::CONTROL_GAP;
        head + TAB_STRIP_H + rows * (tile + space::TILE_GAP) - space::TILE_GAP
    }

    fn narrow(&self) -> bool {
        Width::of(self.screen.0) == Width::Narrow
    }
}

/// The strip of tabs, by its name in the tree.
pub(super) const TABS: &str = "tabs";

#[component]
fn StreamMenu(menu: Menu, still: bool) -> Element {
    let (height, narrow) = (menu.height(), menu.narrow());
    let Menu {
        glyphs,
        head,
        facts,
        tabs,
        tab,
        tiles,
        list,
        ..
    } = menu;
    let (items, tiles): (Vec<Item>, Vec<TileSpec>) = tiles.into_iter().unzip();
    let names: Vec<String> = tabs.iter().map(|tab| tab.name().to_owned()).collect();
    let mut hints = vec![Hint::new(HintKey::Confirm, common::common_select())];
    // Over the tiles the choices take every key, so no tab can be turned to from there.
    hints.extend(match list.is_some() {
        true => vec![Hint::new(HintKey::Back, common::common_back())],
        false => vec![
            Hint::new(HintKey::Shoulders, console::console_hint_tabs()),
            Hint::new(HintKey::Back, common::common_close()),
        ],
    });
    let back = || send(Msg::Menu(MenuEvent::Back));
    rsx! {
        Sheet {
            hints,
            glyphs,
            width: MENU_W,
            height,
            shape: Shape::Tiles,
            video: true,
            at_once: still,
            onclose: move |()| back(),
            onhint: move |key| {
                if key == HintKey::Back {
                    back();
                }
            },
            tiles,
            list: tab,
            ontile: move |i: usize| send(Msg::Pick(items[i].clone())),
            column { fill: true,
                row { fill: true, center: true, gap: HEAD_GAP,
                    paint { grow: true, least: 0.0, painter: Painted::new(head) }
                    if !narrow && !facts.is_empty() {
                        row {
                            Facts { facts: facts.clone(), style: Type::NOTE }
                            column { width: space::MARK_GAP }
                        }
                    }
                }
                if narrow {
                    row { height: HEAD_LINE, center: true,
                        if !facts.is_empty() {
                            Facts { facts, style: Type::NOTE }
                        }
                    }
                }
                column { height: space::CONTROL_GAP }
            }
            Tabs {
                id: TABS,
                labels: names,
                at: tab,
                in_sheet: true,
                ontab: move |to: usize| send(Msg::Show(tabs[to])),
                onpick: |()| send(Msg::Tiles),
            }
        }
        if let Some((place, choices)) = list {
            kit::Menu { place, dims: false, video: true, onclose: move |()| back(),
                for (i, choice) in choices.into_iter().enumerate() {
                    Row {
                        key: "{i}",
                        low: true,
                        label: choice.label,
                        end: if choice.on { End::Check } else { End::None },
                        autofocus: choice.on,
                        onpick: move |()| send(Msg::Choose(choice.mode)),
                    }
                }
            }
        }
    }
}

/// What plays, at the top of the menu: its picture, its name over the name of its host. Without a
/// picture its words start at the edge, and one name alone stands in the middle.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Head {
    pub(super) picture: Option<Pic>,
    pub(super) name: String,
    pub(super) host: String,
}

impl Painter for Head {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, HEAD_PICTURE.1 as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let mut x = f64::from(rect.left) + space::MARK_GAP * k;
        if let Some(Pic(picture)) = &self.picture {
            let (w, h) = (HEAD_PICTURE.0 * k, HEAD_PICTURE.1 * k);
            let place = Rect::from_xywh(rect.left, rect.top, w as f32, h as f32);
            let c = (corner::CONTROL * k) as f32;
            draw_cover(canvas, picture, place, RRect::new_rect_xy(place, c, c), 1.0);
            x = f64::from(rect.left) + w + HEAD_GAP * k;
        }
        let (cy, room) = (f64::from(rect.center_y()), f64::from(rect.right) - x);
        let (up, down) = match self.host.is_empty() {
            true => (0.0, 0.0),
            false => (HEAD_NAME_UP * k, HEAD_HOST_DOWN * k),
        };
        let line = |text: &str, style: Type, cy: f64, tone: Tone| {
            let words = fonts.at(style, k);
            let base = cy + words.size() * crate::theme::HALF_CAP;
            words.draw_clipped(canvas, text, x, base, ui.ink(tone), room);
        };
        line(&self.name, Type::NAME, cy - up, Tone::FULL);
        line(&self.host, Type::CAPTION, cy + down, Tone::SECOND);
    }
}

/// `speed`, or with `still`, as under Reduce Motion, at once.
fn moving(still: bool, speed: Speed) -> Speed {
    match still {
        true => Speed::Over(0.0),
        false => speed,
    }
}

/// What comes as a ring opens, or goes as one closes.
fn winds(still: bool, comes: bool) -> Absent {
    let (k, c) = springs::RING.kc();
    let speed = match comes {
        true => Speed::Spring(k, c),
        false => Speed::Eased(fade::STATE),
    };
    Absent {
        speed: moving(still, speed),
        ..Absent::FADED
    }
}

/// How a ring opens and closes.
pub(crate) fn opens(still: bool) -> Enter {
    Enter::Drawn(winds(still, true).speed, winds(still, false).speed)
}

/// The discs around their middle, and the label under them, over all of what they stand in. The label
/// rises to its place as the ring opens.
#[component]
pub(crate) fn Dial(
    discs: Discs,
    /// How far each disc is to be lit, 0–1, the centre last.
    lit: Vec<f64>,
    label: Option<String>,
    /// Where the middle stands in that, design units.
    at: (f64, f64),
    /// The ring's own scale.
    #[props(default = 1.0)]
    fit: f64,
    /// A pointer, and the disc that it meets as its part.
    ontouch: EventHandler<Event<Touched>>,
) -> Element {
    let still = discs.still;
    let mut numbers = lit;
    if let Some(edit) = discs.edit {
        numbers.extend((0..CENTRE).map(|slot| edit.raised(slot)));
    }
    let comes = Absent {
        y: LABEL_RISE * fit,
        ..winds(still, true)
    };
    rsx! {
        paint {
            pin: OVER,
            painter: Painted::new(Wheel { discs, at, fit }),
            numbers: Numbers(numbers, Speed::Eased(fade::STATE)),
            onpointer: move |e| ontouch.call(e),
        }
        column { pin: OVER,
            column { height: at.1 + f64::from(RADIUS + SLOT_D) * fit }
            column { width: 2.0 * at.0, center: true,
                if let Some(text) = label {
                    column { id: "label", enter: Enter::From(comes), exit: winds(still, false),
                        Pill { size: Size::Chip, look: widgets::Look::Video, label: text, fit }
                    }
                }
            }
        }
    }
}

/// What dims the picture around a ring whose middle is here, px. Nothing under it is met.
#[derive(PartialEq)]
struct Scrim((f32, f32));

impl Painter for Scrim {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, _: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (x, y) = self.0;
        let shade = ring_scrim(x, y, RADIUS * k as f32 * 2.8, look.arrived.fade as f32);
        canvas.draw_rect(rect, &shade);
    }
}

/// What the seven discs of a ring show.
#[derive(Clone, PartialEq)]
pub(crate) struct Discs {
    /// From 12 o'clock on. An empty slot is plain glass, and has a plus in the editor.
    pub(crate) slots: Vec<Option<Spec>>,
    /// The id of the slot whose next press acts.
    pub(crate) armed: Option<String>,
    /// The way it unwinds.
    pub(crate) clockwise: bool,
    /// Each disc is in its place from the start and only fades, as under Reduce Motion.
    pub(crate) still: bool,
    pub(crate) edit: Option<Edit>,
}

/// The discs are edited: the centre is no slot, so it is dimmed, and one of the others can be off its
/// place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Edit {
    /// Lifted by a controller, for the place it is put down at next.
    pub(crate) lifted: Option<usize>,
    /// Carried by a pointer, and how far, design units.
    pub(crate) carried: Option<(usize, f64, f64)>,
}

impl Edit {
    /// How much larger the disc of `slot` is for being off its place.
    fn raised(&self, slot: usize) -> f64 {
        match self.carried {
            Some((carried, ..)) if carried == slot => 0.08,
            _ if self.lifted == Some(slot) => 0.12,
            _ => 0.0,
        }
    }
}

/// A disc as a frame draws it, px: its middle, its radius and how strong it is.
#[derive(Clone, Copy)]
struct Disc {
    x: f32,
    y: f32,
    r: f32,
    q: f32,
}

/// The discs around a place in their node, design units from its corner.
#[derive(PartialEq)]
struct Wheel {
    discs: Discs,
    at: (f64, f64),
    /// The ring's own scale.
    fit: f64,
}

impl Wheel {
    /// Disc `i`, the centre last, with the node's corner at `from`, px. `None`: the ring is not open
    /// that far.
    ///
    /// A disc runs past its place only as far as the whole ring does. Its own share of the way must
    /// not run past 1: the lag puts the early discs there while the ring is at rest.
    fn disc(&self, i: usize, from: (f32, f32), k: f64, look: &Look) -> Option<Disc> {
        let (discs, scale) = (&self.discs, (k * self.fit) as f32);
        let mid = (
            from.0 + (self.at.0 * k) as f32,
            from.1 + (self.at.1 * k) as f32,
        );
        let open = look.arrived.travel as f32;
        let lag = i as f32 * SLOT_LAG;
        let q = (open - lag) / (1.0 - i.max(5) as f32 * SLOT_LAG);
        let q = q.clamp(0.0, 1.0);
        if q <= 0.0 {
            return None;
        }
        let travel = match discs.still {
            true => 1.0,
            false => (q + (open - 1.0).max(0.0)).min(1.15),
        };
        let lit = look.numbers.get(i).map_or(0.0, |n| n.pos as f32);
        let grown = 0.6 + 0.4 * travel;
        if i == CENTRE {
            let r = CENTRE_D * scale / 2.0 * grown * (1.0 + 0.06 * lit);
            return Some(Disc {
                x: mid.0,
                y: mid.1,
                r,
                q,
            });
        }
        let turn = if discs.clockwise { -40.0 } else { 40.0 };
        let deg = pf_client_core::ring::slot_angle_deg(i) + (1.0 - travel.min(1.0)) * turn;
        let (s, c) = deg.to_radians().sin_cos();
        let out = RADIUS * scale * travel;
        let (mut x, mut y) = (mid.0 + out * c, mid.1 + out * s);
        let raised = look
            .numbers
            .get(CENTRE + 1 + i)
            .map_or(0.0, |n| n.pos as f32);
        let r = SLOT_D * scale / 2.0 * grown * (1.0 + 0.08 * lit) * (1.0 + raised);
        if let Some((_, dx, dy)) = discs.edit.and_then(|e| e.carried).filter(|c| c.0 == i) {
            (x, y) = (x + (dx * k) as f32, y + (dy * k) as f32);
        }
        Some(Disc { x, y, r, q })
    }
}

impl Painter for Wheel {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    /// Where a press meets each disc: the square around it. A carried one is under the pointer and in
    /// nobody's way.
    fn parts(&self, _: &Fonts, k: f64, _: (f64, f64), look: &Look) -> Vec<Rect> {
        let carried = self.discs.edit.and_then(|e| e.carried).map(|c| c.0);
        let part = |i| {
            let disc = self.disc(i, (0.0, 0.0), k, look);
            let disc = disc.filter(|_| carried != Some(i));
            disc.map_or(Rect::new_empty(), |Disc { x, y, r, .. }| {
                let [l, t, r, b] = [x - r, y - r, x + r, y + r].map(|v| v / k as f32);
                Rect::from_ltrb(l, t, r, b)
            })
        };
        (0..=CENTRE).map(part).collect()
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (discs, scale) = (&self.discs, (k * self.fit) as f32);
        let edits = discs.edit.is_some();
        let more = Spec {
            id: "more".into(),
            short: c::ring_more().into(),
            enabled: !edits,
            ..Spec::default()
        };
        for i in 0..=CENTRE {
            let Some(at) = self.disc(i, (rect.left, rect.top), k, look) else {
                continue;
            };
            let Disc { x, y, r, q } = at;
            let spec = discs.slots.get(i).map_or(Some(&more), Option::as_ref);
            let armed = spec.is_some_and(|s| discs.armed.as_ref() == Some(&s.id));
            canvas.draw_circle(
                Point::new(x, y + 3.0 * scale),
                r,
                &soft_shadow(0.5 * q, 7.0 * scale),
            );
            draw_disc(canvas, fonts, at, scale, spec, armed);
            if spec.is_none() && edits {
                let ink = white(0.35 * q);
                crate::icons::draw_icon(canvas, crate::icons::PLUS, x, y, r * 0.7, scale, ink);
            }
            canvas.draw_circle(
                Point::new(x, y),
                r - 0.5 * scale,
                &rim_light(y - r, y, 0.32 * q, scale),
            );
            let lit = look.numbers.get(i).map_or(0.0, |n| n.pos as f32);
            highlight_ring(canvas, at, lit * q, scale);
        }
    }
}

fn white(a: f32) -> Color4f {
    Color4f::new(1.0, 1.0, 1.0, a)
}

/// Shared slot icon (`overlay_actions::slot_icon` via [`crate::icons`]) so GTK/Windows
/// editors cannot disagree. Mic swaps to its struck form while muted. `None` for a
/// shortcut (the chord is the face) and any host action beyond the three powers.
pub(super) fn slot_icon(id: &str, muted: bool) -> Option<crate::icons::Icon> {
    crate::icons::by_name(pf_client_core::overlay_actions::slot_icon(id, muted)?)
}

/// The icon that stands for a slot by itself. A key combination and an action that only its host knows
/// have none.
pub(super) fn sign(spec: &Spec) -> Option<Icon> {
    spec.glyph.or_else(|| slot_icon(&spec.id, spec.muted))
}

/// The icon of a slot's tile. A key combination has the keyboard's, and an action that only its host
/// knows the one of a tool.
pub(super) fn tile_icon(slot: &SlotId, spec: &Spec) -> Icon {
    sign(spec).unwrap_or(match slot {
        SlotId::Shortcut(_) => Icon(lucide::KEYBOARD),
        _ => Icon(lucide::WRENCH),
    })
}

/// Glow past the edge and a crisp ring, both at `amount`.
fn highlight_ring(canvas: &Canvas, at: Disc, amount: f32, scale: f32) {
    if amount <= 0.01 {
        return;
    }
    let (at, r) = (Point::new(at.x, at.y), at.r + 3.0 * scale);
    let glow = glow_ring(0.5 * amount, 3.0 * scale, 6.0 * scale);
    canvas.draw_circle(at, r, &glow);
    canvas.draw_circle(at, r, &stroke(white(0.85 * amount), 2.0 * scale));
}

/// The glass of one disc and the face on it.
fn draw_disc(
    canvas: &Canvas,
    fonts: &Fonts,
    Disc { x, y, r, q: alpha }: Disc,
    scale: f32,
    spec: Option<&Spec>,
    armed: bool,
) {
    let base = if armed { 0.75 } else { 0.55 };
    canvas.draw_circle(
        Point::new(x, y),
        r,
        &fill(Color4f::new(0.0, 0.0, 0.0, base * alpha)),
    );
    canvas.draw_circle(
        Point::new(x, y),
        r,
        &stroke(white((if armed { 0.6 } else { 0.18 }) * alpha), scale),
    );
    let Some(spec) = spec else { return };
    let color = if armed {
        Color4f::new(1.0, 0.35, 0.35, alpha)
    } else if spec.enabled {
        white(0.95 * alpha)
    } else {
        white(0.35 * alpha)
    };
    let size = f64::from(12.0 * scale * (r / (SLOT_D * scale / 2.0)).clamp(0.6, 1.2));
    // Shortcut: stacked keycap, since one line overruns the disc.
    if spec.id.starts_with("shortcut:") && spec.short.contains('+') {
        keycap_text(canvas, fonts, x, y, r, size, &spec.short, color);
        return;
    }
    if let Some(mark) = spec.glyph {
        let w = r * 1.05;
        crate::glyphs::pad_mark(
            canvas,
            mark,
            f64::from(x - w / 2.0),
            f64::from(y),
            f64::from(w),
            f64::from(scale),
            color,
        );
        return;
    }
    if let Some(icon) = slot_icon(&spec.id, spec.muted) {
        crate::icons::draw_icon(canvas, icon, x, y, r * 1.05, scale, color);
        return;
    }
    let tw = fonts.measure(&spec.short, W::SemiBold, size);
    fonts.draw(
        canvas,
        &spec.short,
        f64::from(x - tw / 2.0),
        f64::from(y + size as f32 * 0.35),
        W::SemiBold,
        size,
        color,
    );
}
