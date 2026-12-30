//! Each shape of a page on a screen of its own, and where its parts stand as that gets smaller.

use super::pictures::{covers, logo, picture, titles, wide, NAMES};
use super::*;
use crate::art::pictures::{Behind, Named};
use crate::glyphs::GlyphStyle;
use crate::icons::{by_name, Icon, PAD_XBOX_ONE};
use crate::theme::{size, CardState, Fonts, Tone, Type};
use crate::view::kit::*;
use crate::widgets::framed::{Front, Words};
use crate::widgets::sheet::Shape;
use crate::widgets::{tray, Size, Tag as Player, Toward, TRAY_LEAD};
use pf_client_core::library::ArtKind;
use punktfunk_core::config::GamepadPref;
use skia_safe::Surface;

/// What stands on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Shows {
    Shelves,
    Grid,
    /// The grid while the search field is open.
    Finding,
    Sections,
    List,
    Aside,
    /// So many of them.
    Columns(usize),
    /// Columns of controllers, on two sides of a window.
    Sides,
    /// A title with a wide picture, and one that has a cover alone.
    Picture,
    Cover,
    Home,
    /// The same with a second shelf under the page.
    Waits,
    Typing,
    Pin,
    Statement,
    Says,
    Tiles,
    Hung,
}

/// What stands over it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Over {
    /// The tabs, and so many players.
    Tabs(u8),
    Title,
}

fn nothing(_: ()) {}

fn icon(name: &str) -> Icon {
    by_name(name).expect("an icon")
}

pub(crate) fn hints() -> Vec<Hint> {
    [
        (HintKey::Confirm, "Play"),
        (HintKey::Tertiary, "Details"),
        (HintKey::Secondary, "Options"),
        (HintKey::Shoulders, "Tabs"),
        (HintKey::Back, "Back"),
    ]
    .map(|(key, label)| Hint::new(key, label))
    .into()
}

fn words(all: &[&str]) -> Vec<String> {
    all.iter().map(|w| (*w).to_owned()).collect()
}

fn host_mark() -> Mark {
    Mark::Host {
        name: "Living Room PC".into(),
        os: "windows".into(),
        on: Some(true),
    }
}

/// The bar as the shell has it.
#[component]
pub(crate) fn Top(over: Over, on_picture: bool) -> Element {
    let players = match over {
        Over::Tabs(n) => n,
        Over::Title => 1,
    };
    let pads = Pads {
        icon: PAD_XBOX_ONE,
        name: "Xbox Wireless Controller".into(),
        battery: None,
        players: (1..=players).map(Player::player).collect(),
    };
    let host = OnHost {
        name: "Living Room PC".into(),
        os: "windows".into(),
        on: Some(true),
    };
    let person = Person {
        name: "Mara".into(),
        accent: Some("#5b8cff".into()),
        picture: None,
    };
    let tabs = match over {
        Over::Tabs(_) => words(&["Home", "Games", "Controllers", "Settings"]),
        Over::Title => Vec::new(),
    };
    rsx! {
        Bar {
            tabs, at: 0, pads, host, person, on_picture,
            ontab: |_| {}, onpick: nothing, onpads: nothing, onhost: nothing, onperson: nothing,
            TitleLine {
                mark: host_mark(),
                name: "Living Room PC",
                state: words(&["Online", "Windows", "192.168.1.20"]),
                online: true,
            }
        }
    }
}

/// A whole screen: the bar, the page, the legend.
#[component]
pub(crate) fn Screen(shows: Shows, over: Over) -> Element {
    let on_picture = matches!(
        shows,
        Shows::Picture | Shows::Cover | Shows::Home | Shows::Waits
    );
    let sheet = matches!(shows, Shows::Tiles | Shows::Hung);
    // A sheet has its own.
    let hints = if sheet { Vec::new() } else { hints() };
    rsx! {
        Root {
            bar: rsx! { Top { over, on_picture } },
            legend: rsx! {
                column { dark: on_picture, Legend { hints, glyphs: GlyphStyle::Letters } }
            },
            Shown { shows }
        }
        if sheet {
            Upper { shows }
        }
    }
}

fn row(id: &str, label: &str, value: &str, end: End) -> Element {
    rsx! {
        Row { id: id.to_owned(), label: label.to_owned(), value: value.to_owned(), end, onpick: nothing }
    }
}

/// A group of rows under a heading, `name` the first part of their ids.
fn group(name: &str, heading: &str) -> Element {
    rsx! {
        column { fill: true,
            Heading { words: heading.to_owned() }
            Card {
                {row(&format!("{name} 0"), "Start in", "Home", End::Steps)}
                {row(&format!("{name} 1"), "Home layout", "Picture", End::Steps)}
                {row(&format!("{name} 2"), "Wake the host", "On", End::Switch(true))}
                {row(&format!("{name} 3"), "Reduce motion", "Off", End::Switch(false))}
                {row(&format!("{name} 4"), "Name of this device", "deck", End::Opens)}
            }
        }
    }
}

