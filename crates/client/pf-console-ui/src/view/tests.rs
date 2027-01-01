use super::prelude::*;
use super::Host;
use crate::input::Key;
use crate::pointer::{Pointer, PointerKind};
use crate::render::{Event as Did, Work};
use crate::screens::Outbox;
use crate::theme::{test_fonts, Fonts, Frame};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use skia_safe::Rect;
use std::cell::Cell;

mod conformance;
mod in_window;
mod steps;

#[derive(Debug, PartialEq)]
enum Msg {
    Open(u32),
    Slide(MenuDir),
    Reached(u32),
    Needs(Span),
    Close,
}

/// A keyed list of named rows. A row under 100 steps sideways; the list keeps Back when it
/// holds nothing.
#[component]
fn List(rows: Vec<(u32, String)>) -> Element {
    RUNS.set(RUNS.get() + 1);
    let empty = rows.is_empty();
    rsx! {
        column {
            onback: move |_| {
                if empty {
                    send(Msg::Close);
                }
            },
            row { text { "Head" } }
            for (n, name) in rows {
                row {
                    key: "{n}",
                    focusable: 4.0,
                    height: 50,
                    label: "{name}",
                    id: "{n}",
                    onactivate: move |_| send(Msg::Open(n)),
                    onfocus: move |_| send(Msg::Reached(n)),
                    onmove: move |ev: Event<MenuDir>| {
                        if n < 100 && matches!(*ev.data(), MenuDir::Left | MenuDir::Right) {
                            send(Msg::Slide(*ev.data()));
                        }
                    },
                    text { "{name}" }
                    if name.is_empty() {
                        text { "Unnamed" }
                    }
                }
            }
            row { text { "Foot" } }
        }
    }
}

thread_local! {
    /// How often [`List`] ran on this test's thread.
    static RUNS: Cell<usize> = const { Cell::new(0) };
}

fn rows(rows: &[(u32, &str)]) -> ListProps {
    ListProps {
        rows: rows.iter().map(|(n, s)| (*n, (*s).to_owned())).collect(),
    }
}

/// What the tree holds for `rows`, by the component read as a plain function.
fn expected(rows: &ListProps) -> String {
    let row = |(_, name): &(u32, String)| match name.as_str() {
        "" => "row(text() text(Unnamed))".to_owned(),
        name => format!("row(text({name}))"),
    };
    let mut all = vec!["row(text(Head))".to_owned()];
    all.extend(rows.rows.iter().map(row));
    all.push("row(text(Foot))".to_owned());
    format!("column(column({}))", all.join(" "))
}

fn frame(host: &mut Host<ListProps>, props: &ListProps) -> Work {
    landed(host, props);
    host.tree().last()
}

/// A frame, and the messages of a focus that landed in it.
fn landed(host: &mut Host<ListProps>, props: &ListProps) -> Vec<Msg> {
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
    let (ui, rect) = (Frame::default(), Rect::from_wh(400.0, 300.0));
    let (canvas, fonts) = (surface.canvas(), test_fonts(&[]));
    let mut sent = Vec::new();
    let step = |_: &mut Host<ListProps>, msg| {
        sent.push(msg);
        props.clone()
    };
    let props = props.clone();
    Host::frame(
        host,
        |h| h,
        props,
        canvas,
        &ui,
        &fonts,
        rect,
        1.0,
        1.0 / 60.0,
        step,
    );
    sent
}

/// A frame of a view whose screen has nothing to do with what it hears.
fn draw<P: Clone + PartialEq + 'static>(host: &mut Host<P>, props: P, canvas: &skia_safe::Canvas) {
    let (ui, rect) = (Frame::default(), Rect::from_wh(400.0, 300.0));
    let step = |_: &mut Host<P>, _: Msg| props.clone();
    let first = props.clone();
    FONTS.with(|fonts| {
        Host::frame(
            host,
            |h| h,
            first,
            canvas,
            &ui,
            fonts,
            rect,
            1.0,
            1.0 / 60.0,
            step,
        );
    });
}

thread_local! {
    static FONTS: Fonts = test_fonts(&[]);
}

