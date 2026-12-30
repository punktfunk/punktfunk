//! The surfaces of the kit and the pieces that lie on them: cards and their rows, sheets, menus and
//! tiles, buttons and pills, what a page says in words, and the keys.
//!
//! `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_surfaces` writes one
//! `surfaces-<sheet>.png` for each at k 1, and one of the reduced interface.

use super::pictures::{Pen, State};
use super::{dp, label, MARGIN};
use crate::dump::Dump;
use crate::glyphs::{Hint, HintKey};
use crate::icons::{self, Icon};
use crate::render::{Look, Painted, Painter};
use crate::screens::Outbox;
use crate::theme::{corner, fill, size, space, surface, test_fonts, Fonts, Frame, Ink, Tone, Type};
use crate::view::kit::tests::pictures::{covers, title, titles};
use crate::view::kit::{
    Blurb, Button, Card, Chip, Choices, Cover, Divider, End, Explainer, Face, Facts, Field, Foot,
    Grid, Heading, KeyTray, Keyboard, Lead, List, Looks, Mark as ChipMark, Menu, Notice, Pairs,
    Passage, Picker, Pill, Place, Prose, Row, RowCards, Scene, Search, Sections, Sheet, SheetRow,
    Statement, Status, Swatch, Switch, Tabs, Tag, Tile, Trail, Typed, Typing,
};
use crate::view::{prelude::*, Host};
use crate::widgets::sheet::Shape;
use crate::widgets::{self, RowSpec, Size};
use pf_client_core::lucide;
use pf_client_core::menu_nav::MenuEvent;
use pf_client_core::overlay_actions::{CatalogueEntry, CatalogueGroup, GroupId};
use skia_safe::{Canvas, Color4f, Rect};

/// What a piece is drawn with: the canvas, the frame, the fonts and k.
type With<'a> = (&'a Canvas, &'a Frame, &'a Fonts, f64);
type Page = fn(With) -> (f64, f64);

const PAGES: &[(&str, Page)] = &[
    ("surfaces", surfaces),
    ("list", |on| {
        page(on, (1370.0, 560.0), page_settings, &["layout"])
    }),
    ("rows", |on| {
        page(on, (900.0, 620.0), page_rows, &["on", "pressed"])
    }),
    ("cards", |on| {
        page(on, (900.0, 520.0), page_cards, &["codec"])
    }),
    ("asks", |on| page(on, (900.0, 420.0), page_asks, &["#1"])),
    ("sheet", |on| {
        page(on, (900.0, 560.0), page_hosts, &["menu 0"])
    }),
    ("tiles", |on| {
        page(on, (900.0, 640.0), page_tiles, &["end", "leave"])
    }),
    ("buttons", |on| {
        page(
            on,
            (1100.0, 520.0),
            page_buttons,
            &["first", "quiet", "filter", "pressed"],
        )
    }),
    ("words", |on| {
        page(on, (1240.0, 660.0), page_statements, &["play"])
    }),
    ("typing", |on| {
        page(on, (1010.0, 430.0), page_pages, &["key 3 2"])
    }),
    ("tray", |on| {
        page(on, (760.0, 520.0), page_name, &["key 4 4", "key 1 2"])
    }),
    ("names", |on| {
        page(on, (760.0, 420.0), page_named, &["key b"])
    }),
    ("notice", |on| {
        page(on, (700.0, 300.0), page_said, &["retry"])
    }),
    ("focus", focus),
    ("states", states),
    ("lines", lines),
    ("lists", lists),
    ("overlays", overlays),
    ("layers", layers),
];

/// Each page on the dark ink and on the pale one, side by side, then the same reduced.
#[test]
#[ignore]
fn dump_surfaces() {
    let fonts = test_fonts(&[]);
    let looks = ["violet", "paper"].map(crate::palette::palette);
    for (reduced, tail) in [(false, ""), (true, "-reduced")] {
        let ui = |p| Frame::new(Ink::of(p), false, reduced, 0.0);
        for (name, page) in PAGES {
            let mut scratch = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
            let (w, h) = page((scratch.canvas(), &ui(looks[0]), &fonts, 1.0));
            let (w, h) = ((w + 2.0 * MARGIN) as f32, (h + 2.0 * MARGIN) as f32);
            let d = Dump::fixed((2 * w as i32, h as i32));
            let mut surface = d.surface();
            let c = surface.canvas();
            for (i, p) in looks.into_iter().enumerate() {
                let half = Rect::from_xywh(i as f32 * w, 0.0, w, h);
                let (r, g, b) = p.ground;
                c.save();
                c.clip_rect(half, None, None);
                c.clear(Color4f::new(r as f32, g as f32, b as f32, 1.0));
                c.translate((half.left + MARGIN as f32, MARGIN as f32));
                page((c, &ui(p), &fonts, 1.0));
                c.restore();
            }
            d.save(&mut surface, &format!("surfaces-{name}{tail}"));
        }
    }
}

/// Every page draws, and focus reaches what it names, on both inks, reduced and not.
#[test]
fn every_page_stands() {
    let fonts = test_fonts(&[]);
    for (id, reduced) in [("violet", false), ("paper", true)] {
        let ui = Frame::new(Ink::of(crate::palette::palette(id)), false, reduced, 0.0);
        for (_, page) in PAGES {
            let mut scratch = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
            let (w, h) = page((scratch.canvas(), &ui, &fonts, 1.0));
            assert!(w > 0.0 && h > 0.0);
        }
    }
}

