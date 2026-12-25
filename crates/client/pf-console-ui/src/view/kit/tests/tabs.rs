//! A strip of tabs over a list of rows, as a screen with sections has them.

use super::super::Tabs;
use super::*;
use crate::widgets::{PILL_GAP, PILL_PAD_X, TAB, TAB_LEAST};
use crate::widgets::{TAB_PILL_H, TAB_PILL_TOP, TAB_STRIP_H};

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

/// A strip at rest: its words and its plate.
fn seen<S: Drawn>(bed: &mut Testbed<Hosted<S>>) -> (Vec<Run>, Option<Rect>) {
    crate::render::frame_begins();
    crate::textprobe::begin();
    bed.frames(1);
    let words = crate::textprobe::end();
    (words, crate::render::drawn().first().map(|p| p.rect))
}

/// Whether the strip of a screen at rest, with its `at`th tab current, stands as every strip does from
/// `top` on. The words of the first tab begin on the margin. The space between two of them gives way
/// down to [`TAB_LEAST`] of it, and past that the strip `scrolls`, with the current tab whole in
/// view. The plate lies round the current one, on whole pixels, as a strip that scrolls does.
pub(crate) fn the_strip_stands<S: Drawn>(
    mut bed: Testbed<Hosted<S>>,
    top: f32,
    labels: &[&str],
    (at, focused, scrolls): (usize, bool, bool),
) {
    let (k, all) = (bed.k, bed.rect);
    let on = format!("{at} of {labels:?} at {k} in {all:?}, focus {focused}");
    bed.draw_over();
    bed.settle();
    let (words, plate) = seen(&mut bed);

    let fonts = crate::theme::test_fonts(&[]);
    let wide = |l: &&str| f64::from(fonts.at(TAB, k).measure(l));
    let (count, bare) = (labels.len() as f64, labels.iter().map(wide).sum::<f64>());
    let room = f64::from(all.width()) - 2.0 * bed.ui.edge(k) - bare;
    let full = (2.0 * count * PILL_PAD_X + (count - 1.0) * PILL_GAP) * k;
    assert_eq!(scrolls, room / full < TAB_LEAST, "{on}");
    let tight = (room / full).clamp(TAB_LEAST, 1.0) * k;
    let find = |i: usize| words.iter().find(|r| r.text == labels[i]);
    let first = f64::from(all.left) + bed.ui.edge(k);
    let begins: Vec<f64> = (0..labels.len())
        .map(|i| {
            let before = labels[..i].iter().map(wide).sum::<f64>();
            first + before + i as f64 * (2.0 * PILL_PAD_X + PILL_GAP) * tight
        })
        .collect();
    let now = find(at).unwrap_or_else(|| panic!("the current tab is out of view, {on}"));
    let slid = f64::from(now.x0) - begins[at];
    let by = if scrolls { 0.501 } else { 0.51 };
    assert!(
        slid < by && (scrolls || slid.abs() < by),
        "{slid} off, {on}"
    );
    assert!(now.x0 >= all.left && now.x1 <= all.right, "{now:?}, {on}");
    let middle = f64::from(top) + (TAB_PILL_TOP + TAB_PILL_H / 2.0) * k;
    for (i, begins) in begins.iter().enumerate() {
        let Some(word) = find(i) else {
            assert!(scrolls, "no {} with {on}", labels[i]);
            continue;
        };
        let off = [
            f64::from(word.x0) - begins - slid,
            f64::from(word.y0 - now.y0),
        ];
        assert!(
            off.iter().all(|by| by.abs() < 0.02),
            "{off:?} off, {word:?}, {on}"
        );
        assert!(f64::from(word.y0) < middle && f64::from(word.y1) > middle);
    }
    assert_eq!(focused, focused && plate.is_some(), "{on}");
    if let Some(plate) = plate.filter(|_| focused) {
        let hang = PILL_PAD_X * tight;
        let left = begins[at] + slid - hang;
        let high = f64::from(top) + TAB_PILL_TOP * k;
        let want = [
            left,
            high,
            left + wide(&labels[at]) + 2.0 * hang,
            high + TAB_PILL_H * k,
        ];
        let is = [plate.left, plate.top, plate.right, plate.bottom].map(f64::from);
        let most = is.into_iter().zip(want).map(|(a, b)| (a - b).abs());
        assert!(
            most.fold(0.0, f64::max) < 1.01,
            "{plate:?} for {want:?}, {on}"
        );
    }
}

/// The rooms the console is judged in: scale, width and height, px.
pub(crate) const ROOMS: [(f64, f32, f32); 5] = [
    (1.0, 1280.0, 800.0),
    (1.0, 710.0, 800.0),
    (0.9, 960.0, 540.0),
    (2.0, 780.0, 1688.0),
    (3.0, 2130.0, 2400.0),
];

/// The strip begins on the margin where it has room, where its space gives way and where it scrolls.
#[test]
fn a_strip_stands_on_the_margin() {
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
            the_strip_stands(bed, 0.0, &labels, (at, focused, scrolls));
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

/// Under Reduce Motion the strip and its plate are where they go in the first frame after a change of
/// the section, and stay there.
#[test]
fn a_strip_jumps_under_reduce_motion() {
    let mut bed = sections(TABS);
    bed.rect = Rect::from_wh(390.0, 200.0);
    bed.ui = Frame::new(bed.ui.ink, true, false, 0.0);
    bed.settle();
    let mut last = seen(&mut bed).1;
    for at in [1, 2, 3, 4, 5, 6, 5, 4, 3, 2, 1, 0_usize] {
        bed.go(if at > bed.screen.tab { Right } else { Left });
        let first = seen(&mut bed).1;
        assert!(first.is_some() && first != last, "{at}");
        bed.settle();
        assert_eq!(seen(&mut bed).1, first, "{at}");
        last = first;
    }
}

/// A press takes the whole height of the strip, and leaves focus in the rows.
#[test]
fn a_press_on_a_label_opens_its_section() {
    let mut bed = sections(TABS);
    bed.settle();
    bed.go(Down);
    bed.settle();
    let words = seen(&mut bed).0;
    let audio = words.iter().find(|r| r.text == "Audio").unwrap();
    let x = (audio.x0 + audio.x1) / 2.0;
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
