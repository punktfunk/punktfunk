//! A list screen in full, on its own and on a console.

use super::Testbed;
use crate::glyphs::{Hint, HintKey};
use crate::input::Key;
use crate::model::{ConsoleBus, ConsoleCmd, ConsoleShared, HostRow};
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter, Tree};
use crate::screens::prompt::Question;
use crate::screens::{Ctx, Focus, Nav, Outbox, Screen, ScreenState, ScreenView};
use crate::shell::{ConsoleOptions, Shell};
use crate::theme::{Fonts, Frame};
use crate::view::{prelude::*, Drawn, Hosted};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use skia_safe::{Canvas, IRect, Point, Rect};
use std::cell::Cell;

/// The hosts by name, narrowed by what is typed. OK on one says its name. A command is sent and a
/// screen opens when "has focus" has focus, when "comes" comes and once a frame shows "shows".
#[derive(Default)]
pub(crate) struct Names {
    /// What is typed so far, while the field is open.
    typed: Option<String>,
    /// A frame showed "shows".
    seen: bool,
}

pub(crate) enum Msg {
    Find,
    Typed(String),
    Key(Key),
    Pick(String),
    Asks,
    Seen,
}

impl ScreenState for Names {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, _: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match (msg, &mut self.typed) {
            (Msg::Find, typed) => *typed = Some(String::new()),
            (Msg::Typed(text), Some(typed)) => typed.push_str(&text),
            (Msg::Key(Key::Backspace), Some(typed)) => drop(typed.pop()),
            (Msg::Key(_), typed) => *typed = None,
            (Msg::Pick(name), _) => fx.toast = Some(name),
            (msg @ (Msg::Asks | Msg::Seen), _) => {
                self.seen |= matches!(msg, Msg::Seen);
                fx.cmds.push(ConsoleCmd::Probe);
                fx.push(Screen::Prompt(Hosted::of(Question::exit())));
            }
            _ => return Some(MenuPulse::Boundary),
        }
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        "Names".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        vec![Hint::new(HintKey::Confirm, "Pick")]
    }
}

#[component]
pub(crate) fn List(typed: Option<String>, names: Vec<String>) -> Element {
    let find = typed.clone().unwrap_or_default();
    let field = typed.map(|text| Input {
        label: "Find".into(),
        text: Some(text),
        digits: false,
        system: false,
    });
    rsx! {
        row {
            height: 40,
            input: field,
            ontext: |e: Event<Zeroizing<String>>| send(Msg::Typed(e.data().to_string())),
            onkey: |e: Event<Key>| send(Msg::Key(*e.data())),
            text { "{find}" }
        }
        scroll {
            grow: true,
            onsecondary: |_| send(Msg::Find),
            if names.is_empty() {
                paint { height: 40, painter: Painted::new(Waits) }
            }
            for name in names {
                Name { key: "{name}", name }
            }
        }
    }
}

/// OK, a tap or a hold picks it.
#[component]
fn Name(name: String) -> Element {
    let pick = name.clone();
    let hold = name.clone();
    let on = name == "has focus";
    rsx! {
        row {
            id: "{name}",
            label: "{name}",
            focusable: 8.0,
            height: 60,
            onfocus: move |_| {
                if on {
                    send(Msg::Asks);
                }
            },
            onactivate: move |_| send(Msg::Pick(pick.clone())),
            onpointer: move |e: Event<Touched>| {
                if e.data().kind == PointerKind::LongPress {
                    send(Msg::Pick(hold.clone()));
                }
            },
            text { "{name}" }
        }
    }
}

impl Drawn for Names {
    type Props = ListProps;
    const COMPONENT: fn(ListProps) -> Element = List;

    fn props(&self, ctx: &Ctx) -> ListProps {
        let typed = self.typed.clone();
        let find = typed.as_deref().unwrap_or_default();
        let names = ctx.hosts.iter().map(|h| h.name.clone());
        let names = names.filter(|n| n.contains(find)).collect();
        ListProps { typed, names }
    }

    fn on_change(&self, was: &ListProps, now: &ListProps) -> Option<Msg> {
        let there = |shown: &ListProps| shown.names.iter().any(|n| n == "comes");
        (there(now) && !there(was)).then_some(Msg::Asks)
    }

    fn on_frame(&self, _: f64, tree: &Tree) -> Option<Msg> {
        let shows = tree.shows().any(|id| id == "shows");
        (shows && !self.seen).then_some(Msg::Seen)
    }
}

