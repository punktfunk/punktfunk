//! The pieces a page is made of, as a pad and a pointer meet them.

use super::*;
use crate::view::kit::{Act, SaysPage, Statement, Swatch, Tile};
use crate::view::kit::{Button, Card, Chip, End, Mark, Menu, Pairs, Place, Row, Sections, Sheet};
use crate::widgets::sheet::Shape;

/// What was asked for, in the order it was.
#[derive(Default)]
struct Page {
    did: Vec<String>,
    section: usize,
    /// The first button waits, and its spinner turns.
    waits: bool,
    over: Option<Over>,
}

/// What lies over the page.
#[derive(Clone, Copy, PartialEq)]
enum Over {
    /// A menu with its corner here, with this many more rows than three.
    Menu(f64, f64, usize),
    /// A sheet at the right, under a band this high.
    Hung(f64),
}

#[derive(Debug)]
enum Did {
    Section(usize),
    Else(String),
}

fn did(what: impl Into<String>) {
    send(Did::Else(what.into()));
}

impl ScreenState for Page {
    type Msg = Did;

    fn step(&mut self, msg: Did, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Did::Section(i) => self.section = i,
            Did::Else(what) => self.did.push(what),
        }
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        "Page".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

#[component]
fn Sheets(section: usize, waits: bool, over: Option<Over>) -> Element {
    let rows = |ids: &'static [&'static str]| {
        ids.iter()
            .map(|id| rsx! { Row { key: "{id}", id: *id, low: true, label: *id } })
    };
    rsx! {
        row {
            column { width: 220.0,
                Sections {
                    id: "section",
                    labels: ["One", "Two", "Three"].map(String::from).to_vec(),
                    at: section,
                    ontab: |i| send(Did::Section(i)),
                    onpick: |()| did("into"),
                }
            }
            column { width: 400.0,
                Card {
                    Row {
                        id: "steps",
                        label: "Steps",
                        value: "Now",
                        end: End::Steps,
                        onpick: |()| did("steps"),
                        onstep: |by| did(format!("step {by}")),
                    }
                    Row { id: "off", label: "Off", off: true, onpick: |()| did("off") }
                    Row { id: "opens", label: "Opens", end: End::Opens, onpick: |()| did("opens") }
                }
                row { gap: 8.0,
                    Tile { id: "gone", icon: crate::icons::PLUS, label: "Gone", off: true }
                    Tile { id: "tile", icon: crate::icons::PLUS, label: "Tile", onpick: |()| did("tile") }
                }
                row { gap: 12.0,
                    Button { id: "waits", label: "Waits", loading: waits, onpress: |()| did("waits") }
                    Button { id: "done", label: "Done", first: true, onpress: |()| did("done") }
                    Button { id: "never", label: "Never", off: true, onpress: |()| did("never") }
                }
            }
        }
        match over {
            Some(Over::Menu(x, y, more)) => rsx! {
                Menu { place: Place::At(x, y), onclose: |()| did("close"),
                    {rows(&["a", "b", "c"])}
                    for i in 0..more {
                        Row { key: "{i}", low: true, label: "{i}" }
                    }
                }
            },
            Some(Over::Hung(clear)) => rsx! {
                Sheet { width: 300.0, shape: Shape::Rows, place: Place::Hung, clear, onclose: |()| did("close"),
                    column { fill: true, {rows(&["a", "b"])} }
                }
            },
            None => rsx! {},
        }
    }
}

impl Drawn for Page {
    type Props = SheetsProps;
    const COMPONENT: fn(SheetsProps) -> Element = Sheets;

    fn props(&self, _: &Ctx) -> SheetsProps {
        SheetsProps {
            section: self.section,
            waits: self.waits,
            over: self.over,
        }
    }
}

fn page(over: Option<Over>) -> Testbed<Hosted<Page>> {
    let page = Page {
        over,
        ..Page::default()
    };
    let mut bed = Testbed::new(Hosted::of(page), &[]);
    bed.settle();
    bed
}