#[test]
fn an_edit_of_a_keyed_list_reaches_the_tree() {
    let mut host = Host::new(List);
    let mut shown = |list: &[(u32, &str)]| {
        let props = rows(list);
        let work = frame(&mut host, &props);
        assert_eq!(host.tree().outline(), expected(&props));
        work.edits
    };
    shown(&[(1, "One"), (2, "Two"), (3, "Three")]);
    let edits = shown(&[(1, "One"), (4, "Four"), (2, "Two"), (3, "Three")]);
    println!("insert: {edits} edits");
    let edits = shown(&[(1, "One"), (4, "Four"), (3, "Three")]);
    println!("remove: {edits} edits");
    assert_eq!(edits, 1);
    let edits = shown(&[(3, "Three"), (1, "One"), (4, "Four")]);
    println!("reorder: {edits} edits");
    assert_eq!(edits, 1, "one row moved");
    let edits = shown(&[(3, "Three"), (1, "Uno"), (4, "Four")]);
    println!("text: {edits} edits");
    assert_eq!(edits, 2, "the words and the label");
    shown(&[(3, "Three"), (1, ""), (4, "Four")]);
    shown(&[]);
    shown(&[(9, "Nine"), (1, "")]);
}

#[test]
fn a_frame_in_which_nothing_changed_runs_nothing() {
    let mut host = Host::new(List);
    let props = rows(&[(1, "One"), (2, "Two")]);
    frame(&mut host, &props);
    let runs = RUNS.get();
    let work = frame(&mut host, &props);
    println!("nothing changed: {work:?}");
    assert_eq!(work, Work::default());
    assert_eq!(RUNS.get(), runs, "the component did not run");
    frame(&mut host, &rows(&[(1, "One"), (2, "Zwei")]));
    assert_eq!(RUNS.get(), runs + 1);
}

#[test]
fn a_new_language_runs_every_component_again() {
    let mut host = Host::new(List);
    let props = rows(&[(1, "One")]);
    frame(&mut host, &props);
    let runs = RUNS.get();
    pf_l10n::with_language("de", || frame(&mut host, &props));
    assert_eq!(RUNS.get(), runs + 1);
}

#[test]
fn a_handler_sends_and_the_screen_steps() {
    let mut host = Host::new(List);
    let props = rows(&[(1, "One"), (200, "Two")]);
    frame(&mut host, &props);
    let mut fx = Outbox::default();
    let mut got = Vec::new();
    let mut menu = |ev| {
        host.menu(props.clone(), ev, &mut fx, |msg: Msg, _| {
            got.push(msg);
            None
        })
    };
    assert!(menu(MenuEvent::Confirm).is_none(), "the step's own pulse");
    menu(MenuEvent::Move(MenuDir::Right));
    menu(MenuEvent::Move(MenuDir::Down));
    let side = menu(MenuEvent::Move(MenuDir::Right));
    assert!(matches!(side, Some(MenuPulse::Boundary)), "nobody took it");
    menu(MenuEvent::Back);
    let sent = [Msg::Open(1), Msg::Slide(MenuDir::Right), Msg::Reached(200)];
    assert_eq!(got, sent);
    assert!(fx.nav.is_some(), "a Back nobody takes leaves");

    let mut got = Vec::new();
    let press = Pointer {
        x: 100.0,
        y: 60.0,
        kind: PointerKind::Press,
    };
    let taken = host.pointer(props, press, &mut fx, |msg: Msg, _| {
        got.push(msg);
        None
    });
    assert!(taken);
    assert_eq!(got, [Msg::Reached(1), Msg::Open(1)]);

    let mut fx = Outbox::default();
    host.menu(rows(&[]), MenuEvent::Back, &mut fx, |msg: Msg, _| {
        assert_eq!(msg, Msg::Close);
        None
    });
    assert!(fx.nav.is_none(), "taken by the empty list");
}

