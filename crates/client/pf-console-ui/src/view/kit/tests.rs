//! The list on a screen of its own, as a pad, a pointer and a screen reader meet it.

use super::List;
use crate::glyphs::{Hint, HintKey};
use crate::motionprobe::{Rules, DT};
use crate::pointer::PointerKind;
use crate::render::Event as Did;
use crate::screens::{Ctx, Outbox, ScreenState, ScreenView};
use crate::testbed::Testbed;
use crate::textprobe::Run;
use crate::theme::{size, space, Frame};
use crate::view::{prelude::*, Drawn, Host, Hosted};
use crate::widgets::{Control, RowSpec, HEADER_H, PLATE_AIR, ROW_H, ROW_MAX_W, SOFT_EDGE};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use skia_safe::{Color4f, Point, Rect};
use MenuDir::{Down, Left, Right, Up};

pub(crate) mod blurb;
mod card;
mod cards;
mod coverflow;
mod foot;
mod key_tray;
mod over;
pub(crate) mod pictures;
mod pieces;
mod pill;
mod prose;
pub(crate) mod shapes;
mod tabs;
mod typing;

/// What a list told its screen.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Msg {
    Pick(usize),
    Adjust(usize, i32),
    Seek(usize, f32),
    Clear(usize),
    On(usize),
}

/// A list over rows that a test sets. It keeps what it hears of them, and a step changes the row
/// that it is on.
#[derive(Clone)]
struct Rows {
    rows: Vec<RowSpec>,
    at: Option<usize>,
    card: bool,
    anew: bool,
    heard: Vec<Msg>,
    /// The row that has focus.
    on: Option<usize>,
}

/// What a value goes through.
const VALUES: [&str; 4] = ["Native", "Automatic", "PyroWave (wired LAN)", "AV1"];

impl Rows {
    /// Focus, OK, a step and a press on a track, as a screen of settings takes them.
    fn hear(&mut self, msg: Msg) -> Option<MenuPulse> {
        let (i, by) = match msg {
            Msg::On(i) => {
                self.on = Some(i);
                return Some(MenuPulse::Move);
            }
            Msg::Pick(i) => (i, 1),
            Msg::Adjust(i, by) => (i, by),
            Msg::Seek(i, _) | Msg::Clear(i) => (i, 0),
        };
        self.heard.push(msg);
        let row = &mut self.rows[i];
        match (msg, row.control) {
            _ if !row.enabled => return Some(MenuPulse::Boundary),
            (Msg::Seek(_, to), _) => row.control = Control::Slider(to),
            (Msg::Clear(_), _) => {}
            (_, Control::Toggle(on)) => row.control = Control::Toggle(!on),
            (_, Control::Value) if row.adjustable => {
                let now = VALUES.iter().position(|v| row.value.as_deref() == Some(v));
                let next = now.map_or(0, |i| (i as i32 + by).rem_euclid(4));
                row.value = Some(VALUES[next as usize].into());
            }
            (Msg::Adjust(..), _) => return Some(MenuPulse::Boundary),
            _ => {}
        }
        Some(MenuPulse::Confirm)
    }
}

impl ScreenState for Rows {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        self.hear(msg)
    }

    fn title(&self) -> String {
        "Rows".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        vec![Hint::new(HintKey::Confirm, "Pick")]
    }
}

#[component]
fn View(rows: Vec<RowSpec>, at: Option<usize>, card: bool, anew: bool) -> Element {
    rsx! {
        List {
            rows, at, card, anew,
            onpick: |i| send(Msg::Pick(i)),
            onadjust: |(i, by)| send(Msg::Adjust(i, by)),
            onseek: |(i, to)| send(Msg::Seek(i, to)),
            ontertiary: |i| send(Msg::Clear(i)),
            onfocus: |i| send(Msg::On(i)),
        }
    }
}

impl Drawn for Rows {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, _: &Ctx) -> ViewProps {
        ViewProps {
            rows: self.rows.clone(),
            at: self.at,
            card: self.card,
            anew: self.anew,
        }
    }
}

type Bed = Testbed<Hosted<Rows>>;

/// The form column in `rect`, px: at most [`ROW_MAX_W`] wide, centred, and never nearer the screen's
/// edge than the margin.
pub(crate) fn column(ui: &Frame, rect: Rect, k: f64) -> Rect {
    let w = (ROW_MAX_W * k).min(f64::from(rect.width()) - 2.0 * ui.edge(k)) as f32;
    Rect::from_xywh(rect.center_x() - w / 2.0, rect.top, w, rect.height())
}

