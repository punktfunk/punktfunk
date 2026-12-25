//! How a tile of Home's row looks: a host's card, and an action's tile in the same shape. The
//! card says its host's state in its badge ([`tile_of`]) and in one line under the name
//! ([`status`]).

use crate::model::HostRow;
use crate::screens::{map, Ctx};
use crate::theme::{
    card, corner, fill, space, stroke, CardState, Fonts, Frame, PanelStroke, Tone, Type, ACCENT,
    HALF_CAP, W,
};
use crate::widgets::avatar::{draw_badge, draw_pick, BADGE, BADGE_CORNER};
use pf_client_core::host_status::{Status, Tile};
use skia_safe::{Canvas, Color4f, PathBuilder, RRect, Rect};
use std::borrow::Cow;

pub(super) const TILE_W: f64 = 340.0;
/// A card's inset round its badge, the same on the badge's three free sides.
pub(super) const PAD: f64 = space::CARD_INSET;
/// A card is its badge and the inset above and below it.
pub(super) const TILE_H: f64 = BADGE + 2.0 * PAD;
/// The card's corners: the badge's nested at the inset, so the curves run parallel.
pub(super) const TILE_CORNER: f64 = corner::nest(corner::BLOCK, PAD);
/// The name and the line under it, baselines from the card's centre. Both stand inside the
/// badge's height, so a taller text block never pushes the badge off its inset.
pub(super) const NAME: Type = Type::NAME;
pub(super) const LINE: Type = Type::STRONG;
pub(super) const NAME_BASE: f64 = -3.0;
pub(super) const LINE_BASE: f64 = 20.0;
/// The preset chip at the end of a card's line: its name, Bold on a pinned card, and its
/// height. A badge pill is 19 high with 11 SemiBold; the chip keeps its own numbers.
pub(super) const CHIP_TEXT: Type = Type {
    size: 12.0,
    weight: W::SemiBold,
};
pub(super) const CHIP_PINNED: Type = Type {
    weight: W::Bold,
    ..CHIP_TEXT
};
pub(super) const CHIP_H: f64 = 20.0;
/// The chip's air, its dot as a share of its text, and the gap after the dot.
pub(super) const CHIP_AIR: f64 = 7.0;
pub(super) const CHIP_DOT: f64 = 0.55;
pub(super) const CHIP_DOT_GAP: f64 = 5.0;
/// How much of the preset's colour washes under the chip, on a pinned card and on a binding.
pub(super) const CHIP_WASH_PINNED: f32 = 0.24;
pub(super) const CHIP_WASH: f32 = 0.12;
/// The room the sentence before the chip always keeps.
pub(super) const SENTENCE_MIN: f64 = 48.0;
/// The default host's star after its name.
pub(super) const STAR: f64 = 16.0;

/// A trailing action's badge: the strength of its face and of its outline.
pub(super) const ACTION_FACE: f32 = 0.14;
pub(super) const ACTION_EDGE: f32 = 0.35;

/// A card: the badge in its state ([`Status::tile`]) with the remembered profile's face on
/// its corner, then the name, the default host's star after it when `starred`, over one line
/// ([`draw_line`]) that names the side OK `joins` first. A found host's card is offered. A host that
/// doesn't answer steps back: its name takes the second rank, and the card keeps the rest of
/// its ink.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_host_tile(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    h: &HostRow,
    starred: bool,
    joins: Option<&str>,
    rect: Rect,
    k: f64,
) {
    let state = match h.saved {
        true => CardState::Live,
        false => CardState::Offered,
    };
    let edge = PanelStroke::QUIET;
    let ui = &card(canvas, ui, rect, TILE_CORNER as f32, edge, state, k as f32);
    let status = host_status(h);
    let tile = tile_of(h, &status);
    let cy = f64::from(rect.center_y());
    let (l, top, side) = (
        f64::from(rect.left) + PAD * k,
        cy - BADGE * k / 2.0,
        BADGE * k,
    );
    draw_badge(canvas, ui, fonts, &h.name, &h.os, tile, l, top, k);
    if let Some(pick) = h.remembered() {
        // Over the badge's top-right corner, ringed off it.
        let (r, at) = (side * 0.19, side * 0.13);
        let (fx, fy) = ((l + side - at) as f32, (top + at) as f32);
        canvas.draw_circle((fx, fy), (r + 2.0 * k) as f32, &fill(ui.on_accent()));
        draw_pick(canvas, ui, fonts, Some(pick), fx, fy, r);
    }
    let tx = l + side + 16.0 * k;
    let w = f64::from(rect.right) - PAD * k - tx;
    let ink = match tile {
        Tile::Asleep => ui.ink(Tone::SECOND),
        Tile::Lit | Tile::Outline => ui.ink(Tone::FULL),
    };
    let (name, base) = (fonts.at(NAME, k), cy + NAME_BASE * k);
    let star = if starred { (STAR + 6.0) * k } else { 0.0 };
    name.draw_clipped(canvas, &h.name, tx, base, ink, w - star);
    if starred {
        let end = f64::from(name.measure(&h.name)).min(w - star);
        let sx = tx + end + star - STAR * k / 2.0;
        let mark = crate::icons::Icon(pf_client_core::lucide::STAR);
        let sy = base - name.size() * HALF_CAP;
        let (sx, sy, box_px) = (sx as f32, sy as f32, (STAR * k) as f32);
        crate::icons::draw_icon(canvas, mark, sx, sy, box_px, k as f32, ui.accent(ACCENT));
    }
    draw_line(
        canvas,
        ui,
        fonts,
        h,
        &status,
        joins,
        tx,
        cy + LINE_BASE * k,
        w,
        k,
    );
}