/// A tap that moves focus and acts plays the act, in either order, and one that only moves focus
/// that step. The step's word stands where the tree has one of its own.
#[test]
fn a_taps_act_outranks_the_focus_it_moved() {
    use MenuPulse::{Boundary, Move, Open};
    let props = rows(&[(1, "One"), (2, "Two")]);
    for (focus, open, want) in [
        (Some(Move), Some(Open), Some(Open)),
        (None, Some(Boundary), Some(Boundary)),
        (Some(Move), None, Some(Move)),
        (None, None, None),
    ] {
        let mut host = Host::new(List);
        frame(&mut host, &props);
        let mut fx = Outbox::default();
        let mut press = |y| {
            let kind = PointerKind::Press;
            let press = Pointer { x: 100.0, y, kind };
            host.pointer(props.clone(), press, &mut fx, |msg: Msg, _| match msg {
                Msg::Open(_) => open,
                _ => focus,
            });
            std::mem::take(&mut fx.cue)
        };
        assert_eq!(press(90.0), want);
        assert_eq!(press(90.0), open, "focus is there already");
    }
}

/// A list that a view shows as part of its own.
#[component]
fn Part(rows: Vec<(u32, String)>) -> Element {
    use_messages(Whole::Part);
    rsx! {
        column {
            onsecondary: |_| send(Whole::Own),
            List { rows }
        }
    }
}

#[derive(Debug, PartialEq)]
enum Whole {
    Part(Msg),
    Own,
}

/// What a part of a view sends reaches the screen wrapped in the screen's own message, and what the
/// view itself sends as it is.
#[test]
fn a_part_of_a_view_sends_through_the_view() {
    let mut host = Host::new(Part);
    let props = PartProps {
        rows: rows(&[(1, "One")]).rows,
    };
    let mut got = Vec::new();
    for ev in [MenuEvent::Confirm, MenuEvent::Secondary] {
        host.menu(
            props.clone(),
            ev,
            &mut Outbox::default(),
            |msg: Whole, _| {
                got.push(msg);
                None
            },
        );
    }
    let sent = [Msg::Reached(1), Msg::Open(1)].map(Whole::Part);
    assert_eq!(got[..2], sent);
    assert_eq!(got[2..], [Whole::Own]);
}

#[test]
fn a_landed_focus_sends_and_answers_no_input() {
    let mut host = Host::new(List);
    let all = rows(&[(1, "One"), (200, "Two")]);
    assert_eq!(landed(&mut host, &all), [Msg::Reached(1)]);
    assert_eq!(landed(&mut host, &all), []);
    assert_eq!(
        landed(&mut host, &rows(&[(200, "Two")])),
        [Msg::Reached(200)]
    );

    // The row goes and Back comes before the next frame.
    let mut fx = Outbox::default();
    let mut got = Vec::new();
    let pulse = host.menu(
        rows(&[(3, "Three")]),
        MenuEvent::Back,
        &mut fx,
        |msg: Msg, _| {
            got.push(msg);
            Some(MenuPulse::Confirm)
        },
    );
    assert_eq!(got, [Msg::Reached(3)]);
    assert!(pulse.is_none() && fx.nav.is_some(), "Back still leaves");
}

#[test]
fn a_screen_takes_focus_to_a_node_by_name() {
    let mut host = Host::new(List);
    frame(&mut host, &rows(&[(1, "One"), (2, "Two"), (3, "Three")]));
    let (mut fx, mut got) = (Outbox::default(), Vec::new());
    for id in ["3", "9"] {
        let found = host.focus(id, &mut fx, |msg: Msg, _| {
            got.push(msg);
            None
        });
        assert_eq!(found, id == "3");
    }
    assert_eq!(got, [Msg::Reached(3)]);
}

/// A row, a chip while it is `open`, and a tray that the component keeps and shows. `more` of them
/// take the ids that a chip gives back.
#[component]
fn Parts(open: bool, tray: bool, more: u32) -> Element {
    let below = Absent {
        y: 40.0,
        ..Absent::FADED
    };
    rsx! {
        column {
            row { id: "row", focusable: 4.0, height: 50, onactivate: |_| send(Msg::Open(1)) }
            if open {
                row {
                    id: "chip",
                    focusable: 4.0,
                    height: 50,
                    exit: Absent::FADED,
                    onactivate: |_| send(Msg::Open(2)),
                }
            }
            for n in 0..more {
                row { key: "{n}", height: 10, onactivate: |_| send(Msg::Open(3)) }
            }
            row {
                id: "tray",
                shown: tray,
                enter: Enter::From(below),
                autofocus: true,
                focusable: 4.0,
                height: 50,
                onactivate: |_| send(Msg::Open(4)),
            }
        }
    }
}

