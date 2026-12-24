//! What Change order looks like: on a shade over the field the title, the line, and one place per
//! controller in use, in as many rows as keep the places largest.

use super::{copy, players, waits_on, ChangeOrderScreen, Done};
use crate::model::PadTestState;
use crate::pad_art::PadArt;
use crate::render::{Look, Painted, Painter};
use crate::screens::Ctx;
use crate::theme::{card, corner, fill, space, CardState, Fonts, Frame, PanelStroke, Tone, Type};
use crate::view::{prelude::*, Drawn};
use crate::widgets::pad::{art_for, draw_pad, Drawing};
use crate::widgets::{tag, Tag, TAG_ON_CARD};
use pf_client_core::menu_nav::PadInfo;
use punktfunk_core::config::GamepadPref;
use skia_safe::{Canvas, Rect};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;

/// A player's place: its side at most, and the share of its width the drawing takes.
const SLOT: f64 = 190.0;
const ART_SHARE: f64 = 0.62;
/// The shade the takeover lies on.
const SCRIM: f32 = 0.55;
/// The least height worth drawing a controller at in its place, and the least place that
/// holds words under its tag, design units.
const ART_MIN: f64 = 24.0;
const WORDS_MIN: f64 = 110.0;

/// How far the turn has come.
#[derive(Clone, PartialEq)]
pub(crate) struct Run {
    title: String,
    line: &'static str,
    /// The number whose controller is to press.
    waits: u8,
    /// In number order.
    players: Vec<Player>,
}

#[derive(Clone, PartialEq)]
struct Player {
    number: u8,
    name: String,
    pref: GamepadPref,
}

/// The places take no focus and no press. What has focus is an empty node over them, so OK acts and
/// nothing dips.
fn view(run: Run) -> Element {
    let drawings = use_hook(Drawings::default);
    for player in &run.players {
        let art = art_for(Some(player.pref));
        let mut parsed = drawings.borrow_mut();
        if !parsed.iter().any(|d| std::ptr::eq(d.art, art)) {
            parsed.push(Drawing::new(art));
        }
    }
    let all = Pin {
        x: Align::Fill,
        y: Align::Fill,
        air: 0.0,
    };
    rsx! {
        paint { pin: all, painter: Painted::new(Places { run, drawings }) }
        paint {
            pin: all,
            focusable: 0.0,
            bare: true,
            onactivate: |_| send(Done),
            onpointer: |e: Event<Touched>| e.prevent_default(),
        }
    }
}

impl Drawn for ChangeOrderScreen {
    type Props = Run;
    const COMPONENT: fn(Run) -> Element = view;

    fn props(&self, ctx: &Ctx) -> Run {
        let (title, line) = copy(ctx.pads);
        let player = |p: &PadInfo| {
            Some(Player {
                number: p.number?,
                name: p.name.clone(),
                pref: p.pref,
            })
        };
        Run {
            title,
            line,
            waits: waits_on(ctx.pads),
            players: players(ctx.pads).into_iter().filter_map(player).collect(),
        }
    }
}

/// The drawings of the players' controllers, parsed once each.
type Drawings = Rc<RefCell<Vec<Drawing>>>;

struct Places {
    run: Run,
    drawings: Drawings,
}

impl PartialEq for Places {
    fn eq(&self, other: &Places) -> bool {
        self.run == other.run
    }
}

/// Where a place stands in the turn.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Turn {
    /// Its controller pressed and has the number.
    Taken,
    /// The number the worker waits on.
    Waits,
    /// A number still to come.
    Later,
}

impl Painter for Places {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    /// The block stands in the middle.
    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let field = canvas.local_clip_bounds().unwrap_or(rect);
        canvas.draw_rect(field, &fill(ui.shade(SCRIM)));
        let Run {
            title,
            line,
            players,
            ..
        } = &self.run;
        let (hero, body) = (fonts.at(Type::HERO, k), fonts.at(Type::ROW, k));
        let (title_ink, line_ink) = (ui.ink(Tone::FULL), ui.ink(Tone::SECOND));
        let w = f64::from(rect.width()) - 2.0 * ui.edge(k);
        // The room of both titles and the line, so the places hold still as the last presses.
        let last = pf_l10n::console::console_pad_player(players.len().max(1) as u8);
        let title_h = [
            title.as_str(),
            pf_l10n::console::console_change_order_all_in(),
            &last,
        ]
        .iter()
        .map(|t| hero.leading_height(t, title_ink, w))
        .fold(0.0, f64::max);
        let prompt = pf_l10n::console::console_change_order_prompt();
        let line_h = space::MARK_GAP * k + body.leading_height(prompt, line_ink, w);
        let air = 2.0 * space::CARD_GAP * k;
        let gap = space::CARD_GAP * k;
        let n = players.len().max(1);
        let room = f64::from(rect.height()) - title_h - line_h - air;
        let mut said: Vec<&str> = players.iter().map(|p| p.name.as_str()).collect();
        said.push(pf_l10n::console::console_change_order_press());
        // One row while every drawing keeps half its full width; under that the places wrap.
        let arts: Vec<&PadArt> = players.iter().map(|p| art_for(Some(p.pref))).collect();
        let full = art_width(fonts, ui, &said, &arts, SLOT * k, k);
        let keeps = |side| art_width(fonts, ui, &said, &arts, side, k) >= full / 2.0;
        let (side, rows) = grid(n, w, room, gap, SLOT * k, keeps);
        let block = title_h + line_h + air + rows as f64 * side + (rows - 1) as f64 * gap;
        let top = (f64::from(rect.center_y()) - block / 2.0).max(f64::from(rect.top));
        let cx = f64::from(rect.center_x());
        hero.centered(canvas, title, title_ink, cx, top, w);
        let line_top = top + title_h + space::MARK_GAP * k;
        body.centered(canvas, line, line_ink, cx, line_top, w);

