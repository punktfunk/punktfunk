//! A notice: what a screen says where its content would be, or what a takeover says alone. A
//! lead (a spinner or a mark), a title, a line and up to two buttons, stacked by measured
//! height, so a title or a line that wraps moves what follows it down.
//!
//! [`draw`] paints one and returns its buttons' rectangles, for a pointer; [`height`] measures
//! it. [`draw_card`] paints one on a card over a part of the screen. A [`Stand`] sets the spacing.

use crate::icons::{draw_icon, Icon};
use crate::theme::{
    corner, fill, pitch, size, space, spinner, surface, wash, Fonts, Frame, Styled, Tone, Type,
    HALF_CAP, W,
};
use crate::widgets::{button, button_w, BUTTON_H};
use skia_safe::{Canvas, Rect};

/// The title says what is happening, a sentence: SemiBold, where a name is Bold.
const TITLE: Type = Type {
    size: 23.0,
    weight: W::SemiBold,
};
/// Air over a row of buttons, dp: under a notice's line.
pub(crate) const BUTTON_AIR: f64 = 18.0;
/// On a screen, a lead pushes the title this far under the centre line, dp, so the block
/// reads centred.
const LIFT: f64 = 14.0;

/// What leads a notice.
#[derive(Clone, Copy, PartialEq)]
pub enum Lead {
    None,
    /// Something is under way.
    Spinner,
    Mark(Icon),
}

/// What a notice says. An empty title or line is left out.
pub struct Notice<'a> {
    pub lead: Lead,
    pub title: &'a str,
    pub line: &'a str,
    /// Up to two; more are not drawn.
    pub buttons: &'a [&'a str],
}

/// Where a notice stands.
#[derive(Clone, Copy, PartialEq)]
pub enum Stand {
    /// Alone on a screen, a takeover: its title's top on the screen's centre line.
    Screen,
    /// In a region of a screen, as one block centred in it.
    Region,
}

/// A stand's spacing, dp from the top of the piece above.
struct Spacing {
    lead_r: f64,
    /// From the lead's centre to the title's top.
    lead_title: f64,
    /// With no title the lead takes its place: its centre, and from there to the line's top.
    alone: f64,
    alone_line: f64,
    /// From the title's top to the line's top, for a title of one line.
    title_line: f64,
    /// From the line's top to the foot of the copy, for a line of one line.
    line_band: f64,
    line: Tone,
    /// The widest the title and the line run, as shares of the width, and at most `most`.
    title_share: f64,
    line_share: f64,
    most: f64,
}

const SCREEN: Spacing = Spacing {
    lead_r: 22.0,
    lead_title: 52.0,
    alone: 22.0,
    alone_line: 28.0,
    title_line: 32.0,
    line_band: 38.0,
    line: Tone::THIRD,
    title_share: 0.82,
    line_share: 0.66,
    most: f64::INFINITY,
};

const REGION: Spacing = Spacing {
    lead_r: 16.0,
    lead_title: 40.0,
    alone: 14.0,
    alone_line: 22.0,
    title_line: 36.0,
    line_band: 38.0,
    line: Tone::SECOND,
    title_share: 0.85,
    line_share: 0.85,
    most: 600.0,
};

impl Stand {
    fn spacing(self) -> &'static Spacing {
        match self {
            Stand::Screen => &SCREEN,
            Stand::Region => &REGION,
        }
    }
}

/// Where each piece of a notice stands, px from the block's top, and the block's height.
#[derive(Clone, Copy, Debug)]
struct Laid {
    lead: f64,
    title: f64,
    line: f64,
    buttons: f64,
    height: f64,
    title_w: f64,
    line_w: f64,
}

/// The height a paragraph of `text` takes past its first line, px. Measured as the three-line
/// title shape, so a fourth line and more add nothing.
fn wrap(
    fonts: &Fonts,
    style: Type,
    text: &str,
    ink: skia_safe::Color4f,
    max_w: f64,
    k: f64,
) -> f64 {
    if text.is_empty() {
        return 0.0;
    }
    let size = style.size * k;
    let h = fonts.title_height(text, style.weight, size, ink, max_w);
    let line = f64::from(fonts.font(style.weight, size).metrics().0);
    let lines = (h / line).round().max(1.0);
    h - h / lines
}

