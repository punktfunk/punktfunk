//! The list against the [`MenuList`] that it takes over from: one script of inputs on both, over the
//! same rows, and what each answers, says, tells its screen and draws.

use super::*;
use crate::theme::Fonts;
use crate::widgets::{ListMsg, MenuList, HEADER_H};
use std::time::{Duration, Instant};

/// The rows of [`Rows`] on a [`MenuList`], fed as a screen of settings feeds one.
struct Old {
    state: Rows,
    list: MenuList,
}

impl Old {
    fn apply(&mut self, msg: ListMsg, pulse: Option<MenuPulse>) -> Option<MenuPulse> {
        match msg {
            ListMsg::None => pulse,
            ListMsg::Adjust(by) => self.state.hear(Msg::Adjust(self.list.cursor, by)),
            ListMsg::Activate => self.state.hear(Msg::Pick(self.list.cursor)),
        }
    }
}

impl ScreenView for Old {
    fn menu(&mut self, ev: MenuEvent, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        let (msg, pulse) = self.list.menu(ev, self.state.rows.len());
        self.apply(msg, pulse)
    }

    fn pointer(&mut self, p: crate::pointer::Pointer, _: &mut Ctx, _: &mut Outbox) -> bool {
        let count = self.state.rows.len();
        let on = |i: &usize| p.press() && self.list.on_track(*i, p);
        if let Some(i) = (0..count).find(on) {
            self.list.cursor = i;
            let to = self.list.track_frac(i, p.x).unwrap();
            self.state.hear(Msg::Seek(i, to));
            return true;
        }
        let Some((msg, pulse)) = self.list.taken(p, count) else {
            return false;
        };
        self.apply(msg, pulse);
        true
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        self.state.hints(ctx)
    }

    fn render(
        &mut self,
        canvas: &skia_safe::Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        let rows = &self.state.rows;
        (self.list).render(canvas, ctx.ui, rect, rows, fonts, k, dt, true);
    }

    fn title(&self) -> String {
        self.state.title()
    }

    fn raw(&mut self, input: crate::screens::Raw, _: &mut Ctx, _: &mut Outbox) -> bool {
        matches!(input, crate::screens::Raw::Finger(p) if self.list.pan(p))
    }

    fn announcement(&self, _: &Ctx) -> Option<String> {
        self.list.spoken().map(str::to_owned)
    }

    fn moves(&self) -> bool {
        self.list.animating()
    }
}

/// One thing a person or the console does. A place is a row and how far along it, 0–1.
#[derive(Clone, Copy, Debug)]
enum Act {
    Pad(MenuEvent),
    Point(usize, f32, PointerKind),
    /// A finger on the middle of the list.
    Drag(PointerKind),
    Goes(usize),
    Comes(usize),
    Frames(usize),
    Rest,
}

use Act::{Comes, Drag, Frames, Goes, Pad, Point as At, Rest};

const GO: fn(MenuDir) -> Act = |dir| Pad(MenuEvent::Move(dir));