/// A component says whether a part is there. The tree has it come and go, and an input finds only
/// what is there.
#[test]
fn a_part_comes_and_goes_at_a_word_of_its_component() {
    let canvas = skia_safe::utils::new_null_canvas();
    let mut host = Host::new(Parts);
    let parts = |open, tray, more| PartsProps { open, tray, more };
    let act = |host: &mut Host<PartsProps>, props: PartsProps, ev| {
        let (mut fx, mut got) = (Outbox::default(), Vec::new());
        host.menu(props, ev, &mut fx, |msg: Msg, _| {
            got.push(msg);
            None
        });
        got
    };
    for _ in 0..40 {
        draw(&mut host, parts(true, false, 0), &canvas);
    }
    assert_eq!(
        act(&mut host, parts(true, false, 0), MenuEvent::Confirm),
        [Msg::Open(1)]
    );
    draw(&mut host, parts(true, true, 0), &canvas);
    let work = host.tree().last();
    assert_eq!((work.edits, work.layouts), (1, 0));
    let ok = act(&mut host, parts(true, true, 0), MenuEvent::Confirm);
    assert_eq!(ok, [Msg::Open(4)], "a tray that comes takes focus");

    assert!(host.focus("chip", &mut Outbox::default(), |_: Msg, _| None));
    let gone = parts(false, false, 9);
    let chip = host.tree().rect("chip").unwrap().center();
    draw(&mut host, gone.clone(), &canvas);
    assert!(host.restless());
    assert_eq!(
        act(&mut host, gone.clone(), MenuEvent::Confirm),
        [Msg::Open(1)]
    );
    let press = Pointer {
        x: f64::from(chip.x),
        y: f64::from(chip.y),
        kind: PointerKind::Press,
    };
    let taken = host.pointer(
        gone.clone(),
        press,
        &mut Outbox::default(),
        |msg: Msg, _| panic!("{msg:?} of what is gone"),
    );
    assert!(!taken);
    for _ in 0..40 {
        draw(&mut host, gone.clone(), &canvas);
    }
    assert!(!host.restless());
}

/// A whole view that leaves is drawn as it was until it is gone, and takes nothing. One that comes
/// back has its focus.
#[test]
fn a_view_leaves_as_a_whole() {
    let canvas = skia_safe::utils::new_null_canvas();
    let mut host = Host::new(List);
    let props = rows(&[(1, "One"), (2, "Two")]);
    let side = Absent {
        x: 60.0,
        ..Absent::FADED
    };
    draw(&mut host, props.clone(), &canvas);
    let mut fx = Outbox::default();
    assert!(host.focus("2", &mut fx, |_: Msg, _| None));
    for back_at in [Some(4), None] {
        host.tree().leave(side);
        let mut left = 0.0;
        for n in 0.. {
            let plate = host.tree().plate_rect().map(|p| p.0.left);
            assert!(plate.is_none_or(|p| p >= left), "the plate goes along");
            left = plate.unwrap_or(left);
            for ev in [
                MenuEvent::Back,
                MenuEvent::Confirm,
                MenuEvent::Move(MenuDir::Up),
            ] {
                let none = host.menu(props.clone(), ev, &mut fx, |_: Msg, _| {
                    panic!("it takes nothing")
                });
                assert!(none.is_none() && fx.nav.is_none());
            }
            let over = Pointer {
                x: 100.0,
                y: 60.0,
                kind: PointerKind::Press,
            };
            assert!(!host.pointer(props.clone(), over, &mut fx, |_: Msg, _| None));
            assert!(!host.focus("1", &mut fx, |_: Msg, _| None));
            draw(&mut host, props.clone(), &canvas);
            if host.tree().gone() || back_at == Some(n) {
                assert!(n > 3 && n < 37, "{n} frames");
                break;
            }
        }
        assert!(back_at.is_some() || (host.tree().painted().is_empty() && !host.restless()));
        host.tree().come(side);
        for _ in 0..60 {
            draw(&mut host, props.clone(), &canvas);
        }
        let on = host.tree().rect("2").unwrap();
        assert_eq!(on.left, 0.0);
        assert_eq!(host.tree().plate_rect().unwrap().0, on, "it has its focus");
    }
    host.menu(props, MenuEvent::Back, &mut fx, |_: Msg, _| None);
    assert!(fx.nav.is_some());
}

