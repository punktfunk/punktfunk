//! The tiles of Home that are no title: the desktop before the titles of Continue, and a host on the
//! page that asks for one.

use crate::icons::{by_name, draw_icon};
use crate::model::HostRow;
use crate::os_marks::os_mark;
use crate::render::{Look, Painted, Painter};
use crate::theme::{
    card, corner, fill, space, surface, wash, CardState, Fonts, Frame, PanelStroke, Tone, Type,
    ACCENT,
};
use crate::view::prelude::*;
use crate::widgets::avatar::{draw_badge, BADGE, BADGE_CORNER};
use crate::widgets::framed::TALL;
use pf_client_core::host_status::{Status, Tile};
use skia_safe::{Canvas, RRect, Rect};

/// The desktop's mark, and the one over a sentence.
pub(super) const MARK: f64 = 56.0;
pub(super) const MARK_LARGE: f64 = 76.0;
/// Of a mark's side: its corner and its icon.
const MARK_CORNER: f64 = 0.27;
const MARK_ICON: f64 = 0.46;
/// From the mark to the name, and from the name to its line.
const NAME_AIR: f64 = 16.0;

/// A host's card: its badge with the same air on three sides.
pub(super) const HOST_W: f64 = 340.0;
pub(super) const HOST_H: f64 = BADGE + 2.0 * space::CARD_INSET;
pub(super) const HOST_CORNER: f64 = corner::nest(corner::BLOCK, space::CARD_INSET);
/// Between the badge and the words, and the baselines of the two lines from the card's middle.
const WORDS_LEFT: f64 = 16.0;
const NAME_BASE: f64 = -3.0;
const LINE_BASE: f64 = 20.0;

/// A square in the accent with an icon on it, or a grey one for what is asleep.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Mark {
    pub(super) icon: &'static str,
    pub(super) lit: bool,
}

impl Painter for Mark {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (face, ink) = match self.lit {
            true => (ui.accent(ACCENT), ui.on_accent()),
            false => (ui.fg(wash::TAB), ui.ink(Tone::SECOND)),
        };
        let side = rect.width();
        let round = side * MARK_CORNER as f32;
        canvas.draw_rrect(RRect::new_rect_xy(rect, round, round), &fill(face));
        let Some(icon) = by_name(self.icon) else {
            return;
        };
        let (at, icon_px) = (rect.center(), side * MARK_ICON as f32);
        draw_icon(canvas, icon, at.x, at.y, icon_px, k as f32, ink);
    }
}

/// A tile as high as the covers beside it: a mark, a name and a line.
#[component]
pub(super) fn MarkTile(
    id: String,
    icon: &'static str,
    name: String,
    line: String,
    height: f64,
    /// It lies on a title's picture.
    on_picture: bool,
    on: bool,
    onpick: EventHandler<()>,
    onfocus: EventHandler<()>,
) -> Element {
    let all = Pin {
        x: Align::Fill,
        y: Align::Fill,
        air: 0.0,
    };
    rsx! {
        column {
            id,
            label: name.clone(),
            width: height * TALL,
            height,
            center: true,
            focusable: corner::COVER,
            autofocus: on,
            onfocus: move |_| onfocus.call(()),
            onpress: move |e: Event<()>| {
                if !on {
                    e.prevent_default();
                }
            },
            onactivate: move |_| onpick.call(()),
            paint { pin: all, painter: Painted::new(Glass(on_picture)) }
            column { grow: true }
            paint { width: MARK, height: MARK, painter: Painted::new(Mark { icon, lit: true }) }
            column { height: NAME_AIR }
            text { style: Type::TILE, tone: Tone::FULL, "{name}" }
            column { height: space::LINE_GAP }
            text { style: Type::FINE, tone: Tone::THIRD, "{line}" }
            column { grow: true }
        }
    }
}

#[derive(PartialEq)]
struct Glass(bool);

impl Painter for Glass {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        match self.0 {
            true => surface::on_picture(canvas, ui, rect, corner::COVER, k),
            false => surface::rest(canvas, ui, rect, corner::COVER, k),
        }
    }
}