fn explains() -> ExplainerProps {
    let words = "Picture fills Home with the picture of the title in focus. Rows keeps your \
                 background and shows more titles at once.";
    ExplainerProps::builder()
        .title("Home layout".to_owned())
        .words(words.to_owned())
        .children(rsx! {
            Pairs { pairs: vec![("Set for".to_owned(), "This device".to_owned())] }
        })
        .build()
}

fn pills(labels: &[&str], first: &str, chosen: bool) -> Element {
    let pill = |(i, label): (usize, &&str)| {
        rsx! {
            Pill {
                key: "{label}", id: format!("{first} {i}"), label: label.to_string(), chosen: chosen && i == 0, size: Size::Filter,
                onpress: nothing,
            }
        }
    };
    rsx! { {labels.iter().enumerate().map(pill)} }
}

fn search() -> Query {
    Query {
        hint: "Search".into(),
        text: String::new(),
        key: Some(HintKey::Secondary),
        glyphs: GlyphStyle::Letters,
        typing: None,
        found: String::new(),
    }
}

fn facts() -> Element {
    rsx! {
        Facts { facts: words(&["Played 2 hours ago", "41 hours", "Adventure"]), style: Type::CAPTION, tone: Tone::TEXT }
    }
}

fn actions() -> Element {
    rsx! {
        Button { id: "play", label: "Play", icon: icon("play"), first: true, large: true, autofocus: true, onpress: nothing }
        Button { id: "favorite", label: "Add to favorites", icon: icon("star"), large: true, onpress: nothing }
        Button { id: "link", label: "Copy link", icon: icon("link"), large: true, onpress: nothing }
    }
}

fn shelf(id: &str, heading: Option<&str>, height: f64, wide_ones: bool) -> Element {
    let named = |i: usize| Named::Logo(Some(logo(NAMES[i])));
    let wides = (0..2).map(|i| (format!("t{i}"), wide(i, named(i))));
    rsx! {
        Shelf {
            id: id.to_owned(),
            heading: heading.map(str::to_owned),
            titles: titles(0..14),
            covers: covers(12),
            on: 0,
            wide: if wide_ones { wides.collect() } else { Vec::new() },
            height,
            words: if wide_ones { Words::Focus } else { Words::Never },
            onpick: |_| {},
            onfocus: |_| {},
        }
    }
}