/// A card's line at baseline `base`, `w` wide from `x`: a lock first while OK would pair, the
/// other `side` that plays on the host in the accent after the split screen mark
/// ([`crate::icons::SPLIT`]), the words ([`status`] of `s`), and the preset chip whole at the
/// end. The words shorten first.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_line(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    h: &HostRow,
    s: &Status,
    side: Option<&str>,
    x: f64,
    base: f64,
    w: f64,
    k: f64,
) {
    let mut from = x;
    if !h.paired {
        draw_lock(canvas, ui, x, base - 13.0 * k, k);
        from += 17.0 * k;
    }
    let mut end = x + w;
    if let Some((p, prominent)) = preset(h, s) {
        let most = end - from - SENTENCE_MIN * k;
        end -= draw_chip(canvas, ui, fonts, p, prominent, (end, base), most, k) + 8.0 * k;
    }
    let line = fonts.at(LINE, k);
    let (words, ink) = status(ui, h, s, None);
    let words = match side {
        Some(side) if end - from >= line.size() => {
            let (mark, accent) = (line.size(), ui.accent(ACCENT));
            let (cx, cy) = (from + mark / 2.0, base - line.size() * HALF_CAP);
            crate::icons::draw_icon(
                canvas,
                crate::icons::SPLIT,
                cx as f32,
                cy as f32,
                mark as f32,
                k as f32,
                accent,
            );
            from += mark + space::MARK_GAP * k;
            line.draw_clipped(canvas, side, from, base, accent, (end - from).max(0.0));
            from += f64::from(line.measure(side));
            format!(" \u{b7} {words}")
        }
        _ => words,
    };
    if end - from >= line.size() {
        line.draw_clipped(canvas, &words, from, base, ink, end - from);
    }
}

/// The preset chip ending at `right` on the line at `base`: a dot and the name in the
/// preset's colour on a wash of it, stronger on a pinned card. At most `most` wide, where
/// its name is cut. Its width.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_chip(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    p: &crate::model::PresetChip,
    prominent: bool,
    (right, base): (f64, f64),
    most: f64,
    k: f64,
) -> f64 {
    // A malformed accent falls back to the card's ink.
    let tint = (p.accent.as_deref())
        .and_then(crate::theme::hex_rgb)
        .unwrap_or_else(|| ui.ink(Tone::TEXT));
    let (text, wash) = match prominent {
        true => (fonts.at(CHIP_PINNED, k), CHIP_WASH_PINNED),
        false => (fonts.at(CHIP_TEXT, k), CHIP_WASH),
    };
    let (pad, dot) = (CHIP_AIR * k, text.size() * CHIP_DOT);
    let lead = pad + dot + CHIP_DOT_GAP * k;
    let tw = f64::from(text.measure(&p.name)).min(most - lead - pad);
    let cw = lead + tw.max(0.0) + pad;
    let (h, cy, left) = (CHIP_H * k, base - LINE.size * k * HALF_CAP, right - cw);
    let r = Rect::from_xywh(left as f32, (cy - h / 2.0) as f32, cw as f32, h as f32);
    let wash = Color4f { a: wash, ..tint };
    canvas.draw_rrect(
        RRect::new_rect_xy(r, r.height() / 2.0, r.height() / 2.0),
        &fill(wash),
    );
    let at = ((left + pad + dot / 2.0) as f32, cy as f32);
    canvas.draw_circle(at, (dot / 2.0) as f32, &fill(tint));
    if tw > 0.0 {
        let tb = cy + text.size() * HALF_CAP;
        text.draw_clipped(canvas, &p.name, left + lead, tb, tint, tw);
    }
    cw
}

