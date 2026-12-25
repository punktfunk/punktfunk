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
        crate::render::frame_begins();
        crate::textprobe::begin();
        frame(surface);
        let words = crate::textprobe::end();
        let plate = crate::render::drawn().first().map(|p| p.rect);
        Seen(Shot::read(surface), words, plate)
    }
}

/// What a [`TabStrip`] shows at rest in `band` at `k`, with `at` current.
fn strip(labels: &[&str], at: usize, focused: bool, band: Rect, k: f64) -> (TabStrip, Seen) {
    let fonts = crate::theme::test_fonts(&[]);
    let ui = Frame::new(Frame::default().ink, false, true, 0.0);
    let mut strip = TabStrip::new();
    let mut surface = above(band.right, band.bottom);
    let mut frame = |s: &mut skia_safe::Surface| {
        let canvas = s.canvas();
        strip.render(canvas, &ui, band, labels, at, focused, &fonts, k, 1.0);
    };
    (0..3).for_each(|_| frame(&mut surface));
    let seen = Seen::of(&mut surface, frame);
    (strip, seen)
}

/// The top left of a screen, as far as `w` and `h`, px.
fn above(w: f32, h: f32) -> skia_safe::Surface {
    skia_safe::surfaces::raster_n32_premul((w as i32, h.ceil() as i32)).unwrap()
}

/// Whether the strip of a screen at rest, with its `at`th tab current, is the one that a
/// [`TabStrip`] draws from `top` on. The words stand where they stood, so that without a plate the
/// picture is the same. The plate goes to whole pixels, and so does a strip that `scrolls`.
pub(crate) fn stands_as_a_tab_strip<S: Drawn>(
    mut bed: Testbed<Hosted<S>>,
    top: f32,
    labels: &[&str],
    (at, focused, scrolls): (usize, bool, bool),
) {
    let (k, all) = (bed.k, bed.rect);
    let high = (TAB_STRIP_H * k) as f32;
    let band = Rect::from_xywh(all.left, top, all.width(), high);
    let on = format!("{at} of {labels:?} in {band:?}, focus {focused}");
    // The shadow of a plate in the rows would fall on the strip.
    bed.ui = Frame::new(bed.ui.ink, false, true, 0.0);
    bed.surface = above(band.right, band.bottom);
    bed.draw_over();
    bed.settle();
    let mut surface = bed.surface.clone();
    let is = Seen::of(&mut surface, |_| bed.frames(1));
    let was = strip(labels, at, focused, band, k).1;

    let by = if scrolls { 0.501 } else { 0.01 };
    for word in &was.1 {
        let now = is.1.iter().find(|r| r.text == word.text);
        let now = now.unwrap_or_else(|| panic!("no {} with {on}", word.text));
        let [x, y] = [now.x0 - word.x0, now.y0 - word.y0].map(f32::abs);
        assert!(x < by && y < 0.5, "{now:?} for {word:?} with {on}");
    }
    if let Some(plate) = was.2 {
        let now = is.2.expect("a plate");
        let sides = |r: Rect| [r.left, r.top, r.right, r.bottom];
        let off = sides(now).into_iter().zip(sides(plate));
        let most = off.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(most < 0.501 + by, "{now:?} for {plate:?} with {on}");
    }
    // The plate of the first row reaches into the strip from under it.
    let tall = if focused { TAB_STRIP_H - 2.0 } else { 30.0 };
    let seen = Rect::from_xywh(band.left, band.top, band.width(), (tall * k) as f32);
    assert!(was.0.brightest(seen) > 200, "it is drawn");
    if !focused && !scrolls && k.fract() == 0.0 {
        let off = is.0.off(&was.0, seen);
        assert!(off <= 1, "another picture with {on}: {off}");
    }
    let ink = |s: &Shot| s.lines(seen).flatten().map(|b| f64::from(*b)).sum::<f64>();
    let off = (ink(&is.0) / ink(&was.0) - 1.0).abs();
    assert!(off < 0.02, "{off} brighter or darker with {on}");
}