/// The page itself.
#[component]
fn Shown(shows: Shows) -> Element {
    let past = [0.0, size::BAR_BAND, 0.0, size::LEGEND_BAND];
    let behind = Behind::Picture(picture(0, (1280, 720)), None, ArtKind::Wide);
    match shows {
        Shows::Shelves => rsx! {
            BrowsePage {
                {shelf("one", Some("Continue"), size::SHELF_OPEN_H, true)}
                {shelf("two", Some("Recently added"), size::SHELF_H, false)}
            }
        },
        Shows::Grid => {
            let letters = Index {
                letters: ('A'..='Z').map(String::from).collect(),
                at: Some(7),
                jumps: false,
                rail: true,
            };
            rsx! {
                BrowsePage {
                    search: search(),
                    filters: pills(&["All", "Installed", "Favorites", "Controller", "Two players"], "filter", true),
                    options: pills(&["Name"], "option", false),
                    more: rsx! { Pill { id: "more", size: Size::Filter, lead: Lead::Icon(icon("sliders-horizontal")), onpress: nothing } },
                    letters,
                    Grid {
                        titles: titles(0..40), covers: covers(40), on: 2, letters: true, words: Words::Focus,
                        onpick: |_| {}, onfocus: |_| {},
                    }
                }
            }
        }
        Shows::Finding => {
            let open = Query {
                text: "red".into(),
                typing: Some(Typing::default()),
                found: "3 of 412".into(),
                ..search()
            };
            rsx! {
                BrowsePage {
                    search: open,
                    filters: pills(&["All", "Favorites"], "filter", true),
                    options: pills(&["Name"], "option", false),
                    Grid {
                        titles: titles(0..3), covers: covers(3), words: Words::Always,
                        onpick: |_| {}, onfocus: |_| {},
                    }
                }
            }
        }
        Shows::Sections => rsx! {
            SectionsPage {
                id: "sections",
                labels: words(&["General", "Display", "Audio", "Input", "Controllers"]),
                at: 1,
                ontab: |_| {},
                onpick: nothing,
                explains: explains(),
                {group("rows", "On this device")}
                {group("more", "On every device")}
            }
        },
        Shows::List => rsx! {
            ListPage { explains: explains(), {group("rows", "On this device")} }
        },
        Shows::Aside => rsx! {
            ListPage {
                aside: rsx! {
                    column { id: "aside", fill: true, Card { height: 240.0 } }
                },
                {group("rows", "On this device")}
            }
        },
        Shows::Columns(n) => {
            let names = ["Mara", "Jonas Reed", "Kid", "Guest", "Mara", "Kid"];
            let column = |i: usize| {
                let of = rsx! {
                    Card { grow: true,
                        {row(&format!("of {i}"), names[i], "Ready", End::Opens)}
                        {row(&format!("low {i}"), "Screen", "Automatic", End::Steps)}
                    }
                };
                (i.to_string(), of)
            };
            rsx! { ColumnsPage { columns: (0..n).map(column).collect::<Vec<_>>() } }
        }
        Shows::Sides => {
            let pads = [
                GamepadPref::XboxOne,
                GamepadPref::DualSense,
                GamepadPref::JoyConPair,
            ];
            let column = |i: usize| {
                let of = match pads.get(i) {
                    Some(pref) => rsx! {
                        PadColumn { player: Player::player(i as u8 + 1), art: *pref, current: i == 0,
                            {row(&format!("of {i}"), "Identify", "", End::None)}
                        }
                    },
                    None => rsx! { PadColumn { state: CardState::Offered } },
                };
                (i.to_string(), of)
            };
            let head = |i: usize, name: &str, person: Option<&str>| {
                rsx! {
                    column { id: "head {i}", fill: true,
                        SideHead { name, person: person.map(str::to_owned), plays: person.map(|_| "Plays as Mara on Living Room PC".to_owned()) }
                    }
                }
            };
            rsx! {
                ColumnsPage {
                    columns: (0..4).map(column).collect::<Vec<_>>(),
                    heads: vec![(2, head(0, "This side", None)), (1, head(1, "Right side", Some("Mara")))],
                }
            }
        }
        Shows::Picture | Shows::Cover => {
            let cover = Front::Picture(picture(0, (464, 696)));
            let block = |i: usize| {
                let name = ["About", "Details", "On Living Room PC"][i];
                let pairs = vec![
                    ("Time played".to_owned(), "41 hours".to_owned()),
                    ("Preset".to_owned(), "Default".to_owned()),
                ];
                (
                    name.to_owned(),
                    rsx! { column { id: "block {i}", fill: true, Pairs { pairs } } },
                )
            };
            let alone = shows == Shows::Cover;
            rsx! {
                PicturePage {
                    behind: if alone { Behind::Blurred(picture(0, (128, 72))) } else { behind },
                    past,
                    name: NAMES[0],
                    logo: (!alone).then(|| logo(NAMES[0])),
                    cover: alone.then_some(cover),
                    facts: facts(),
                    actions: actions(),
                    Blocks { blocks: (0..3).map(block).collect::<Vec<_>>() }
                }
            }
        }
        Shows::Home | Shows::Waits => rsx! {
            PicturePage {
                behind, past, name: NAMES[0], logo: logo(NAMES[0]), facts: facts(),
                rows: (shows == Shows::Waits).then(|| rsx! { Leading { {shelf("two", Some("Recently added"), size::SHELF_LOW_H, false)} } }),
                {shelf("one", None, size::SHELF_LOW_H, false)}
            }
        },
        Shows::Typing | Shows::Pin => {
            let pin = shows == Shows::Pin;
            rsx! {
                TypingPage {
                    heading: if pin { "PIN" } else { "Address" },
                    text: if pin { "47" } else { "192.168.1." },
                    pin,
                    typing: if pin { Typing::pin() } else { Typing::default() },
                    ontyped: |_| {},
                    Card {
                        {row("rows 0", "Name", "Living Room PC", End::Opens)}
                        {row("rows 1", "Address", "192.168.1.", End::Opens)}
                    }
                    row { Button { id: "add", label: "Add host", large: true, onpress: nothing } }
                }
            }
        }
        Shows::Says => rsx! {
            SaysPage {
                icon: "moon", quiet: true,
                sentence: "Living Room PC sleeps",
                line: "Wake it to see its games.",
                acts: vec![
                    Act { id: "wake", label: "Wake", icon: Some("power") },
                    Act { id: "details", label: "Details", icon: None },
                ],
                on: 0,
                onpress: |_| (), onfocus: |_| (),
            }
        },
        Shows::Statement | Shows::Tiles | Shows::Hung => rsx! {
            StatementPage {
                column { id: "said", fill: true,
                    Statement {
                        sentence: "No host is near",
                        line: "Start Punktfunk on the computer that has your games, or add it by its address.",
                        Button { id: "add", label: "Add a host", first: true, large: true, onpress: nothing }
                    }
                }
            }
        },
    }
}

/// A sheet over it.
#[component]
fn Upper(shows: Shows) -> Element {
    let tile = |i: usize| {
        let label = [
            "Statistics",
            "Microphone",
            "Keyboard",
            "Pointer",
            "Split screen",
        ][i];
        TileSpec {
            id: Some(format!("tile {i}")),
            value: Some("Off".to_owned()),
            ..TileSpec::new(icon("gauge"), label)
        }
    };
    match shows {
        Shows::Tiles => rsx! {
            Sheet {
                title: "Living Room PC", width: 736.0, shape: Shape::Tiles,
                tiles: (0..5).map(tile).collect::<Vec<_>>(),
                onclose: nothing,
            }
        },
        _ => rsx! {
            Sheet {
                title: "Hosts", width: 460.0, shape: Shape::Rows, place: Place::Hung, clear: 72.0,
                onclose: nothing,
                {row("sheet 0", "Living Room PC", "Online", End::Check)}
                {row("sheet 1", "Study", "Asleep", End::None)}
            }
        },
    }
}