/// What the page that asks for a host says of one, or how it adds one by its address.
#[derive(Clone, PartialEq)]
pub(crate) struct HostCard {
    pub(super) key: String,
    pub(super) name: String,
    pub(super) line: String,
    os: String,
    /// A host on the network that nobody took yet, and the card that adds one, have none: their edge
    /// and their badge's are dashed.
    badge: Option<Tile>,
    adds: bool,
}

/// The state of `h`, as its card, the hosts' sheet and the desktop app all name it.
pub(super) fn host_status(h: &HostRow) -> Status {
    if let Some(ended) = h.invite_ended {
        return Status::of_invite(ended);
    }
    Status::from_parts(h.online, h.paired, h.wakes_on_ok(), &h.running, h.local)
}

/// What `h` says of itself, and its tile: that state, or no word and an outline while nobody knows
/// it ([`HostRow::unasked`]).
pub(crate) fn host_says(h: &HostRow) -> (String, Tile) {
    if h.unasked {
        return (String::new(), Tile::Outline);
    }
    let status = host_status(h);
    (status.sentence(), status.tile(h.paired))
}

impl HostCard {
    pub(super) fn of(h: &HostRow) -> HostCard {
        let (says, tile) = host_says(h);
        HostCard {
            key: h.key.clone(),
            name: h.name.clone(),
            line: match h.saved {
                true => says,
                false => pf_l10n::client::hosts_section_discovered().into(),
            },
            os: h.os.clone(),
            badge: h.saved.then_some(tile),
            adds: false,
        }
    }

    pub(super) fn add(key: &str) -> HostCard {
        HostCard {
            key: key.into(),
            name: pf_l10n::client::hosts_add().into(),
            line: pf_l10n::client::hosts_add_tile_hint().into(),
            os: String::new(),
            badge: None,
            adds: true,
        }
    }
}

impl Painter for HostCard {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(HOST_W as f32), HOST_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let state = match self.badge {
            Some(_) => CardState::Live,
            None => CardState::Offered,
        };
        // The focus plate has an edge of its own.
        let rest = ui.dim(1.0 - look.focus as f32);
        let edge = PanelStroke::QUIET;
        card(
            canvas,
            &rest,
            rect,
            HOST_CORNER as f32,
            edge,
            state,
            k as f32,
        );
        let inset = space::CARD_INSET * k;
        let (x, y) = (f64::from(rect.left) + inset, f64::from(rect.top) + inset);
        match self.badge {
            Some(tile) => draw_badge(canvas, ui, fonts, &self.name, &self.os, tile, x, y, k),
            None => {
                let side = (BADGE * k) as f32;
                let badge = Rect::from_xywh(x as f32, y as f32, side, side);
                let edge = PanelStroke::EdgeDashed;
                crate::theme::panel(canvas, ui, badge, BADGE_CORNER as f32, None, edge, k as f32);
                self.offered(canvas, ui, fonts, badge, k);
            }
        }
        let left = x + (BADGE + WORDS_LEFT) * k;
        let room = f64::from(rect.right) - inset - left;
        let middle = f64::from(rect.center_y());
        for (style, words, base, tone) in [
            (Type::NAME, &self.name, NAME_BASE, Tone::FULL),
            (Type::STRONG, &self.line, LINE_BASE, Tone::THIRD),
        ] {
            let font = fonts.at(style, k);
            font.draw_clipped(canvas, words, left, middle + base * k, ui.ink(tone), room);
        }
    }
}

impl HostCard {
    /// What stands in a dashed badge: a plus, or the host's own mark, else its initial.
    fn offered(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, badge: Rect, k: f64) {
        let (at, px) = (badge.center(), badge.width() * MARK_ICON as f32);
        if let Some(plus) = by_name("plus").filter(|_| self.adds) {
            draw_icon(canvas, plus, at.x, at.y, px, k as f32, ui.ink(Tone::SECOND));
            return;
        }
        let ink = surface::accent_ink(ui);
        let inner = Rect::from_xywh(at.x - px / 2.0, at.y - px / 2.0, px, px);
        if let Some(mark) = os_mark(&self.os, inner) {
            canvas.draw_path(&mark, &fill(ink));
            return;
        }
        let first = self.name.trim().chars().take(1);
        let letter: String = first.flat_map(char::to_uppercase).collect();
        let font = fonts.at(Type::SECTION, k);
        font.mid_centered(canvas, &letter, at.x.into(), at.y.into(), ink);
    }
}