/// The rooms the console is judged in: scale, width and height, px.
pub(crate) const ROOMS: [(f64, f32, f32); 5] = [
    (1.0, 1280.0, 800.0),
    (1.0, 710.0, 800.0),
    (0.9, 960.0, 540.0),
    (2.0, 780.0, 1688.0),
    (3.0, 2130.0, 2400.0),
];

/// The strip stands as [`TabStrip`] draws it where it has room, where its space gives way and where
/// it scrolls.
#[test]
fn a_strip_stands_as_a_tab_strip_does() {
    for (labels, w, k, scrolls) in [
        (TABS, 640.0, 1.0, false),
        (TABS, 600.0, 1.0, false),
        (TABS, 420.0, 1.0, true),
        (GERMAN, 640.0, 0.9, false),
        (GERMAN, 480.0, 0.9, true),
    ] {
        for (at, focused) in [0, 2, 4, 6]
            .into_iter()
            .flat_map(|i| [(i, true), (i, false)])
        {
            let mut bed = sections(labels);
            (bed.k, bed.rect) = (k, Rect::from_wh(w, (300.0 * k) as f32));
            (bed.screen.state_mut().tab, bed.screen.state_mut().in_rows) = (at, !focused);
            stands_as_a_tab_strip(bed, 0.0, &labels, (at, focused, scrolls));
        }
    }
}

/// The strip, its plate and its scroll go by the rules of motion as sections change, also faster
/// than the plate gets there, and the plate comes to rest on the current one.
#[test]
fn a_strip_moves_by_the_rules() {
    let mut bed = sections(TABS);
    (bed.dt, bed.rect) = (DT, Rect::from_wh(390.0, 200.0));
    let mut rules = Rules::new(1.0, false, 0.5);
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
    let plate = crate::render::drawn()[0].rect;
    assert!((plate.left - on.left).abs() < 0.01, "{plate:?} on {on:?}");
    assert_eq!(bed.spoken().as_deref(), Some("Stream"));
}

/// Under Reduce Motion the strip and its plate are where a [`TabStrip`] has them in the first frame
/// after a change of the section, and stay there.
#[test]
fn a_strip_jumps_as_a_tab_strip_does_under_reduce_motion() {
    let fonts = crate::theme::test_fonts(&[]);
    let mut bed = sections(TABS);
    bed.rect = Rect::from_wh(390.0, 200.0);
    bed.ui = Frame::new(bed.ui.ink, true, false, 0.0);
    bed.settle();
    let band = Rect::from_wh(390.0, TAB_STRIP_H as f32);
    let (mut was, ui) = (TabStrip::new(), Frame::new(bed.ui.ink, true, false, 0.0));
    let mut other = above(band.right, band.bottom);
    let mut strip = |at: usize| {
        crate::render::frame_begins();
        was.render(other.canvas(), &ui, band, &TABS, at, true, &fonts, 1.0, DT);
        crate::render::drawn()[0].rect
    };
    strip(0);
    for at in [1, 2, 3, 4, 5, 6, 5, 4, 3, 2, 1, 0_usize] {
        bed.go(if at > bed.screen.tab { Right } else { Left });
        let plate = |bed: &mut Testbed<_>| {
            crate::render::frame_begins();
            bed.frames(1);
            crate::render::drawn()[0].rect
        };
        let (first, stood) = (plate(&mut bed), strip(at));
        assert!(
            (first.left - stood.left).abs() < 0.51,
            "{first:?} for {stood:?}"
        );
        bed.settle();
        assert_eq!(plate(&mut bed), first, "{at}");
    }
}

/// A press takes the whole height of the strip, and leaves focus in the rows.
#[test]
fn a_press_on_a_label_opens_its_section() {
    let mut bed = sections(TABS);
    bed.settle();
    bed.go(Down);
    bed.settle();
    let x = strip(
        &TABS,
        0,
        true,
        Rect::from_wh(1280.0, TAB_STRIP_H as f32),
        1.0,
    )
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