/// Each a name that has [`Names`] ask the shell for something while a frame is drawn.
const ASKS: [&str; 3] = ["has focus", "comes", "shows"];

/// A spinner, for as long as there are no names.
#[derive(PartialEq)]
struct Waits;

thread_local! {
    /// The time that [`Waits`] last showed.
    static SHOWS: Cell<f64> = const { Cell::new(0.0) };
}

impl Painter for Waits {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(40.0), 40.0)
    }

    fn reads_clock(&self, _: bool) -> bool {
        true
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, look: &Look) {
        SHOWS.set(look.t);
    }
}

fn hosts(names: &[&str]) -> Vec<HostRow> {
    names.iter().map(|n| HostRow::fixture(n, n)).collect()
}

fn names() -> Hosted<Names> {
    Hosted::of(Names::default())
}

/// Every kind of input reaches a screen that is a state, its step and a component, and what it does
/// comes back.
#[test]
fn a_list_screen_is_its_state_its_step_and_its_component() {
    let mut bed = Testbed::new(names(), &hosts(&["anna", "ben", "berta"]));
    bed.settle();
    assert_eq!(bed.hints(), [HintKey::Confirm]);
    assert_eq!(bed.focus().as_deref(), Some("anna"));
    // Words are drawn on two pixels more than they fill.
    let row = bed.place("ben");
    let own = |r: &IRect| r.top as f32 >= row.top - 2.0 && (r.bottom as f32) < row.bottom;
    assert!(bed.painted().iter().any(own), "its name is drawn in it");

    assert!(matches!(bed.go(MenuDir::Down), Some(MenuPulse::Move)));
    let pulse = bed.pad(MenuEvent::Confirm);
    assert!(matches!(pulse, Some(MenuPulse::Confirm)));
    assert_eq!(bed.fx.toast.take().as_deref(), Some("ben"));
    let berta = bed.place("berta").center();
    assert!(bed.point(berta, PointerKind::LongPress));
    assert_eq!(bed.fx.toast.take().as_deref(), Some("berta"));
    assert!(!bed.point(Point::new(4.0, 700.0), PointerKind::LongPress));
    assert!(bed.point(berta, PointerKind::PanStart { horizontal: false }));
    assert!(bed.point(berta, PointerKind::Fling { vx: 0.0, vy: 0.0 }));
    assert!(bed.point(berta, PointerKind::Press));
    assert_eq!(bed.spoken().as_deref(), Some("berta"));

    assert!(!bed.text("n"), "no field is open");
    bed.pad(MenuEvent::Secondary);
    bed.frames(1);
    assert!(bed.text("n"));
    let field = bed.screen.edit_field().expect("the field is open");
    assert_eq!((&*field.label, &*field.text), ("Find", "n"));
    bed.frames(1);
    assert_eq!(bed.focus().as_deref(), Some("ben"), "berta is gone");
    assert!(bed.key(Key::Return));
    bed.settle();
    assert!(bed.screen.edit_field().is_none());

    // The hosts change, and the next input finds the new ones.
    bed.hosts = hosts(&["carl"]);
    bed.pad(MenuEvent::Confirm);
    assert_eq!(bed.fx.toast.take().as_deref(), Some("carl"));
    bed.pad(MenuEvent::Back);
    assert!(bed.fx.nav.is_some(), "a Back nobody takes leaves");
}

#[test]
fn a_list_screen_moves_by_the_rules() {
    let many = || {
        let many: Vec<_> = (0..30).map(|i| format!("host {i}")).collect();
        let many: Vec<_> = many.iter().map(|n| n.as_str()).collect();
        Testbed::new(names(), &hosts(&many))
    };
    // Far enough that the list scrolls, and back while it still does.
    let down: fn(&mut Testbed<_>) = |bed| _ = bed.go(MenuDir::Down);
    let up: fn(&mut Testbed<_>) = |bed| _ = bed.go(MenuDir::Up);
    Testbed::walk(many, 40, &[[down; 16], [up; 16]].concat());
}

/// A screen that opens later shows the console's time, not its own.
#[test]
fn every_screen_shows_the_consoles_time() {
    for opens in [0.0, 7.25] {
        let mut bed = Testbed::new(names(), &[]);
        bed.t = opens;
        bed.frames(3);
        assert_eq!(SHOWS.get(), bed.t);
        assert!(bed.screen.moves(), "a spinner asks for frames");
    }
}