/// Says each event it hears, and what comes with it.
#[component]
fn Hears(id: &'static str) -> Element {
    fn say<T: std::fmt::Debug + 'static>(what: &'static str) -> impl FnMut(Event<T>) {
        move |e| send(format!("{what} {:?}", e.data()))
    }
    rsx! {
        row {
            id,
            onactivate: say("activate"),
            onpress: say("press"),
            onsecondary: say("secondary"),
            ontertiary: say("tertiary"),
            onmenu: say("menu"),
            onview: say("view"),
            onpage: say("page"),
            onmove: say("move"),
            onjump: say("jump"),
            onfocus: say("focus"),
            onblur: say("blur"),
            onrest: say("rest"),
            onback: say("back"),
            onsector: say("sector"),
            onkey: say("key"),
            ontext: |e: Event<Zeroizing<String>>| send(format!("text {}", **e.data())),
            onpreedit: say("preedit"),
            onrange: say("range"),
            onpointer: say("pointer"),
        }
    }
}

#[test]
fn each_event_reaches_its_listener_with_its_data() {
    let mut host = Host::new(Hears);
    host.show(HearsProps { id: "it" });
    let name = host.tree().name_of("it").unwrap();
    let (kind, x, y, width, height) = (PointerKind::Press, 1.0, 2.0, 3.0, 4.0);
    let (at, span) = (
        Touched {
            kind,
            x,
            y,
            width,
            height,
            part: None,
        },
        Span::default(),
    );
    let all = [
        (Did::Activate, "activate ()".to_owned()),
        (Did::Press, "press ()".to_owned()),
        (Did::Secondary, "secondary ()".to_owned()),
        (Did::Tertiary, "tertiary ()".to_owned()),
        (Did::Menu, "menu ()".to_owned()),
        (Did::View, "view ()".to_owned()),
        (Did::Page(-1), "page -1".to_owned()),
        (Did::Move(MenuDir::Left), "move Left".to_owned()),
        (Did::Jump(-1), "jump -1".to_owned()),
        (Did::Focus, "focus ()".to_owned()),
        (Did::Blur, "blur ()".to_owned()),
        (Did::Rest, "rest ()".to_owned()),
        (Did::Back, "back ()".to_owned()),
        (Did::Sector(Some(2)), "sector Some(2)".to_owned()),
        (Did::Key(Key::Tab), "key Tab".to_owned()),
        (Did::Text(Zeroizing::new("a".into())), "text a".to_owned()),
        (Did::Preedit("b".into()), "preedit \"b\"".to_owned()),
        (Did::Range(span), format!("range {span:?}")),
        (Did::Pointer(at), format!("pointer {at:?}")),
    ];
    for (ev, said) in all {
        let (acted, sent) = host.input::<_, String>(|_, fire| fire(name, ev));
        assert_eq!((acted, sent), (true, vec![said]));
    }
}

/// Fails on 1 and, one component further in, on 2.
#[component]
fn Fails(on: u32) -> Element {
    assert_ne!(on, 1, "the view");
    if on == 0 {
        return rsx! { column {} };
    }
    rsx! { Fails { on: on - 1 } }
}

fn show(on: &[u32]) {
    let mut host = Host::new(Fails);
    for on in on {
        host.show(FailsProps { on: *on });
    }
}

#[test]
#[should_panic(expected = "a component did not render")]
fn a_component_that_panics_takes_the_screen_down() {
    show(&[1]);
}

#[test]
#[should_panic(expected = "a component did not render")]
fn a_component_that_panics_on_a_later_run_does_too() {
    show(&[0, 1]);
}

#[test]
#[should_panic(expected = "a component did not render")]
fn a_component_inside_another_does_too() {
    show(&[0, 2]);
}

/// A card that lifts while it is chosen.
#[component]
fn Lifts(chosen: bool) -> Element {
    let to = |rest, lifted| {
        To(
            if chosen { lifted } else { rest },
            crate::anim::springs::FOCUS.kc(),
        )
    };
    rsx! {
        row {
            focusable: 4.0,
            width: 100,
            height: 50,
            scale: to(1.0, 2.0),
            shift_x: to(0.0, 50.0),
            shift_y: to(0.0, 25.0),
            opacity: to(1.0, 0.5),
        }
    }
}