/// `rows` on a screen that opens on row `at`.
fn bed_at(rows: Vec<RowSpec>, at: Option<usize>, card: bool) -> Bed {
    let state = Rows {
        rows,
        at,
        card,
        anew: false,
        heard: Vec::new(),
        on: None,
    };
    Testbed::new(Hosted::of(state), &[])
}

fn bed(rows: Vec<RowSpec>) -> Bed {
    bed_at(rows, None, false)
}

/// Rows with a value that a step changes, called "row 0" and so on.
fn values(of: &[&str]) -> Vec<RowSpec> {
    let row = |(i, v): (usize, &&str)| RowSpec {
        id: Some(format!("row {i}")),
        ..RowSpec::choice(format!("Option {i}"), *v)
    };
    of.iter().enumerate().map(row).collect()
}

fn switch(name: &str, on: bool) -> RowSpec {
    RowSpec {
        id: Some(name.into()),
        ..RowSpec::toggle(name, on)
    }
}

/// What a frame left on the surface: blue, green, red and alpha of each point.
struct Shot(Vec<u8>, usize);

impl Shot {
    /// One more frame of `bed` over nothing.
    fn of<S: Drawn>(bed: &mut Testbed<Hosted<S>>) -> Shot {
        bed.surface.canvas().clear(Color4f::new(0.0, 0.0, 0.0, 0.0));
        bed.frames(1);
        Shot::read(&mut bed.surface)
    }

    fn read(surface: &mut skia_safe::Surface) -> Shot {
        let (w, h) = (surface.width(), surface.height());
        let info = skia_safe::ImageInfo::new(
            (w, h),
            skia_safe::ColorType::BGRA8888,
            skia_safe::AlphaType::Premul,
            None,
        );
        let w = w as usize;
        let mut px = vec![0; w * h as usize * 4];
        assert!(surface.read_pixels(&info, &mut px, w * 4, (0, 0)));
        Shot(px, w)
    }

    fn at(&self, x: f32, y: f32) -> [u8; 4] {
        let i = (y as usize * self.1 + x as usize) * 4;
        self.0[i..i + 4].try_into().unwrap()
    }

    /// The bytes of each line of `r` in the picture.
    fn lines(&self, r: Rect) -> impl Iterator<Item = &[u8]> {
        let mut r = r.round();
        let (w, h) = (self.1 as i32, (self.0.len() / 4 / self.1) as i32);
        r = skia_safe::IRect::intersect(&r, &skia_safe::IRect::from_wh(w, h)).expect("in it");
        (r.top as usize..r.bottom as usize).map(move |y| {
            let line = y * self.1;
            &self.0[(line + r.left as usize) * 4..(line + r.right as usize) * 4]
        })
    }

    fn brightest(&self, r: Rect) -> u8 {
        self.lines(r).flatten().copied().max().unwrap_or(0)
    }

    fn same(&self, other: &Shot, r: Rect) -> bool {
        self.lines(r).eq(other.lines(r))
    }

    /// How far a byte of `r` is off at most.
    fn off(&self, other: &Shot, r: Rect) -> u8 {
        let lines = self.lines(r).zip(other.lines(r)).filter(|(a, b)| a != b);
        let bytes = lines.flat_map(|(a, b)| a.iter().zip(b));
        bytes.map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0)
    }
}

/// An ink with an accent that is no grey.
fn violet() -> Frame {
    let ink = crate::theme::Ink::of(crate::palette::palette("violet"));
    Frame::new(ink, false, false, 0.0)
}

fn is_move(pulse: Option<MenuPulse>) -> bool {
    matches!(pulse, Some(MenuPulse::Move))
}

fn refused(pulse: Option<MenuPulse>) -> bool {
    matches!(pulse, Some(MenuPulse::Boundary))
}

#[test]
fn a_pad_steps_picks_and_is_refused_past_an_end() {
    let mut bed = bed(values(&["Native", "AV1", "AV1"]));
    bed.settle();
    let first = Shot::of(&mut bed);
    assert_eq!(bed.spoken().as_deref(), Some("Option 0, Native"));
    assert!(is_move(bed.go(Down)));
    assert_eq!(bed.screen.on, Some(1));
    assert!(is_move(bed.go(Up)) && refused(bed.go(Up)));
    bed.settle();
    assert!(refused(bed.go(Up)));
    bed.frames(2);
    let row = bed.place("row 2");
    assert!(!Shot::of(&mut bed).same(&first, row), "all rows are pushed");
    bed.settle();
    assert!(Shot::of(&mut bed).same(&first, row), "and come back");

    assert!(matches!(bed.go(Right), Some(MenuPulse::Confirm)));
    bed.pad(MenuEvent::Confirm);
    assert_eq!(bed.screen.heard, [Msg::Adjust(0, 1), Msg::Pick(0)]);
    let row = bed.place("row 2");
    let at = Point::new(row.center_x(), row.center_y());
    assert!(
        bed.point(at, PointerKind::Press),
        "a click picks as OK does"
    );
    assert_eq!(bed.screen.heard[2..], [Msg::Pick(2)]);
    assert_eq!(bed.focus().as_deref(), Some("row 2"));
    bed.pad(MenuEvent::Tertiary);
    assert_eq!(bed.screen.heard[3..], [Msg::Clear(2)]);
}