/// Draws `component` once for each of `ids`, under each other, with focus on that node. The one that
/// is called `pressed` is drawn as a press dips it.
fn page(
    (c, ui, fonts, k): With,
    (w, h): (f64, f64),
    component: fn(()) -> Element,
    ids: &[&str],
) -> (f64, f64) {
    for (i, id) in ids.iter().enumerate() {
        let r = dp(0.0, i as f64 * (h + MARGIN), w, h, k);
        let mut host = Host::new(component);
        let frame = |host: &mut Host<()>, c: &Canvas| {
            Host::frame(
                host,
                |h| h,
                (),
                c,
                ui,
                fonts,
                r,
                k,
                1.0 / 60.0,
                |_, _: ()| (),
            );
        };
        let mut aside = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
        (0..60).for_each(|_| frame(&mut host, aside.canvas()));
        assert!(host.tree().focus_on(id, &mut |_, _| false), "{id}");
        (0..90).for_each(|_| frame(&mut host, aside.canvas()));
        if *id == "pressed" {
            host.tree().press();
            (0..3).for_each(|_| frame(&mut host, aside.canvas()));
        }
        frame(&mut host, c);
    }
    (w * k, ids.len() as f64 * (h + MARGIN) * k)
}

/// Bars of colour, which show what lets them through and what blurs them.
#[derive(PartialEq)]
struct Bars;

impl Painter for Bars {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        const COLOURS: [(f32, f32, f32); 4] = [
            (0.85, 0.35, 0.15),
            (0.12, 0.45, 0.65),
            (0.45, 0.75, 0.20),
            (0.95, 0.75, 0.35),
        ];
        let wide = (56.0 * k) as f32;
        for i in 0..(rect.width() / wide) as usize {
            let (r, g, b) = COLOURS[i % COLOURS.len()];
            let bar = Rect::from_xywh(rect.left + i as f32 * wide, rect.top, wide, rect.height());
            canvas.draw_rect(bar, &fill(Color4f::new(r, g, b, 1.0)));
        }
    }
}

/// Bars under all that a page holds.
fn bars() -> Element {
    rsx! {
        paint {
            pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
            painter: Painted::new(Bars),
        }
    }
}

/// Each surface on the page's background. The ones that lie over something have bars of colour under
/// one half.
fn surfaces((c, ui, fonts, k): With) -> (f64, f64) {
    type Draw = fn(&Canvas, &Frame, Rect, f64, f64);
    let all: [(&str, f64, bool, Draw); 7] = [
        ("rest", corner::CARD, false, surface::rest),
        ("first action", 23.0, false, surface::first_action),
        ("toast", 22.0, true, surface::toast),
        ("on picture", 19.0, true, surface::on_picture),
        ("tag", corner::CONTROL, true, |c, ui, r, corner, k| {
            surface::tag(c, ui, r, corner, 0.66, k);
        }),
        ("sheet", corner::SHEET, true, surface::sheet),
        ("neutral", corner::SHEET, true, surface::neutral),
    ];
    let (w, h) = (250.0, 130.0);
    for (i, (name, corner, over, draw)) in all.into_iter().enumerate() {
        let (x, y) = ((i % 4) as f64 * (w + 40.0), (i / 4) as f64 * (h + 70.0));
        if over {
            let under = dp(x + w / 2.0, y - 10.0, w / 2.0 + 10.0, h + 20.0, k);
            Bars.paint(c, ui, fonts, under, k, &Look::STILL);
        }
        draw(
            c,
            ui,
            dp(x + 10.0, y + 10.0, w - 20.0, h - 20.0, k),
            corner,
            k,
        );
        label(c, ui, fonts, name, x * k, (y + h + 22.0) * k, k);
    }
    (4.0 * (w + 40.0) * k, 2.0 * (h + 70.0) * k)
}

fn icon(paths: &'static str) -> Option<Icon> {
    Some(Icon(paths))
}

fn words(all: &[&str]) -> Vec<String> {
    all.iter().map(|w| w.to_string()).collect()
}

/// A page of sections, its card of rows and what the one in focus does.
fn page_settings(_: ()) -> Element {
    let long = "Picture fills Home with the picture of the title in focus. Rows keeps your \
                background and shows more titles at once.";
    rsx! {
        row {
            column { width: 220.0,
                Sections {
                    id: "sections",
                    labels: words(&["General", "Display", "Audio", "Input", "Controllers"]),
                    at: 0,
                    ontab: |_| {},
                    onpick: |()| {},
                }
            }
            column { width: 50.0 }
            column { width: 640.0,
                Heading { words: "On this device" }
                Card {
                    Row { label: "Start in", icon: icon(lucide::PLAY), value: "Home", end: End::Steps }
                    Row {
                        id: "layout",
                        label: "Home layout",
                        icon: icon(lucide::HOUSE),
                        value: "Picture",
                        end: End::Steps,
                        onstep: |_| {},
                    }
                    Row { label: "Auto-wake on connect", icon: icon(lucide::POWER), value: "On", end: End::Switch(true) }
                    Row { label: "Reduce motion", icon: icon(lucide::EYE), value: "Off", end: End::Switch(false) }
                    Row { label: "Name", hint: "What this device is called", chosen: true }
                }
            }
            column { width: 60.0 }
            column { width: 386.0,
                column { height: 14.0 }
                Explainer { title: "Home layout", words: long,
                    Pairs {
                        pairs: vec![
                            ("Now".to_owned(), "Picture".to_owned()),
                            ("Applies".to_owned(), "At once, on this device".to_owned()),
                        ],
                    }
                }
            }
        }
    }
}

