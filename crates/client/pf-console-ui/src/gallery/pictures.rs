//! The pieces that show a picture or a person, each in every state.
//!
//! `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_pictures` writes them at
//! k 1, on the dark ink, on the pale one and in the reduced interface, and a page of titles.

use super::{dp, label, Sheet};
use crate::art::pictures::{Behind, Named, Wide};
use crate::art::{Pic, Shown};
use crate::dump::Dump;
use crate::icons::{self, by_name};
use crate::theme::{fill, size, space, test_fonts, CardState, Fonts, Frame, Ink, Tone, Type};
use crate::view::kit::tests::pictures::{covers, logo, picture, title, titles, wide, NAMES};
use crate::view::kit::*;
use crate::view::prelude::*;
use crate::view::Host;
use crate::widgets::avatar::{adopt_pictures, offer_picture, picture_known};
use crate::widgets::framed::{Badge, Front, Words, WIDE};
use crate::widgets::Tag;
use pf_client_core::library::ArtKind;
use pf_client_core::menu_nav::PadBattery;
use punktfunk_core::config::GamepadPref;
use skia_safe::{Canvas, Color4f, Rect};

pub(super) const SHEETS: &[(&str, Sheet)] = &[
    ("covers", covers_by_state),
    ("cover-kinds", covers_by_kind),
    ("collections", collections),
    ("people", people),
    ("swatches", swatches),
    ("pads", pads),
    ("pad-columns", pad_columns),
];

/// How a sample stands. One that rests is no focus target, as the only one there would have focus.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum State {
    Rests,
    Focus,
    Pressed,
}

const STATES: [(&str, State); 3] = [
    ("Rests", State::Rests),
    ("Focus", State::Focus),
    ("Pressed", State::Pressed),
];

/// A handler that does nothing, for a sample that takes focus.
fn hears(on: bool) -> Option<EventHandler<()>> {
    on.then(|| EventHandler::new(|()| ()))
}

/// What a sheet draws with.
pub(super) struct Pen<'a>(
    pub(super) &'a Canvas,
    pub(super) &'a Frame,
    pub(super) &'a Fonts,
    pub(super) f64,
);

impl Pen<'_> {
    /// One `component` at `x, y` in `w` by `h`, design units, under `name`.
    pub(super) fn sample<P: Clone + PartialEq + 'static>(
        &self,
        name: &str,
        [x, y, w, h]: [f64; 4],
        state: State,
        (component, props): (fn(P) -> Element, P),
    ) {
        let Pen(c, ui, fonts, k) = *self;
        label(c, ui, fonts, name, x * k, (y - 16.0) * k, k);
        let mut host = Host::new(component);
        let frame = |host: &mut Host<P>, c: &Canvas| {
            let same = |_: &mut Host<P>, (): ()| props.clone();
            let (p, rect, dt) = (props.clone(), dp(x, y, w, h, k), 1.0 / 60.0);
            Host::frame(host, |h| h, p, c, ui, fonts, rect, k, dt, same);
        };
        let mut aside = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
        (0..60).for_each(|_| frame(&mut host, aside.canvas()));
        if state == State::Pressed {
            host.tree().press();
        }
        frame(&mut host, c);
        // What stands over the shell's trays is a pass of its own.
        host.tree().draw_over(c, ui, fonts, k, 0.0);
    }
}

#[component]
fn OneCover(
    title: Title,
    front: Front,
    wide: Option<Wide>,
    height: f64,
    words: Words,
    large: bool,
    on: bool,
) -> Element {
    let open = wide.is_some();
    rsx! {
        Cover { id: "cover", title, front, wide, open, large, height, words, onpick: hears(on) }
    }
}

const PITCH: f64 = 190.0;

fn plain(front: Front) -> OneCoverProps {
    OneCoverProps {
        title: title(1),
        front,
        wide: None,
        height: size::SHELF_H,
        words: Words::Focus,
        large: false,
        on: false,
    }
}