/// A list that a click does something else to than OK, and one that takes both alike.
#[component]
fn Clicked(apart: bool) -> Element {
    let onpress = EventHandler::new(|i: usize| send(format!("press {i}")));
    rsx! {
        List {
            rows: values(&["Native", "AV1"]),
            onpick: |i| send(format!("pick {i}")),
            onpress: apart.then_some(onpress),
        }
    }
}

#[test]
fn a_list_tells_a_click_from_ok_where_a_screen_asks() {
    for apart in [true, false] {
        let mut host = Host::new(Clicked);
        host.show(ClickedProps { apart });
        let name = host.tree().name_of("row 1").unwrap();
        let mut heard = |ev| host.input::<_, String>(|_, fire| fire(name, ev));
        assert_eq!(heard(Did::Activate).1, ["pick 1"]);
        let press = if apart { vec!["press 1"] } else { Vec::new() };
        assert_eq!(
            heard(Did::Press),
            (apart, press.into_iter().map(String::from).collect())
        );
    }
}

/// A heading stands over its row, clear of the row before, and neither a step nor a pointer finds
/// it. The rows of a card take its whole width.
#[test]
fn a_heading_takes_room_and_no_focus() {
    let mut rows = values(&["Native"; 3]);
    rows[0].header = Some("Picture");
    rows[2].header = Some("Sound");
    let mut wide = bed_at(rows.clone(), None, true);
    wide.frames(1);
    assert_eq!(wide.place("row 0").width(), 1280.0);

    let mut bed = bed(rows);
    bed.settle();
    let [a, b, c] = [0, 1, 2].map(|i| bed.place(&format!("row {i}")));
    assert_eq!((a.width(), a.height()), (ROW_MAX_W as f32, ROW_H as f32));
    assert_eq!(
        (a.top, b.top - a.bottom, c.top - b.bottom),
        (44.0, 10.0, 54.0)
    );
    let words = Rect::from_ltrb(c.left, b.bottom + 14.0, c.left + 100.0, c.top - 14.0);
    let shot = Shot::of(&mut bed);
    assert!(shot.brightest(words) > 60, "it is drawn");
    bed.point(Point::new(c.left + 30.0, c.top - 25.0), PointerKind::Press);
    assert_eq!((bed.screen.on, bed.screen.heard.len()), (Some(0), 0));
    bed.go(Down);
    bed.go(Down);
    assert_eq!(bed.screen.on, Some(2));
}

/// The focus plate's shadow falls below its row. The reduced interface draws none.
#[test]
fn the_reduced_interface_drops_the_plates_shadow() {
    let lit = |reduced_ui: bool| {
        let mut bed = bed(values(&["AV1"]));
        bed.ui.reduced_ui = reduced_ui;
        bed.settle();
        let r = bed.place("row 0");
        // Past the plate's 7 px outset, where only its shadow reaches.
        let under = Rect::from_xywh(r.left, r.bottom + 9.0, r.width(), 16.0);
        let shot = Shot::of(&mut bed);
        shot.brightest(under) > 0
    };
    assert!(lit(false), "the probe sees the shadow");
    assert!(!lit(true));
}

/// The last row's shadow falls past the list, in one that fits and in one scrolled to its end.
#[test]
fn the_last_rows_shadow_falls_past_the_list() {
    for shown in [3.0, 2.0] {
        let mut bed = bed_at(values(&["AV1"; 3]), Some(2), false);
        let tall = shown * (ROW_H + space::ROW_GAP) - space::ROW_GAP;
        bed.rect = Rect::from_xywh(0.0, 20.0, 900.0, tall as f32);
        bed.settle();
        let past = bed.rect.bottom + PLATE_AIR as f32 + 2.0;
        let past = Rect::from_xywh(100.0, past, 700.0, 12.0);
        let shot = Shot::of(&mut bed);
        assert!(shot.brightest(past) > 0, "{shown} rows: the shadow is cut");
    }
}

