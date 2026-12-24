//! A strip of tabs over a list of rows, as a screen with sections has them.

use super::super::Tabs;
use super::*;
use crate::widgets::{TabStrip, TAB_STRIP_H};

const TABS: [&str; 7] = [
    "Stream",
    "Video",
    "Audio",
    "Controller",
    "Input",
    "Interface",
    "Presets",
];
const GERMAN: [&str; 7] = [
    "Allgemein",
    "Anzeige",
    "Audio",
    "Eingabe",
    "Controller",
    "Voreinstellungen",
    "Über",
];

/// What the strip is called.
const STRIP: &str = "strip";

struct Sections {
    labels: [&'static str; 7],
    tab: usize,
    /// Focus is in the rows.
    in_rows: bool,
}

#[derive(Clone, Copy)]
enum Go {
    To(usize),
    By(isize),
    Rows,
    Strip,
    On { rows: bool },
}

impl ScreenState for Sections {
    type Msg = Go;

    fn step(&mut self, msg: Go, _: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Go::To(tab) => self.tab = tab,
            Go::By(by) => self.tab = (self.tab as isize + by).rem_euclid(7) as usize,
            Go::Rows => {
                let row = format!("{} 0", self.labels[self.tab]);
                fx.focus = Some(crate::screens::Focus::On(row));
            }
            Go::Strip => fx.focus = Some(crate::screens::Focus::On(STRIP.into())),
            Go::On { rows } => self.in_rows = rows,
        }
        Some(MenuPulse::Move)
    }

