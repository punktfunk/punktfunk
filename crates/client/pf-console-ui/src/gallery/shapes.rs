//! The shapes of a page, each as a whole screen at three widths, the bar with the legend in each of
//! their steps, and the parts of both in each of their states.
//!
//! `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_kit_shapes` writes them at
//! k 1, on the dark ink, on the pale one and in the reduced interface.

use super::pictures::{Pen, State};
use super::Sheet;
use crate::dump::Dump;
use crate::glyphs::GlyphStyle;
use crate::glyphs::{Hint, HintKey};
use crate::icons::{self, Icon};
use crate::theme::{fill, test_fonts, Fonts, Frame, Ink};
use crate::view::kit::tests::shapes::{draw, hints, Over, Shows, Top};
use crate::view::kit::{Chip, Legend, Mark, TitleLine};
use crate::view::prelude::*;
use crate::view::Host;
use crate::widgets::Tag as Player;
use skia_safe::{surfaces, Canvas, Color4f, Rect};

/// A wide screen, a medium one and a narrow one, and the space between them, px.
const SCREENS: [(i32, i32); 3] = [(1280, 800), (800, 800), (390, 844)];
const APART: i32 = 24;

const SHAPES: &[(&str, Shows, Over)] = &[
    ("shelves", Shows::Shelves, Over::Tabs(1)),
    ("grid", Shows::Grid, Over::Tabs(2)),
    ("sections", Shows::Sections, Over::Tabs(1)),
    ("list", Shows::List, Over::Title),
    ("aside", Shows::Aside, Over::Title),
    ("columns", Shows::Columns(4), Over::Tabs(4)),
    ("sides", Shows::Sides, Over::Tabs(4)),
    ("picture", Shows::Picture, Over::Title),
    ("cover", Shows::Cover, Over::Title),
    ("home", Shows::Home, Over::Tabs(1)),
    ("typing", Shows::Typing, Over::Title),
    ("pin", Shows::Pin, Over::Title),
    ("statement", Shows::Statement, Over::Tabs(1)),
    ("says", Shows::Says, Over::Tabs(1)),
    ("finding", Shows::Finding, Over::Tabs(2)),
    ("tiles", Shows::Tiles, Over::Tabs(1)),
    ("hung", Shows::Hung, Over::Tabs(1)),
];

#[test]
#[ignore]
fn dump_kit_shapes() {
    dump();
}

pub(super) fn dump() {
    let fonts = test_fonts(&[]);
    let (_, high) = SCREENS[2];
    let wide = SCREENS.iter().map(|(w, _)| w + APART).sum::<i32>() - APART;
    // The dark ink, the pale one, and the dark one in the reduced interface.
    let passes = [("violet", false), ("paper", false), ("violet", true)];
    let write = |name: &str,
                 (look, reduced): (&str, bool),
                 (w, h): (i32, i32),
                 of: &dyn Fn(&Canvas, &Frame, Color4f)| {
        let palette = crate::palette::palette(look);
        let d = Dump::fixed((w, h));
        let mut surface = d.surface();
        let (r, g, b) = palette.ground;
        let ground = Color4f::new(r as f32, g as f32, b as f32, 1.0);
        surface.canvas().clear(ground);
        let ui = Frame::new(Ink::of(palette), true, reduced, 0.0);
        of(surface.canvas(), &ui, ground);
        let tail = if reduced { "-reduced" } else { "" };
        d.save(&mut surface, &format!("shape-{name}-{look}{tail}"));
    };
    for (name, shows, over) in SHAPES {
        for pass in passes {
            write(name, pass, (wide, high), &|c, ui, ground| {
                c.clear(Color4f::new(0.5, 0.5, 0.5, 1.0));
                let mut x = 0;
                for (w, h) in SCREENS {
                    let mut screen = surfaces::raster_n32_premul((w, h)).unwrap();
                    // A tray blurs what is there, so the screen has its ground first.
                    screen.canvas().clear(ground);
                    let size = (w as f32, h as f32);
                    draw(&mut screen, (ui, &fonts), size, *shows, *over);
                    c.draw_image(screen.image_snapshot(), (x, 0), None);
                    x += w + APART;
                }
            });
        }
    }
    for pass in passes {
        let high = BANDS.len() as i32 * (BAND_H + APART);
        write("bars", pass, (wide, high), &|c, ui, _| bands(c, ui, &fonts));
    }
    for reduced in [false, true] {
        super::dump_sheets(PARTS, &[1.0], reduced);
    }
}