/// A picture and a name at rest, in focus, pressed and off, and a cover before its picture has come.
fn covers_by_state(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    let pen = Pen(c, ui, fonts, k);
    let at = |col: usize, row: usize| {
        let (x, y) = (col as f64 * PITCH, 30.0 + row as f64 * 320.0);
        [x, y, size::SHELF_H / 1.5, size::SHELF_H]
    };
    let fronts = [Front::Picture(picture(1, (300, 450))), Front::Name];
    for (row, front) in fronts.into_iter().enumerate() {
        for (i, (name, state)) in STATES.into_iter().enumerate() {
            let on = state != State::Rests;
            let props = OneCoverProps {
                on,
                ..plain(front.clone())
            };
            pen.sample(name, at(i, row), state, (OneCover, props));
        }
        let mut off = plain(front);
        off.title.off = true;
        pen.sample("Off", at(3, row), State::Rests, (OneCover, off));
    }
    for (row, (name, state)) in STATES.into_iter().take(2).enumerate() {
        let props = OneCoverProps {
            on: state != State::Rests,
            ..plain(Front::Waits)
        };
        pen.sample(
            &format!("{name}, waits"),
            at(4, row),
            state,
            (OneCover, props),
        );
    }
    (5.0 * PITCH * k, 660.0 * k)
}

/// What a cover opens into, its badges, and a name on a narrow cover.
fn covers_by_kind(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    let pen = Pen(c, ui, fonts, k);
    let high = size::SHELF_OPEN_H;
    let opens = [
        ("Logo", Named::Logo(Some(logo(NAMES[1]))), true),
        ("No logo", Named::Set, false),
        ("Header", Named::Drawn, false),
    ];
    for (i, (name, named, on)) in opens.into_iter().enumerate() {
        let state = if on { State::Focus } else { State::Rests };
        let props = OneCoverProps {
            wide: Some(wide(i + 1, named)),
            height: high,
            on,
            ..plain(Front::Name)
        };
        let at = [i as f64 * 460.0, 30.0, high * WIDE, high];
        pen.sample(name, at, state, (OneCover, props));
    }
    let badge = |words: &str, icon: Option<&str>, runs| {
        Some(Badge {
            words: words.into(),
            icon: icon.and_then(by_name),
            runs,
        })
    };
    let badges = [
        ("Runs", badge("Running", None, true)),
        (
            "Files",
            badge("Files missing", Some("triangle-alert"), false),
        ),
        ("Installs", badge("42 %", Some("download"), false)),
    ];
    for (i, (name, badge)) in badges.into_iter().enumerate() {
        let mut props = plain(Front::Picture(picture(i + 4, (300, 450))));
        props.title.badge = badge;
        props.words = Words::Always;
        let at = [i as f64 * PITCH, 380.0, 150.0, size::SHELF_H];
        pen.sample(name, at, State::Rests, (OneCover, props));
    }
    let mut narrow = plain(Front::Name);
    narrow.height = size::GRID_COVER_NARROW * 1.5;
    let at = [3.0 * PITCH, 380.0, size::GRID_COVER_NARROW, narrow.height];
    pen.sample("Narrow", at, State::Rests, (OneCover, narrow));
    let mut marked = plain(Front::Waits);
    marked.title.mark = Some("steam".into());
    let at = [5.6 * PITCH, 380.0, size::SHELF_H / 1.5, size::SHELF_H];
    pen.sample("Mark", at, State::Rests, (OneCover, marked));
    let mut large = plain(Front::Picture(picture(2, (300, 450))));
    (large.height, large.large) = (high, true);
    let at = [1360.0, 30.0, high / 1.5, high];
    pen.sample("Large", at, State::Rests, (OneCover, large));
    let facts = FactsProps {
        facts: ["3 h played", "Steam", "Controller"]
            .map(String::from)
            .into(),
        style: Type::VALUE,
        tone: Tone::TEXT,
        flies_as: None,
    };
    pen.sample(
        "Facts",
        [4.0 * PITCH, 380.0, 300.0, 24.0],
        State::Rests,
        (Facts, facts),
    );
    ((1360.0 + high / 1.5) * k, 690.0 * k)
}

#[component]
fn OneCollection(count: u64, covers: Vec<Option<Pic>>, height: f64, on: bool) -> Element {
    rsx! {
        CollectionTile {
            id: "collection",
            name: "PlayStation 3",
            line: pf_l10n::client::lib_collection_titles(count),
            kind: pf_l10n::client::lib_collection_kind_platform(),
            covers,
            height,
            on,
            onpick: hears(on),
        }
    }
}