    fn title(&self) -> String {
        "Sections".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

#[component]
fn Page(labels: Vec<String>, tab: usize, at: Option<usize>) -> Element {
    let rows = |tab: usize| {
        let row = |i| RowSpec {
            id: Some(format!("{} {i}", labels[tab])),
            ..RowSpec::action(format!("{} {i}", labels[tab]), true)
        };
        (0..20).map(row).collect::<Vec<_>>()
    };
    rsx! {
        column {
            grow: true,
            onjump: |e: Event<isize>| send(Go::By(*e.data())),
            Tabs {
                id: STRIP,
                labels: labels.clone(),
                at: tab,
                ontab: |to| send(Go::To(to)),
                onpick: |_| send(Go::Rows),
                onfocus: |_| send(Go::On { rows: false }),
            }
            for tab in [tab] {
                List {
                    key: "{tab}",
                    rows: rows(tab),
                    at,
                    onpick: |_| {},
                    onfocus: |_| send(Go::On { rows: true }),
                }
            }
        }
    }
}

impl Drawn for Sections {
    type Props = PageProps;
    const COMPONENT: fn(PageProps) -> Element = Page;

    fn props(&self, _: &Ctx) -> PageProps {
        PageProps {
            labels: self.labels.map(str::to_owned).to_vec(),
            tab: self.tab,
            at: self.in_rows.then_some(0),
        }
    }
}

fn sections(labels: [&'static str; 7]) -> Testbed<Hosted<Sections>> {
    let state = Sections {
        labels,
        tab: 0,
        in_rows: false,
    };
    Testbed::new(Hosted::of(state), &[])
}

/// The strip is one stop. Left and right change the section and come round, a jump does so from
/// anywhere, and OK and a step down lead into the rows.
#[test]
fn a_strip_changes_the_section_from_one_stop() {
    let mut bed = sections(TABS);
    bed.settle();
    assert_eq!(bed.spoken().as_deref(), Some("Stream"), "it comes first");
    assert!(is_move(bed.go(Left)));
    bed.frames(1);
    assert_eq!(bed.spoken().as_deref(), Some("Presets"));
    assert!(is_move(bed.go(Right)) && is_move(bed.go(Right)));
    bed.frames(1);
    assert_eq!(bed.spoken().as_deref(), Some("Video"), "it comes round");
    assert!(refused(bed.go(Up)));

    bed.frames(1);
    assert!(is_move(bed.go(Down)));
    assert_eq!(bed.focus().as_deref(), Some("Video 0"));
    bed.go(Down);
    assert!(is_move(bed.pad(MenuEvent::JumpForward)));
    bed.frames(1);
    assert_eq!(bed.focus().as_deref(), Some("Audio 0"), "still in the rows");
    assert!(is_move(bed.go(Up)));
    assert_eq!(bed.spoken().as_deref(), Some("Audio"));
    bed.pad(MenuEvent::Confirm);
    assert_eq!(bed.focus().as_deref(), Some("Audio 0"));
}

/// A strip at rest: its picture, its words and its plate.
struct Seen(Shot, Vec<Run>, Option<Rect>);

impl Seen {
    /// What `frame` draws on `surface`.
    fn of(surface: &mut skia_safe::Surface, frame: impl FnOnce(&mut skia_safe::Surface)) -> Seen {
        surface.canvas().clear(Color4f::new(0.0, 0.0, 0.0, 0.0));
        crate::el::frame_begins();
        crate::textprobe::begin();
        frame(surface);
        let words = crate::textprobe::end();
        let plate = crate::el::drawn().first().map(|p| p.rect);
        Seen(Shot::read(surface), words, plate)
    }
}

/// `w` px wide and as high as the strip at `k`.
fn strip_surface(w: f32, k: f64) -> skia_safe::Surface {
    let size = (w as i32, (TAB_STRIP_H * k) as i32);
    skia_safe::surfaces::raster_n32_premul(size).unwrap()
}

/// What a [`TabStrip`] shows at rest, `w` px wide at `k`, with `at` current.
fn strip(labels: &[&str], at: usize, focused: bool, w: f32, k: f64) -> (TabStrip, Seen) {
    let fonts = crate::theme::test_fonts(&[]);
    let ui = Frame::new(Frame::default().ink, false, true, 0.0);
    let rect = Rect::from_wh(w, (TAB_STRIP_H * k) as f32);
    let mut strip = TabStrip::new();
    let mut surface = strip_surface(w, k);
    let mut frame = |s: &mut skia_safe::Surface| {
        let canvas = s.canvas();
        strip.render(canvas, &ui, rect, labels, at, focused, &fonts, k, 1.0);
    };
    (0..3).for_each(|_| frame(&mut surface));
    let seen = Seen::of(&mut surface, frame);
    (strip, seen)
}

/// What [`Tabs`] show there.
fn tabs(labels: [&'static str; 7], at: usize, focused: bool, w: f32, k: f64) -> Seen {
    let mut bed = sections(labels);
    (bed.k, bed.rect) = (k, Rect::from_wh(w, (300.0 * k) as f32));
    // The shadow of a plate in the rows would fall on the strip.
    bed.ui = Frame::new(bed.ui.ink, false, true, 0.0);
    (bed.screen.state_mut().tab, bed.screen.state_mut().in_rows) = (at, !focused);
    bed.surface = strip_surface(w, k);
    bed.settle();
    let mut surface = bed.surface.clone();
    Seen::of(&mut surface, |_| bed.frames(1))
}

/// At rest the strip is the one that [`TabStrip`] draws, in every room the console is judged in,
/// where its space gives way and where it scrolls (`scrolls`). Its words stand where they stood, so
/// that without a plate the picture is the same; its plate and its scroll go to whole pixels.
#[test]
fn a_strip_stands_as_a_tab_strip_does() {
    use crate::screens::settings::rows::Section::*;
    let settings = [General, Display, Audio, Input, Controllers, Presets, About].map(|s| s.name());
    for (labels, w, k, scrolls) in [
        (settings, 1280.0, 1.0, false),
        (settings, 710.0, 1.0, false),
        (settings, 960.0, 0.9, false),
        (settings, 780.0, 2.0, true),
        (settings, 2130.0, 3.0, false),
        (TABS, 640.0, 1.0, false),
        (TABS, 600.0, 1.0, false),
        (TABS, 420.0, 1.0, true),
        (GERMAN, 640.0, 0.9, false),
        (GERMAN, 480.0, 0.9, true),
    ] {
        let by = if scrolls { 0.501 } else { 0.01 };
        for (at, focused) in [0, 2, 4, 6]
            .into_iter()
            .flat_map(|i| [(i, true), (i, false)])
        {
            let on = format!("{at} at {w}, focus {focused}");
            let (was, is) = (
                strip(&labels, at, focused, w, k).1,
                tabs(labels, at, focused, w, k),
            );
            for word in &was.1 {
                let now = is.1.iter().find(|r| r.text == word.text);
                let now = now.unwrap_or_else(|| panic!("no {} with {on}", word.text));
                let [x, y] = [now.x0 - word.x0, now.y0 - word.y0].map(f32::abs);
                // A strip that starts between two pixels starts on one.
                assert!(x < by && y < 0.5, "{now:?} for {word:?} with {on}");
            }
            if let (Some(now), Some(plate)) = (is.2, was.2) {
                let off = [
                    now.left - plate.left,
                    now.right - plate.right,
                    now.top - plate.top,
                ];
                let most = off.map(f32::abs).into_iter().fold(0.0, f32::max);
                assert!(
                    most <= 0.5 + if scrolls { 0.5 } else { 0.0 },
                    "{now:?} for {plate:?} with {on}"
                );
            }
            // The first row's edge reaches into the strip from under it, and its plate further.
            let tall = if focused { TAB_STRIP_H - 2.0 } else { 30.0 };
            let band = Rect::from_wh(w, (tall * k) as f32);
            assert!(was.0.brightest(band) > 200, "it is drawn");
            if !focused && !scrolls && k.fract() == 0.0 {
                let off = is.0.off(&was.0, band);
                assert!(off <= 1, "another picture with {on}: {off}");
            }
            let ink = |s: &Shot| s.lines(band).flatten().map(|b| f64::from(*b)).sum::<f64>();
            let off = (ink(&is.0) / ink(&was.0) - 1.0).abs();
            assert!(off < 0.02, "{off} brighter or darker with {on}");
        }
    }
}

/// The strip, its plate and its scroll go by the rules of motion as sections change, also faster
/// than the plate gets there, and the plate comes to rest on the current one.
#[test]
fn a_strip_moves_by_the_rules() {
    for reduced in [false, true] {
        let mut bed = sections(TABS);
        (bed.dt, bed.rect) = (DT, Rect::from_wh(390.0, 200.0));
        bed.ui = Frame::new(bed.ui.ink, reduced, false, 0.0);
        let mut rules = Rules::new(1.0, reduced, 0.5);
        crate::textprobe::set_bare(true);
        (0..300).for_each(|_| bed.frame_by(&mut rules));
        for dir in [[Right; 6], [Left; 6]].concat() {
            rules.acted();
            bed.go(dir);
            (0..120).for_each(|_| bed.frame_by(&mut rules));
        }
        while bed.screen.moves() {
            assert!(bed.t < 5.0, "it goes on and on");
            bed.frame_by(&mut rules);
        }
        crate::textprobe::set_bare(false);
        let on = bed.screen.tree().focused().unwrap().1;
        let plate = crate::el::drawn()[0].rect;
        assert!((plate.left - on.left).abs() < 0.01, "{plate:?} on {on:?}");
        assert_eq!(bed.spoken().as_deref(), Some("Stream"));
    }
}

/// A press takes the whole height of the strip, and leaves focus in the rows.
#[test]
fn a_press_on_a_label_opens_its_section() {
    let mut bed = sections(TABS);
    bed.settle();
    bed.go(Down);
    bed.settle();
    let x = strip(&TABS, 0, true, 1280.0, 1.0)
        .0
        .pill(2)
        .unwrap()
        .center_x();
    assert!(bed.point(Point::new(x, TAB_STRIP_H as f32 - 1.0), PointerKind::Press));
    assert_eq!(bed.screen.tab, 2);
    bed.frames(1);
    assert_eq!(bed.focus().as_deref(), Some("Audio 0"));
}

/// A mouse that crosses the strip leaves focus where it is, on the current label too: a label is
/// pressed, which needs no focus on it first. A step can send focus to the strip by its name.
#[test]
fn a_hover_over_the_strip_moves_no_focus() {
    let mut bed = sections(TABS);
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some(STRIP));
    let on = bed.place(STRIP).center();
    bed.go(Down);
    bed.settle();
    assert!(bed.point(on, PointerKind::Move));
    assert_eq!(bed.focus().as_deref(), Some("Stream 0"));
    bed.with(|s, ctx, fx| s.tell(Go::Strip, ctx, fx));
    assert_eq!(bed.focus().as_deref(), Some(STRIP));
}

/// The list behind the next tab stands at its first row at once, wherever the one before it was,
/// and its rows do not arrive.
#[test]
fn the_rows_of_another_section_stand_at_once() {
    let mut bed = sections(TABS);
    bed.rect = Rect::from_wh(900.0, 400.0);
    bed.settle();
    (0..12).for_each(|_| assert!(is_move(bed.go(Down))));
    bed.settle();
    assert!(bed.place("Stream 0").top < 0.0, "it has scrolled");
    bed.pad(MenuEvent::JumpForward);
    bed.frames(1);
    let first = bed.place("Video 0");
    assert_eq!(first.top, TAB_STRIP_H as f32);
    bed.settle();
    assert_eq!(bed.place("Video 0"), first);
}