/// A row keeps its focus and its switch wherever it goes. Two rows with one id are told apart by
/// their order. What has focus and goes leaves it to the last row there is.
#[test]
fn a_row_keeps_its_focus_and_its_switch_when_a_row_above_it_goes() {
    let all = [("A", false), ("B", false), ("C", true), ("C", false)];
    let mut bed = bed(all.map(|(name, on)| switch(name, on)).to_vec());
    bed.settle();
    bed.go(Down);
    bed.go(Down);
    bed.settle();
    let (before, was) = (Shot::of(&mut bed), bed.place("C"));
    bed.screen.state_mut().rows.remove(0);
    bed.frames(1);
    assert_eq!(bed.focus().as_deref(), Some("C"));
    let now = bed.place("C");
    assert_eq!(now, was.with_offset((0.0, -60.0)));
    let after = Shot::of(&mut bed);
    let inside = |r: Rect| r.with_inset((8.0, 8.0));
    assert!(
        before.lines(inside(was)).eq(after.lines(inside(now))),
        "as lit, and on"
    );

    bed.go(Down);
    assert_eq!(bed.focus().as_deref(), Some("C#1"));
    bed.screen.state_mut().rows.truncate(1);
    assert!(refused(bed.go(Down)), "the last one is B");
    assert_eq!(bed.focus().as_deref(), Some("B"));
}

/// An action relabels itself while it runs, and every label changes with the language. Its row
/// goes by its place, as it has no id.
#[test]
fn a_row_keeps_its_focus_when_its_label_changes() {
    let mut bed = bed(vec![
        RowSpec::field("PIN", String::new(), "1234"),
        RowSpec::action("Pair", true),
    ]);
    bed.go(Down);
    bed.settle();
    for label in ["Pairing…", "Koppeln"] {
        bed.screen.state_mut().rows[1].label = label.into();
        bed.frames(1);
        assert_eq!(bed.spoken().as_deref(), Some(label));
        assert!(!bed.screen.moves(), "it stays lit");
    }
}

/// A list 178 dp high holds the focused row and the next one whole, centred, and each soft edge
/// takes only the row past them. At 300 dp the focused row rests between two whole rows.
#[test]
fn a_short_list_keeps_a_neighbour_whole() {
    for h in [178.0, 300.0] {
        let mut bed = bed_at(values(&["AV1"; 20]), Some(10), false);
        bed.rect = Rect::from_xywh(0.0, 200.0, 900.0, h);
        bed.settle();
        let rect = bed.rect;
        let inside = |r: Rect| r.top >= rect.top && r.bottom <= rect.bottom;
        let [up, focus, down, next] = [9, 10, 11, 12].map(|i| bed.place(&format!("row {i}")));
        assert!(inside(focus) && inside(down), "{h}: {focus:?}, {down:?}");
        if h == 300.0 {
            assert!(inside(up), "{h}: {up:?} whole too");
            continue;
        }
        let (above, below) = (focus.top - rect.top, rect.bottom - down.bottom);
        assert!((above - below).abs() < 1.0, "centred: {above}, {below}");
        assert!(above <= SOFT_EDGE as f32, "an edge takes only the next row");
        assert!(!inside(up) && !inside(next), "one row in each edge");
    }
}

/// Between two of the first rows, which both rest at the list's start, a step still brings back
/// what a finger has dragged away.
#[test]
fn a_step_after_a_drag_brings_the_focused_row_back() {
    let mut bed = bed(values(&["AV1"; 30]));
    bed.rect = Rect::from_wh(900.0, 400.0);
    bed.settle();
    let top = bed.place("row 0").top;
    let at = Point::new(450.0, 200.0);
    assert!(bed.point(at, PointerKind::PanStart { horizontal: false }));
    for i in 1..=10 {
        assert!(bed.point(at, PointerKind::Pan { dx: 0.0, dy: -60.0 }));
        bed.frames(1);
        let gone = top - bed.place("row 0").top;
        assert_eq!(gone, 60.0 * i as f32, "the rows go with the finger");
    }
    bed.point(at, PointerKind::Fling { vx: 0.0, vy: 0.0 });
    bed.settle();
    assert_eq!(top - bed.place("row 0").top, 600.0, "they stay there");
    bed.go(Down);
    bed.settle();
    assert_eq!((bed.screen.on, bed.place("row 0").top), (Some(1), top));
}