/// The preset a card's chip names, and whether it is the card's own (a pinned card) rather
/// than the host's binding. This device's own host streams nothing, so binds none.
pub(super) fn preset<'a>(
    h: &'a HostRow,
    s: &Status,
) -> Option<(&'a crate::model::PresetChip, bool)> {
    match (&h.pin, &h.bound_preset) {
        (Some(p), _) => Some((p, true)),
        (None, Some(b)) if *s != Status::Here => Some((b, false)),
        _ => None,
    }
}

/// The other side that plays on `h`, by name; the first when several do. This device's own
/// host dials nothing.
pub(super) fn playing_side(ctx: &Ctx, h: &HostRow) -> Option<&'static str> {
    let split = ctx.split.filter(|_| !h.local && !h.fp_hex.is_empty())?;
    let (side, _) = split.others_on(&h.fp_hex).next()?;
    let facts = split.sides.iter().find(|f| f.side == side)?;
    map::side_name(facts.part)
}

/// The shared status for a saved card ([`Status::from_parts`]), from what the row carries.
/// Home never draws over a stream, so there is no session phase. The row's `paired` stands
/// for the pin: the console has no first-use trust, so a card that is not paired pairs on OK.
pub(super) fn host_status(h: &HostRow) -> Status {
    if let Some(ended) = h.invite_ended {
        return Status::of_invite(ended);
    }
    Status::from_parts(h.online, h.paired, h.wakes_on_ok(), &h.running, h.local)
}

/// A card's badge state: a found host's is an outline, a saved one's its status's.
pub(super) fn tile_of(h: &HostRow, s: &Status) -> Tile {
    match h.saved {
        true => s.tile(h.paired),
        false => Tile::Outline,
    }
}