/// A collection of each size, one whose covers are on their way, one in focus and a low one.
fn collections(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    let pen = Pen(c, ui, fonts, k);
    let (wide, high) = (size::COLLECTION_H * COLLECTION, size::COLLECTION_H);
    let come = |n: usize| (0..n).map(|i| Some(picture(i, (300, 450)))).collect();
    let samples: [(&str, u64, Vec<_>, f64); 7] = [
        ("Nothing", 0, Vec::new(), high),
        ("One", 1, come(1), high),
        ("Two", 2, come(2), high),
        ("Four", 4, come(3), high),
        ("In focus", 12, come(3), high),
        ("On their way", 12, vec![None; 3], high),
        ("Low", 12, come(3), 162.0),
    ];
    for (i, (name, count, covers, height)) in samples.into_iter().enumerate() {
        let on = name == "In focus";
        let props = OneCollectionProps {
            count,
            covers,
            height,
            on,
        };
        let (col, row) = ((i % 4) as f64, (i / 4) as f64);
        let at = [col * (wide + 30.0), 30.0 + row * (high + 40.0), wide, high];
        let state = if on { State::Focus } else { State::Rests };
        pen.sample(name, at, state, (OneCollection, props));
    }
    (4.0 * (wide + 30.0) * k, 2.0 * (high + 45.0) * k)
}

#[component]
fn OneFace(
    name: String,
    accent: String,
    picture: Option<String>,
    size: f64,
    on: bool,
    off: bool,
) -> Element {
    rsx! {
        Face { name, accent, picture, size, off, onpick: hears(on) }
    }
}

const PEOPLE: [(&str, &str); 4] = [
    ("Mara", "#5b8cff"),
    ("Jonas Reed", "#f2a65a"),
    ("Kid", "#58c08c"),
    ("Guest", "#8a7cf6"),
];

/// A made-up face picture, loaded as the shell loads one, under the URL it answers with.
fn face_picture() -> String {
    let url = "gallery/face";
    let png = picture(3, (240, 240))
        .0
        .encode(None, skia_safe::EncodedImageFormat::PNG, None);
    offer_picture(url.into(), png.expect("a PNG").as_bytes().into());
    while !picture_known(url) {
        std::thread::yield_now();
        adopt_pictures();
    }
    url.into()
}

/// A person at each size, then in each state.
fn people(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    let pen = Pen(c, ui, fonts, k);
    let face = |label: &str, who: usize, size: f64, [x, y]: [f64; 2], state, off| {
        let (name, accent) = PEOPLE[who];
        let props = OneFaceProps {
            name: name.into(),
            accent: accent.into(),
            picture: None,
            size,
            on: state != State::Rests,
            off,
        };
        pen.sample(label, [x, y, size, size], state, (OneFace, props));
    };
    for (i, (name, _)) in PEOPLE.into_iter().enumerate() {
        let x = i as f64 * 160.0;
        face(name, i, size::FACE, [x, 30.0], State::Rests, false);
        face(
            "",
            i,
            size::FACE_SHEET,
            [x + 50.0, 25.0],
            State::Rests,
            false,
        );
        face("", i, size::FACE_PAGE, [x, 90.0], State::Rests, false);
    }
    for (i, (name, state)) in STATES.into_iter().enumerate() {
        face(
            name,
            i,
            size::FACE_PAGE,
            [i as f64 * 160.0, 250.0],
            state,
            false,
        );
    }
    face(
        "Off",
        3,
        size::FACE_PAGE,
        [480.0, 250.0],
        State::Rests,
        true,
    );
    let props = OneFaceProps {
        name: "Mara".into(),
        accent: "#5b8cff".into(),
        picture: Some(face_picture()),
        size: size::FACE_PAGE,
        on: false,
        off: false,
    };
    let at = [640.0, 250.0, size::FACE_PAGE, size::FACE_PAGE];
    pen.sample("Picture", at, State::Rests, (OneFace, props));
    (780.0 * k, 390.0 * k)
}

#[component]
fn OneSwatch(palette: &'static str, chosen: bool, on: bool, off: bool) -> Element {
    let name = (crate::palette::palette(palette).name)();
    rsx! {
        row { fill: true, Swatch { palette, name, chosen, off, onpick: hears(on) } }
    }
}