/// A row that is scrolled out of view, or the part of it that is, takes no pointer.
#[test]
fn a_row_scrolled_out_of_view_takes_no_pointer() {
    let mut bed = bed_at(values(&["AV1"; 20]), Some(10), false);
    bed.rect = Rect::from_xywh(0.0, 400.0, 900.0, 300.0);
    bed.settle();
    let at = Point::new(450.0, 500.0);
    // Row 3 comes to stand across the upper edge, and rows 0 to 2 above it.
    let dy = f64::from(400.0 - ROW_H as f32 / 2.0 - bed.place("row 3").top);
    bed.point(at, PointerKind::PanStart { horizontal: false });
    bed.point(at, PointerKind::Pan { dx: 0.0, dy });
    bed.point(at, PointerKind::Fling { vx: 0.0, vy: 0.0 });
    bed.settle();
    let hidden = bed.place("row 1");
    assert_eq!(bed.place("row 3").center_y(), 400.0);
    for kind in [PointerKind::Move, PointerKind::Press] {
        bed.point(Point::new(450.0, hidden.center_y()), kind);
        bed.point(Point::new(450.0, 396.0), kind);
    }
    assert_eq!((bed.screen.on, bed.screen.heard.len()), (Some(10), 0));
    bed.point(Point::new(450.0, 404.0), PointerKind::Move);
    assert_eq!(bed.screen.on, Some(3), "its lower half does");
}

/// An input method's text in progress stands where the committed text would, with a line under
/// it, and the field says where its caret is.
#[test]
fn a_composing_field_draws_its_text_in_progress_underlined() {
    let draw = |value: &str, preedit: &str| {
        let mut field = RowSpec::field("Name", value.into(), "Placeholder");
        field.id = Some("name".into());
        field.caret = true;
        let mut bed = bed(vec![field]);
        bed.ui.preedit = preedit.into();
        bed.settle();
        let shot = Shot::of(&mut bed);
        (shot, bed.place("name"), bed.ui.caret.get())
    };
    let (composing, cell, caret) = draw("ab", "cd");
    let above = Rect::from_ltrb(cell.left, cell.top, cell.right, cell.center_y());
    assert!(!composing.same(&draw("ab", "").0, cell), "it draws");
    let committed = draw("abcd", "").0;
    assert!(composing.same(&committed, above));
    assert!(!composing.same(&committed, cell), "underlined");
    assert!(draw("", "cd").0.same(&draw("cd", "").0, above));
    let (field, offset) = caret.expect("the caret row says so");
    assert_eq!(field.top, cell.top);
    assert!(offset > field.width() / 2.0 && offset < field.width());
}

/// A stepped value swaps with the one before it, inside its own field and on its own row, and
/// stands as if it had always been there after that. A refused step moves nothing.
#[test]
fn a_stepped_value_swaps_inside_its_field() {
    let mut bed = bed(values(&["PyroWave (wired LAN)", "Native", "AV1"]));
    bed.settle();
    let before = Shot::of(&mut bed);
    let [row, next, last] = [0, 1, 2].map(|i| bed.place(&format!("row {i}")));
    // Right of the field are the chevron and the row's edge.
    let field = row.right - 16.0 - 18.0;
    let beside = Rect::from_ltrb(field + 2.0, row.top, row.right, row.bottom);
    bed.go(Right);
    let mut words = Vec::new();
    for _ in 0..16 {
        crate::textprobe::begin();
        let shot = Shot::of(&mut bed);
        words.extend(crate::textprobe::end().into_iter().map(|r| r.text));
        assert!(shot.same(&before, beside), "it leaves its field");
        assert!(shot.same(&before, next) && shot.same(&before, last));
    }
    for v in ["PyroWave (wired LAN)", "AV1"] {
        assert!(words.iter().any(|w| w == v), "{v} is drawn on the way");
    }
    bed.settle();
    let after = Shot::of(&mut bed);
    let field = Rect::from_ltrb(field - 60.0, row.top, field, row.bottom);
    assert!(!after.same(&before, field), "the probe sees the value");
    let mut other = bed_at(values(&["AV1", "Native", "AV1"]), None, false);
    other.settle();
    assert!(
        Shot::of(&mut other).same(&after, row),
        "at rest it is in place"
    );

    // Refused: it changes nothing.
    bed.screen.state_mut().rows[0].enabled = false;
    bed.settle();
    assert!(refused(bed.go(Right)));
    assert!(!bed.screen.moves());
}