/// A screen of `w` by `h` that shows this, drawn on `surface` at rest.
pub(crate) fn draw(
    surface: &mut Surface,
    (ui, fonts): (&Frame, &Fonts),
    (w, h): (f32, f32),
    shows: Shows,
    over: Over,
) -> Host<ScreenProps> {
    let mut host = Host::new(Screen);
    let props = ScreenProps { shows, over };
    let rect = Rect::from_wh(w, h);
    let frame = |host: &mut Host<ScreenProps>, canvas: &skia_safe::Canvas| {
        let same = |_: &mut Host<ScreenProps>, (): ()| props.clone();
        let (p, dt) = (props.clone(), 1.0 / 60.0);
        Host::frame(host, |h| h, p, canvas, ui, fonts, rect, 1.0, dt, same);
    };
    let mut aside = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
    (0..90).for_each(|_| frame(&mut host, aside.canvas()));
    frame(&mut host, surface.canvas());
    // As the shell has its trays over what a page scrolls, at the foot only under words.
    let (top, mut foot) = host.tree().trays();
    if host.tree().runs_on().over[1] == 0.0 {
        foot = 0.0;
    }
    for (at, toward) in [
        (Rect::from_wh(w, top), Toward::Top),
        (Rect::from_ltrb(0.0, h - foot, w, h), Toward::Bottom),
    ] {
        tray(surface.canvas(), ui, at, toward, 1.0, 1.0);
    }
    (host.tree()).draw_over(surface.canvas(), ui, fonts, 1.0, 0.0);
    host
}

/// Where the parts of a screen stand, and the words on it.
struct Stands {
    places: Vec<(String, Rect)>,
    words: Vec<String>,
}

impl Stands {
    fn of(size: (i32, i32), shows: Shows, over: Over) -> Stands {
        let fonts = crate::theme::test_fonts(&[]);
        let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
        let ui = Frame::new(Frame::default().ink, true, false, 0.0);
        crate::textprobe::set_bare(true);
        crate::textprobe::begin();
        let room = (size.0 as f32, size.1 as f32);
        let host = draw(&mut surface, (&ui, &fonts), room, shows, over);
        let words = crate::textprobe::end().into_iter().map(|run| run.text);
        crate::textprobe::set_bare(false);
        let all = host.peek().stand();
        Stands {
            places: all.into_iter().map(|(_, id, r, _)| (id, r)).collect(),
            words: words.collect(),
        }
    }

    fn page(size: (i32, i32), shows: Shows) -> Stands {
        Stands::of(size, shows, Over::Tabs(1))
    }

    /// All that is drawn in the node called `id`.
    fn find(&self, id: &str) -> Option<Rect> {
        let own = self.places.iter().filter(|(name, _)| name == id);
        own.map(|(_, r)| *r).reduce(Rect::join2)
    }

    #[track_caller]
    fn at(&self, id: &str) -> Rect {
        self.find(id).unwrap_or_else(|| panic!("{id} is not there"))
    }

    fn says(&self, words: &str) -> bool {
        self.words.iter().any(|w| w.starts_with(words))
    }
}

const WIDE: (i32, i32) = (1280, 800);
const MEDIUM: (i32, i32) = (800, 800);
const NARROW: (i32, i32) = (390, 844);
const SHORT: (i32, i32) = (844, 390);

/// The page's own top and foot. A narrow legend stands lower.
fn ends((w, h): (i32, i32)) -> (f32, f32) {
    let low = if w < 600 { 6.0 } else { 0.0 };
    let foot = h as f32 - size::LEGEND_BAND as f32 + low;
    (size::BAR_BAND as f32, foot)
}

/// A shape hears its room in the frame that it is first drawn in, and what stands in it hears its own
/// after that. All of it is in place before the frame is painted.
#[test]
fn a_page_is_complete_in_its_first_frame() {
    let fonts = crate::theme::test_fonts(&[]);
    let ui = Frame::default();
    let mut aside = skia_safe::surfaces::raster_n32_premul((1, 1)).unwrap();
    for shows in [
        Shows::Shelves,
        Shows::Grid,
        Shows::Finding,
        Shows::Sections,
        Shows::Columns(4),
        Shows::Cover,
        Shows::Home,
        Shows::Typing,
        Shows::Tiles,
        Shows::Hung,
    ] {
        for size in [WIDE, NARROW, SHORT] {
            let mut host = Host::new(Screen);
            let props = ScreenProps {
                shows,
                over: Over::Tabs(1),
            };
            let rect = Rect::from_wh(size.0 as f32, size.1 as f32);
            let layouts = [0; 2].map(|_| {
                let same = |_: &mut Host<ScreenProps>, (): ()| props.clone();
                let (p, canvas) = (props.clone(), aside.canvas());
                Host::frame(
                    &mut host,
                    |h| h,
                    p,
                    canvas,
                    &ui,
                    &fonts,
                    rect,
                    1.0,
                    0.0,
                    same,
                );
                host.tree().last().layouts
            });
            assert_eq!(layouts[1], 0, "{shows:?} {size:?}: {layouts:?}");
        }
    }
}

