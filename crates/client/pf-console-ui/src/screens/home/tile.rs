//! The tiles of Home that are no title: the desktop before the titles of Continue, and a host on the
//! page that asks for one.

use crate::icons::{by_name, draw_icon};
use crate::model::HostRow;
use crate::os_marks::os_mark;
use crate::render::{Enter, Look, Painted, Painter};
use crate::theme::{
    card, corner, fill, space, surface, CardState, Fonts, Frame, PanelStroke, Tone, Type,
};
use crate::view::kit::{IconMark, TileWords};
use crate::view::prelude::*;
use crate::widgets::avatar::{draw_badge, BADGE, BADGE_CORNER};
use crate::widgets::framed::TALL;
use pf_client_core::host_status::{Status, Tile};
use skia_safe::{Canvas, Rect};

/// Of a badge's side: the mark in it.
const BADGE_ICON: f64 = 0.46;
/// The desktop's mark.
const MARK: f64 = 56.0;
/// From the mark to the name.
const NAME_AIR: f64 = 16.0;

/// A host's card: its badge with the same air on three sides.
pub(super) const HOST_W: f64 = 340.0;
pub(super) const HOST_H: f64 = BADGE + 2.0 * space::CARD_INSET;
pub(super) const HOST_CORNER: f64 = corner::nest(corner::BLOCK, space::CARD_INSET);
/// Between the badge and the words, and the baselines of the two lines from the card's middle.
const WORDS_LEFT: f64 = 16.0;
const NAME_BASE: f64 = -3.0;
const LINE_BASE: f64 = 20.0;

/// A tile as high as the covers beside it: a mark, a name and a line. One that is not `named` is its
/// mark alone, as a cover is its picture.
#[component]
pub(super) fn MarkTile(
    id: String,
    icon: &'static str,
    name: String,
    named: bool,
    /// The line, part by part. Without any the name stands alone.
    facts: Vec<String>,
    height: f64,
    /// It lies on a title's picture.
    on_picture: bool,
    /// Its place among the covers, which come after it where the titles do.
    at: usize,
    on: bool,
    onpick: EventHandler<()>,
    onfocus: EventHandler<()>,
) -> Element {
    let all = Pin {
        x: Align::Fill,
        y: Align::Fill,
        air: 0.0,
    };
    let label = name.clone();
    let words = named.then(|| rsx! { TileWords { name, facts } });
    rsx! {
        column {
            id,
            label,
            enter: Enter::Card(at),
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
            paint { width: MARK, height: MARK, painter: Painted::new(IconMark { icon, quiet: false }) }
            if let Some(words) = words {
                column { height: NAME_AIR }
                {words}
            }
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

    fn fades(&self) -> bool {
        true
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, look: &Look) {
        // The focus plate has a face and an edge of its own.
        let rest = ui.dim(look.strength * (1.0 - look.focus as f32));
        match self.0 {
            true => surface::on_picture(canvas, &rest, rect, corner::COVER, k),
            false => surface::rest(canvas, &rest, rect, corner::COVER, k),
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
        let (at, px) = (badge.center(), badge.width() * BADGE_ICON as f32);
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