/// Every background, then one in each state.
fn swatches(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    let pen = Pen(c, ui, fonts, k);
    let at = |i: usize| {
        let (col, row) = ((i % 6) as f64, (i / 6) as f64);
        [col * 190.0, 30.0 + row * 120.0, 176.0, size::SWATCH_H]
    };
    let all = crate::palette::PALETTES.iter().map(|p| p.id).enumerate();
    for (i, palette) in all {
        let props = OneSwatchProps {
            palette,
            chosen: false,
            on: false,
            off: false,
        };
        pen.sample("", at(i), State::Rests, (OneSwatch, props));
    }
    let more = [
        ("Focus", "violet", false, State::Focus, false),
        ("Pressed", "violet", false, State::Pressed, false),
        ("Chosen", "violet", true, State::Rests, false),
        ("Chosen, focus", "paper", true, State::Focus, false),
        ("Off", "ocean", false, State::Rests, true),
    ];
    for (i, (name, palette, chosen, state, off)) in more.into_iter().enumerate() {
        let on = state != State::Rests;
        let props = OneSwatchProps {
            palette,
            chosen,
            on,
            off,
        };
        pen.sample(name, at(36 + i), state, (OneSwatch, props));
    }
    (1130.0 * k, 850.0 * k)
}

/// A controller at the widths that pages draw one at, a held button, and one that is off.
fn pads(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    let pen = Pen(c, ui, fonts, k);
    let pad = |pref, width| PadArtProps {
        pref,
        width,
        grow: false,
        state: Default::default(),
        off: false,
    };
    let kinds = [
        ("Not known", None),
        ("DualSense", Some(GamepadPref::DualSense)),
        ("Xbox", Some(GamepadPref::XboxOne)),
    ];
    for (i, (name, pref)) in kinds.into_iter().enumerate() {
        let at = [i as f64 * 270.0, 30.0, 240.0, 180.0];
        pen.sample(name, at, State::Rests, (PadArt, pad(pref, 240.0)));
    }
    let mut held = pad(Some(GamepadPref::DualSense), 480.0);
    held.state.held = vec!["A".into()];
    pen.sample(
        "Held",
        [0.0, 260.0, 480.0, 340.0],
        State::Rests,
        (PadArt, held),
    );
    let off = PadArtProps {
        off: true,
        ..pad(Some(GamepadPref::XboxOne), 240.0)
    };
    pen.sample(
        "Off",
        [540.0, 260.0, 240.0, 180.0],
        State::Rests,
        (PadArt, off),
    );
    (800.0 * k, 620.0 * k)
}

/// A library as one line of large covers, one of them without a picture.
#[component]
fn Flow(covers: Shown, at: usize) -> Element {
    rsx! {
        column { grow: true,
            column { height: 72.0 }
            Coverflow {
                titles: titles(0..60), covers, at, on: true, room: 716.0,
                onpick: |_| (), onfocus: |_| (), onstep: |_| (),
            }
        }
    }
}

#[component]
fn OnePadColumn(
    player: Option<Tag>,
    battery: Option<PadBattery>,
    art: Option<GamepadPref>,
    state: CardState,
    current: bool,
) -> Element {
    let open = player.is_none() && art.is_some();
    rsx! {
        PadColumn { player, open, battery, art, state, current,
            {match (art, player, current) {
                (Some(_), ..) => rsx! {
                    PadName { name: "Xbox Wireless Controller", line: vec![("Bluetooth".to_owned(), false), ("Battery low".to_owned(), true)] }
                    Row { label: "Identify", low: true }
                    Row { label: "Test controller", low: true, end: End::Opens }
                },
                (None, Some(player), _) => rsx! {
                    column { grow: true }
                    ColumnSays {
                        name: "Player {player.number}",
                        line: (state != CardState::Offered).then(|| "Press any button on your controller".to_owned()),
                        comes: state == CardState::Offered,
                    }
                    column { grow: true }
                },
                (None, None, false) => rsx! {
                    column { grow: true }
                    ColumnSays { icon: icons::PLUS, name: "Add a controller", line: "Pair one over Bluetooth" }
                    column { grow: true }
                },
                (None, None, true) => rsx! {
                    ColumnWaits { name: "Searching…", line: "Stops when you leave this tab" }
                    ColumnNotes {
                        lines: ["Hold the pair button until the light blinks.", "Xbox: hold the pair button on top"].map(str::to_owned).to_vec(),
                    }
                    column { grow: true }
                    PadRow {
                        id: "found",
                        name: "Mara's controller",
                        line: "Pairing…",
                        icon: icons::PAD_XBOX_ONE,
                        busy: true,
                        onpick: |()| (),
                        onfocus: |()| (),
                    }
                },
            }}
        }
    }
}