#[test]
fn the_sections_go_over_the_rows_and_the_explainer_under_them() {
    let wide = Stands::page(WIDE, Shows::Sections);
    let [sections, rows, explains] = ["sections", "rows 0", "explainer"].map(|id| wide.at(id));
    assert_eq!((sections.left, sections.width()), (26.0, 220.0));
    assert!(sections.right < rows.left && rows.right < explains.left);
    assert_eq!((rows.left, explains.right), (296.0 + 8.0, 1240.0));
    assert!(wide.says("Set for"));

    let medium = Stands::page(MEDIUM, Shows::Sections);
    let [sections, rows, explains] = ["sections", "rows 0", "explainer"].map(|id| medium.at(id));
    assert_eq!((sections.left, sections.width()), (26.0, 190.0));
    assert_eq!((rows.left, rows.right), (240.0 + 8.0, 760.0 - 8.0));
    assert_eq!((explains.left, explains.bottom), (40.0, ends(MEDIUM).1));
    assert!(!medium.says("Set for"), "the words alone");

    let narrow = Stands::page(NARROW, Shows::Sections);
    let [sections, rows, explains] = ["sections", "rows 0", "explainer"].map(|id| narrow.at(id));
    assert_eq!(sections.height(), 34.0);
    assert!(sections.bottom < rows.top && rows.bottom < explains.top);
    assert_eq!((rows.left, rows.right), (28.0, 362.0));
    assert_eq!((explains.left, explains.right), (20.0, 370.0));
}

#[test]
fn a_list_keeps_what_explains_and_leaves_out_what_shows() {
    let [wide, medium] = [WIDE, MEDIUM].map(|size| Stands::page(size, Shows::List));
    assert!(wide.at("rows 0").right < wide.at("explainer").left);
    assert_eq!(medium.at("rows 0").right, 752.0);
    assert!(medium.at("explainer").top > medium.at("rows 0").bottom);

    let [wide, medium] = [WIDE, MEDIUM].map(|size| Stands::page(size, Shows::Aside));
    assert!(wide.at("rows 0").right < wide.at("aside").left);
    assert_eq!(wide.at("aside").right, 1240.0);
    assert!(medium.find("aside").is_none());
}

#[test]
fn columns_share_the_width_then_run_past_the_edge() {
    let column = |s: &Stands, i: usize| s.at(&format!("column {i}"));
    let three = Stands::page(WIDE, Shows::Columns(3));
    assert_eq!(
        (column(&three, 0).left, column(&three, 2).right),
        (40.0, 1240.0)
    );
    assert_eq!(
        (column(&three, 0).top, column(&three, 0).bottom),
        ends(WIDE)
    );
    let two = Stands::page(WIDE, Shows::Columns(2));
    assert_eq!(column(&two, 0).width(), size::COLUMN_MAX as f32);

    let medium = Stands::page(MEDIUM, Shows::Columns(4));
    assert_eq!(column(&medium, 1).left - column(&medium, 0).right, 16.0);
    assert_eq!(column(&medium, 0).width(), size::COLUMN as f32);
    assert!(column(&medium, 2).right > 800.0);

    let narrow = Stands::page(NARROW, Shows::Columns(3));
    assert_eq!(
        (column(&narrow, 0).left, column(&narrow, 1).left),
        (20.0, 332.0)
    );

    let short = Stands::page(SHORT, Shows::Columns(3));
    assert_eq!(column(&short, 0).height(), 604.0, "it keeps its height");
}

/// A heading stands over its columns and is as wide as they are. All columns start under it, and their
/// feet stay where they are.
#[test]
fn a_heading_stands_over_its_columns() {
    let s = Stands::page(WIDE, Shows::Sides);
    let [one, two, three] = [0, 1, 2].map(|i| s.at(&format!("column {i}")));
    let [first, second] = [0, 1].map(|i| s.at(&format!("head {i}")));
    assert_eq!((first.left, first.right), (one.left, two.right));
    assert_eq!((second.left, second.right), (three.left, three.right));
    let (top, foot) = ends(WIDE);
    assert_eq!((first.top, one.top, one.bottom), (top, top + 56.0, foot));
    assert_eq!(s.at("column 3").top, one.top, "one with no heading too");
    let row = |i: usize| s.at(&format!("of {i}"));
    assert_eq!(row(0).bottom, one.bottom - 8.0);
    assert_eq!(row(0).left, one.left + 8.0);
}

