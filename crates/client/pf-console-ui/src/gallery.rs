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
use crate::widgets::{heading, notice, sheet};
use skia_safe::{Canvas, Color4f, Rect};

/// Draws one sheet at `k` and returns the right and bottom edge it reached, px.
type Sheet = fn(&Canvas, &Frame, &Fonts, f64) -> (f64, f64);

const SHEETS: &[(&str, Sheet)] = &[
    ("type", type_styles),
    ("ink", tones),
    ("corners", corners),
    ("outlines", outlines),
    ("pills", pills),
    ("over", over),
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

/// The pill family, a row each: its sizes, its looks, its leads and its trails, the heights a
/// caller owns, a label cut to its rectangle, the tag at its three sides, low, held, dashed and
/// ringed, the keyboard's tag, and the switch.
fn pills(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    use crate::icons::{self, Icon};
    use crate::widgets::{
        dashed_tag, keyboard_tag, open_tag, switch, tag, tag_ring, Lead, Look, Mark, Pill, Size,
        Tag, Trail, SWITCH_W, TAG_IN_TEXT, TAG_ON_CARD, TAG_ON_STREAM,
    };
    use pf_client_core::lucide;
    use pf_client_core::menu_nav::PadBattery;
    const NAME_W: f64 = 150.0;
    const GAP: f64 = 16.0;
    const PITCH: f64 = 72.0;
    let players = [1, 2, 3, 4].map(Tag::player);
    let couch = [
        players[0],
        players[1],
        Tag {
            low: true,
            ..players[2]
        },
    ];
    let face = |c: &Canvas, cx: f64, cy: f64, r: f64| {
        let at = (cx as f32, cy as f32);
        c.draw_circle(at, r as f32, &crate::theme::fill(ui.accent(ACCENT)));
        let initial = Type {
            size: r,
            weight: W::Bold,
        };
        let ink = ui.on(ui.accent(ACCENT));
        fonts.at(initial, 1.0).mid_centered(c, "L", cx, cy, ink);
    };
    let ring = |c: &Canvas, cx: f64, cy: f64| {
        let ink = crate::theme::stroke(crate::theme::FAILURE_RED, (1.9 * k) as f32);
        c.draw_circle((cx as f32, cy as f32), (4.5 * k) as f32, &ink);
    };
    let (pad, battery) = (
        icons::PAD_DUALSENSE,
        PadBattery {
            percent: 60,
            charging: false,
        },
    );
    let (chosen, rest) = (ui.accent(ACCENT_FILL), ui.ink(Tone::SECOND));
    let green = Color4f::new(0.04, 0.10, 0.05, 1.0);
    let plate = Color4f::new(0.0, 0.0, 0.0, 0.72);
    let search = Lead::Icon(Icon(lucide::SEARCH));
    let new = Pill::new;
    // A pill painted whole, or, as the bar paints a filter at rest, its content alone.
    let rows: [(&str, Vec<(Pill, bool)>); 7] = [
        (
            "Size",
            vec![
                (new(Size::Control, Look::Quiet, "Connect with"), true),
                (new(Size::Filter, Look::Fill(chosen), "Default"), true),
                (new(Size::Filter, Look::Quiet, "A-Z").ink(rest), false),
                (
                    new(Size::Filter, Look::Quiet, "").lead(search).ink(rest),
                    false,
                ),
                (
                    new(Size::Chip, Look::Float, "DualSense")
                        .lead(Lead::Mark(Mark::Pad(pad)))
                        .trail(Trail::Battery(battery)),
                    true,
                ),
                (
                    new(Size::Badge, Look::Fill(ONLINE_GREEN), "Running").ink(green),
                    true,
                ),
                (
                    new(Size::Badge, Look::Fill(plate), "Not installed")
                        .lead(Lead::Icon(Icon(lucide::DOWNLOAD))),
                    true,
                ),
            ],
        ),
        (
            "Look",
            vec![
                (new(Size::Control, Look::Quiet, "Quiet"), true),
                (new(Size::Control, Look::Float, "Float"), true),
                (new(Size::Own(34.0), Look::Raised, "Raised"), true),
                (new(Size::Control, Look::Fill(chosen), "Fill"), true),
                (new(Size::Chip, Look::Video, "Video"), true),
            ],
        ),
        (
            "Lead",
            vec![
                (new(Size::Control, Look::Quiet, "Search").lead(search), true),
                (
                    new(Size::Control, Look::Quiet, "Living Room PC").lead(Lead::Face(&face)),
                    true,
                ),
                (
                    new(Size::Own(34.0), Look::Raised, "Player 2").lead(Lead::Tag(players[1])),
                    true,
                ),
                (
                    new(Size::Own(34.0), Look::Raised, "Couldn't connect")
                        .lead(Lead::Mark(Mark::Paint(&ring))),
                    true,
                ),
                (
                    new(Size::Badge, Look::Fill(chosen), "Pinned")
                        .lead(Lead::Mark(Mark::Dot(ui.on(chosen)))),
                    true,
                ),
                (
                    new(Size::Own(34.0), Look::Raised, "Connecting").lead(Lead::Spinner(0.4)),
                    true,
                ),
            ],
        ),
        (
            "Trail",
            vec![
                (
                    new(Size::Control, Look::Quiet, "Living Room PC").trail(Trail::Chevron),
                    true,
                ),
                (
                    new(Size::Own(44.0), Look::Quiet, "Remember").trail(Trail::Switch(1.0)),
                    true,
                ),
                (
                    new(Size::Chip, Look::Float, "Xbox")
                        .lead(Lead::Mark(Mark::Pad(icons::PAD_XBOX_ONE)))
                        .trail(Trail::Tags(&players[..3])),
                    true,
                ),
                (
                    new(Size::Chip, Look::Float, "")
                        .lead(Lead::Mark(Mark::Pad(icons::PAD_XBOX_ONE)))
                        .trail(Trail::Tags(&couch)),
                    true,
                ),
                (
                    new(Size::Chip, Look::Video, "60 fps")
                        .lead(Lead::Mark(Mark::Dot(crate::theme::ERROR)))
                        .trail(Trail::Tags(&players[..2])),
                    true,
                ),
            ],
        ),
        (
            "Own height",
            vec![
                (new(Size::Own(34.0), Look::Raised, "Toast, 34"), true),
                (
                    new(Size::Own(44.0), Look::Quiet, "Remember, 44").trail(Trail::Switch(0.0)),
                    true,
                ),
                (new(Size::Own(48.0), Look::Float, "Hint bar, 48"), true),
            ],
        ),
        (
            "Video",
            vec![(new(Size::Chip, Look::Video, "Hold Start and Select"), true)],
        ),
        (
            "Cut",
            vec![(
                new(Size::Control, Look::Quiet, "A name too long for its pill"),
                true,
            )],
        ),
    ];
    let (mut y, mut right) = (0.0, 0.0f64);
    for (name, row) in &rows {
        let cy = (y + PITCH / 2.0) * k;
        label(c, ui, fonts, name, 0.0, cy, k);
        let mut x = NAME_W * k;
        if *name == "Video" {
            let picture = Rect::from_xywh(
                x as f32,
                (y * k) as f32,
                (420.0 * k) as f32,
                (PITCH * k) as f32,
            );
            c.draw_rect(
                picture,
                &crate::theme::fill(Color4f::new(0.33, 0.42, 0.55, 1.0)),
            );
            x += GAP * k;
        }
        for (pill, whole) in row {
            let (mut w, h) = (pill.measure(fonts, k), pill.height(k));
            if *name == "Cut" {
                w *= 0.6;
            }
            let r = Rect::from_xywh(x as f32, (cy - h / 2.0) as f32, w as f32, h as f32);
            match whole {
                true => pill.paint(c, ui, fonts, r, k),
                false => pill.content(c, ui, fonts, r, k),
            }
            x += w + GAP * k;
        }
        right = right.max(x);
        y += PITCH;
    }
    // The tag at its three sides, in the four players' colours, then low, held, open, the
    // keyboard's, dashed and ringed.
    let cy = (y + PITCH / 2.0) * k;
    label(c, ui, fonts, "Tag 16, 20, 26", 0.0, cy, k);
    let mut x = NAME_W * k;
    let square = |x: f64, side: f64| {
        let s = side * k;
        Rect::from_xywh(x as f32, (cy - s / 2.0) as f32, s as f32, s as f32)
    };
    for side in [TAG_IN_TEXT, TAG_ON_STREAM, TAG_ON_CARD] {
        for t in players {
            tag(c, ui, fonts, t, square(x, side));
            x += (side + 8.0) * k;
        }
        x += GAP * k;
    }
    tag(c, ui, fonts, couch[2], square(x, TAG_ON_STREAM));
    x += (TAG_ON_STREAM + GAP) * k;
    let held = Tag {
        held: true,
        ..players[1]
    };
    tag(c, ui, fonts, held, square(x, TAG_ON_STREAM));
    x += (TAG_ON_STREAM + GAP) * k;
    open_tag(c, ui, square(x, TAG_ON_CARD), k);
    x += (TAG_ON_CARD + GAP) * k;
    keyboard_tag(c, ui, square(x, TAG_ON_STREAM), k);
    x += (TAG_ON_STREAM + GAP) * k;
    dashed_tag(c, ui, fonts, players[1], square(x, TAG_ON_STREAM), k);
    x += (TAG_ON_STREAM + GAP) * k;
    tag(c, ui, fonts, players[1], square(x, TAG_ON_STREAM));
    tag_ring(c, ui, square(x, TAG_ON_STREAM), k);
    x += (TAG_ON_STREAM + GAP) * k;
    right = right.max(x);
    y += PITCH;
    // The switch off, gliding, on, and one that cannot be used.
    let cy = (y + PITCH / 2.0) * k;
    label(c, ui, fonts, "Switch", 0.0, cy, k);
    let mut x = NAME_W * k;
    for (glide, enabled) in [(0.0, true), (0.5, true), (1.0, true), (1.0, false)] {
        x += SWITCH_W * k;
        switch(c, ui, (x, cy), glide, enabled, k);
        x += GAP * k;
    }
    y += PITCH;
    (right.max(x), y * k)
}

/// What lies over a screen and the cards under it: a sheet of rows bare, and a sheet of the
/// card's shape with a title and hints, ☰ among them, each scrimming only its own box; a notice whose line wraps over two buttons; the
/// two headings and one with a lead; a card in each state.
fn over(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    use crate::glyphs::{Hint, HintKey};
    use crate::theme::{card, CardState};
    const BOX: (f64, f64) = (560.0, 300.0);
    const GAP: f64 = 24.0;
    let hints = [
        Hint::new(HintKey::Confirm, "Choose"),
        Hint::new(HintKey::Back, "Cancel"),
        Hint::new(HintKey::Menu, "Split screen"),
    ];
    let sheets = [
        (None, &hints[..0], "Mouse mode", sheet::Shape::Rows),
        (
            Some("Press the buttons or keys now"),
            &hints[..],
            "Select + A",
            sheet::Shape::Card,
        ),
    ];
    for (i, (title, hints, row, shape)) in sheets.into_iter().enumerate() {
        let area = dp(i as f64 * (BOX.0 + GAP), 0.0, BOX.0, BOX.1, k);
        let s = sheet::Sheet {
            title,
            tag: None,
            hints,
            width: 480.0,
            height: 60.0,
            look: sheet::Look::Modal,
            shape,
        };
        c.save();
        c.clip_rect(area, None, None);
        sheet::draw(c, ui, fonts, area, &s, k, |ui, inner| {
            let r = inner.with_inset(((4.0 * k) as f32, (5.0 * k) as f32));
            panel(
                c,
                ui,
                r,
                corner::BLOCK as f32,
                None,
                PanelStroke::QUIET,
                k as f32,
            );
            let cy = f64::from(r.center_y());
            let x = f64::from(r.left) + 16.0 * k;
            fonts
                .at(Type::ROW, k)
                .mid(c, row, x, cy, ui.ink(Tone::FULL));
        });
        c.restore();
    }
    let mut y = BOX.1 + GAP;
    let n = notice::Notice {
        lead: notice::Lead::None,
        title: "Couldn't load the library",
        line: "The host didn't answer. Check that it is awake, on this network, and that nothing \
               between the two blocks the ports it listens on.",
        buttons: &["Retry", "Cancel"],
    };
    let area = dp(0.0, y, BOX.0, 220.0, k);
    panel(
        c,
        ui,
        area,
        corner::CARD as f32,
        None,
        PanelStroke::EdgeDashed,
        k as f32,
    );
    notice::draw(c, ui, fonts, &n, notice::Stand::Region, area, k, 0.0);
    let x = BOX.0 + GAP;
    let face = |c: &Canvas, r: Rect| {
        let fill = ui.accent(ACCENT);
        let (cx, cy) = (r.center_x(), r.center_y());
        c.draw_circle((cx, cy), r.width() / 2.0, &crate::theme::fill(fill));
        let badge = fonts.at(Type::BADGE, k);
        badge.mid_centered(c, "A", f64::from(cx), f64::from(cy), ui.on(fill));
    };
    let heads: [(heading::Kind, Option<heading::Lead>, &str); 3] = [
        (heading::Kind::Band, None, "Recently played"),
        (heading::Kind::Group, None, "Keyboard"),
        (
            heading::Kind::Band,
            Some(&face),
            "Plays as Anna on Battlestation",
        ),
    ];
    for (i, (kind, lead, text)) in heads.into_iter().enumerate() {
        let base = (y + 30.0 + i as f64 * 44.0) * k;
        heading::draw(c, ui, fonts, kind, lead, text, x * k, base, k);
    }
    y += 220.0 + GAP;
    let states = [
        ("Live", CardState::Live),
        (
            "Acting",
            CardState::Acting(crate::widgets::Tag::player(1).colour),
        ),
        ("Held", CardState::Held),
        ("Resting", CardState::Resting),
        ("Offered", CardState::Offered),
    ];
    const CARD: (f64, f64) = (200.0, 120.0);
    for (i, (name, state)) in states.into_iter().enumerate() {
        let r = dp(i as f64 * (CARD.0 + GAP), y, CARD.0, CARD.1, k);
        let corner = corner::CARD as f32;
        let ink = card(c, ui, r, corner, PanelStroke::Edge, state, k as f32);
        let (x, foot) = (f64::from(r.left) + 20.0 * k, f64::from(r.bottom) - 20.0 * k);
        fonts
            .at(Type::TILE, k)
            .draw(c, name, x, foot - 20.0 * k, ink.ink(Tone::FULL));
        fonts
            .at(Type::CAPTION, k)
            .draw(c, "DualSense", x, foot, ink.ink(Tone::THIRD));
    }
    ((2.0 * BOX.0 + GAP) * k, (y + CARD.1) * k)
}
