//! The pieces a page is made of, as a pad and a pointer meet them.

use super::*;
use crate::view::kit::{Button, Card, End, Menu, Place, Row, Sections, Sheet, Tile};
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

/// A menu starts at its point. Where it does not fit there it moves left and up until it does, and
/// one that is longer than the screen is cut and scrolls.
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
    assert_eq!((far.right, far.bottom), (area.right, area.bottom));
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