#[test]
fn a_page_of_titles_folds_its_filters() {
    let wide = Stands::page(WIDE, Shows::Grid);
    let [search, filter, option] = ["search", "filter 0", "option 0"].map(|id| wide.at(id));
    assert_eq!(
        (search.left, search.top, search.width()),
        (40.0, ends(WIDE).0, 250.0)
    );
    assert!(search.right < filter.left && option.right == 1240.0);
    assert!(wide.find("more").is_none());
    let first = wide.at("t0");
    assert_eq!((first.left, first.top), (40.0, search.bottom + 32.0));

    let narrow = Stands::page(NARROW, Shows::Grid);
    let [search, more, filter] = ["search", "more", "filter 0"].map(|id| narrow.at(id));
    assert_eq!((search.left, more.right), (20.0, 370.0));
    assert!(filter.top > search.bottom && filter.left == 20.0);
    assert!(narrow.find("option 0").is_none());
    assert!(narrow.at("t0").top > filter.bottom);

    let short = Stands::page(SHORT, Shows::Grid);
    assert!(
        short.at("t2").top - short.at("search").bottom > 30.0,
        "it goes up with them"
    );
}

/// The keys stand beside what the search finds, and under it where the screen is not wide. They cover
/// none of it, and no filter is left to go to.
#[test]
fn an_open_search_field_has_its_keys_by_the_titles() {
    for (size, beside) in [
        (WIDE, true),
        (MEDIUM, false),
        (NARROW, false),
        (SHORT, true),
    ] {
        let s = Stands::page(size, Shows::Finding);
        let [field, first, last, keys] = ["search", "t0", "t2", "key 0 0"].map(|id| s.at(id));
        assert!(
            s.says("3 of 412") && s.find("filter 0").is_none(),
            "{size:?}"
        );
        assert!(field.bottom < first.top, "{size:?}");
        match beside {
            true => {
                assert!(last.right < keys.left, "{size:?}: {last:?} {keys:?}");
                let end = s.at("key 0 9").right;
                assert!(
                    end <= size.0 as f32 - 40.0,
                    "{size:?}: {end} keeps the margin"
                );
            }
            false => assert!(keys.top > first.top, "{size:?}: {first:?} {keys:?}"),
        }
        assert!(
            s.at("key 4 0").bottom <= ends(size).1 + 8.0,
            "{size:?}: {:?}",
            s.at("key 4 0")
        );
    }
}

#[test]
fn a_shelf_is_lower_on_a_narrow_screen() {
    let high = |size| {
        let s = Stands::page(size, Shows::Shelves);
        ["one t2", "two t2"].map(|id| s.at(id).height())
    };
    assert_eq!(high(MEDIUM), [240.0, 225.0]);
    assert_eq!(high(NARROW), [169.0, 186.0]);
}

#[test]
fn a_title_stands_at_the_foot_of_its_picture() {
    let foot = |s: &Stands| [0, 1, 2].map(|i| s.at(&format!("block {i}")).bottom);
    let wide = Stands::page(WIDE, Shows::Picture);
    assert!(foot(&wide).iter().all(|y| *y == ends(WIDE).1 - 38.0));
    let [a, b] = [0, 1].map(|i| wide.at(&format!("block {i}")));
    assert!(a.right < b.left && a.top == b.top);
    assert_eq!(wide.at("play").left, 40.0);

    let narrow = Stands::page(NARROW, Shows::Picture);
    let [a, b] = [0, 1].map(|i| narrow.at(&format!("block {i}")));
    assert_eq!((a.left, b.left), (20.0, 20.0));
    assert!(a.bottom < b.top, "under each other");

    let wide = Stands::page(WIDE, Shows::Cover);
    let [cover, play] = ["cover", "play"].map(|id| wide.at(id));
    assert_eq!((cover.left, cover.width()), (40.0, 232.0));
    assert_eq!((play.left, play.bottom), (312.0, cover.bottom));
    let narrow = Stands::page(NARROW, Shows::Cover);
    assert!(narrow.find("cover").is_none(), "it is the room there");
    let (short, (top, end)) = (Stands::page(SHORT, Shows::Cover), ends(SHORT));
    assert_eq!(short.at("cover").height(), end - top - 38.0);

    // The logo and the name are as high as they are drawn, right over the facts.
    for (size, most) in [(WIDE, 380.0), (MEDIUM, 380.0), (NARROW, 288.0)] {
        let [with, without] = [Shows::Picture, Shows::Cover].map(|shows| {
            let s = Stands::page(size, shows);
            (s.at("name"), s.at("play").top)
        });
        assert!(with.0.width() <= most, "{size:?}: {:?}", with.0);
        assert!(without.0.height() > 30.0, "{size:?}: {:?}", without.0);
        let [a, b] = [with, without].map(|(name, play)| play - name.bottom);
        assert_eq!(a, b, "{size:?}");
    }

    for (size, high, foot) in [(WIDE, 204.0, 4.0), (NARROW, 162.0, 0.0)] {
        let first = Stands::page(size, Shows::Home).at("one t0");
        assert_eq!((first.bottom, first.height()), (ends(size).1 - foot, high));
    }
    // With rows under it, on the lowest screen that is not short.
    let least = (1066, crate::theme::LAYOUT_LEAST_H as i32);
    let first = Stands::page(least, Shows::Waits).at("one t0");
    assert_eq!(first.bottom, ends(least).1 - 4.0);

    let low = Stands::page(SHORT, Shows::Picture);
    assert!(low.at("play").bottom < ends(SHORT).1, "focus is in view");
}