/// A controller's column in each of its states.
fn pad_columns(c: &Canvas, ui: &Frame, fonts: &Fonts, k: f64) -> (f64, f64) {
    let pen = Pen(c, ui, fonts, k);
    let of = |n: Option<u8>, art, state| OnePadColumnProps {
        player: n.map(Tag::player),
        battery: None,
        art,
        state,
        current: false,
    };
    let (xbox, pair) = (Some(GamepadPref::XboxOne), Some(GamepadPref::JoyConPair));
    let current = OnePadColumnProps {
        current: true,
        battery: Some(PadBattery {
            percent: 60,
            charging: false,
        }),
        ..of(Some(2), pair, CardState::Live)
    };
    let acting = CardState::Acting(Tag::player(3).colour);
    let searches = OnePadColumnProps {
        current: true,
        ..of(None, None, CardState::Live)
    };
    let samples = [
        ("In use", of(Some(1), xbox, CardState::Live)),
        ("Current", current),
        ("Pressed last", of(Some(3), xbox, acting)),
        ("Its place is kept", of(Some(4), xbox, CardState::Held)),
        ("Rests", of(None, xbox, CardState::Resting)),
        ("Waits", of(Some(4), None, CardState::Live)),
        ("Comes later", of(Some(5), None, CardState::Offered)),
        ("Offered", of(None, None, CardState::Offered)),
        ("Searches", searches),
    ];
    let count = samples.len() as f64;
    for (i, (name, props)) in samples.into_iter().enumerate() {
        let at = [i as f64 * 324.0, 30.0, 300.0, 460.0];
        pen.sample(name, at, State::Rests, (OnePadColumn, props));
    }
    (count * 324.0 * k, 500.0 * k)
}

/// A page of titles as a screen builds one: the room, then what it says of the title in focus, a shelf
/// whose covers open and another one, or a grid with its letters.
#[component]
fn Titles(behind: Behind, grid: bool, on: usize, narrow: bool) -> Element {
    let (list, covers) = (titles(0..60), covers(56));
    let room = behind != Behind::Nothing;
    let nothing = move |_: usize| ();
    let facts = list[on].facts.clone();
    let opens: Vec<_> = (0..12)
        .map(|i| (format!("t{i}"), wide(i, Named::Logo(Some(logo(NAMES[i]))))))
        .collect();
    let letters: Vec<String> = ('A'..='Z').map(String::from).collect();
    let heading = |words: &'static str| {
        rsx! {
            column { height: 30.0,
                text { style: Type::TILE, tone: Tone::TEXT, "{words}" }
            }
        }
    };
    let over = Pin {
        x: Align::Fill,
        y: Align::Fill,
        air: 0.0,
    };
    let (first, gap) = match narrow {
        true => (size::GRID_COVER_NARROW * 1.5, space::GRID_GAP_NARROW),
        false => (size::SHELF_OPEN_H, space::SHELF_GAP),
    };
    rsx! {
        column { grow: true, dark: room,
            Room { behind, past: [0.0; 4] }
            if grid {
                column { height: 150.0 }
                scroll { grow: true, follow: Follow::Shown(24.0),
                    column { edge: true,
                        Grid {
                            titles: list, covers, on, letters: true, words: Words::Focus,
                            onpick: nothing, onfocus: nothing,
                        }
                    }
                }
                column { pin: over,
                    column { height: 150.0 }
                    column { grow: true, fill: true,
                        Letters {
                            letters: letters.into(), at: 7, jumps: true, narrow,
                            onpick: nothing,
                        }
                    }
                    column { height: 110.0 }
                }
            } else {
                column { grow: true }
                if room {
                    column { edge: true, height: 40.0, Facts { facts, tone: Tone::TEXT } }
                }
                column { edge: true, fill: true,
                    Shelf {
                        id: "first", titles: list.clone(), covers: covers.clone(), on, height: first, gap,
                        wide: if room { Vec::new() } else { opens },
                        onpick: nothing, onfocus: nothing,
                        {heading("Played last")}
                    }
                    Shelf {
                        id: "second", titles: list, covers, words: Words::Always, gap,
                        onpick: nothing, onfocus: nothing,
                        {heading("All titles")}
                    }
                }
            }
        }
    }
}

