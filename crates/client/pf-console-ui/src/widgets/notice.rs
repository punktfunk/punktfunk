//! A notice: what a screen says where its content would be, or what a takeover says alone. A
//! lead (a spinner or a mark), a title, a line and up to two buttons, stacked by measured
//! height, so a title or a line that wraps moves what follows it down.
//!
//! [`draw`] paints one and returns its buttons' rectangles, for a pointer; [`height`] measures
//! it. [`el`] is the same notice as a leaf of an element tree, its buttons focusable. A
//! [`Stand`] sets the spacing.

use crate::el::{El, Id};
use crate::icons::{draw_icon, Icon};
use crate::theme::{space, spinner, Fonts, Frame, Tone, Type, W};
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

/// A notice's card, dp wide: a notice on a modal sheet.
const CARD_W: f64 = 400.0;

/// Paints `n` on a modal sheet centred in `area`, px: the part dims under the card, and the dim
/// stops at the part's edge.
pub fn draw_card(canvas: &Canvas, ui: &Frame, fonts: &Fonts, n: &Notice, area: Rect, k: f64) {
    use crate::widgets::sheet::{self, Sheet};
    let mut s = Sheet {
        title: None,
        tag: None,
        hints: &[],
        width: CARD_W,
        height: 0.0,
        look: sheet::Look::Modal,
        shape: sheet::Shape::Rows,
    };
    let (room, _) = sheet::room(fonts, ui, area, &s, k);
    s.height = height(fonts, ui, n, Stand::Region, room, k) / k;
    canvas.save();
    canvas.clip_rect(area, None, false);
    sheet::draw(canvas, ui, fonts, area, &s, k, |ui, content| {
        draw(canvas, ui, fonts, n, Stand::Region, content, k, 0.0);
    });
    canvas.restore();
}

/// `n` as a leaf of an element tree `w` × `h` px, standing in a region. Its buttons are
/// focusable nodes with `ids` in order; `seen` hears each button's rectangle as it paints. The
/// leaf keeps its own copy of `n`'s text, which a screen builds per frame and drops before the
/// tree paints. A spinner's notice taller than `h` keeps the spinner alone: its words never
/// run on past the region.
#[allow(clippy::too_many_arguments)]
pub fn el<'a>(
    ui: &'a Frame,
    fonts: &'a Fonts,
    n: &Notice,
    (w, h): (f64, f64),
    k: f64,
    t: f64,
    ids: &[Id],
    seen: impl Fn(usize, Rect) + Copy + 'a,
) -> El<'a> {
    let sp = &REGION;
    let mut laid = lay(fonts, ui, n, sp, w, k);
    let alone = matches!(n.lead, Lead::Spinner) && n.buttons.is_empty() && laid.height > h;
    let (title, line) = match alone {
        true => ("", ""),
        false => (n.title, n.line),
    };
    if alone {
        let n = Notice { title, line, ..*n };
        laid = lay(fonts, ui, &n, sp, w, k);
    }
    let y0 = ((h - laid.height) / 2.0).max(0.0);
    let (lead, title, line) = (n.lead, title.to_owned(), line.to_owned());
    let copy = El::paint(move |canvas, r| {
        let n = Notice {
            lead,
            title: &title,
            line: &line,
            buttons: &[],
        };
        let at = (f64::from(r.center_x()), f64::from(r.top) + y0);
        copy(canvas, ui, fonts, &n, sp, &laid, at, k, t);
    })
    .place(Rect::from_xywh(0.0, 0.0, w as f32, h as f32));
    let mut el = El::column().size(w as f32, h as f32).child(copy);
    let rects = buttons(fonts, n, w / 2.0, y0 + laid.buttons, k);
    let placed = n.buttons.iter().zip(rects.into_iter().flatten()).zip(ids);
    for (i, ((label, r), id)) in placed.enumerate() {
        let (label, corner) = (label.to_string(), (BUTTON_H * k / 2.0) as f32);
        let node = El::paint(move |canvas, r| {
            seen(i, r);
            button(canvas, ui, fonts, &label, r, k);
        });
        el = el.child(node.id(*id).focusable(corner).place(r));
    }
    el
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A spinner's notice in a region shorter than its words keeps the spinner alone; with
    /// room, its line stands under it.
    #[test]
    fn a_spinner_short_of_room_stands_alone() {
        let fonts = crate::theme::build_fonts().unwrap();
        let ui = &Frame::default();
        let n = Notice {
            lead: Lead::Spinner,
            title: "",
            line: "Loading library…",
            buttons: &[],
        };
        let words = |h: f64| {
            let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
            let mut tree = crate::el::Tree::default();
            let root = el(ui, &fonts, &n, (400.0, h), 1.0, 0.0, &[], |_, _| {});
            let frame = tree.layout(root, Rect::from_wh(400.0, 300.0));
            crate::textprobe::begin();
            tree.paint_focus(surface.canvas(), ui, frame, 1.0, 0.0);
            crate::textprobe::end().len()
        };
        let need = lay(&fonts, ui, &n, &REGION, 400.0, 1.0).height;
        assert_eq!(words(need - 10.0), 0, "the line gives way");
        assert_eq!(words(need + 10.0), 1, "the line stands");
    }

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
}