#[test]
fn the_keys_stand_beside_the_rows_or_under_them() {
    let wide = Stands::page(WIDE, Shows::Typing);
    let [rows, field, keys] = ["rows 0", "field", "key 0 0"].map(|id| wide.at(id));
    assert_eq!(
        (rows.left, field.right, field.width()),
        (48.0, 1240.0, 602.0)
    );
    assert!(keys.top > field.bottom && keys.left >= field.left);
    let pin = Stands::page(WIDE, Shows::Pin);
    let [pad, words] = [&pin, &wide].map(|s| s.at("field"));
    assert_eq!(pad.width(), 344.0);
    assert_eq!(pad.center_x(), words.center_x());
    // The lowest screen that has the keys beside the rows.
    let low = (1066, crate::theme::LAYOUT_LEAST_H as i32);
    let pin = Stands::page(low, Shows::Pin);
    let last = pin.at("key 3 0");
    assert!(last.bottom + 8.0 <= ends(low).1, "{last:?}");

    for size in [MEDIUM, NARROW] {
        let s = Stands::page(size, Shows::Typing);
        assert!(s.at("field").top > s.at("add").bottom, "{size:?}");
        assert!(s.at("field").right <= size.0 as f32 - 20.0, "{size:?}");
    }
}

#[test]
fn a_statement_stands_above_the_middle_until_it_has_no_room() {
    for (size, left) in [(WIDE, 40.0), (MEDIUM, 40.0), (NARROW, 20.0)] {
        let s = Stands::page(size, Shows::Statement);
        let said = Rect::join2(s.at("said"), s.at("add"));
        let (top, foot) = ends(size);
        assert_eq!(said.left, left, "{size:?}");
        let [over, under] = [said.top - top, foot - said.bottom];
        assert!(
            over > 30.0 && under > 1.5 * over,
            "{size:?}: {over} {under}"
        );
    }
    let short = Stands::page(SHORT, Shows::Statement);
    assert!(short.at("add").bottom <= ends(SHORT).1);
}

/// The mark's page keeps its buttons over the legend and the first one in focus.
#[test]
fn a_page_that_says_one_thing_has_its_buttons_in_the_middle() {
    for size in [WIDE, MEDIUM, NARROW, SHORT] {
        let s = Stands::page(size, Shows::Says);
        assert!(s.says("Living Room PC sleeps"), "{size:?}");
        let both = Rect::join2(s.at("wake"), s.at("details"));
        assert!((both.center_x() - size.0 as f32 / 2.0).abs() < 1.0);
        assert!(both.bottom <= ends(size).1, "{size:?}: {both:?}");
    }
}

#[test]
fn a_sheet_goes_to_the_foot_and_folds_its_tiles() {
    let hung = Stands::page(WIDE, Shows::Hung).at("sheet 0");
    assert_eq!((hung.right, hung.width()), (1240.0 - 8.0, 460.0 - 16.0));
    let narrow = Stands::page(NARROW, Shows::Hung);
    let low = Rect::join2(narrow.at("sheet 0"), narrow.at("sheet 1"));
    assert_eq!((low.left, low.right), (16.0, 374.0));
    assert!(low.bottom > 844.0 - 40.0);

    for (size, across, high) in [
        (WIDE, 4, size::TILE_H),
        (NARROW, 2, size::TILE_H),
        (SHORT, 3, size::TILE_FLAT_H),
    ] {
        let s = Stands::page(size, Shows::Tiles);
        let tile = |i: usize| s.at(&format!("tile {i}"));
        assert_eq!(tile(0).top, tile(across - 1).top, "{size:?}");
        assert!(tile(across).top > tile(0).top, "{size:?}");
        assert_eq!(f64::from(tile(0).height()), high, "{size:?}");
        assert_eq!(tile(0).width(), tile(4).width(), "{size:?}");
    }
}

/// A sheet of tiles is as wide as a narrow screen and stands at its foot. On a wide one it stands in the
/// middle.
#[test]
fn tiles_stand_at_the_foot_of_a_narrow_screen() {
    let of = |size| {
        let s = Stands::page(size, Shows::Tiles);
        Rect::join2(s.at("tile 0"), s.at("tile 4"))
    };
    let low = of(NARROW);
    let second = Stands::page(NARROW, Shows::Tiles).at("tile 1");
    let side = 8.0 + Shape::Tiles.inset() as f32;
    assert_eq!((low.left, second.right), (side, 390.0 - side));
    // The keys and the air under them are lower than a tile.
    assert!(844.0 - low.bottom < size::TILE_H as f32, "{low:?}");
    let wide = of(WIDE);
    assert!(wide.center_y() < 440.0 && wide.left > 200.0, "{wide:?}");
}

