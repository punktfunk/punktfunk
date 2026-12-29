//! The shapes of a page, each as a whole screen at three widths, and the bar with the legend in each of
//! their steps.
//!
//! `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_kit_shapes` writes them at
//! k 1 on the dark ink, and two of them on the pale one too.

use crate::dump::Dump;
use crate::glyphs::GlyphStyle;
use crate::theme::{fill, test_fonts, Fonts, Frame, Ink};
use crate::view::kit::tests::shapes::{draw, hints, Over, Shows, Top};
use crate::view::kit::Legend;
use crate::view::prelude::*;
use crate::view::Host;
use skia_safe::{surfaces, Canvas, Color4f, Rect};

/// A wide screen, a medium one and a narrow one, and the space between them, px.
const SCREENS: [(i32, i32); 3] = [(1280, 800), (800, 800), (390, 844)];
const APART: i32 = 24;

const SHEETS: &[(&str, Shows, Over)] = &[
    ("shelves", Shows::Shelves, Over::Tabs(1)),
    ("grid", Shows::Grid, Over::Tabs(2)),
    ("sections", Shows::Sections, Over::Tabs(1)),
    ("list", Shows::List, Over::Title),
    ("aside", Shows::Aside, Over::Title),
    ("columns", Shows::Columns(4), Over::Tabs(4)),
    ("picture", Shows::Picture, Over::Title),
    ("cover", Shows::Cover, Over::Title),
    ("home", Shows::Home, Over::Tabs(1)),
    ("typing", Shows::Typing, Over::Title),
    ("pin", Shows::Pin, Over::Title),
    ("statement", Shows::Statement, Over::Tabs(1)),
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
    let write =
        |name: &str, look: &str, (w, h): (i32, i32), of: &dyn Fn(&Canvas, &Frame, Color4f)| {
            let palette = crate::palette::palette(look);
            let d = Dump::fixed((w, h));
            let mut surface = d.surface();
            let (r, g, b) = palette.ground;
            let ground = Color4f::new(r as f32, g as f32, b as f32, 1.0);
            surface.canvas().clear(ground);
            of(
                surface.canvas(),
                &Frame::new(Ink::of(palette), true, false, 0.0),
                ground,
            );
            d.save(&mut surface, &format!("shape-{name}-{look}"));
        };
    for (name, shows, over) in SHEETS {
        let pale = *shows == Shows::Sections;
        for look in ["violet", "paper"].into_iter().take(1 + usize::from(pale)) {
            write(name, look, (wide, high), &|c, ui, ground| {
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
    for look in ["violet", "paper"] {
        let high = BANDS.len() as i32 * (BAND_H + APART);
        write("bars", look, (wide, high), &|c, ui, _| bands(c, ui, &fonts));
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
