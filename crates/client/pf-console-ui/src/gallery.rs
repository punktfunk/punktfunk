//! Test-only: the kit gallery, each token and primitive under its name, on the dark ink (left)
//! and the pale ink (right), at k 0.75, 1 and 3.
//!
//! `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_kit` writes one
//! `kit-<sheet>-k<k>.png` per sheet and scale. A primitive joins as one function in [`SHEETS`]:
//! it draws at `k` from the canvas's origin and returns how far it reached, px.

use crate::dump::Dump;
use crate::theme::{
    corner, panel, test_fonts, Fonts, Frame, Ink, PanelStroke, Tone, Type, ACCENT, ACCENT_FILL,
    ACCENT_WASH, FLOAT_RAISED, FLOAT_REST, ONLINE_GREEN, W,
};
use skia_safe::{Canvas, Color4f, Rect};

/// Draws one sheet at `k` and returns the right and bottom edge it reached, px.
type Sheet = fn(&Canvas, &Frame, &Fonts, f64) -> (f64, f64);

const SHEETS: &[(&str, Sheet)] = &[
    ("type", type_styles),
    ("ink", tones),
    ("corners", corners),
    ("outlines", outlines),
];

/// Air round a sheet, dp.
const MARGIN: f64 = 24.0;
/// What every type and tone sample says.
const SAMPLE: &str = "Ready to play";

/// Every sheet at each scale, the dark ink and the pale side by side.
#[test]
#[ignore]
fn dump_kit() {
    let fonts = test_fonts(&[]);
    let looks = ["violet", "paper"].map(crate::palette::palette);
    let ui = |p| Frame::new(Ink::of(p), false, false, 0.0);
    for (name, sheet) in SHEETS {
        for k in [0.75, 1.0, 3.0] {
            let mut scratch = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
            let (w, h) = sheet(scratch.canvas(), &ui(looks[0]), &fonts, k);
            let (w, h) = ((w + 2.0 * MARGIN * k).ceil(), (h + 2.0 * MARGIN * k).ceil());
            let d = Dump::fixed((2 * w as i32, h as i32));
            let mut surface = d.surface();
            let c = surface.canvas();
            for (i, p) in looks.into_iter().enumerate() {
                let half = Rect::from_xywh(i as f32 * w as f32, 0.0, w as f32, h as f32);
                let (r, g, b) = p.ground;
                let ground = Color4f::new(r as f32, g as f32, b as f32, 1.0);
                c.draw_rect(half, &crate::theme::fill(ground));
                c.save();
                c.clip_rect(half, None, None);
                c.translate((half.left + (MARGIN * k) as f32, (MARGIN * k) as f32));
                sheet(c, &ui(p), &fonts, k);
                c.restore();
            }
            d.save(&mut surface, &format!("kit-{name}-k{k}"));
        }
    }
}

/// A token's name, at the size a sheet labels with, its capitals centred on `cy`.
fn label(c: &Canvas, ui: &Frame, fonts: &Fonts, text: &str, x: f64, cy: f64, k: f64) {
    let legend = fonts.at(Type::LEGEND, k);
    legend.mid(c, text, x, cy, ui.ink(Tone::SECOND));
}

/// `(x, y, w, h)` in dp as a rectangle in px.
fn dp(x: f64, y: f64, w: f64, h: f64, k: f64) -> Rect {
    let px = |v: f64| (v * k) as f32;
    Rect::from_xywh(px(x), px(y), px(w), px(h))
}

fn weight(w: W) -> &'static str {
    match w {
        W::Regular => "Regular",
        W::Medium => "Medium",
        W::SemiBold => "SemiBold",
        W::Bold => "Bold",
    }
}