/// `img` in small and out of focus, as a page has it.
fn blurred(img: &Pic) -> Pic {
    let mut surface = skia_safe::surfaces::raster_n32_premul((128, 72)).unwrap();
    let mut paint = fill(Color4f::new(1.0, 1.0, 1.0, 1.0));
    let edge = Rect::from_wh(128.0, 72.0);
    let tile = skia_safe::TileMode::Clamp;
    paint.set_image_filter(skia_safe::image_filters::blur((4.0, 4.0), tile, None, edge));
    let c = surface.canvas();
    c.draw_image_rect_with_sampling_options(
        &img.0,
        None,
        edge,
        crate::theme::art_sampling(),
        &paint,
    );
    c.draw_paint(&fill(Color4f::new(0.0, 0.0, 0.0, 0.68)));
    Pic(surface.image_snapshot())
}

/// The sheets of this file at k 1, on both inks and in the reduced interface, and pages of titles.
#[test]
#[ignore]
fn dump_pictures() {
    for reduced in [false, true] {
        super::dump_sheets(SHEETS, &[1.0], reduced);
    }
    let fonts = test_fonts(&[]);
    let sharp = picture(2, (1422, 600));
    let behind = Behind::Picture(sharp.clone(), Some(blurred(&sharp)), ArtKind::Wide);
    let page = |behind: &Behind, grid| TitlesProps {
        behind: behind.clone(),
        grid,
        on: 1,
        narrow: false,
    };
    let (none, wide) = (Behind::Nothing, (1422.0, 800.0));
    let cover = picture(2, (390, 585));
    let tall = Behind::Picture(cover.clone(), Some(blurred(&cover)), ArtKind::Cover);
    let phone = TitlesProps {
        narrow: true,
        ..page(&tall, false)
    };
    let pages = [
        ("shelves", "violet", wide, false, page(&none, false)),
        ("shelves-pale", "paper", wide, false, page(&none, false)),
        ("shelves-reduced", "violet", wide, true, page(&none, false)),
        ("room", "violet", wide, false, page(&behind, false)),
        ("room-pale", "paper", wide, false, page(&behind, false)),
        ("room-reduced", "violet", wide, true, page(&behind, false)),
        (
            "room-cover",
            "violet",
            wide,
            false,
            page(&Behind::Blurred(blurred(&cover)), false),
        ),
        ("room-phone", "violet", (390.0, 844.0), false, phone),
        ("grid", "violet", wide, false, page(&none, true)),
        ("grid-pale", "paper", wide, false, page(&none, true)),
    ];
    let write =
        |name: &str, id: &str, (w, h): (f64, f64), reduced: bool, of: &dyn Fn(&Pen, [f64; 4])| {
            let p = crate::palette::palette(id);
            let d = Dump::fixed((w as i32, h as i32));
            let mut surface = d.surface();
            let (r, g, b) = p.ground;
            let ground = Color4f::new(r as f32, g as f32, b as f32, 1.0);
            surface.canvas().draw_paint(&fill(ground));
            let ui = Frame::new(Ink::of(p), false, reduced, 0.0);
            of(&Pen(surface.canvas(), &ui, &fonts, 1.0), [0.0, 0.0, w, h]);
            d.save(&mut surface, &format!("page-{name}"));
        };
    for (name, id, size, reduced, props) in pages {
        write(name, id, size, reduced, &|pen, at| {
            pen.sample("", at, State::Focus, (Titles, props.clone()));
        });
    }
    for (name, id, size) in [
        ("flow", "violet", wide),
        ("flow-pale", "paper", wide),
        ("flow-phone", "violet", (390.0, 844.0)),
    ] {
        let props = FlowProps {
            covers: covers(20),
            at: 18,
        };
        write(name, id, size, false, &|pen, at| {
            pen.sample("", at, State::Focus, (Flow, props.clone()));
        });
    }
}