#[test]
fn the_bar_steps_down_with_the_screen() {
    let of = |size, over| Stands::of(size, Shows::Statement, over);
    let named = |s: &Stands| ["Xbox Wireless", "Living Room PC"].map(|w| s.says(w));

    let wide = of(WIDE, Over::Tabs(1));
    assert_eq!(named(&wide), [true, true]);
    let [tab, pads, host, person] = ["tab 0", "pads", "host", "person"].map(|id| wide.at(id));
    assert_eq!((tab.left + 10.0, person.right), (40.0, 1240.0));
    assert_eq!((tab.center_y(), person.center_y()), (42.0, 42.0));
    assert!(pads.right < host.left && host.right < person.left);
    let two = of(WIDE, Over::Tabs(2));
    assert_eq!(
        named(&two),
        [false, true],
        "the players' numbers in its place"
    );

    let medium = of(MEDIUM, Over::Tabs(1));
    assert_eq!(named(&medium), [false, false]);
    assert!(medium.at("host").width() < host.width() / 2.0);

    let narrow = of(NARROW, Over::Tabs(1));
    assert_eq!(named(&narrow), [false, true]);
    let four = of(NARROW, Over::Tabs(4));
    assert_eq!(four.at("person").right, 370.0, "the host's name gives way");
    assert_eq!(four.at("host").left - four.at("pads").right, 10.0);
    let [tab, pads, person] = ["tab 0", "pads", "person"].map(|id| narrow.at(id));
    assert!(tab.top > pads.bottom, "a row of their own");
    assert_eq!(
        (pads.left, person.right, tab.left + 8.0),
        (20.0, 370.0, 20.0)
    );

    let pushed = of(WIDE, Over::Title);
    assert!(pushed.says("Online") && pushed.find("tab 0").is_none());
    assert_eq!(named(&pushed), [true, true]);
    let pushed = of(NARROW, Over::Title);
    assert!(pushed.says("Online") && pushed.find("person").is_none());
}

#[test]
fn the_legend_drops_the_tabs_and_keeps_the_way_back() {
    let left = |size| {
        let s = Stands::page(size, Shows::Statement);
        let there = ["Play", "Details", "Options", "Tabs", "Back"].map(|hint| s.says(hint));
        (there, s.at("legend"))
    };
    let [(wide, at), (narrow, low)] = [WIDE, NARROW].map(left);
    assert_eq!(wide, [true; 5]);
    assert_eq!(narrow, [true, true, true, false, true]);
    assert_eq!((at.left, at.bottom, at.height()), (28.0, 780.0, 48.0));
    assert_eq!((low.left, low.bottom), (10.0, 830.0));
    assert!(low.right <= 380.0);
}

/// The rows under a picture's page start under the screen. On a narrow one the first shows its heading
/// clear of the legend's tray, and what leads the page stands over that.
#[test]
fn a_narrow_page_shows_that_rows_wait_under_it() {
    let narrow = Stands::page(NARROW, Shows::Waits);
    let (_, foot) = ends(NARROW);
    let [one, two] = ["one t0", "two t0"].map(|id| narrow.at(id));
    assert!(one.bottom < foot - TRAY_LEAD as f32 - 20.0, "{one:?}");
    assert!(two.top < foot && narrow.says("Recently added"), "{two:?}");
    let wide = Stands::page(WIDE, Shows::Waits);
    assert!(wide.at("two t0").top > 800.0 && !wide.says("Recently added"));
}

/// Hints that have no room in a legend as wide as a phone, down to two that have none.
fn wordy_legend(_: ()) -> Element {
    let hints = [
        (HintKey::Confirm, "Continue to where the search was"),
        (HintKey::Tertiary, "Details"),
        (HintKey::Back, "Clear the search"),
        (HintKey::Menu, "Map"),
    ];
    let hints = hints.map(|(key, label)| Hint::new(key, label)).to_vec();
    rsx! {
        column { width: 390.0,
            Row { id: "over", label: "Over" }
            Legend { hints }
        }
    }
}

/// A legend with no room for the first hint and Back keeps the two, and shortens the longer one.
#[test]
fn a_legend_too_narrow_for_two_hints_cuts_the_longer() {
    let mut host = super::pieces::at_rest(wordy_legend, "over");
    let said = super::pieces::words(&mut host);
    let there: Vec<(&str, bool)> = said.iter().map(|r| (r.text.as_str(), r.cut)).collect();
    let [_, _, (first, true), _, ("Clear the search", false)] = there[..] else {
        panic!("{there:?}");
    };
    assert!(
        first.starts_with("Continue to") && first.ends_with('\u{2026}'),
        "{first}"
    );
}