fn lay(fonts: &Fonts, ui: &Frame, n: &Notice, sp: &Spacing, width: f64, k: f64) -> Laid {
    let title_w = (sp.most * k).min(width * sp.title_share);
    let line_w = (sp.most * k).min(width * sp.line_share);
    let led = !matches!(n.lead, Lead::None);
    let (lead, title, line) = match (led, n.title.is_empty()) {
        (true, true) => (sp.alone * k, 0.0, (sp.alone + sp.alone_line) * k),
        (true, false) => {
            let title = (sp.lead_r + sp.lead_title) * k;
            let wrapped = wrap(fonts, TITLE, n.title, ui.ink(Tone::FULL), title_w, k);
            (sp.lead_r * k, title, title + sp.title_line * k + wrapped)
        }
        (false, true) => (0.0, 0.0, 0.0),
        (false, false) => {
            let wrapped = wrap(fonts, TITLE, n.title, ui.ink(Tone::FULL), title_w, k);
            (0.0, 0.0, sp.title_line * k + wrapped)
        }
    };
    let wrapped = wrap(fonts, Type::BODY, n.line, ui.ink(sp.line), line_w, k);
    let foot = line + sp.line_band * k + wrapped;
    let (buttons, height) = match n.buttons.is_empty() {
        true => (foot, foot),
        false => {
            let buttons = foot + BUTTON_AIR * k;
            (buttons, buttons + BUTTON_H * k)
        }
    };
    Laid {
        lead,
        title,
        line,
        buttons,
        height,
        title_w,
        line_w,
    }
}

/// The lead, the title and the line, centred on `cx` from `top`.
#[allow(clippy::too_many_arguments)]
fn copy(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    n: &Notice,
    sp: &Spacing,
    laid: &Laid,
    (cx, top): (f64, f64),
    k: f64,
    t: f64,
) {
    let (lead_cy, r) = (top + laid.lead, sp.lead_r * k);
    match n.lead {
        Lead::None => {}
        Lead::Spinner => spinner(canvas, ui, cx, lead_cy, r, t),
        Lead::Mark(icon) => {
            let (x, y, side) = (cx as f32, lead_cy as f32, (2.0 * r) as f32);
            draw_icon(canvas, icon, x, y, side, k as f32, ui.ink(Tone::SECOND));
        }
    }
    if !n.title.is_empty() {
        let title = fonts.at(TITLE, k);
        let y = top + laid.title;
        title.centered(canvas, n.title, ui.ink(Tone::FULL), cx, y, laid.title_w);
    }
    if !n.line.is_empty() {
        let line = fonts.at(Type::BODY, k);
        let y = top + laid.line;
        line.centered(canvas, n.line, ui.ink(sp.line), cx, y, laid.line_w);
    }
}

/// The buttons' rectangles in a row centred on `cx` from `top`, px.
fn buttons(fonts: &Fonts, n: &Notice, cx: f64, top: f64, k: f64) -> [Option<Rect>; 2] {
    let shown = &n.buttons[..n.buttons.len().min(2)];
    let gap = space::CONTROL_GAP * k;
    let widths = shown.iter().map(|label| button_w(fonts, label, k));
    let run = widths.clone().sum::<f64>() + gap * shown.len().saturating_sub(1) as f64;
    let mut out = [None; 2];
    let mut x = cx - run / 2.0;
    for (slot, w) in out.iter_mut().zip(widths) {
        let h = BUTTON_H * k;
        *slot = Some(Rect::from_xywh(x as f32, top as f32, w as f32, h as f32));
        x += w + gap;
    }
    out
}

/// The height `n` takes at `stand` in a region `width` wide, px: what [`draw`] stacks, for a
/// caller that places something under it.
pub fn height(fonts: &Fonts, ui: &Frame, n: &Notice, stand: Stand, width: f64, k: f64) -> f64 {
    lay(fonts, ui, n, stand.spacing(), width, k).height
}