/// The words of a card's line and their ink. A saved card's: the name of the other `side`
/// that plays on the host when there is one, the status sentence `s`, then the screen it streams
/// unless that is the default, the bound preset's when it decides
/// ([`pf_client_core::display_targets::Targets::card_line_under`]); "This device" streams
/// nothing. A found card's: its address, after "Pairing required" while OK pairs first.
/// Green is for a game up and nothing else.
pub(super) fn status(ui: &Frame, h: &HostRow, s: &Status, side: Option<&str>) -> (String, Color4f) {
    let quiet = ui.ink(Tone::SECOND);
    if !h.saved {
        let line = match h.paired {
            true => format!("{}:{}", h.addr, h.port),
            false => format!(
                "{} \u{b7} {}:{}",
                pf_l10n::client::hostcard_status_pairing_required(),
                h.addr,
                h.port
            ),
        };
        return (line, quiet);
    }
    let mut line = side.map_or_else(String::new, |side| format!("{side} \u{b7} "));
    line.push_str(&s.sentence());
    let screen = (h.screens.as_ref())
        .filter(|_| *s != Status::Here)
        .and_then(|t| t.card_line_under(h.screen_preset()));
    if let Some(screen) = screen {
        line.push_str(" \u{b7} ");
        line.push_str(&screen);
    }
    let ink = match s {
        Status::Playing(_) => ui.live(),
        _ => quiet,
    };
    (line, ink)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ActionTile<'a> {
    AddHost,
    Rescan,
    /// The version on offer.
    Update(&'a str),
}

/// The tile's title and the line over it. Drawn and spoken from the same pair.
pub(super) fn action_text(kind: ActionTile) -> (&'static str, Cow<'static, str>) {
    match kind {
        ActionTile::AddHost => (
            pf_l10n::client::hosts_add(),
            pf_l10n::client::hosts_add_tile_hint().into(),
        ),
        ActionTile::Rescan => (
            pf_l10n::client::hosts_rescan(),
            pf_l10n::client::hosts_rescan_hint().into(),
        ),
        ActionTile::Update(version) => (
            pf_l10n::client::appupdate_show(),
            pf_l10n::client::appupdate_available(version).into(),
        ),
    }
}

/// A trailing action in a host card's shape: an offered card, a quiet badge with its mark,
/// and its title over the line that says what it does.
pub(super) fn draw_action_tile(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    rect: Rect,
    k: f64,
    kind: ActionTile,
) {
    let (edge, offered) = (PanelStroke::QUIET, CardState::Offered);
    let ui = &card(
        canvas,
        ui,
        rect,
        TILE_CORNER as f32,
        edge,
        offered,
        k as f32,
    );
    let pad = PAD * k;
    let cy = f64::from(rect.center_y());
    let l = f64::from(rect.left) + pad;
    let side = BADGE * k;
    let badge = Rect::from_xywh(l as f32, (cy - side / 2.0) as f32, side as f32, side as f32);
    let corner = (BADGE_CORNER * k) as f32;
    let rr = RRect::new_rect_xy(badge, corner, corner);
    canvas.draw_rrect(rr, &fill(ui.fg(ACTION_FACE)));
    canvas.draw_rrect(rr, &stroke(ui.fg(ACTION_EDGE), k.max(1.0) as f32));
    let (bcx, bcy) = (l + side / 2.0, cy);
    let ink = ui.ink(Tone::TEXT);
    let mut p = stroke(ink, (3.0 * k) as f32);
    p.set_stroke_cap(skia_safe::PaintCap::Round);
    let r = 9.0 * k;
    match kind {
        ActionTile::AddHost => {
            canvas.draw_line(
                ((bcx - r) as f32, bcy as f32),
                ((bcx + r) as f32, bcy as f32),
                &p,
            );
            canvas.draw_line(
                (bcx as f32, (bcy - r) as f32),
                (bcx as f32, (bcy + r) as f32),
                &p,
            );
        }
        ActionTile::Update(_) => {
            let (x, y) = (bcx as f32, bcy as f32);
            if let Some(mark) = crate::icons::by_name("download") {
                crate::icons::draw_icon(canvas, mark, x, y, (2.0 * r) as f32, k as f32, ink);
            }
        }
        // Static refresh mark. A spinning tile would claim a sweep that is not running.
        ActionTile::Rescan => {
            let mut arc = PathBuilder::new();
            arc.add_arc(
                Rect::from_xywh(
                    (bcx - r) as f32,
                    (bcy - r) as f32,
                    (2.0 * r) as f32,
                    (2.0 * r) as f32,
                ),
                -45.0,
                280.0,
            );
            canvas.draw_path(&arc.detach(), &p);
            let head = 4.6 * k;
            let (hx, hy) = (bcx + r * 0.72, bcy - r * 0.72);
            let mut tip = PathBuilder::new();
            tip.move_to(((hx - head) as f32, (hy - head * 0.2) as f32));
            tip.line_to(((hx + head * 0.5) as f32, (hy - head * 1.1) as f32));
            tip.line_to(((hx + head * 0.2) as f32, (hy + head * 0.7) as f32));
            tip.close();
            canvas.draw_path(&tip.detach(), &fill(ink));
        }
    }

    let (title, sub) = action_text(kind);
    let sub = &*sub;
    let tx = l + side + 16.0 * k;
    let max_w = f64::from(rect.right) - pad - tx;
    let (name, line) = (cy + NAME_BASE * k, cy + LINE_BASE * k);
    let ink = ui.ink(Tone::FULL);
    fonts
        .at(NAME, k)
        .draw_clipped(canvas, title, tx, name, ink, max_w);
    let ink = ui.ink(Tone::SECOND);
    fonts
        .at(LINE, k)
        .draw_clipped(canvas, sub, tx, line, ink, max_w);
}

/// A lock at the third rank, its top-left at `x, y`.
pub(super) fn draw_lock(canvas: &Canvas, ui: &Frame, x: f64, y: f64, k: f64) {
    let ink = ui.ink(Tone::THIRD);
    let body_w = 11.0 * k;
    let body_h = 8.0 * k;
    let body_top = y + 5.0 * k;
    canvas.draw_rrect(
        RRect::new_rect_xy(
            Rect::from_xywh(x as f32, body_top as f32, body_w as f32, body_h as f32),
            (2.0 * k) as f32,
            (2.0 * k) as f32,
        ),
        &fill(ink),
    );
    let p = stroke(ink, (1.6 * k) as f32);
    let mut shackle = PathBuilder::new();
    let (cx, r) = (x + body_w / 2.0, 3.2 * k);
    shackle.move_to(((cx - r) as f32, body_top as f32));
    shackle.arc_to(
        Rect::from_xywh(
            (cx - r) as f32,
            (body_top - r) as f32,
            (2.0 * r) as f32,
            (2.0 * r) as f32,
        ),
        180.0,
        180.0,
        false,
    );
    canvas.draw_path(&shackle.detach(), &p);
}