/// The fifteen text styles, each with its name, size and weight.
fn type_styles(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    const STYLES: [(&str, Type); 15] = [
        ("HERO", Type::HERO),
        ("TITLE", Type::TITLE),
        ("SECTION", Type::SECTION),
        ("NAME", Type::NAME),
        ("TILE", Type::TILE),
        ("ROW", Type::ROW),
        ("CONTROL", Type::CONTROL),
        ("VALUE", Type::VALUE),
        ("BODY", Type::BODY),
        ("STRONG", Type::STRONG),
        ("NOTE", Type::NOTE),
        ("CAPTION", Type::CAPTION),
        ("LEGEND", Type::LEGEND),
        ("FINE", Type::FINE),
        ("BADGE", Type::BADGE),
    ];
    const SAMPLE_X: f64 = 170.0;
    let (mut y, mut right) = (0.0, 0.0f64);
    for (name, style) in STYLES {
        let pitch = (style.size * 1.6).max(24.0) * k;
        let cy = y + pitch / 2.0;
        let text = format!("{name}  {} {}", style.size, weight(style.weight));
        label(c, ui, fonts, &text, 0.0, cy, k);
        let sample = fonts.at(style, k);
        sample.mid(c, SAMPLE, SAMPLE_X * k, cy, ui.ink(Tone::FULL));
        right = right.max(SAMPLE_X * k + f64::from(sample.measure(SAMPLE)));
        y += pitch;
    }
    (right, y)
}

/// The five tones as a swatch and a line of text, the accent's strengths, black or white on a
/// colour, and a dimmed frame.
fn tones(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    const TONES: [(&str, Tone); 5] = [
        ("FULL", Tone::FULL),
        ("TEXT", Tone::TEXT),
        ("SECOND", Tone::SECOND),
        ("THIRD", Tone::THIRD),
        ("OFF", Tone::OFF),
    ];
    const ACCENTS: [(&str, f32); 3] = [
        ("ACCENT", ACCENT),
        ("ACCENT_FILL", ACCENT_FILL),
        ("ACCENT_WASH", ACCENT_WASH),
    ];
    const PITCH: f64 = 40.0;
    const SWATCH: f64 = 28.0;
    let swatch = |y: f64, colour: Color4f| {
        let r = dp(0.0, y + (PITCH - SWATCH) / 2.0, SWATCH, SWATCH, k);
        let corner = (corner::KEY * k) as f32;
        c.draw_rrect(
            skia_safe::RRect::new_rect_xy(r, corner, corner),
            &crate::theme::fill(colour),
        );
    };
    let (row, control) = (fonts.at(Type::ROW, k), fonts.at(Type::CONTROL, k));
    let mut y = 0.0;
    for (name, tone) in TONES {
        let ink = ui.ink(tone);
        swatch(y, ink);
        let cy = (y + PITCH / 2.0) * k;
        let text = format!("{name} {:.2}", ink.a);
        label(c, ui, fonts, &text, 44.0 * k, cy, k);
        row.mid(c, SAMPLE, 180.0 * k, cy, ink);
        y += PITCH;
    }
    for (name, alpha) in ACCENTS {
        swatch(y, ui.accent(alpha));
        let cy = (y + PITCH / 2.0) * k;
        label(c, ui, fonts, &format!("{name} {alpha:.2}"), 44.0 * k, cy, k);
        y += PITCH;
    }
    // Black or white on a colour: the accent, then the fixed green.
    let unders = [
        ("on(accent)", ui.accent(ACCENT)),
        ("on(green)", ONLINE_GREEN),
    ];
    for (i, (name, under)) in unders.into_iter().enumerate() {
        let r = dp(i as f64 * 140.0, y + 4.0, 128.0, 32.0, k);
        let corner = r.height() / 2.0;
        let rr = skia_safe::RRect::new_rect_xy(r, corner, corner);
        c.draw_rrect(rr, &crate::theme::fill(under));
        let (cx, cy) = (f64::from(r.center_x()), f64::from(r.center_y()));
        control.mid_centered(c, name, cx, cy, ui.on(under));
    }
    y += PITCH;
    let dim = ui.dim(0.45);
    let cy = (y + PITCH / 2.0) * k;
    label(c, ui, fonts, "dim(0.45)", 44.0 * k, cy, k);
    row.mid(c, SAMPLE, 180.0 * k, cy, dim.ink(Tone::FULL));
    y += PITCH;
    let text_w = f64::from(row.measure(SAMPLE));
    (180.0 * k + text_w.max(100.0 * k), y * k)
}