/// A row in each of its states, high at the left and low at the right.
fn page_rows(_: ()) -> Element {
    let rows = |low: bool| {
        let name = |id: &str| (!low).then(|| id.to_owned());
        rsx! {
            Card { grow: true,
                Row { low, id: name("on"), label: "In focus", value: "Steps", end: End::Steps, onstep: |_| {} }
                Row { low, id: name("pressed"), label: "Opens", icon: icon(lucide::MONITOR), end: End::Opens }
                Row { low, label: "With a value", value: "deck", end: End::Opens }
                Row { low, label: "Chosen", value: "Now", end: End::Check, chosen: true }
                Row { low, label: "Empty", hint: "IP or hostname" }
                Row { low, label: "Locked", end: End::Locked }
                Row { low, label: "On", end: End::Switch(true) }
                Row { low, label: "Off", icon: icon(lucide::MIC), value: "Not here", end: End::Steps, off: true }
                Row { low, label: "Off", end: End::Switch(true), off: true }
                Row { low, label: "Refused", icon: icon(lucide::POWER), note: "An app prevents it", off: true }
                Row { low, label: "Loading", icon: icon(lucide::GAUGE), loading: true }
                Row { low, label: "Remove host", icon: icon(lucide::X), danger: true }
            }
        }
    };
    rsx! {
        row { gap: 24.0,
            {rows(false)}
            {rows(true)}
        }
    }
}

/// Rows from data, and the small pictures of what a choice looks like beside them.
fn page_cards(_: ()) -> Element {
    let row = |id: &str, row: RowSpec| RowSpec {
        id: Some(id.to_owned()),
        ..row
    };
    let rows = vec![
        row("codec", RowSpec::choice("Codec", "HEVC")).with_header("Video"),
        row("hdr", RowSpec::toggle("HDR", true)),
        row("rate", RowSpec::slider("Bitrate", "40 Mbit/s", 0.4)),
        row("gone", RowSpec::toggle("AV1", false)).locked("This device can't decode it"),
        row("reset", RowSpec::action("Reset", true)).with_header("More"),
    ];
    rsx! {
        row { gap: 40.0,
            column { width: 520.0, RowCards { rows, onpick: |_| {} } }
            column { width: 300.0,
                Looks { looks: vec![(Scene::Rows, "Rows"), (Scene::Picture, "Picture")], at: 0 }
            }
        }
    }
}

/// A sheet that asks, over a page.
fn page_asks(_: ()) -> Element {
    let mut remove = RowSpec::action("Remove host", true);
    remove.danger = true;
    rsx! {
        {bars()}
        Choices {
            title: "Remove Living Room PC?",
            words: "Its presets stay. You can pair it again.",
            rows: vec![RowSpec::action("Keep it", true), remove],
            onpick: |_| {},
            onclose: |()| {},
        }
    }
}