/// Rows one under the other, and a hint that names the one with focus. OK takes a row away, puts
/// "new" in the place of "old", and on "ask" lays a question over them all. "c" has focus after that.
struct Rows {
    all: Vec<&'static str>,
    on: &'static str,
    asks: bool,
}

enum Did {
    On(&'static str),
    Ok(&'static str),
    No,
}

impl ScreenState for Rows {
    type Msg = Did;

    fn step(&mut self, msg: Did, _: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Did::On(row) => self.on = row,
            Did::Ok("ask") => {
                self.asks = true;
                fx.focus = Some(Focus::On("c".into()));
            }
            Did::Ok("old") => self.all.iter_mut().for_each(|r| {
                if *r == "old" {
                    *r = "new";
                }
            }),
            Did::Ok(row) => self.all.retain(|r| *r != row),
            Did::No => self.asks = false,
        }
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        "Rows".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        vec![Hint::new(HintKey::Confirm, self.on)]
    }
}

#[component]
fn Asking(all: Vec<&'static str>, asks: bool) -> Element {
    rsx! {
        for row in all {
            column {
                key: "{row}",
                id: row,
                label: row,
                focusable: 8.0,
                height: 40,
                onfocus: move |_| send(Did::On(row)),
                onactivate: move |_| send(Did::Ok(row)),
            }
        }
        if asks {
            column { modal: true, onback: |_| send(Did::No),
                column { id: "yes", focusable: 8.0, height: 40 }
            }
        }
    }
}

impl Drawn for Rows {
    type Props = AskingProps;
    const COMPONENT: fn(AskingProps) -> Element = Asking;

    fn props(&self, _: &Ctx) -> AskingProps {
        AskingProps {
            all: self.all.clone(),
            asks: self.asks,
        }
    }
}

/// Where a step leaves focus elsewhere, because it took away the row that had it or what lay over
/// the rows, the hints and the voice go by the new row at the end of the input. A row that no frame
/// has placed yet gets focus with the next frame, and no other row gets it for that long.
#[test]
fn the_hints_follow_focus_within_the_input_that_moves_it() {
    let rows = Rows {
        all: vec!["ask", "a", "old", "b", "c"],
        on: "",
        asks: false,
    };
    let mut bed = Testbed::new(Hosted::of(rows), &[]);
    let hint = |bed: &mut Testbed<Hosted<Rows>>| {
        let hint = bed.with(|s, ctx, _| s.hints(ctx)).remove(0);
        hint.label.to_string()
    };
    bed.settle();
    assert_eq!(hint(&mut bed), "ask");
    bed.pad(MenuEvent::Confirm);
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("yes"));
    bed.pad(MenuEvent::Back);
    assert_eq!(
        hint(&mut bed),
        "c",
        "it has focus once the question is gone"
    );
    assert_eq!(bed.spoken().as_deref(), Some("c"));

    bed.settle();
    bed.pad(MenuEvent::Confirm);
    assert_eq!(hint(&mut bed), "b", "c is gone");
    bed.settle();
    bed.go(MenuDir::Up);
    bed.settle();
    bed.pad(MenuEvent::Confirm);
    assert_eq!(hint(&mut bed), "old");
    bed.frames(1);
    assert_eq!(hint(&mut bed), "new");
    assert_eq!(bed.focus().as_deref(), Some("new"));
}

/// A console with [`Names`] of these hosts open.
fn console(names: &[&str]) -> (Shell, ConsoleShared, ConsoleBus) {
    let (console, bus) = (ConsoleShared::default(), ConsoleBus::default());
    console.set_hosts(hosts(names));
    let mut opts = ConsoleOptions::desktop("deck".into(), false);
    let store = crate::store::SnapshotStore::new(Default::default(), Vec::new());
    opts.store = Some(std::sync::Arc::new(store));
    let library = crate::library::LibraryShared::default();
    let stack = vec![Screen::Names(self::names())];
    let mut shell = Shell::new(console.clone(), library, bus.clone(), opts, stack).unwrap();
    shell.fake_clock = Some((0.0, 1.0 / 60.0));
    (shell, console, bus)
}