/// Steps, slow and faster than the list follows, a refused one at each end, OK on every kind of row,
/// a jump by a page, hovers and presses, a drag that a step interrupts, a fling into the end, and
/// rows that come and go.
fn script() -> Vec<Act> {
    use PointerKind::{Fling, Move, Pan, PanStart, Press, Release};
    let pan = |dy| [Drag(Pan { dx: 0.0, dy }), Frames(1)];
    let mut all = vec![Rest, GO(Up), Frames(4), Rest];
    for dir in [Down; 5] {
        all.extend([GO(dir), Frames(5)]);
    }
    all.extend([Pad(MenuEvent::JumpForward), Frames(3), Rest]);
    all.extend([GO(Down); 4]);
    all.extend([Frames(3), GO(Up), Rest]);
    all.extend([GO(Right), Frames(3), GO(Right), Frames(3), GO(Left), Rest]);
    all.extend([Pad(MenuEvent::Confirm), Frames(3), Rest]);
    all.extend([At(7, 0.4, Move), Frames(3), At(9, 0.4, Move), Rest]);
    all.extend([At(9, 0.2, Press), At(9, 0.2, Release), Frames(2), Rest]);
    all.extend([At(10, 0.8, Press), At(10, 0.8, Release), Rest]);
    all.extend([At(8, 0.3, PointerKind::Scroll { up: false }), Rest]);
    all.push(Drag(PanStart { horizontal: false }));
    (0..12).for_each(|_| all.extend(pan(-17.0)));
    all.extend([Drag(Fling { vx: 0.0, vy: 0.0 }), Frames(9), GO(Up), Rest]);
    all.push(Drag(PanStart { horizontal: false }));
    (0..5).for_each(|_| all.extend(pan(-30.0)));
    all.extend([
        Drag(Fling {
            vx: 0.0,
            vy: -3000.0,
        }),
        Frames(30),
        Rest,
    ]);
    all.extend([GO(Down), Rest]);
    all.extend([Goes(20), Frames(3), Rest, Comes(15), Frames(3), Rest]);
    all.extend([GO(Down); 22]);
    all.extend([Rest, GO(Down), Frames(4), Rest, GO(Up), Rest]);
    all
}

/// Every kind of row there is, thirty of them.
fn kinds() -> Vec<RowSpec> {
    let kind = |i: usize| match i % 6 {
        0 => RowSpec::choice("Codec", VALUES[i % 4]),
        1 => RowSpec::toggle("HDR", i % 4 == 1).with_note("10-bit, BT.2020 PQ"),
        2 => RowSpec::action("Restore the defaults", i % 4 == 2).with_icon("sun"),
        3 => RowSpec::field("Name", String::new(), "Living room"),
        4 => RowSpec::slider("Interface size", "100 %", 0.5),
        _ => RowSpec {
            danger: true,
            dot: i % 4 == 1,
            ..RowSpec::action("Forget this host", true)
        },
    };
    let named = |i| RowSpec {
        id: Some(format!("row {i}")),
        header: (i % 7 == 3).then_some("Picture"),
        ..kind(i)
    };
    (0..30).map(named).collect()
}

/// Does `act` to `bed`, whose rows are `rows` and stand at `place`. Answers with the pulse, or
/// whether a pointer was taken.
fn act<S: ScreenView>(
    bed: &mut Testbed<S>,
    act: Act,
    rows: fn(&mut S) -> &mut Vec<RowSpec>,
    place: impl Fn(&mut S, usize) -> Rect,
) -> String {
    match act {
        Pad(ev) => format!("{:?}", bed.pad(ev).map(|p| p as u8)),
        At(i, along, kind) => {
            let r = place(&mut bed.screen, i);
            let at = Point::new(r.left + along * r.width(), r.center_y());
            let taken = bed.point(at, kind);
            // Nothing hangs on who takes a lift. The tree gives it to the node that has the press.
            format!("{}", taken || kind == PointerKind::Release)
        }
        Drag(kind) => {
            let at = Point::new(bed.rect.center_x(), bed.rect.center_y());
            format!("{}", bed.point(at, kind))
        }
        Goes(i) => rows(&mut bed.screen).remove(i).label.to_string(),
        Comes(i) => {
            let new = RowSpec {
                id: Some("new".into()),
                ..RowSpec::action("Add a host", true)
            };
            rows(&mut bed.screen).insert(i, new);
            String::new()
        }
        Frames(_) | Rest => String::new(),
    }
}

fn old_place(s: &mut Old, i: usize) -> Rect {
    s.list.row_rect(i).expect("a row")
}

fn new_place(s: &mut Hosted<Rows>, i: usize) -> Rect {
    let id = s.rows[i].id.clone().expect("a named row");
    s.tree().rect(&id).expect("a row")
}

/// What the screen heard, a place on a track to a thousandth.
fn heard(of: &Rows) -> Vec<Msg> {
    let round = |msg: &Msg| match *msg {
        Msg::Seek(i, to) => Msg::Seek(i, (to * 1000.0).round() / 1000.0),
        msg => msg,
    };
    of.heard.iter().map(round).collect()
}