/// A disabled row's reason shortens beside a long label. A choice stays whole and the label is
/// cut. Either way a control's gap stays between the two.
#[test]
fn a_long_value_never_runs_over_its_label() {
    let runs = |row: RowSpec| {
        let mut bed = bed(vec![row]);
        bed.rect = Rect::from_wh(504.0, 200.0);
        bed.settle();
        crate::textprobe::begin();
        bed.frames(1);
        crate::textprobe::end()
    };
    let found = |of: &[Run], is: &dyn Fn(&str) -> bool| -> Run {
        let run = of.iter().find(|r| is(&r.text));
        run.unwrap_or_else(|| panic!("not in {of:?}")).clone()
    };
    let apart = |l: &Run, v: &Run| v.x0 >= l.x1 + space::CONTROL_GAP as f32 - 1.0;
    let label = "Scrollrichtung umkehren";
    let mut row = RowSpec::field(label, "Zeigereingaben sind nicht erlaubt".into(), "");
    row.enabled = false;
    let drawn = runs(row);
    let l = found(&drawn, &|t| t == label);
    let v = found(&drawn, &|t| t.ends_with("erlaubt"));
    assert!(v.text.starts_with('…') && apart(&l, &v), "{l:?}, {v:?}");

    let label = "Transmission directe du Steam Controller 2 et de la manette";
    let drawn = runs(RowSpec::choice(label, "Désactivé"));
    let l = found(&drawn, &|t| t.starts_with("Transmission"));
    let v = found(&drawn, &|t| t == "Désactivé");
    assert!(l.text.ends_with('…') && apart(&l, &v), "{l:?}, {v:?}");
}

/// A press on a slider's track says how far along it is, from the full height of the row and from
/// 8 dp past each end, at any scale. It takes focus and is no OK. Beside the track it is one.
#[test]
fn a_press_on_a_sliders_track_seeks() {
    for k in [1.0, 2.0] {
        let slider = RowSpec {
            id: Some("rate".into()),
            ..RowSpec::slider("Bitrate", "40 Mb/s", 0.5)
        };
        let mut bed = bed(vec![switch("HDR", true), slider]);
        bed.k = k;
        bed.settle();
        let (row, k) = (bed.place("rate"), k as f32);
        // 120 dp of track, then the room of the chevrons and the row's edge.
        let end = row.right - (16.0 + 18.0) * k;
        let start = end - 120.0 * k;
        let quarter = start + 30.0 * k;
        for (x, y, to) in [
            (quarter, row.center_y(), Some(0.25)),
            (quarter, row.top + 2.0, Some(0.25)),
            (start - 6.0 * k, row.center_y(), Some(0.0)),
            (end + 6.0 * k, row.center_y(), Some(1.0)),
            (start - 10.0 * k, row.center_y(), None),
        ] {
            bed.go(Up);
            bed.screen.state_mut().heard.clear();
            assert!(bed.point(Point::new(x, y), PointerKind::Press));
            bed.point(Point::new(x, y), PointerKind::Release);
            assert_eq!(bed.screen.on, Some(1), "{x} at {k}");
            match (bed.screen.heard[..].to_vec().as_slice(), to) {
                ([Msg::Seek(1, at)], Some(to)) => assert!((at - to).abs() < 0.01, "{at}"),
                ([Msg::Pick(1)], None) => {}
                (heard, _) => panic!("{heard:?} at {x} of {start}..{end}"),
            }
        }
        bed.settle();
    }
}

/// A switch's knob crosses its track when the row flips, and the track is filled with ink, on which
/// the knob is dark. A slider's fill follows its place. A mark stands before the label.
#[test]
fn switches_sliders_and_marks_draw_what_they_are_set_to() {
    let mut bed = bed(vec![
        switch("HDR", false)
            .with_icon("sun")
            .with_note("10-bit, BT.2020 PQ"),
        RowSpec {
            id: Some("rate".into()),
            ..RowSpec::slider("Bitrate", "40 Mb/s", 0.25)
        },
    ]);
    bed.ui = violet();
    bed.settle();
    let (row, rate) = (bed.place("HDR"), bed.place("rate"));
    // The track's end, the knob's place while it is off, and its place while it is on.
    let seats = [36.5, 26.0, 11.0].map(|x| row.right - 16.0 - x);
    let white = |px: [u8; 4]| px.iter().all(|c| *c > 200);
    let off = Shot::of(&mut bed);
    let track = |s: &Shot| seats.map(|x| white(s.at(x, row.center_y())));
    assert_eq!(track(&off), [false, true, false]);

    bed.pad(MenuEvent::Confirm);
    bed.screen.state_mut().rows[1].control = Control::Slider(0.75);
    let on_way = Shot::of(&mut bed);
    assert!(track(&on_way)[1], "the knob sets out from there");
    let there = on_way.at(seats[2], row.center_y())[1];
    assert!(there > 60 && there < 200, "and is not here yet: {there}");
    assert!(bed.screen.moves());
    bed.settle();
    let on = Shot::of(&mut bed);
    assert_eq!(track(&on), [true, true, false]);

    let middle = rate.right - 16.0 - 18.0 - 60.0;
    let [quarter, most] = [&off, &on].map(|s| s.at(middle, rate.center_y())[0]);
    assert!(quarter < 110 && most > 150, "{quarter} and {most}");
    let mark = Rect::from_xywh(row.left + 14.0, row.center_y() - 10.0, 24.0, 20.0);
    assert!(on.brightest(mark) > 120, "the mark");
}