/// The bar over the legend: what the one has, whether they stand on a picture, and the device.
const BANDS: [(Over, bool, GlyphStyle); 5] = [
    (Over::Tabs(1), false, GlyphStyle::Letters),
    (Over::Tabs(3), false, GlyphStyle::Shapes),
    (Over::Title, false, GlyphStyle::Keyboard),
    (Over::Tabs(1), true, GlyphStyle::Letters),
    (Over::Title, true, GlyphStyle::Remote),
];
const BAND_H: i32 = 200;

#[component]
fn Bands(over: Over, on_picture: bool, glyphs: GlyphStyle) -> Element {
    rsx! {
        Top { over, on_picture }
        column { fill: true, dark: on_picture, Legend { hints: hints(), glyphs } }
    }
}

fn bands(c: &Canvas, ui: &Frame, fonts: &Fonts) {
    for (i, (over, on_picture, glyphs)) in BANDS.into_iter().enumerate() {
        let mut x = 0.0;
        for (w, _) in SCREENS {
            let at = Rect::from_xywh(
                x,
                (i as i32 * (BAND_H + APART)) as f32,
                w as f32,
                BAND_H as f32,
            );
            let props = BandsProps {
                over,
                on_picture,
                glyphs,
            };
            if on_picture {
                c.draw_rect(at, &fill(Color4f::new(0.45, 0.25, 0.15, 1.0)));
            }
            let mut host = Host::new(Bands);
            // The first ones only lay it out.
            let mut aside = surfaces::raster_n32_premul((1, 1)).unwrap();
            let aside = aside.canvas();
            for canvas in [aside, aside, c] {
                let same = |_: &mut Host<BandsProps>, (): ()| props.clone();
                let (p, dt) = (props.clone(), 1.0 / 60.0);
                Host::frame(&mut host, |h| h, p, canvas, ui, fonts, at, 1.0, dt, same);
            }
            x += (w + APART) as f32;
        }
    }
}

/// The sheets of the bar's and the legend's parts.
pub(super) const PARTS: &[(&str, Sheet)] =
    &[("chips", chips), ("titles", titles), ("legends", legends)];

/// One chip, title line or legend, by its name.
#[component]
fn Part(kind: &'static str) -> Element {
    let pads = icons::PAD_XBOX_ONE;
    let long = "The computer under the stairs that nobody has renamed since it was set up";
    let host = |name: &str, on: bool| Mark::Host {
        name: name.to_owned(),
        os: "windows".into(),
        on: Some(on),
    };
    let players = |n: u8| (1..=n).map(Player::player).collect::<Vec<_>>();
    let state = || {
        vec![
            "Online".to_owned(),
            "Windows".to_owned(),
            "192.168.1.20".to_owned(),
        ]
    };
    let chip = |piece: Element| rsx! { row { center: true, {piece} } };
    match kind {
        "Icon" => chip(
            rsx! { Chip { mark: Mark::Icon(Icon(pf_client_core::lucide::MONITOR)), label: "This device" } },
        ),
        "Pad, battery" => chip(
            rsx! { Chip { mark: Mark::Pad(pads), label: "Xbox Wireless Controller", battery: pf_client_core::menu_nav::PadBattery { percent: 60, charging: false } } },
        ),
        "Pad, bare, 4 players" => chip(
            rsx! { Chip { mark: Mark::Pad(pads), label: "Controllers", bare: true, tags: players(4) } },
        ),
        "Host, online, opens" => chip(
            rsx! { Chip { mark: host("Living Room PC", true), label: "Living Room PC", online: true, opens: true } },
        ),
        "Host, offline" => chip(
            rsx! { Chip { mark: host("Office Tower", false), label: "Office Tower", online: false, opens: true } },
        ),
        "Host, bare" => chip(
            rsx! { Chip { mark: host("Living Room PC", true), label: "Living Room PC", bare: true, online: true, opens: true } },
        ),
        "Player" => {
            chip(rsx! { Chip { mark: Mark::Player(Player::player(2)), label: "Jonas Reed" } })
        }
        "Long name" => chip(
            rsx! { Chip { mark: host("Stairs", true), label: long, online: true, opens: true } },
        ),
        "On a picture" => chip(
            rsx! { Chip { mark: host("Living Room PC", true), label: "Living Room PC", online: true, opens: true, on_picture: true } },
        ),

        "Title, host" => {
            rsx! { column { TitleLine { mark: host("Living Room PC", true), name: "Living Room PC", state: state(), online: true } } }
        }
        "Title, offline" => {
            rsx! { column { TitleLine { mark: host("Office Tower", false), name: "Office Tower", state: vec!["Asleep".to_owned()], online: false } } }
        }
        "Title, icon" => {
            rsx! { column { TitleLine { mark: Mark::Icon(Icon(pf_client_core::lucide::GAUGE)), name: "Statistics", state: vec!["On this device".to_owned()] } } }
        }
        "Title, pad" => {
            rsx! { column { TitleLine { mark: Mark::Pad(pads), name: "Xbox Wireless Controller", state: vec!["Player 1".to_owned()] } } }
        }
        "Title, player" => {
            rsx! { column { TitleLine { mark: Mark::Player(Player::player(2)), name: "Jonas Reed" } } }
        }
        "Title, no mark" => rsx! { column { TitleLine { name: "Licences" } } },
        "Title, long" => {
            rsx! { column { TitleLine { mark: host("Stairs", true), name: long, state: state(), online: true } } }
        }

        _ => {
            let glyphs = match kind {
                "Letters" => GlyphStyle::Letters,
                "Shapes" => GlyphStyle::Shapes,
                "Nintendo" => GlyphStyle::Nintendo,
                "Keyboard" => GlyphStyle::Keyboard,
                _ => GlyphStyle::Remote,
            };
            let hints: Vec<Hint> = [
                (HintKey::Confirm, "Play"),
                (HintKey::Back, "Back"),
                (HintKey::Tertiary, "Details"),
                (HintKey::Secondary, "Options"),
                (HintKey::View, "Search"),
                (HintKey::Triggers, "Letter"),
                (HintKey::Shoulders, "Tabs"),
                (HintKey::Adjust, "Change"),
                (HintKey::Menu, "Split screen"),
            ]
            .map(|(key, label)| Hint::new(key, label))
            .into();
            rsx! { column { Legend { hints, glyphs } } }
        }
    }
}