/// Both lists over `rows`, at `k` in a rect of 900 by `h`.
fn both(rows: Vec<RowSpec>, k: f64, h: f32) -> (Testbed<Old>, Bed) {
    let mut new = bed(rows);
    let state = (*new.screen).clone();
    let list = MenuList::new();
    let mut old = Testbed::new(Old { state, list }, &[]);
    let rect = Rect::from_wh(900.0, h);
    (old.k, old.rect) = (k, rect);
    (new.k, new.rect) = (k, rect);
    let surface = || skia_safe::surfaces::raster_n32_premul((900, 640)).unwrap();
    (old.surface, new.surface) = (surface(), surface());
    (old, new)
}

/// What the comparison of two lists saw so far: how many frames, how many of them show the same
/// picture at rest, and the furthest that a byte of the picture and a side of a row were off, in the
/// frames that move and in those at rest.
#[derive(Debug, Default)]
struct Seen {
    frames: usize,
    same: usize,
    bytes: [u8; 2],
    sides: [f32; 2],
}

/// One more frame of both. Answers whether both are at rest.
fn frame(old: &mut Testbed<Old>, new: &mut Bed, seen: &mut Seen, after: &str) -> bool {
    let (was, is) = (Shot::of(old), Shot::of(new));
    let rests = !old.screen.moves() && !new.screen.moves();
    assert_eq!(new.spoken(), old.spoken(), "{after}");
    assert_eq!(new.hints(), old.hints(), "{after}");
    let mut band = old.rect.with_outset((0.0, 12.0));
    for (i, row) in old.screen.state.rows.iter().enumerate() {
        let top = new_place(&mut new.screen, i).top;
        if row.header.is_some() && top >= old.rect.bottom {
            // A `MenuList` draws no heading of a row out of view.
            band.bottom = band.bottom.min(top - (HEADER_H * old.k) as f32);
        }
    }
    let off = is.off(&was, band);
    // How far one list is scrolled further than the other, and then how far each row is off in it.
    let slid = new_place(&mut new.screen, 0).top - old_place(&mut old.screen, 0).top;
    let far = (0..new.screen.rows.len()).map(|i| {
        let (a, b) = (new_place(&mut new.screen, i), old_place(&mut old.screen, i));
        let (top, bottom) = (a.top - b.top - slid, a.bottom - b.bottom - slid);
        let sides = [a.left - b.left, top, a.right - b.right, bottom];
        sides.map(f32::abs).into_iter().fold(0.0, f32::max)
    });
    let far = far.fold(slid.abs(), f32::max);
    if rests {
        assert!(was.brightest(old.rect) > 200, "nothing is drawn, {after}");
        // Where it is not a whole scale, a `MenuList` and its rows may rest between two pixels.
        let whole = far < 0.02;
        assert!(
            whole || (old.k.fract() != 0.0 && far <= 0.51),
            "{far} px off, {after}"
        );
        assert!(!whole || off <= 5, "{off} off, {after}");
        seen.same += usize::from(whole);
    }
    seen.frames += 1;
    let which = usize::from(rests);
    seen.bytes[which] = seen.bytes[which].max(off);
    seen.sides[which] = seen.sides[which].max(far);
    rests
}