/// Reduce Motion keeps what a step does and drops the way there: the switch, the value, the list's
/// place and the pulse of a refused step are there with the next frame.
#[test]
fn reduce_motion_drops_travel_but_not_state() {
    let mut rows = values(&["Native"; 20]);
    rows.insert(0, switch("HDR", false));
    let mut bed = bed(rows);
    bed.rect = Rect::from_wh(900.0, 400.0);
    bed.ui.reduce_motion = true;
    bed.settle();
    let words = |bed: &mut Bed| {
        crate::textprobe::begin();
        bed.frames(1);
        let all = crate::textprobe::end().into_iter();
        all.map(|r| (r.text, r.x0, r.y0)).collect::<Vec<_>>()
    };
    let rest = words(&mut bed);
    bed.pad(MenuEvent::Confirm);
    let (row, shot) = (bed.place("HDR"), Shot::of(&mut bed));
    let track = shot.at(row.right - 16.0 - 36.5, row.center_y());
    assert!(track.iter().all(|c| *c > 200), "it is filled: {track:?}");
    assert!(refused(bed.go(Up)));
    assert_eq!(words(&mut bed), rest, "no row is pushed");

    (0..9).for_each(|_| assert!(is_move(bed.go(Down))));
    bed.go(Right);
    let now = words(&mut bed);
    assert_eq!(bed.spoken().as_deref(), Some("Option 8, Automatic"));
    assert_eq!(bed.place("row 8").center_y(), 200.0, "the list is there");
    bed.settle();
    assert_eq!(words(&mut bed), now);
}

/// The rows arrive once, from the focused one outward. Another list in the place of this one, as
/// behind the next tab, stands at once.
#[test]
fn the_rows_arrive_once() {
    let mut bed = bed(values(&["Native"; 6]));
    bed.frames(1);
    let [first, last] = [0, 5].map(|i| bed.place(&format!("row {i}")));
    let ink = |s: &Shot, r: Rect| s.lines(r).flatten().map(|v| u64::from(*v)).sum::<u64>();
    bed.frames(4);
    let coming = Shot::of(&mut bed);
    bed.settle();
    let there = Shot::of(&mut bed);
    let share = |r: Rect| ink(&coming, r) as f64 / ink(&there, r) as f64;
    assert!(share(last) < 0.5 * share(first).min(1.0), "outward");
    let mut other = values(&["Native"; 6]);
    for (i, row) in other.iter_mut().enumerate() {
        row.id = Some(format!("other {i}"));
    }
    bed.screen.state_mut().rows = other;
    let now = Shot::of(&mut bed);
    assert!(now.same(&there, last), "it does not arrive again");
}

/// A list that takes the place of another one arrives as that one did, and the one before it stands
/// at once as it is back.
#[test]
fn a_list_in_the_place_of_another_arrives() {
    let mut bed = bed(values(&["Native"; 6]));
    bed.settle();
    let there = Shot::of(&mut bed);
    let last = bed.place("row 5");
    let rows = bed.screen.rows.clone();
    let mut menu = rows.clone();
    for (i, row) in menu.iter_mut().enumerate() {
        row.id = Some(format!("other {i}"));
    }
    let state = bed.screen.state_mut();
    (state.rows, state.anew) = (menu, true);
    bed.frames(2);
    let coming = Shot::of(&mut bed);
    assert!(coming.brightest(last) < there.brightest(last) / 2);
    bed.settle();
    assert!(Shot::of(&mut bed).same(&there, bed.rect));
    let state = bed.screen.state_mut();
    (state.rows, state.anew) = (rows, false);
    assert!(Shot::of(&mut bed).same(&there, last));
}