/// The list of sections is one stop. A step along it changes the section and stays in the list at its
/// end, though rows lie further down. OK and a step aside lead into the rows.
#[test]
fn a_step_along_the_sections_changes_the_section() {
    let mut bed = page(None);
    assert_eq!(bed.focus().as_deref(), Some("section"));
    for to in [1, 2, 2] {
        bed.go(Down);
        bed.settle();
        assert_eq!(bed.screen.section, to);
    }
    assert_eq!(bed.focus().as_deref(), Some("section"));
    bed.pad(MenuEvent::Confirm);
    assert_eq!(bed.screen.did, ["into"]);
    bed.go(Right);
    assert_ne!(bed.focus().as_deref(), Some("section"));
    let at = Point::new(60.0, bed.rect.top + 20.0);
    assert!(bed.point(at, PointerKind::Press));
    assert_eq!(bed.screen.section, 0, "a press goes to the one under it");
}

/// Left and Right change the value of a row that steps, and no other. A row that is off is passed
/// over.
#[test]
fn a_row_that_steps_keeps_left_and_right() {
    let mut bed = page(None);
    bed.go(Right);
    assert_eq!(bed.focus().as_deref(), Some("steps"));
    bed.go(Left);
    bed.go(Right);
    bed.pad(MenuEvent::Confirm);
    bed.go(Down);
    bed.pad(MenuEvent::Confirm);
    assert_eq!(bed.screen.did, ["step -1", "step 1", "steps", "opens"]);
    assert_eq!(bed.focus().as_deref(), Some("opens"));
    bed.go(Left);
    assert_eq!(bed.screen.did.len(), 4, "it steps nothing");
}

/// A button that waits keeps its focus and takes no press. One that is off, and a tile that is, take
/// no focus.
#[test]
fn what_waits_keeps_focus_and_what_is_off_has_none() {
    let mut bed = page(None);
    bed.screen.state_mut().waits = true;
    bed.frames(2);
    for id in ["off", "gone", "never"] {
        assert!(!bed.screen.tree().focus_on(id, &mut |_, _| false), "{id}");
    }
    for id in ["tile", "waits", "done"] {
        assert!(bed.screen.tree().focus_on(id, &mut |_, _| false), "{id}");
        bed.pad(MenuEvent::Confirm);
    }
    assert_eq!(bed.screen.did, ["tile", "done"]);
}

/// A menu starts at its point. Where it does not fit there it moves left and up until it does, at the
/// page's margin, and one that is longer than the screen is cut and scrolls.
#[test]
fn a_menu_stays_on_the_screen() {
    let card = |x, y, more| {
        let mut bed = page(Some(Over::Menu(x, y, more)));
        assert_eq!(bed.focus().as_deref(), Some("a"));
        let card = bed.screen.tree().modal_rect().expect("the menu");
        (card, bed.rect)
    };
    let (at, area) = card(200.0, 120.0, 0);
    assert_eq!((at.left, at.top), (area.left + 200.0, area.top + 120.0));
    assert_eq!(
        (at.width(), at.height()),
        (300.0, 3.0 * 46.0 + 2.0 * 2.0 + 16.0)
    );
    let (far, area) = card(9_000.0, 9_000.0, 0);
    assert_eq!((far.right, far.bottom), (area.right - 40.0, area.bottom));
    assert_eq!((far.width(), far.height()), (at.width(), at.height()));
    let (long, area) = card(200.0, 120.0, 40);
    assert!(
        long.height() < area.height() && long.bottom <= area.bottom,
        "{long:?}"
    );
}

/// A sheet that hangs stands right under its band, on the right margin, as high as what it holds.
#[test]
fn a_sheet_hangs_under_its_band() {
    let mut bed = page(Some(Over::Hung(72.0)));
    let card = bed.screen.tree().modal_rect().expect("the sheet");
    let edge = bed.ui.edge(1.0) as f32;
    assert_eq!(
        (card.right, card.top),
        (bed.rect.right - edge, bed.rect.top + 72.0)
    );
    assert_eq!((card.width(), card.height()), (300.0, 2.0 * 46.0 + 16.0));
    bed.pad(MenuEvent::Back);
    assert_eq!(bed.screen.did, ["close"]);
}