/// Paints `n` in `area` at `stand` and returns its buttons' rectangles, px. `t` is the shell's
/// clock, for the spinner.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    n: &Notice,
    stand: Stand,
    area: Rect,
    k: f64,
    t: f64,
) -> [Option<Rect>; 2] {
    let sp = stand.spacing();
    let laid = lay(fonts, ui, n, sp, f64::from(area.width()), k);
    let cx = f64::from(area.center_x());
    let top = match stand {
        Stand::Screen => {
            let lift = if matches!(n.lead, Lead::None) {
                0.0
            } else {
                LIFT * k
            };
            f64::from(area.center_y()) + lift - laid.title
        }
        Stand::Region => {
            let air = (f64::from(area.height()) - laid.height) / 2.0;
            f64::from(area.top) + air.max(0.0)
        }
    };
    copy(canvas, ui, fonts, n, sp, &laid, (cx, top), k, t);
    let rects = buttons(fonts, n, cx, top + laid.buttons, k);
    for (label, r) in n.buttons.iter().zip(rects.iter().flatten()) {
        button(canvas, ui, fonts, label, *r, k);
    }
    rects
}

/// On a card, dp: from the mark to the title's capitals, and from the line the title stands on to the
/// capitals of the line under it.
const CARD_AIR: [f64; 2] = [20.0, 18.0];