/// The rows, their plate and the scroll go by the rules of motion on a pad's steps, past an end,
/// under a finger and as it lets go.
#[test]
fn a_list_moves_by_the_rules() {
    for (k, reduced) in [(1.35, false), (1.0, true)] {
        let mut rows = values(&["Native"; 30]);
        rows[4].header = Some("Picture");
        let mut bed = bed(rows);
        (bed.k, bed.dt) = (k, DT);
        bed.rect = Rect::from_wh(900.0, 300.0);
        bed.ui = Frame::new(bed.ui.ink, reduced, false, 0.0);
        let mut rules = Rules::new(k, reduced, 0.5);
        // The soft edges blur on the CPU here, and move nothing.
        crate::textprobe::set_bare(true);
        (0..300).for_each(|_| bed.frame_by(&mut rules));
        for dir in [[Down; 5], [Up; 5]].concat().into_iter().chain([Up, Right]) {
            rules.acted();
            bed.go(dir);
            (0..90).for_each(|_| bed.frame_by(&mut rules));
        }
        let at = Point::new(450.0, 200.0);
        rules.acted();
        bed.point(at, PointerKind::PanStart { horizontal: false });
        // A finger sets out and stops as fast as it likes: 3 px a frame are its own.
        rules.jolt = 3.5;
        for _ in 0..100 {
            bed.point(at, PointerKind::Pan { dx: 0.0, dy: -2.0 });
            bed.frame_by(&mut rules);
        }
        bed.point(
            at,
            PointerKind::Fling {
                vx: 0.0,
                vy: -2000.0,
            },
        );
        (0..3000).for_each(|_| bed.frame_by(&mut rules));
        crate::textprobe::set_bare(false);
        let broken = rules.rest(|n| n.starts_with("row"));
        assert!(broken.is_empty(), "{broken:?} at {k}");
    }
}

/// A row that changes is the only one that runs again and is drawn anew, and one that goes takes
/// its own nodes only.
#[test]
fn a_change_of_one_row_edits_that_row() {
    let mut bed = bed(values(&["Native"; 40]));
    bed.settle();
    bed.frames(1);
    assert_eq!(bed.screen.tree().last(), Default::default());
    bed.go(Right);
    bed.frames(1);
    let work = bed.screen.tree().last();
    // Its painter, its value and what a screen reader says.
    assert_eq!((work.edits, work.layouts), (3, 0));
}

/// Each side of a row rests on the whole pixel nearest to where the lengths before it put it. Nothing
/// adds up along the list, so that is true of the last of sixty rows too, which ends where the list does.
#[test]
fn no_row_rests_further_than_half_a_pixel_off() {
    for k in [0.9, 1.25, 1.5] {
        let mut rows = values(&["Native"; 60]);
        for row in rows.iter_mut().skip(3).step_by(7) {
            row.header = Some("Picture");
        }
        let heads: Vec<bool> = rows.iter().map(|r| r.header.is_some()).collect();
        let mut bed = bed(rows);
        (bed.k, bed.rect) = (k, Rect::from_wh(1200.0, 500.0));
        let mut far = 0.0f64;
        for steps in [0, 30, 29] {
            (0..steps).for_each(|_| _ = bed.go(Down));
            bed.settle();
            let r = bed.screen.tree().plate_rect().expect("a plate").0;
            let sides = [r.left, r.top, r.right, r.bottom];
            assert!(sides.iter().all(|v| v.fract() == 0.0), "{r:?} at {k}");
            let mut top = f64::from(bed.place("row 0").top);
            for (i, head) in heads.iter().enumerate() {
                top += if *head { HEADER_H * k } else { 0.0 };
                let r = bed.place(&format!("row {i}"));
                let half = ROW_MAX_W * k / 2.0;
                for (side, exact) in [
                    (r.left, 600.0 - half),
                    (r.right, 600.0 + half),
                    (r.top, top),
                    (r.bottom, top + ROW_H * k),
                ] {
                    assert_eq!(side.fract(), 0.0, "row {i} at {k}: {r:?}");
                    far = far.max((f64::from(side) - exact).abs());
                }
                top += (ROW_H + space::ROW_GAP) * k;
            }
        }
        println!("{far:.2} px at {k}");
        assert_eq!(bed.place("row 59").bottom, bed.rect.bottom, "at {k}");
        assert!(far <= 0.501, "{far} px at {k}");
    }
}

/// A step and a fling through 200 rows edit nothing and lay nothing out.
#[test]
fn a_step_down_a_long_list_edits_nothing() {
    let mut bed = bed(values(&["Native"; 200]));
    bed.rect = Rect::from_wh(900.0, 640.0);
    bed.settle();
    let frame = |bed: &mut Bed| {
        bed.frames(1);
        assert_eq!(bed.screen.tree().last(), Default::default());
    };
    for _ in 0..60 {
        bed.go(Down);
        frame(&mut bed);
    }
    for kind in [
        PointerKind::PanStart { horizontal: false },
        PointerKind::Pan { dx: 0.0, dy: -30.0 },
        PointerKind::Fling {
            vx: 0.0,
            vy: -3000.0,
        },
    ] {
        assert!(bed.point(Point::new(450.0, 320.0), kind));
    }
    (0..60).for_each(|_| frame(&mut bed));
}