fn frame(host: &mut Host<()>) {
    let fonts = crate::theme::test_fonts(&[]);
    let (ui, rect, dt) = (Frame::default(), Rect::from_wh(600.0, 600.0), 1.0 / 60.0);
    let canvas = skia_safe::utils::new_null_canvas();
    crate::render::frame_begins();
    let same = |_: &mut Host<()>, (): ()| ();
    Host::frame(host, |h| h, (), &canvas, &ui, &fonts, rect, 1.0, dt, same);
}

/// Frames of `host` until all in it is at rest.
fn frames(host: &mut Host<()>) {
    (0..90).for_each(|_| frame(host));
}

/// What `of` draws, once the focus plate rests on `id`.
pub(super) fn at_rest(of: fn(()) -> Element, id: &str) -> Host<()> {
    let mut host = Host::new(of);
    frames(&mut host);
    assert!(host.tree().focus_on(id, &mut |_, _| false), "{id}");
    frames(&mut host);
    host
}

fn loose(_: ()) -> Element {
    let icon = crate::icons::PLUS;
    rsx! {
        column { padding: 40.0, gap: 40.0,
            Chip { id: "chip", mark: Mark::Icon(icon), label: "Mara", onpick: |()| {} }
            Swatch { id: "swatch", palette: "paper", name: "Paper", width: 160.0, onpick: |()| {} }
        }
    }
}

/// How far past `id` the outer edge of its focus plate is, px.
fn past(id: &str) -> f32 {
    let on = at_rest(loose, id).tree().rect(id).unwrap();
    on.left - crate::render::drawn()[0].plate.left
}

/// Half of the plate's rim lies outside of its outset.
const RIM: f32 = 0.75;

#[test]
fn a_chips_plate_stands_as_near_as_a_persons() {
    assert_eq!(past("chip"), space::CHIP_OUTSET as f32 + RIM);
}

#[test]
fn a_swatchs_plate_stands_nearer_than_a_covers() {
    assert_eq!(past("swatch"), 5.0 + RIM);
}

/// Three buttons in a row as wide as a phone, in a statement in the middle of it, and in a scroll there.
fn long_labels(_: ()) -> Element {
    let label = "A label that is too long";
    let of = |name: &'static str, shrinks: bool| {
        (0..3).map(move |i| {
            let id = format!("{name} {i}");
            rsx! { Button { key: "{i}", id, label, first: i == 0, shrinks, onpress: |()| {} } }
        })
    };
    rsx! {
        column { width: 390.0,
            row { gap: 12.0, {of("row", true)} }
            Statement { sentence: "No host is near", middle: true, {of("said", true)} }
            scroll { sideways: true, height: 38.0, gap: 12.0, {of("scroll", false)} }
        }
    }
}

/// Buttons whose labels are too long together stay in their row, and the first action keeps its length
/// while another can give way. In a scroll each keeps its own.
#[test]
fn buttons_with_long_labels_stay_in_their_row() {
    let mut host = at_rest(long_labels, "row 0");
    let mut of = |name: &str| [0, 1, 2].map(|i| host.tree().rect(&format!("{name} {i}")).unwrap());
    // Each side of a rect is on a whole pixel, so two of one length can differ by one.
    let same = |a: f32, b: f32| (a - b).abs() <= 1.0;
    let [one, two, three] = of("scroll");
    let whole = one.width();
    assert!(same(two.width(), whole) && same(three.width(), whole));
    assert!(three.right > 390.0, "it scrolls: {three:?}");
    for (name, gap) in [("row", 12.0), ("said", 28.0)] {
        let [first, second, third] = of(name);
        assert_eq!((first.left, third.right), (0.0, 390.0), "{name}");
        assert!(same(second.left - first.right, gap), "{name}");
        assert!(same(third.left - second.right, gap), "{name}");
        assert!(same(first.width(), whole), "{name}: {first:?}");
        assert!(
            second.width() < whole - 40.0 && third.width() < whole - 40.0,
            "{name}"
        );
    }
}