        let band = band(fonts, ui, &said, side, k);
        let grid_top = top + title_h + line_h + air;
        // Rows as even as the count allows, the longer ones first.
        let mut places = players.iter();
        for row in 0..rows {
            let in_row = n / rows + usize::from(row < n % rows);
            let left = cx - (in_row as f64 * side + (in_row - 1) as f64 * gap) / 2.0;
            for (col, player) in places.by_ref().take(in_row).enumerate() {
                let r = Rect::from_xywh(
                    (left + col as f64 * (side + gap)) as f32,
                    (grid_top + row as f64 * (side + gap)) as f32,
                    side as f32,
                    side as f32,
                );
                self.slot(canvas, ui, fonts, r, player, band, k);
            }
        }
    }
}

impl Places {
    /// One player's place in `r`: its tag at the top, and under it the controller and its name
    /// once taken, the words to press while it waits, nothing while it is still to come. The
    /// place that waits wears its player's colour; one still to come is dashed, its tag dim.
    /// The words stand at the foot in `band`, which every place of the grid keeps alike; a
    /// place with no band shows its tag alone, in its middle. Where the room under the tag
    /// holds no drawing beside the band, the drawing goes and the name stays.
    #[allow(clippy::too_many_arguments)]
    fn slot(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        r: Rect,
        pad: &Player,
        band: Option<f64>,
        k: f64,
    ) {
        let turn = match pad.number.cmp(&self.run.waits) {
            Ordering::Less => Turn::Taken,
            Ordering::Equal => Turn::Waits,
            Ordering::Greater => Turn::Later,
        };
        let player = Tag::player(pad.number);
        let state = match turn {
            Turn::Taken => CardState::Live,
            Turn::Waits => CardState::Acting(player.colour),
            Turn::Later => CardState::Offered,
        };
        let round = corner::CARD as f32;
        let ui = &card(canvas, ui, r, round, PanelStroke::Edge, state, k as f32);
        let side = f64::from(r.width());
        let inset = inset(side, k);
        let (cx, w) = (f64::from(r.center_x()), side - 2.0 * inset);
        let t = TAG_ON_CARD * k;
        let tag_top = match band {
            Some(_) => f64::from(r.top) + inset,
            None => f64::from(r.center_y()) - t / 2.0,
        };
        let square = Rect::from_xywh((cx - t / 2.0) as f32, tag_top as f32, t as f32, t as f32);
        let dim;
        let tag_ui = if turn == Turn::Later {
            dim = ui.dim(CardState::Resting.share(false));
            &dim
        } else {
            ui
        };
        tag(canvas, tag_ui, fonts, player, square);
        let Some(band) = band.filter(|_| turn != Turn::Later) else {
            return;
        };
        let said = match turn {
            Turn::Waits => pf_l10n::console::console_change_order_press(),
            _ => pad.name.as_str(),
        };
        let words = fonts.at(Type::STRONG, k);
        let ink = ui.ink(Tone::FULL);
        let bottom = f64::from(r.bottom) - inset;
        let wrapped = words.leading_height(said, ink, w);
        if wrapped <= band + 0.5 {
            words.centered(canvas, said, ink, cx, bottom - wrapped, w);
        } else {
            let one = f64::from(words.measure(said)).min(w);
            let base = bottom - band + words.size();
            words.draw_clipped(canvas, said, cx - one / 2.0, base, ink, w);
        }
        if turn != Turn::Taken {
            return;
        }
        let art = art_for(Some(pad.pref));
        let below_tag = f64::from(square.bottom) + space::MARK_GAP * k;
        let room = bottom - band - space::MARK_GAP * k - below_tag;
        if room < ART_MIN * k {
            return;
        }
        let fit = (ART_SHARE * side / f64::from(art.w)).min(room / f64::from(art.h));
        let drawings = self.drawings.borrow();
        let Some(d) = drawings.iter().find(|d| std::ptr::eq(d.art, art)) else {
            return;
        };
        let (aw, ah) = (f64::from(art.w) * fit, f64::from(art.h) * fit);
        let y = below_tag + (room - ah) / 2.0;
        let rest = PadTestState::default();
        draw_pad(canvas, ui, fonts, d, &rest, None, cx - aw / 2.0, y, fit, k);
    }
}