/// Paints `n`, which has no buttons, on a card in the middle of `area`, px, and answers with the card.
/// Its lead is a mark or nothing. The part dims under the card, up to the part's edge. Over a `video` the
/// card takes no colour from the palette, and what dims that is the caller's.
///
/// The card is as wide as its longest line, up to a sheet's share of the part. They stand one inset
/// ([`space::CARD_INSET`]) from every side of it: at the top that is from the capitals, or from the mark,
/// and at the foot from the line that the last letters stand on.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_card(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    n: &Notice,
    area: Rect,
    video: bool,
    k: f64,
) -> Rect {
    use crate::widgets::sheet::{Shape, WIDTH_SHARE};
    let (light, inset) = (ui.on_dark(), Shape::Card.inset() * k);
    let ink = |tone| light.as_ref().unwrap_or(ui).ink(tone);
    let (title, line) = (
        fonts.at(Type::NAME, k).pitch(pitch::HEADLINE),
        fonts.at(Type::BODY, k).pitch(pitch::BODY),
    );
    let most = f64::from(area.width() * WIDTH_SHARE) - 2.0 * inset;
    let (title_w, title_h) = title.leading_size(n.title, ink(Tone::FULL), most);
    let (line_w, line_h) = line.leading_size(n.line, ink(Tone::SECOND), most);
    // A hair more than its longest line, so that no line breaks anew.
    let wide = title_w.max(line_w).ceil() + 1.0;
    // The capitals stand in the middle of a paragraph's line. This much of it is over them, and under.
    let slack = |words: &Styled, pitch: f64| words.size() * (pitch / 2.0 - HALF_CAP);
    let slack = [slack(&title, pitch::HEADLINE), slack(&line, pitch::BODY)];
    let mark = match n.lead {
        Lead::Mark(_) => size::SHEET_MARK * k,
        Lead::None | Lead::Spinner => 0.0,
    };
    let [under_mark, under_title] = CARD_AIR.map(|air| air * k);
    // From the card's top to the capitals of each.
    let title_at = inset + if mark > 0.0 { mark + under_mark } else { 0.0 };
    let line_at = title_at + title_h - 2.0 * slack[0] + under_title;
    let (w, h) = (
        wide + 2.0 * inset,
        line_at + line_h - 2.0 * slack[1] + inset,
    );
    let (cx, cy) = (f64::from(area.center_x()), f64::from(area.center_y()));
    let (left, top) = ((cx - w / 2.0).round(), (cy - h / 2.0).round());
    let (cx, corner) = (left + w / 2.0, Shape::Card.corner());
    let card = Rect::from_xywh(left as f32, top as f32, w as f32, h as f32);
    canvas.save();
    canvas.clip_rect(area, None, false);
    if video {
        surface::neutral(canvas, ui, card, corner, k);
    } else {
        surface::veil(canvas, ui, area);
        surface::sheet(canvas, ui, card, corner, k);
    }
    if let Lead::Mark(icon) = n.lead {
        let (x, y) = (cx - mark / 2.0, top + inset);
        let chip = Rect::from_xywh(x as f32, y as f32, mark as f32, mark as f32);
        let (round, at) = ((corner::CONTROL * k) as f32, chip.center());
        let wash = light.as_ref().unwrap_or(ui).fg(wash::CHOSEN);
        canvas.draw_round_rect(chip, round, round, &fill(wash));
        let half = chip.width() / 2.0;
        draw_icon(canvas, icon, at.x, at.y, half, k as f32, ink(Tone::FULL));
    }
    let y = top + title_at - slack[0];
    title.centered(canvas, n.title, ink(Tone::FULL), cx, y, wide);
    let y = top + line_at - slack[1];
    line.centered(canvas, n.line, ink(Tone::SECOND), cx, y, wide);
    canvas.restore();
    card
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line of one line keeps the region's spacing. A line that wraps moves the buttons
    /// under its last line, and the block grows by what it adds.
    #[test]
    fn a_wrapped_line_moves_the_buttons_down() {
        let fonts = crate::theme::test_fonts(&[]);
        let ui = Frame::default();
        let long = "The host didn't answer. Check that it is awake, on this network, and that \
                    nothing between the two blocks the ports it listens on.";
        let at = |line| {
            let n = Notice {
                lead: Lead::None,
                title: "Couldn't load the library",
                line,
                buttons: &["Retry"],
            };
            lay(&fonts, &ui, &n, &REGION, 400.0, 1.0)
        };
        let one = at("The host didn't answer.");
        assert_eq!((one.line, one.buttons, one.height), (36.0, 92.0, 130.0));
        let wrapped = at(long);
        let (w, size, ink) = (Type::BODY.weight, Type::BODY.size, ui.ink(Tone::SECOND));
        let shape = fonts.title_height(long, w, size, ink, wrapped.line_w);
        assert!(shape > 2.0 * 14.0, "the line wraps: {shape}");
        assert!(
            wrapped.buttons >= wrapped.line + shape + BUTTON_AIR,
            "{wrapped:?}"
        );
        assert_eq!(wrapped.height - one.height, wrapped.buttons - one.buttons);
    }

    /// A card holds its words one inset in: from its top to the capitals or to the mark, from the line
    /// that the last letters stand on to its foot, and from its sides to the longest line, also where the
    /// part is too narrow for the words in one line.
    #[test]
    fn a_card_holds_its_words_as_far_in_on_every_side() {
        let fonts = crate::theme::test_fonts(&[]);
        let ui = Frame::default();
        let mark = Lead::Mark(Icon(pf_client_core::lucide::GAMEPAD_2));
        // Without a letter that reaches under its line, and with a capital at each end.
        let line = "Another one can move here from the MENU";
        for (lead, w, k) in [(Lead::None, 640, 1.0), (mark, 300, 1.0), (mark, 640, 2.0)] {
            let n = Notice {
                lead,
                title: "HARBOR",
                line,
                buttons: &[],
            };
            let mut surface = skia_safe::surfaces::raster_n32_premul((w, 500)).unwrap();
            let area = Rect::from_wh(w as f32, 500.0);
            let card = draw_card(surface.canvas(), &ui, &fonts, &n, area, true, k);
            // The mark's plate is no brighter than the card.
            let side = (size::SHEET_MARK * k) as f32;
            let (x, y) = (
                card.center_x() - side / 2.0,
                card.top + (space::CARD_INSET * k) as f32,
            );
            let plate = [Rect::from_xywh(x, y, side, side)];
            let plates = if lead == mark { &plate[..] } else { &[] };
            let found = crate::testbed::insets(&mut surface, card, plates, 3.0 * k);
            let [left, top, right, foot] = found.map(|v| v / k as f32);
            let near = |v: f32, by| (v - space::CARD_INSET as f32).abs() <= by;
            assert!(near(top, 1.0) && near(foot, 1.0), "{w} at {k}: {found:?}");
            // A letter has a little air of its own at its sides.
            assert!(near(left, 2.0) && near(right, 2.0), "{w} at {k}: {found:?}");
            assert!((left - right).abs() <= 1.0, "{w} at {k}: {found:?}");
        }
    }
}