/// The corners, each on a square, then the nesting rule twice.
fn corners(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    const CORNERS: [(&str, f64); 5] = [
        ("KEY", corner::KEY),
        ("COVER", corner::COVER),
        ("BLOCK", corner::BLOCK),
        ("COVER_LARGE", corner::COVER_LARGE),
        ("CARD", corner::CARD),
    ];
    const SIDE: f64 = 80.0;
    const PITCH: f64 = 124.0;
    let (wash, block) = (Some(ui.accent(ACCENT_WASH)), corner::BLOCK as f32);
    for (i, (name, r)) in CORNERS.into_iter().enumerate() {
        let x = i as f64 * PITCH;
        let rect = dp(x, 0.0, SIDE, SIDE, k);
        panel(c, ui, rect, r as f32, wash, PanelStroke::Edge, k as f32);
        let text = format!("{name} {r}");
        label(c, ui, fonts, &text, x * k, (SIDE + 16.0) * k, k);
    }
    let nests = [
        (8.0, "nest(BLOCK, 8): CARD"),
        (20.0, "nest(BLOCK, 20): host card"),
    ];
    let top = SIDE + 40.0;
    for (i, (pad, name)) in nests.into_iter().enumerate() {
        let x = i as f64 * 2.5 * PITCH;
        let outer = dp(x, top, 220.0, 100.0, k);
        let inner = outer.with_inset(((pad * k) as f32, (pad * k) as f32));
        let held = corner::nest(corner::BLOCK, pad);
        panel(c, ui, outer, held as f32, None, PanelStroke::Edge, k as f32);
        panel(c, ui, inner, block, wash, PanelStroke::QUIET, k as f32);
        let label_y = (top + 100.0 + 16.0) * k;
        label(c, ui, fonts, &format!("{name} {held}"), x * k, label_y, k);
    }
    (5.0 * PITCH * k, (top + 100.0 + 28.0) * k)
}

/// The outlines and the fills of a float, each panel named inside it.
fn outlines(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    const H: f64 = 56.0;
    const WIDTH: f64 = 300.0;
    const PITCH: f64 = 72.0;
    let (capsule, block, card) = ((H / 2.0) as f32, corner::BLOCK as f32, corner::CARD as f32);
    let rows: [(&str, f32, Option<Color4f>, PanelStroke); 6] = [
        ("QUIET", block, None, PanelStroke::QUIET),
        ("FLOAT", capsule, None, PanelStroke::FLOAT),
        ("Edge", card, None, PanelStroke::Edge),
        ("EdgeDashed", card, None, PanelStroke::EdgeDashed),
        (
            "FLOAT_REST, FLOAT",
            capsule,
            Some(ui.shade(FLOAT_REST)),
            PanelStroke::FLOAT,
        ),
        (
            "FLOAT_RAISED, FLOAT",
            capsule,
            Some(ui.shade(FLOAT_RAISED)),
            PanelStroke::FLOAT,
        ),
    ];
    let control = fonts.at(Type::CONTROL, k);
    let mut y = 0.0;
    for (name, r, tint, stroke) in rows {
        let rect = dp(0.0, y, WIDTH, H, k);
        panel(c, ui, rect, r, tint, stroke, k as f32);
        let cy = f64::from(rect.center_y());
        control.mid(c, name, 18.0 * k, cy, ui.ink(Tone::TEXT));
        y += PITCH;
    }
    (WIDTH * k, (y - PITCH + H) * k)
}