#[test]
fn a_component_names_a_goal_and_the_tree_gets_there() {
    let mut host = Host::new(Lifts);
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
    let mut frame = |chosen| {
        draw(&mut host, LiftsProps { chosen }, surface.canvas());
        (host.row_rect(0).unwrap(), host.tree().last())
    };
    assert_eq!(frame(false).0, Rect::from_wh(100.0, 50.0));
    let work = frame(true).1;
    assert_eq!((work.edits, work.layouts), (4, 0));
    for _ in 0..90 {
        assert_eq!(frame(true).1, Work::default(), "no component runs for it");
    }
    assert_eq!(frame(true).0, Rect::from_xywh(0.0, 0.0, 200.0, 100.0));
}

/// 2,000 titles 50 high, of which it holds what the window asks for. It keeps that itself, or its
/// screen does and hands it in as `span`.
#[component]
fn Titles(on: usize, span: Option<Span>) -> Element {
    let mut own = use_signal(Span::default);
    let kept = span.is_none();
    let span = span.unwrap_or(own());
    let held = span.with(on, 2_000);
    rsx! {
        scroll { grow: true,
            window {
                count: 2_000,
                extent: 50,
                onrange: move |e: Event<Span>| {
                    match kept {
                        true => own.set(*e.data()),
                        false => send(Msg::Needs(*e.data())),
                    }
                },
                for i in held {
                    row { key: "{i}", at: i, focusable: 4.0, id: "{i}" }
                }
            }
        }
    }
}

/// The screen of a list of titles.
struct Shelf {
    view: Host<TitlesProps>,
    on: usize,
    span: Option<Span>,
}

impl Shelf {
    fn props(&self) -> TitlesProps {
        let (on, span) = (self.on, self.span);
        TitlesProps { on, span }
    }

    /// A frame under Reduce Motion, where a list jumps, and how many titles show in it.
    fn frame(&mut self) -> usize {
        let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
        let (ui, rect) = (Frame::default(), Rect::from_wh(400.0, 300.0));
        let ui = Frame::new(ui.ink, true, false, 0.0);
        let (props, canvas) = (self.props(), surface.canvas());
        let step = |s: &mut Shelf, msg| {
            if let Msg::Needs(span) = msg {
                s.span = Some(span);
            }
            s.props()
        };
        FONTS.with(|fonts| {
            Host::frame(
                self,
                |s| &mut s.view,
                props,
                canvas,
                &ui,
                fonts,
                rect,
                1.0,
                1.0 / 60.0,
                step,
            );
        });
        let tree = self.view.tree();
        let shows = |i: &usize| {
            let at = tree.rect(&i.to_string());
            at.is_some_and(|r| r.bottom > 0.0 && r.top < 300.0)
        };
        (0..2_000).filter(shows).count()
    }
}

/// A jump lands far from every title that is held. The frame it lands in shows all of them, whoever
/// keeps what the window asks for, and the next one has nothing left to do.
#[test]
fn a_window_is_complete_in_the_frame_it_jumps_in() {
    for span in [None, Some(Span::default())] {
        let view = Host::new(Titles);
        let mut shelf = Shelf { view, on: 0, span };
        assert_eq!([0; 3].map(|_| shelf.frame()), [6, 6, 6], "the first");
        shelf.on = 1_500;
        shelf.view.show(shelf.props());
        assert!((shelf.view).focus("1500", &mut Outbox::default(), |_: Msg, _| None));
        assert_eq!(shelf.frame(), 7);
        println!("a jump: {:?}", shelf.view.tree().last());
        assert_eq!(shelf.frame(), 7);
        assert_eq!(shelf.view.tree().last(), Work::default());
    }
}

/// As many columns as fit in the room it hears of, with the height it has in a label.
#[component]
fn Columns(air: f64) -> Element {
    let mut room = use_signal(|| (0.0, 0.0));
    let (wide, high): (f64, f64) = room();
    rsx! {
        column { grow: true, least: 0, padding: air, onroom: move |e: Event<(f64, f64)>| room.set(*e.data()),
            row { gap: 10,
                for i in 0..(wide / 60.0) as usize {
                    column { key: "{i}", id: "{i}", focusable: 4.0, width: 50, height: high }
                }
            }
        }
        column { height: 100 }
    }
}