/// Every kind of chip, at its own width. One stands on bars of colour, as on a title's picture.
fn chips(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    const KINDS: [&str; 9] = [
        "Icon",
        "Pad, battery",
        "Pad, bare, 4 players",
        "Host, online, opens",
        "Host, offline",
        "Host, bare",
        "Player",
        "Long name",
        "On a picture",
    ];
    let pen = Pen(c, ui, fonts, k);
    for (i, kind) in KINDS.into_iter().enumerate() {
        let (x, y) = ((i % 3) as f64 * 360.0, 24.0 + (i / 3) as f64 * 80.0);
        if kind == "On a picture" {
            let at = super::dp(x, y - 4.0, 330.0, 44.0, k);
            c.draw_rect(at, &fill(Color4f::new(0.45, 0.25, 0.15, 1.0)));
        }
        pen.sample(
            kind,
            [x, y, 330.0, 36.0],
            State::Rests,
            (Part, PartProps { kind }),
        );
    }
    (1080.0 * k, 260.0 * k)
}

/// `kinds` under each other, each on a wide screen, a medium one and a narrow one.
fn widths(pen: Pen, kinds: &[&'static str], high: f64) -> (f64, f64) {
    let mut y = 24.0;
    for kind in kinds.iter().copied() {
        let mut x = 0.0;
        for (w, _) in SCREENS {
            let name = format!("{kind}, {w}");
            let props = PartProps { kind };
            pen.sample(&name, [x, y, w.into(), high], State::Rests, (Part, props));
            x += f64::from(w) + 40.0;
        }
        y += high + 40.0;
    }
    ((1280.0 + 800.0 + 390.0 + 80.0) * pen.3, (y - 24.0) * pen.3)
}

fn titles(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    const KINDS: [&str; 7] = [
        "Title, host",
        "Title, offline",
        "Title, icon",
        "Title, pad",
        "Title, player",
        "Title, no mark",
        "Title, long",
    ];
    widths(Pen(c, ui, fonts, k), &KINDS, 62.0)
}

/// Seven hints on each device's keys. A narrow screen leaves the last ones out.
fn legends(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    const KINDS: [&str; 5] = ["Letters", "Shapes", "Nintendo", "Keyboard", "Remote"];
    widths(Pen(c, ui, fonts, k), &KINDS, 92.0)
}

/// Every part draws.
#[test]
fn every_part_stands() {
    let fonts = test_fonts(&[]);
    let ui = Frame::default();
    for (name, sheet) in PARTS {
        let mut scratch = surfaces::raster_n32_premul((1, 1)).unwrap();
        let (w, h) = sheet(scratch.canvas(), &ui, &fonts, 1.0);
        assert!(w > 0.0 && h > 0.0, "{name}");
    }
}