fn frames(shell: &mut Shell, n: usize) {
    let fonts = crate::theme::test_fonts(&[]);
    let canvas = skia_safe::utils::new_null_canvas();
    for _ in 0..n {
        shell.render(&canvas, 1280, 800, &fonts, None, None, &[]);
    }
}

/// A console hands it the same, though it knows of the screen only by its line in the list of
/// screens. It asks the screen about its field with no frame between two inputs.
#[test]
fn a_console_drives_a_screen_it_has_one_line_for() {
    let (mut shell, console, _) = console(&["anna", "ben"]);
    let moves = |shell: &Shell| shell.top().is_some_and(|s| s.view().moves());
    frames(&mut shell, 1);
    assert!(moves(&shell));
    frames(&mut shell, 120);
    assert!(!moves(&shell));

    shell.handle_menu(MenuEvent::Move(MenuDir::Down));
    assert_eq!(shell.focus_announcement().as_deref(), Some("ben"));
    shell.handle_menu(MenuEvent::Secondary);
    frames(&mut shell, 1);
    shell.text_input("nn");
    shell.key(Key::Backspace, false, false);
    assert_eq!(shell.edit_field().map(|f| f.text).as_deref(), Some("n"));
    shell.key(Key::Return, false, false);
    assert!(shell.edit_field().is_none());
    assert_eq!(shell.focus_announcement().as_deref(), Some("anna"));

    frames(&mut shell, 1);
    shell.handle_menu(MenuEvent::Move(MenuDir::Down));
    console.set_hosts(hosts(&["anna", "carl"]));
    shell.sync();
    frames(&mut shell, 1);
    assert_eq!(shell.focus_announcement().as_deref(), Some("carl"));
}

/// What a screen asks for while it draws is kept until a test takes it, with what it asked for
/// before.
#[test]
fn what_a_frame_asks_for_is_handed_on_once() {
    for name in ASKS {
        let mut bed = Testbed::new(names(), &hosts(&["anna"]));
        bed.settle();
        bed.fx.toast = Some("before".into());
        bed.hosts = hosts(&[name]);
        bed.frames(2);
        assert_eq!(bed.fx.cmds, [ConsoleCmd::Probe], "{name}");
        assert!(matches!(bed.fx.nav, Some(Nav::Push(_))), "{name}");
        let asked = std::mem::take(&mut bed.fx);
        assert_eq!(asked.toast.as_deref(), Some("before"));
        bed.frames(60);
        bed.go(MenuDir::Down);
        assert!(bed.fx.cmds.is_empty() && bed.fx.nav.is_none(), "{name}");
    }
}

fn probes(bus: &ConsoleBus) -> usize {
    let sent = bus.drain().into_iter();
    sent.filter(|c| *c == ConsoleCmd::Probe).count()
}

fn asked(shell: &Shell) -> bool {
    matches!(shell.top(), Some(Screen::Prompt(_)))
}

/// The console sends the command and opens the screen with the frame that asks, once.
#[test]
fn a_console_applies_what_a_frame_asks_for() {
    for name in ASKS {
        let (mut shell, console, bus) = console(&["anna"]);
        frames(&mut shell, 60);
        assert!(!asked(&shell) && probes(&bus) == 0, "{name}");
        console.set_hosts(hosts(&[name]));
        frames(&mut shell, 2);
        assert!(asked(&shell) && probes(&bus) == 1, "{name}");
        frames(&mut shell, 120);
        shell.handle_menu(MenuEvent::Back);
        frames(&mut shell, 120);
        assert!(!asked(&shell), "{name}: one screen was opened");
        assert_eq!(probes(&bus), 0, "{name}");
    }
}

/// What a screen asks for that is drawn under another one waits until that one has left.
#[test]
fn a_screen_below_waits_with_what_it_asks_for() {
    let (mut shell, console, bus) = console(&["anna", "has focus"]);
    frames(&mut shell, 120);
    shell.handle_menu(MenuEvent::Move(MenuDir::Down));
    assert!(asked(&shell));
    for now in ["anna", "has focus"] {
        console.set_hosts(hosts(&[now]));
        frames(&mut shell, 2);
    }
    frames(&mut shell, 120);
    assert_eq!(probes(&bus), 1, "the second one waits");
    shell.handle_menu(MenuEvent::Back);
    assert!(!asked(&shell));
    frames(&mut shell, 1);
    assert!(asked(&shell));
    frames(&mut shell, 120);
    assert_eq!(probes(&bus), 1);
}