/// What lays out by its room has it in the frame it is first drawn in and in the one that changes it.
/// Nothing comes of a frame in which it stays.
#[test]
fn a_node_hears_what_room_it_has() {
    let mut host = Host::new(Columns);
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
    let mut last = |host: &mut Host<ColumnsProps>, air, i: usize| {
        draw(host, ColumnsProps { air }, surface.canvas());
        host.tree().rect(&i.to_string())
    };
    assert_eq!(last(&mut host, 0.0, 5).unwrap().height(), 200.0);
    assert_eq!(last(&mut host, 0.0, 6), None);
    assert_eq!(host.tree().last(), Work::default());
    assert_eq!(last(&mut host, 50.0, 4).unwrap().height(), 100.0);
    assert_eq!(last(&mut host, 50.0, 5), None);
}

/// Asks for something else whenever it is heard.
#[component]
fn Restless(first: usize) -> Element {
    let mut n = use_signal(move || first);
    rsx! {
        scroll { grow: true,
            window { count: 1_000 * n(), extent: 50.0 / n() as f64, onrange: move |_| n *= 2 }
        }
    }
}

#[test]
fn a_frame_that_never_settles_is_painted_all_the_same() {
    let mut host = Host::new(Restless);
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
    for _ in 0..3 {
        draw(&mut host, RestlessProps { first: 1 }, surface.canvas());
        assert_eq!(host.tree().last().layouts, 1 + super::dx::SETTLES);
    }
}

/// Cards wider together than the view, in a row that says how it scrolls.
#[component]
fn Carousel(count: usize) -> Element {
    rsx! {
        scroll {
            sideways: true,
            follow: Follow::Start,
            recoil: Recoil::Whole(Axis::Horizontal),
            for i in 0..count {
                row { key: "{i}", focusable: 4.0, width: 150, height: 50, enter: Enter::Card(i) }
            }
        }
    }
}

#[test]
fn a_component_lays_out_a_carousel() {
    let mut host = Host::new(Carousel);
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
    let mut fx = Outbox::default();
    let props = CarouselProps { count: 4 };
    let mut left = |host: &mut Host<CarouselProps>, i| {
        for _ in 0..90 {
            draw(host, props.clone(), surface.canvas());
        }
        host.row_rect(i).unwrap().left
    };
    assert_eq!(left(&mut host, 1), 150.0);
    let right = MenuEvent::Move(MenuDir::Right);
    let pulse = host.menu(props.clone(), right, &mut fx, |_: Msg, _| None);
    assert!(matches!(pulse, Some(MenuPulse::Move)));
    assert_eq!(left(&mut host, 1), 0.0);
}

/// Two screens in a console's one tree: each has its own focus and hears its own inputs, and one
/// that goes takes its nodes along.
#[test]
fn two_hosts_share_one_tree() {
    let (tree, canvas) = (
        crate::view::dx::SharedTree::default(),
        skia_safe::utils::new_null_canvas(),
    );
    let mut hosts = [Host::new(List), Host::new(List)];
    let props = rows(&[(1, "One"), (2, "Two")]);
    let mut fx = Outbox::default();
    for host in &mut hosts {
        host.join(&tree);
        host.join(&tree);
        draw(host, props.clone(), &canvas);
    }
    let [mut first, second] = hosts;
    assert_ne!(first.scope(), second.scope());
    assert!(first.focus("2", &mut fx, |_: Msg, _| None));
    assert_eq!(first.spoken().as_deref(), Some("Two"));
    assert_eq!(second.spoken().as_deref(), Some("One"));
    let mut heard = Vec::new();
    first.menu(props.clone(), MenuEvent::Confirm, &mut fx, |msg: Msg, _| {
        heard.push(msg);
        None
    });
    assert_eq!(heard, [Msg::Open(2)]);
    let gone = second.scope();
    drop(second);
    assert!(!tree.borrow().holds(gone));
    assert_eq!(frame(&mut first, &props), Work::default());
}