fn two_long_acts(_: ()) -> Element {
    let act = |id| Act {
        id,
        label: "A label that is long",
        icon: None,
    };
    rsx! {
        column { width: 390.0, height: 600.0,
            SaysPage {
                icon: "moon", sentence: "Den sleeps", acts: vec![act("one"), act("two")], on: 0,
                onpress: |_| (), onfocus: |_| (),
            }
        }
    }
}

/// On a phone the buttons under a sentence keep to the page's margins, however long their labels are.
#[test]
fn buttons_under_a_sentence_keep_to_the_margins() {
    let mut host = at_rest(two_long_acts, "one");
    for id in ["one", "two"] {
        let at = host.tree().rect(id).unwrap();
        assert!(at.left >= 20.0 && at.right <= 370.0, "{id}: {at:?}");
    }
    assert_eq!(cut(&mut host), [""; 0]);
}

/// Rows as wide as a phone's list, with more to say than a line holds.
fn wordy_rows(_: ()) -> Element {
    let on_off = || Some("Switched on".to_owned());
    rsx! {
        column { width: 334.0,
            Row { id: "one", label: "Rows", value: "All of them", end: End::Steps }
            Row { id: "two", label: "Steam Controller 2 over Bluetooth", value: "Allow access" }
            Row { id: "value", label: "Name", hint: "Optional, like the living room or the attic" }
            Row { id: "step", label: "Start every stream on the whole screen", value: on_off(), end: End::Steps }
            Row { id: "note", label: "Restart", note: "Someone else may be signed in, or an app may keep it from that" }
        }
    }
}

/// The words that `host` draws in one frame.
pub(super) fn words(host: &mut Host<()>) -> Vec<Run> {
    frames(host);
    crate::textprobe::begin();
    frame(host);
    crate::textprobe::end()
}

/// The words that `host` cuts.
fn cut(host: &mut Host<()>) -> Vec<String> {
    let cut = words(host).into_iter().filter(|r| r.cut);
    cut.map(|r| r.text).collect()
}

/// What does not fit on a row's line goes on under it, and the row is higher where that takes more than
/// two lines. Focus, which gives a value its arrows, moves no word to another line.
#[test]
fn a_row_says_all_of_a_long_label_value_or_note() {
    let mut host = at_rest(wordy_rows, "one");
    assert_eq!(cut(&mut host), [""; 0]);
    let high = |host: &mut Host<()>, id: &str| host.tree().rect(id).unwrap().height() as f64;
    let two = ["one", "two", "value"].map(|id| high(&mut host, id));
    assert_eq!(two, [size::ROW_H; 3], "two lines fit in a row");
    let step = high(&mut host, "step");
    assert!(step > size::ROW_H && high(&mut host, "note") > size::ROW_H);
    assert_eq!(high(&mut at_rest(wordy_rows, "step"), "step"), step);
}

/// Two facts in a column that is too narrow for the names and the values of both.
fn narrow_facts(_: ()) -> Element {
    let pairs = [
        ("Standard-Voreinstellung", "Standardeinstellungen"),
        ("Address", "192.0.2.7"),
    ];
    let pairs = pairs.map(|(name, value)| (name.to_owned(), value.to_owned()));
    rsx! {
        column { width: 270.0,
            Pairs { pairs: pairs.to_vec() }
            Row { id: "after", label: "After" }
        }
    }
}

/// A fact whose name or value has no room goes on over more lines, and what follows makes way.
#[test]
fn facts_in_a_narrow_column_are_whole() {
    let mut host = at_rest(narrow_facts, "after");
    assert_eq!(cut(&mut host), [""; 0]);
    let three_lines = 3.0 * 18.0 + 9.0;
    assert_eq!(host.tree().rect("after").unwrap().top, three_lines);
}