/// A host's mark, as a sheet's row holds one.
#[derive(Clone, PartialEq)]
struct Mark(&'static str);

impl Painter for Mark {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (size::SHEET_MARK as f32, size::SHEET_MARK as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, _: &Look) {
        let c = (corner::CONTROL * k) as f32;
        let plate = skia_safe::RRect::new_rect_xy(rect, c, c);
        canvas.draw_rrect(plate, &fill(ui.accent(0.8)));
        let at = (rect.center_x().into(), rect.center_y().into());
        let letter = fonts.at(Type::NAME, k);
        letter.mid_centered(canvas, self.0, at.0, at.1, ui.ink(Tone::FULL));
    }
}

/// A sheet that hangs at the right, and the menu of one of its rows beside it.
fn page_hosts(_: ()) -> Element {
    rsx! {
        {bars()}
        Sheet {
            title: "Hosts",
            width: 460.0,
            shape: Shape::Rows,
            place: Place::Hung,
            clear: 24.0,
            onclose: |()| {},
            column { fill: true, gap: space::LIST_ROW_GAP,
                SheetRow { mark: Mark("L"), name: "Living Room PC", state: "Online", word: "In use", end: End::Check }
                SheetRow { mark: Mark("O"), name: "Office Tower", state: "Asleep · wakes when you use it", resting: true, chosen: true }
                Heading { words: "Found on this network", inside: true }
                SheetRow { mark: Mark("S"), name: "steambox", state: "Not paired yet", end: End::Opens }
                Divider {}
                SheetRow { mark: Mark("+"), name: "Add a host", state: "By address or code", end: End::Opens, off: true }
            }
        }
        Menu { place: Place::At(80.0, 100.0), dims: false, onclose: |()| {},
            Row { id: "menu 0", low: true, label: "Stream desktop" }
            Row { low: true, label: "Connect with…", end: End::Opens }
            Row { low: true, label: "Wake host" }
            Row { low: true, label: "Host details…", end: End::Opens }
        }
    }
}

/// The tiles of a sheet over a stream, tall and flat, under the sheet's tabs.
fn page_tiles(_: ()) -> Element {
    let quit = icon(lucide::X).unwrap();
    let tile = |flat: bool| {
        let name = |id: &str| (!flat).then(|| id.to_owned());
        rsx! {
            row { gap: space::TILE_GAP,
                Tile { flat, id: name("end"), icon: Icon(lucide::SQUARE), label: "End stream", ending: true }
                Tile { flat, icon: quit, label: "End game", ending: true, off: true }
                Tile { flat, id: name("leave"), icon: Icon(lucide::MONITOR), label: "Disconnect, keep the game running" }
                Tile { flat, icon: Icon(lucide::GAUGE), label: "Statistics", value: "Normal", opened: true }
            }
            row { gap: space::TILE_GAP,
                Tile { flat, icon: Icon(lucide::MIC), label: "Microphone", value: "On", on: true }
                Tile { flat, icon: Icon(lucide::EYE), label: "Mute this stream", value: "Off" }
                Tile { flat, icon: Icon(lucide::POWER), label: "Sleep", value: "Not here", off: true }
                Tile { flat, icon: Icon(lucide::POWER), label: "Sleep", loading: true }
            }
        }
    };
    rsx! {
        {bars()}
        Sheet {
            width: 736.0,
            shape: Shape::Tiles,
            video: true,
            hints: vec![Hint::new(HintKey::Confirm, "Select"), Hint::new(HintKey::Back, "Close")],
            onclose: |()| {},
            column { fill: true,
                Tabs { labels: words(&["Stream", "View", "Input", "Controller"]), at: 0, in_sheet: true, ontab: |_| {}, onpick: |_| {} }
                column { fill: true, gap: space::TILE_GAP,
                    {tile(false)}
                    {tile(true)}
                }
            }
        }
    }
}

/// Buttons, pills, the search field, switches and tags.
fn page_buttons(_: ()) -> Element {
    let filter = |label: &str, count: &str, chosen: bool| {
        rsx! {
            Pill {
                size: Size::Filter,
                label: label.to_owned(),
                trail: Trail::Count(count.to_owned()),
                chosen,
                id: chosen.then(|| "filter".to_owned()),
                onpress: |()| {},
            }
        }
    };
    let play = icon(lucide::PLAY);
    rsx! {
        column { gap: 28.0,
            row { gap: 24.0, center: true,
                Button { id: "first", label: "Play", icon: play, first: true, large: true }
                Button { id: "pressed", label: "Request access", large: true }
                Button { label: "Off", icon: play, first: true, large: true, off: true }
                Button { label: "Connecting", icon: play, large: true, loading: true }
                Button { label: "Connecting", first: true, large: true, loading: true }
            }
            row { gap: 24.0, center: true,
                Button { id: "quiet", label: "Retry" }
                Button { label: "Play", icon: play, first: true }
                Button { label: "Off", off: true }
                Button { label: "Loading", icon: play, loading: true }
            }
            row { gap: 8.0, center: true,
                Search { id: "search", hint: "Search", key_hint: HintKey::Secondary, onpress: |()| {} }
                {filter("All", "412", true)}
                {filter("Favorites", "18", false)}
                {filter("Steam", "268", false)}
                Pill { size: Size::Filter, label: "Age rating", trail: Trail::Chevron, onpress: |()| {} }
                Pill { size: Size::Filter, label: "Off", chosen: false, off: true, onpress: |()| {} }
                Search { hint: "Search", text: "ember", width: 160.0, onpress: |()| {} }
            }
            row { gap: 24.0, center: true,
                Switch { label: "On", on: true, onpress: |()| {} }
                Switch { label: "Off", on: false, onpress: |()| {} }
                Switch { label: "Not here", on: true, off: true, onpress: |()| {} }
                Switch { label: "Not here", on: false, off: true, onpress: |()| {} }
                Pill { size: Size::Own(44.0), label: "Remember", trail: Trail::Switch(true), onpress: |()| {} }
            }
            row { height: 90.0, center: true, gap: 24.0,
                {bars()}
                column { width: 8.0 }
                Button { label: "Play", icon: play, on_picture: true }
                Button { label: "Play", icon: play, first: true, large: true }
                Tag { words: "Left side", players: vec![widgets::Tag::player(1), widgets::Tag::player(2)] }
                Tag { words: "Hold to end" }
                Pill { size: Size::Chip, look: widgets::Look::Video, label: "End stream" }
            }
        }
    }
}

/// What a page says: a statement, one that waits, one in the middle, and facts.
fn page_statements(_: ()) -> Element {
    let line =
        "Office Tower takes a few seconds to wake. Your games and settings are where you left \
                them.";
    rsx! {
        row { gap: 60.0,
            column { width: 780.0,
                Statement { sentence: "Good evening, Mara", line,
                    Button { id: "play", label: "Play", icon: icon(lucide::PLAY), first: true, large: true }
                    Button { label: "Pick another host", large: true }
                }
                column { height: 60.0 }
                Statement { sentence: "Looking for hosts", line: "On this network", style: Type::HERO, loading: true }
            }
            column { width: 400.0, gap: 24.0,
                Statement {
                    sentence: "Office Tower is asleep",
                    line,
                    style: Type::NAME,
                    middle: true,
                    mark: Painted::new(Mark("O")),
                    mark_size: 76.0,
                    Button { label: "Wake", first: true, large: true }
                }
                Facts { facts: words(&["4K", "120 Hz", "HDR", "38 Mbit/s", "6 ms"]) }
                Facts { facts: words(&["Played 2 hours ago", "41 hours"]), style: Type::NOTE, tone: Tone::THIRD }
                Pairs {
                    pairs: vec![
                        ("Address".to_owned(), "192.168.1.34".to_owned()),
                        ("Version".to_owned(), "1.0.0".to_owned()),
                    ],
                }
                Explainer { title: "Name", words: "What this device is called on a host.", foot: true }
            }
        }
    }
}

/// The keys of a page that is about typing, and of one that asks for a PIN.
fn page_pages(_: ()) -> Element {
    let rest = |_: Typed| {};
    rsx! {
        row { gap: 60.0,
            column { width: 602.0, gap: 16.0,
                Field { label: "Name", text: "Den P", typing: Typing::default() }
                Keyboard { rows: Vec::new(), typing: Typing::default(), card: true, ontyped: rest }
            }
            column { width: 344.0, gap: 16.0,
                Field { label: "PIN", text: "47", pin: true, typing: Typing::pin() }
                Keyboard { rows: Vec::new(), typing: Typing::pin(), card: true, ontyped: rest }
                Field { label: "Address", text: "", hint: "IP or hostname" }
            }
        }
    }
}

/// The keyboard of a field in a list, over what lies under it.
fn page_name(_: ()) -> Element {
    let field = widgets::RowSpec {
        id: Some("name".into()),
        caret: true,
        ..widgets::RowSpec::field("Name", "Den P".into(), "")
    };
    rsx! {
        {bars()}
        column { grow: true }
        Keyboard { rows: vec![field], typing: Typing::default(), ontyped: |_: Typed| {} }
    }
}

/// The tray of named keys, two of them in use.
fn page_named(_: ()) -> Element {
    let row = |keys: &[&'static str]| keys.iter().map(|k| (*k, k.to_uppercase())).collect();
    rsx! {
        {bars()}
        column { grow: true }
        KeyTray {
            keys: vec![row(&["escape", "f1", "f2", "f3"]), row(&["a", "b", "c", "d", "e"]), row(&["shift", "space"])],
            chosen: vec!["b", "shift"],
            onpick: |_| {},
            onclose: |()| {},
        }
    }
}

/// What a screen says where its content would be.
fn page_said(_: ()) -> Element {
    rsx! {
        Notice {
            lead: widgets::notice::Lead::Mark(icons::MENU),
            title: "No games",
            line: "This host has none yet.",
            buttons: words(&["Retry", "Cancel"]),
            id: "retry",
        }
    }
}

/// One sample of the sheets below, by its name, at its natural size where it has one.
#[component]
fn One(kind: &'static str) -> Element {
    let play = icon(lucide::PLAY);
    let long = "A name that is much too long for the room that this piece has for it";
    let natural = |piece: Element| rsx! { row { center: true, {piece} } };
    match kind {
        "row" => {
            rsx! { Card { Row { label: "Home layout", value: "Picture", end: End::Steps, onpick: |()| {} } } }
        }
        "row danger" => {
            rsx! { Card { Row { label: "Remove host", icon: icon(lucide::X), danger: true, onpick: |()| {} } } }
        }
        "row switch" => {
            rsx! { Card { Row { label: "Wake the host", end: End::Switch(true), onpick: |()| {} } } }
        }
        "sheet row" => {
            rsx! { SheetRow { mark: Mark("L"), name: "Living Room PC", state: "Online", end: End::Opens, onpick: |()| {} } }
        }
        "tile" => {
            rsx! { row { Tile { icon: Icon(lucide::MIC), label: "Microphone", value: "On", on: true, onpick: |()| {} } } }
        }
        "flat tile" => {
            rsx! { row { Tile { flat: true, icon: Icon(lucide::GAUGE), label: "Statistics", value: "Normal", onpick: |()| {} } } }
        }
        "button" => natural(rsx! { Button { label: "Retry", onpress: |()| {} } }),
        "first action" => natural(
            rsx! { Button { label: "Play", icon: play, first: true, large: true, onpress: |()| {} } },
        ),
        "on picture" => {
            rsx! { row { center: true, height: 70.0, Button { label: "Play", icon: play, on_picture: true, onpress: |()| {} } } }
        }
        "pill" => natural(
            rsx! { Pill { label: "Connect with", trail: Trail::Chevron, onpress: |()| {} } },
        ),
        "filter" => natural(
            rsx! { Pill { size: Size::Filter, label: "Favorites", trail: Trail::Count("18".to_owned()), onpress: |()| {} } },
        ),
        "remember" => natural(
            rsx! { Pill { size: Size::Own(44.0), label: "Remember", trail: Trail::Switch(true), onpress: |()| {} } },
        ),
        "chip" => natural(
            rsx! { Chip { mark: ChipMark::Icon(Icon(lucide::MONITOR)), label: "Living Room PC", opens: true, onpick: |()| {} } },
        ),
        "face" => natural(
            rsx! { Face { name: "Mara", accent: "#5b8cff", size: size::FACE_PAGE, onpick: |()| {} } },
        ),
        "search" => natural(
            rsx! { Search { hint: "Search", key_hint: HintKey::Secondary, onpress: |()| {} } },
        ),
        "switch" => natural(rsx! { Switch { label: "On", on: true, onpress: |()| {} } }),
        "swatch" => rsx! { row { Swatch { palette: "violet", name: "Violet", onpick: |()| {} } } },
        "sheet tab" => {
            rsx! { Tabs { labels: words(&["Stream", "View", "Input"]), at: 1, in_sheet: true, ontab: |_| {}, onpick: |_| {} } }
        }
        "page tab" => {
            rsx! { Tabs { labels: words(&["All", "Installed", "Favorites"]), at: 0, ontab: |_| {}, onpick: |_| {} } }
        }
        "section" => {
            rsx! { Sections { labels: words(&["General", "Display", "Audio"]), at: 1, ontab: |_| {}, onpick: |()| {} } }
        }
        "section strip" => {
            rsx! { Sections { across: true, labels: words(&["General", "Display", "Audio"]), at: 1, ontab: |_| {}, onpick: |()| {} } }
        }
        "field" => rsx! { Field { label: "Address", text: "192.168.1.34", onpick: |()| {} } },
        "cover" => natural(
            rsx! { Cover { id: "cover", title: title(1), front: crate::widgets::framed::Front::Name, height: 180.0, onpick: |()| {} } },
        ),
        "grid cell" => {
            rsx! { Grid { titles: titles(0..3), covers: covers(3), on: 0, onpick: |_| {}, onfocus: |_| {} } }
        }
        "notice button" => {
            rsx! { Notice { title: "No games", buttons: words(&["Retry", "Cancel"]), autofocus: true, onpick: |_| {} } }
        }

        "row long" => rsx! { Card { Row { label: long, value: "Steps", end: End::Steps } } },
        "row long value" => rsx! { Card { Row { label: "Name", value: long, end: End::Opens } } },
        "row danger off" => {
            rsx! { Card { Row { label: "Remove host", icon: icon(lucide::X), danger: true, off: true } } }
        }
        "row low chosen" => {
            rsx! { Card { Row { label: "Preset", value: "Deck", end: End::Check, low: true, chosen: true } } }
        }
        "sheet row long" => {
            rsx! { SheetRow { mark: Mark("L"), name: long, state: long, word: "In use", end: End::Check } }
        }
        "sheet row locked" => {
            rsx! { SheetRow { mark: Mark("K"), name: "Kid", state: "Needs a PIN", end: End::Locked } }
        }
        "card waits" => rsx! { Card { height: 120.0 } },
        "button long" => rsx! { column { width: 240.0, Button { label: long, icon: play } } },
        "pill long" => {
            rsx! { column { width: 240.0, Pill { label: long, lead: Lead::Icon(Icon(lucide::SEARCH)) } } }
        }
        "search long" => rsx! { Search { hint: "Search", text: long, onpress: |()| {} } },
        "search off" => rsx! { Search { hint: "Search", off: true, onpress: |()| {} } },
        "tag long" => {
            rsx! { row { width: 240.0, Tag { words: long, players: vec![widgets::Tag::player(1)] } } }
        }
        "tile long" => {
            rsx! { row { width: 176.0, Tile { icon: Icon(lucide::MONITOR), label: long, value: long } } }
        }
        "field hint" => rsx! { Field { label: "Address", text: "", hint: "IP or hostname" } },
        "field open" => rsx! { Field { label: "Name", text: "Den", typing: Typing::default() } },
        "field long" => rsx! { Field { label: "Name", text: long, typing: Typing::default() } },
        "field pin" => rsx! { Field { label: "PIN", text: "", pin: true, typing: Typing::pin() } },

        "blurb" => {
            rsx! { column { Blurb { words: "Games you add here stand on Home. A host that sleeps wakes when you start one of them, and the console waits for it." } } }
        }
        "foot" => {
            rsx! { column { Foot { words: "Rows keeps your background and shows more titles at once." } } }
        }
        "foot mark" => {
            rsx! { column { Foot { words: "Rows keeps your background and shows more titles at once.", mark: "house" } } }
        }
        "foot under" => {
            rsx! { column { Foot { words: "The rows run on under this line.", under: true } } }
        }
        "status waits" => rsx! { column { Status { waits: "Waiting for the host" } } },
        "status error" => {
            rsx! { column { Status { error: "That PIN didn't match. Look at the host and try again." } } }
        }
        "facts cut" => {
            rsx! { column { Facts { facts: words(&["Played 2 hours ago", "41 hours", "Adventure", "Two players", "Controller"]) } } }
        }
        "pairs long" => {
            rsx! { column { Pairs { pairs: vec![("Address".to_owned(), long.to_owned())] } } }
        }
        "heading" => {
            rsx! { column { Heading { words: "On this device" } Heading { words: "Found on this network", inside: true } } }
        }
        "explainer" => {
            rsx! { column { Explainer { title: "Home layout", words: "Picture fills Home with the picture of the title in focus. Rows keeps your background." } } }
        }
        "statement" => {
            rsx! { Statement { sentence: "Office Tower is asleep", line: "It takes a few seconds to wake.", Button { label: "Wake", first: true, large: true } } }
        }
        "prose" => rsx! { Prose { passages: vec![
            Passage { words: "Licences".to_owned(), style: Type::NAME, tone: Tone::FULL },
            Passage { words: String::new(), style: Type::BODY, tone: Tone::SECOND },
            Passage { words: "This text is long enough to wrap. Its line breaks stay, and no words at all are an empty line.\nA second line stands under the first.".to_owned(), style: Type::BODY, tone: Tone::SECOND },
        ] } },

        "notice spinner" => {
            rsx! { Notice { lead: widgets::notice::Lead::Spinner, title: "Loading the library", line: "Office Tower is waking." } }
        }
        "notice screen" => {
            rsx! { Notice { lead: widgets::notice::Lead::Mark(icons::MENU), stand: widgets::notice::Stand::Screen, title: "Stream ended", line: "The host closed it." } }
        }
        "sheet titled" => rsx! {
            {bars()}
            Sheet {
                title: "Which button opens the menu while a stream runs?",
                tag: widgets::Tag::player(2),
                width: 420.0,
                shape: Shape::Rows,
                hints: vec![Hint::new(HintKey::Confirm, "Choose"), Hint::new(HintKey::Back, "Cancel")],
                glyphs: crate::glyphs::GlyphStyle::Shapes,
                onclose: |()| {},
                column { fill: true, Row { label: "Select", end: End::Check, chosen: true } Row { label: "Start" } }
            }
        },
        "sheet hung" => rsx! {
            {bars()}
            Sheet {
                title: "Hosts",
                width: 460.0,
                shape: Shape::Rows,
                place: Place::Hung,
                clear: 24.0,
                onclose: |()| {},
                column { fill: true, SheetRow { mark: Mark("L"), name: "Living Room PC", state: "Online" } }
            }
        },
        "menu" => rsx! {
            {bars()}
            Menu { place: Place::At(60.0, 40.0), onclose: |()| {},
                Row { low: true, label: "Stream desktop", onpick: |()| {} }
                Row { low: true, label: "Remove host", danger: true }
            }
        },
        "picker" => rsx! {
            {bars()}
            Picker {
                groups: vec![CatalogueGroup {
                    id: GroupId::Session,
                    title: "Session",
                    entries: [("end", "End stream", ""), ("stats", "Statistics", "Cycles what shows"), ("mic", "Microphone", "")]
                        .map(|(id, label, note)| CatalogueEntry { id: id.into(), label: label.into(), note: note.into() })
                        .into(),
                }],
                current: "stats",
                onpick: |_| {},
                onclose: |()| {},
            }
        },

        "list" | "list card" => {
            let card = kind == "list card";
            let mut dotted = widgets::RowSpec::choice("Resolution", "1440p");
            dotted.dot = true;
            let mut lost = widgets::RowSpec::action("Forget this host", true);
            lost.danger = true;
            let rows = vec![
                widgets::RowSpec::choice("Start in", "Home").with_header("On this device"),
                widgets::RowSpec::toggle("Wake the host", true).with_icon("power"),
                widgets::RowSpec::slider("Volume", "60 %", 0.6),
                dotted,
                widgets::RowSpec::field("Address", String::new(), "IP or hostname")
                    .with_header("Host"),
                widgets::RowSpec::choice("Codec", "Automatic").with_note("What the host can send"),
                widgets::RowSpec::choice("HDR", "Off").locked("This screen has none"),
                widgets::RowSpec::action("Living Room PC", true).with_handle(false),
                lost,
            ];
            let list = rsx! { List { rows, at: 1, card, onpick: |_| {} } };
            match card {
                true => rsx! { Card { grow: true, {list} } },
                false => list,
            }
        }
        _ => rsx! {},
    }
}

/// Samples of [`One`] from the top left, each under its name, and how far they reach.
fn sheet((c, ui, fonts, k): With, all: &[(&'static str, [f64; 4])]) -> (f64, f64) {
    let pen = Pen(c, ui, fonts, k);
    let (mut right, mut foot) = (0.0f64, 0.0f64);
    for (kind, at @ [x, y, w, h]) in all.iter().copied() {
        // The bars are under the tree: a focus plate lies under all that the tree draws.
        if kind == "on picture" {
            Bars.paint(c, ui, fonts, dp(x, y, w, h, k), k, &Look::STILL);
        }
        // A sheet's scrim reaches past its sample, so its sample is clipped, and named outside that.
        let name = format!("{kind}, {w}");
        let dims = matches!(kind, "sheet titled" | "sheet hung" | "menu" | "picker");
        c.save();
        if dims {
            label(c, ui, fonts, &name, x * k, (y - 16.0) * k, k);
            c.clip_rect(dp(x, y, w, h, k), None, None);
        }
        let name = if dims { "" } else { &name };
        pen.sample(name, at, State::Rests, (One, OneProps { kind }));
        c.restore();
        (right, foot) = (right.max(x + w), foot.max(y + h));
    }
    (right * k, foot * k)
}

/// `kinds` in cells of `w` by `h`, `across` to a row, with room for a plate and the next name.
fn cells(on: With, kinds: &[&'static str], across: usize, [w, h]: [f64; 2]) -> (f64, f64) {
    let at = |(i, kind): (usize, &&'static str)| {
        let (x, y) = (
            (i % across) as f64 * (w + 48.0),
            (i / across) as f64 * (h + 56.0),
        );
        (*kind, [x, 24.0 + y, w, h])
    };
    let all: Vec<_> = kinds.iter().enumerate().map(at).collect();
    let (right, foot) = sheet(on, &all);
    (right + 16.0 * on.3, foot + 16.0 * on.3)
}

/// Every piece that takes focus, each the only target of its sample and so in focus.
fn focus(on: With) -> (f64, f64) {
    const FLAT: [&str; 17] = [
        "row",
        "row danger",
        "row switch",
        "sheet row",
        "flat tile",
        "button",
        "first action",
        "on picture",
        "pill",
        "filter",
        "remember",
        "chip",
        "search",
        "switch",
        "sheet tab",
        "page tab",
        "field",
    ];
    const TALL: [&str; 8] = [
        "tile",
        "face",
        "swatch",
        "section",
        "section strip",
        "notice button",
        "cover",
        "grid cell",
    ];
    let (w, h) = cells(on, &FLAT, 3, [320.0, 80.0]);
    on.0.save();
    on.0.translate((0.0, h as f32));
    let (wide, high) = cells(on, &TALL, 4, [228.0, 220.0]);
    on.0.restore();
    (w.max(wide), h + high)
}

/// The states that the pages above leave out: a long name, a danger that is off, a field.
fn states(on: With) -> (f64, f64) {
    const KINDS: [&str; 17] = [
        "row long",
        "row long value",
        "row danger off",
        "row low chosen",
        "sheet row long",
        "sheet row locked",
        "card waits",
        "button long",
        "pill long",
        "search long",
        "search off",
        "tag long",
        "tile long",
        "field hint",
        "field open",
        "field long",
        "field pin",
    ];
    cells(on, &KINDS, 3, [360.0, 116.0])
}

/// What says something in words, on a wide screen, a medium one and a narrow one.
fn lines(on: With) -> (f64, f64) {
    let kinds: [(&str, f64); 13] = [
        ("blurb", 80.0),
        ("foot", 50.0),
        ("foot mark", 50.0),
        ("foot under", 70.0),
        ("status waits", 34.0),
        ("status error", 50.0),
        ("facts cut", 24.0),
        ("pairs long", 24.0),
        ("heading", 90.0),
        ("explainer", 120.0),
        ("statement", 240.0),
        ("prose", 170.0),
        ("notice spinner", 140.0),
    ];
    let mut all = Vec::new();
    let mut y = 24.0;
    for (kind, h) in kinds {
        let mut x = 0.0;
        for w in [1280.0, 800.0, 390.0] {
            all.push((kind, [x, y, w, h]));
            x += w + 40.0;
        }
        y += h + 40.0;
    }
    sheet(on, &all)
}

/// The list of rows, as a page's and in a card, at three widths.
fn lists(on: With) -> (f64, f64) {
    sheet(
        on,
        &[
            ("list", [0.0, 24.0, 1280.0, 680.0]),
            ("list card", [0.0, 744.0, 800.0, 680.0]),
            ("list", [840.0, 744.0, 390.0, 680.0]),
        ],
    )
}

/// Sheets, a menu, the picker and a takeover's notice. A hung one stands at the foot when narrow.
fn overlays(on: With) -> (f64, f64) {
    sheet(
        on,
        &[
            ("sheet titled", [0.0, 24.0, 800.0, 440.0]),
            ("sheet titled", [840.0, 24.0, 390.0, 440.0]),
            ("sheet hung", [0.0, 504.0, 800.0, 440.0]),
            ("sheet hung", [840.0, 504.0, 390.0, 440.0]),
            ("menu", [0.0, 984.0, 390.0, 300.0]),
            ("picker", [430.0, 984.0, 500.0, 480.0]),
            ("notice screen", [960.0, 984.0, 320.0, 480.0]),
        ],
    )
}

/// The keyboard's other layers: Shift armed, and the symbols, each with focus on the key that did it.
fn layers((c, ui, fonts, k): With) -> (f64, f64) {
    fn board(_: ()) -> Element {
        rsx! { row { Keyboard { rows: Vec::new(), typing: Typing::default(), card: true, ontyped: |_: Typed| {} } } }
    }
    let (w, h) = (620.0, 330.0);
    for (i, (name, key)) in [("Shift armed", "key 4 1"), ("Symbols", "key 4 0")]
        .into_iter()
        .enumerate()
    {
        let x = i as f64 * (w + 40.0);
        label(c, ui, fonts, name, x * k, 8.0 * k, k);
        let mut host = Host::new(board);
        let r = dp(x, 24.0, w, h, k);
        let frame = |host: &mut Host<()>, c: &Canvas| {
            let same = |_: &mut Host<()>, (): ()| ();
            Host::frame(host, |h| h, (), c, ui, fonts, r, k, 1.0 / 60.0, same);
        };
        let mut aside = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
        (0..60).for_each(|_| frame(&mut host, aside.canvas()));
        let press = |tree: &mut crate::render::Tree, fire: crate::render::Fire| {
            assert!(tree.focus_on(key, fire), "{key}");
            tree.menu(MenuEvent::Confirm, fire);
        };
        let none = |_: (), _: &mut Outbox| None;
        host.act((), press, &mut Outbox::default(), none);
        (0..90).for_each(|_| frame(&mut host, aside.canvas()));
        frame(&mut host, c);
    }
    ((2.0 * w + 40.0) * k, (24.0 + h) * k)
}