/// The side of a place and how many rows the places take, as `n` places fit `w` × `h`, `gap`
/// apart, at `most` a side. The fewest rows whose side `keeps` a place whole; where none does,
/// the rows that keep the side largest, a tie keeping fewer.
fn grid(
    n: usize,
    w: f64,
    h: f64,
    gap: f64,
    most: f64,
    keeps: impl Fn(f64) -> bool,
) -> (f64, usize) {
    let fit = |rows: usize| {
        let per = n.div_ceil(rows);
        let by_w = (w - (per - 1) as f64 * gap) / per as f64;
        let by_h = (h - (rows - 1) as f64 * gap) / rows as f64;
        by_w.min(by_h).min(most)
    };
    if let Some(rows) = (1..=n.max(1)).find(|&rows| keeps(fit(rows))) {
        return (fit(rows), rows);
    }
    (2..=n.max(1)).fold((fit(1), 1), |best, rows| {
        let side = fit(rows);
        if side > best.0 + 0.5 {
            (side, rows)
        } else {
            best
        }
    })
}

/// A place's inset, equal on every side: a control's gap, less in a small place, so the
/// drawing has the room to take its share of the width.
fn inset(side: f64, k: f64) -> f64 {
    (space::CONTROL_GAP * k).min(side / 8.0)
}

/// The words' band every place of a grid of `side` keeps at its foot: the tallest of `said`
/// wrapped, else one line where a wrap does not fit. `said` is every word the run can show, so
/// the band holds still from the first press to the last. `None` in a place too small for words.
fn band(fonts: &Fonts, ui: &Frame, said: &[&str], side: f64, k: f64) -> Option<f64> {
    if side < WORDS_MIN * k {
        return None;
    }
    let (words, ink) = (fonts.at(Type::STRONG, k), ui.ink(Tone::FULL));
    let w = side - 2.0 * inset(side, k);
    let room = side - 2.0 * inset(side, k) - TAG_ON_CARD * k - space::MARK_GAP * k;
    let tallest = (said.iter())
        .map(|s| words.leading_height(s, ink, w))
        .fold(0.0, f64::max);
    let one = words.leading_height("0", ink, w);
    Some(if tallest <= room { tallest } else { one })
}

/// The width the narrowest of `arts` is drawn at in a place of `side`, as [`Places::slot`]
/// draws it under the tag and over the band; 0 where it draws none.
fn art_width(fonts: &Fonts, ui: &Frame, said: &[&str], arts: &[&PadArt], side: f64, k: f64) -> f64 {
    let Some(band) = band(fonts, ui, said, side, k) else {
        return 0.0;
    };
    let room = side - 2.0 * inset(side, k) - TAG_ON_CARD * k - 2.0 * space::MARK_GAP * k - band;
    if room < ART_MIN * k {
        return 0.0;
    }
    (arts.iter())
        .map(|a| (ART_SHARE * side / f64::from(a.w)).min(room / f64::from(a.h)) * f64::from(a.w))
        .fold(f64::INFINITY, f64::min)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Places keep one row while they stay whole, shrinking to fit it; under that they take the
    /// fewest rows that keep them whole, and where none does, the rows that keep them largest.
    #[test]
    fn the_places_wrap_only_when_one_row_breaks_them() {
        let whole = |side: f64| side >= 100.0;
        assert_eq!(grid(3, 1200.0, 400.0, 24.0, 190.0, whole), (190.0, 1));
        let (side, rows) = grid(3, 560.0, 500.0, 24.0, 190.0, whole);
        assert_eq!(rows, 1, "three a little smaller share a row");
        assert!(side < 190.0 && side * 3.0 + 48.0 <= 560.0);
        let (side, rows) = grid(8, 560.0, 500.0, 24.0, 190.0, whole);
        assert_eq!(rows, 2);
        assert!(side >= 100.0 && side * 2.0 + 24.0 <= 500.0);
        let (side, rows) = grid(8, 1200.0, 200.0, 24.0, 190.0, |_| false);
        assert_eq!(rows, 1, "a short wide side keeps one row");
        assert!(side * 8.0 + 7.0 * 24.0 <= 1200.0);
    }
}