/// Pulses, what the screen hears, hints and the screen reader's words are the same all along, and at
/// rest so are the rows' places and the picture. The frames that move draw no blur, which makes them
/// ten times as fast.
#[test]
fn it_does_what_a_menu_list_does() {
    let (mut seen, mut events) = (Seen::default(), 0);
    for (k, h, reduced) in [
        (1.0, 620.0, false),
        (1.25, 620.0, false),
        (1.5, 500.0, false),
        (1.0, 620.0, true),
    ] {
        let (mut old, mut new) = both(kinds(), k, h);
        old.ui.reduce_motion = reduced;
        new.ui.reduce_motion = reduced;
        for (n, a) in script().into_iter().enumerate() {
            let at = format!("after {a:?}, number {n} at {k}");
            let was = act(&mut old, a, |s| &mut s.state.rows, old_place);
            let is = act(&mut new, a, |s| &mut s.state_mut().rows, new_place);
            assert_eq!(is, was, "the answer {at}");
            assert_eq!(heard(&new.screen), heard(&old.screen.state), "{at}");
            crate::textprobe::set_bare(true);
            match a {
                Frames(n) => (0..n).for_each(|_| {
                    frame(&mut old, &mut new, &mut seen, &at);
                }),
                Rest => {
                    let mut all = 0..600;
                    let rests = all.any(|_| frame(&mut old, &mut new, &mut seen, &at));
                    crate::textprobe::set_bare(false);
                    assert!(rests && frame(&mut old, &mut new, &mut seen, &at), "{at}");
                }
                _ => events += 1,
            }
            crate::textprobe::set_bare(false);
        }
    }
    assert!(seen.same > 50, "{seen:?}");
    println!("{events} events, {seen:?}");
}

/// A row above the one with focus goes. A [`MenuList`] keeps its place in the list, so focus is on
/// another row then, and says nothing. This one keeps the row.
#[test]
fn focus_stays_on_its_row_where_a_menu_list_loses_it() {
    let (mut old, mut new) = both(kinds(), 1.0, 620.0);
    for a in [Rest, GO(Down), GO(Down), GO(Down), Rest] {
        act(&mut old, a, |s| &mut s.state.rows, old_place);
        act(&mut new, a, |s| &mut s.state_mut().rows, new_place);
        old.settle();
        new.settle();
    }
    let had = new.spoken();
    assert_eq!(old.spoken(), had);
    old.screen.state.rows.remove(0);
    new.screen.state_mut().rows.remove(0);
    old.settle();
    new.settle();
    assert_eq!(new.spoken(), had);
    assert_ne!(old.spoken(), had);
}

/// How long each of `n` calls takes, in the middle and at most.
pub(super) fn timed(n: usize, mut call: impl FnMut()) -> (Duration, Duration) {
    let mut all: Vec<_> = (0..n)
        .map(|_| {
            let t = Instant::now();
            call();
            t.elapsed()
        })
        .collect();
    all.sort();
    (all[n / 2], all[n - 1])
}

/// A step and a fling through 200 rows edit nothing and lay nothing out. It also prints what a frame
/// takes on both lists, in the middle and at most: one in which nothing changes, one after a step
/// and one of a fling.
#[test]
fn a_step_down_a_long_list_edits_nothing() {
    let rows = values(&["Native"; 200]);
    let (mut old, mut new) = both(rows, 1.0, 640.0);
    old.settle();
    new.settle();
    let still = (timed(60, || old.frames(1)), timed(60, || new.frames(1)));
    println!("nothing changes: {:?} and {:?}", still.0, still.1);
    assert_eq!(new.screen.tree().last(), Default::default());
    let mut work = Vec::new();
    let stepped = (
        timed(60, || {
            old.go(Down);
            old.frames(1);
        }),
        timed(60, || {
            new.go(Down);
            new.frames(1);
            work.push(new.screen.tree().last());
        }),
    );
    println!("after a step: {:?} and {:?}", stepped.0, stepped.1);
    assert!(work.iter().all(|w| *w == Default::default()), "{work:?}");
    let fling = |to: f64| {
        [
            PointerKind::PanStart { horizontal: false },
            PointerKind::Pan { dx: 0.0, dy: to },
            PointerKind::Fling {
                vx: 0.0,
                vy: 100.0 * to,
            },
        ]
    };
    for kind in fling(-30.0) {
        let at = Point::new(450.0, 320.0);
        assert!(old.point(at, kind) && new.point(at, kind));
    }
    let flung = (timed(60, || old.frames(1)), timed(60, || new.frames(1)));
    println!("in a fling: {:?} and {:?}", flung.0, flung.1);
    assert_eq!(new.screen.tree().last(), Default::default());
    new.go(Right);
    new.frames(1);
    println!("a value that changes: {:?}", new.screen.tree().last());
}
