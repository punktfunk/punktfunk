//! A shelf of large covers under the pad, the wheel and a pointer.

use super::pictures::{covers, titles};
use super::*;
use crate::coverflow::RECEDE_SCALE;
use crate::view::kit::{Coverflow, Title};
use crate::widgets::framed::Badge;
use skia_safe::Contains;
use std::rc::Rc;

struct Flow {
    titles: Rc<[Title]>,
    at: usize,
    on: bool,
    picked: Option<usize>,
}

enum Do {
    On(usize),
    Pick(usize),
    Step(isize),
}

#[component]
fn Page(titles: Rc<[Title]>, at: usize, on: bool) -> Element {
    rsx! {
        column { grow: true,
            Coverflow {
                titles, covers: covers(24), at, on, room: 600.0,
                onpick: |i| send(Do::Pick(i)),
                onfocus: |i| send(Do::On(i)),
                onstep: |by| send(Do::Step(by)),
            }
        }
    }
}

impl ScreenState for Flow {
    type Msg = Do;

    fn step(&mut self, msg: Do, _: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Do::On(i) => (self.at, self.on) = (i, true),
            Do::Pick(i) => self.picked = Some(i),
            Do::Step(by) => {
                let to = self.at.saturating_add_signed(by).min(self.titles.len() - 1);
                fx.focus = Some(crate::screens::Focus::On(format!("t{to}")));
                self.at = to;
            }
        }
        Some(MenuPulse::Move)
    }

    fn title(&self) -> String {
        String::new()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

impl Drawn for Flow {
    type Props = PageProps;
    const COMPONENT: fn(PageProps) -> Element = Page;

    fn props(&self, _: &Ctx) -> PageProps {
        PageProps {
            titles: self.titles.clone(),
            at: self.at,
            on: self.on,
        }
    }
}

type Bed = Testbed<Hosted<Flow>>;

fn bed(n: usize) -> Bed {
    let mut bed = new_bed(n);
    bed.settle();
    bed
}

/// A page before its first frame.
fn new_bed(n: usize) -> Bed {
    let mut bed = Testbed::new(
        Hosted::of(Flow {
            titles: titles(0..n),
            at: 0,
            on: true,
            picked: None,
        }),
        &[],
    );
    // The line glides under Reduce Motion too.
    bed.jumps = true;
    bed
}

/// The current cover stands in the middle of the page and is the largest. The next one is turned: lower
/// at its inner edge than a cover that only shrank.
#[test]
fn the_current_cover_stands_in_the_middle() {
    let mut bed = bed(40);
    for _ in 0..3 {
        bed.go(Right);
        bed.settle();
    }
    assert_eq!(bed.focus().as_deref(), Some("t3"));
    let drawn = |bed: &mut Bed, id: &str| bed.screen.tree().drawn(id).expect("it shows");
    let [before, now, after] = ["t2", "t3", "t4"].map(|id| drawn(&mut bed, id));
    assert!((now.center_x() - 640.0).abs() < 1.0, "{now:?}");
    assert!(before.right < now.left && now.right < after.left);
    let smaller = after.height() < now.height() && after.width() < now.width();
    assert!(smaller, "{after:?} {now:?}");
    let (plate, _) = bed.screen.tree().plate_rect().expect("a plate");
    assert!(plate.contains(now), "{plate:?} {now:?}");
}

/// The covers come one after another, the current one first, and are all there once the last one can be.
#[test]
fn the_covers_arrive_outward_from_the_current_one() {
    let mut there = bed(40);
    let at = ["t0", "t1", "t2"].map(|t| {
        let at = there.screen.tree().drawn(t).expect("it shows");
        (at.center_x() as i32, at.center_y() as i32)
    });
    let light = |bed: &mut Bed| {
        bed.surface.canvas().clear(skia_safe::Color::BLACK);
        bed.frames(1);
        let px = bed.surface.peek_pixels().expect("a raster");
        at.map(|at| {
            let c = skia_safe::Color4f::from(px.get_color(at));
            c.r + c.g + c.b
        })
    };
    let rest = light(&mut there);
    let mut bed = new_bed(40);
    bed.dt = 0.01;
    // The focus plate stands before the first cover does.
    let from = light(&mut bed);
    assert_eq!(from[1..], [0.0; 2]);
    let mut half = [None; 3];
    let all = crate::anim::entrances::CARDS;
    for frame in 0..((all.cap + all.window) / bed.dt).ceil() as usize {
        let now = light(&mut bed);
        for i in 0..3 {
            half[i] = half[i].or((now[i] > (from[i] + rest[i]) / 2.0).then_some(frame));
        }
    }
    let half = half.map(|h| h.expect("it came"));
    assert!(half.windows(2).all(|w| w[0] < w[1]), "{half:?}");
    assert_eq!(light(&mut bed), rest);
}

/// A press beside the middle only brings that cover there, and one on the current cover is OK.
#[test]
fn a_press_picks_only_the_current_cover() {
    let mut bed = bed(40);
    let side = bed.screen.tree().drawn("t2").expect("it shows").center();
    assert!(bed.point(side, PointerKind::Press));
    bed.settle();
    assert_eq!((bed.screen.at, bed.screen.picked), (2, None));
    let middle = bed.screen.tree().drawn("t2").expect("it shows").center();
    bed.point(middle, PointerKind::Press);
    assert_eq!(bed.screen.picked, Some(2));
}

/// The wheel, and so a finger's drag, takes focus from cover to cover, and a far one is reached too.
#[test]
fn the_wheel_goes_along_the_covers() {
    let mut bed = bed(40);
    let middle = Point::new(640.0, 200.0);
    bed.point(middle, PointerKind::Scroll { up: false });
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("t1"));
    bed.with(|s, ctx, fx| s.tell(Do::Step(30), ctx, fx));
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("t31"));
}

/// The name and the facts of the current title stand under the covers, and its badge on it.
#[test]
fn the_words_are_the_current_titles() {
    let mut bed = bed(6);
    let mut all = titles(0..6).to_vec();
    all[1].badge = Some(Badge {
        words: "Running".into(),
        icon: None,
        runs: true,
    });
    bed.screen.state_mut().titles = all.clone().into();
    bed.go(Right);
    bed.settle();
    crate::textprobe::begin();
    bed.frames(1);
    let said: Vec<String> = (crate::textprobe::end().into_iter())
        .map(|run| run.text)
        .collect();
    assert!(said.contains(&all[1].name), "{said:?}");
    assert!(!said.contains(&all[2].name), "{said:?}");
    assert!(said.iter().any(|w| w == "Running"), "{said:?}");
}

/// A press goes to the cover as it is drawn: one that is turned away stands taller than it would if it
/// faced the screen.
#[test]
fn a_press_hits_a_turned_cover_where_it_is_drawn() {
    for (y, on) in [(-4.0, 0), (4.0, 1)] {
        let mut bed = bed(12);
        let [faces, turned] = ["t0", "t1"].map(|id| bed.screen.tree().drawn(id).expect("shows"));
        let unturned = faces.height() * (1.0 - RECEDE_SCALE as f32);
        assert!(turned.height() > 1.1 * unturned, "{turned:?}");
        let at = Point::new(turned.center_x(), turned.top + y);
        bed.point(at, PointerKind::Press);
        assert_eq!(bed.screen.at, on, "a press at {y}");
    }
}

/// Under Reduce Motion the shelf still goes from cover to cover on its way: a jump would not say
/// which way it went.
#[test]
fn a_shelf_glides_under_reduce_motion() {
    let mut bed = bed(12);
    bed.ui = Frame {
        reduce_motion: true,
        ..Default::default()
    };
    bed.settle();
    let at = |bed: &mut Bed| bed.screen.tree().drawn("t1").expect("shows").center_x();
    let from = at(&mut bed);
    bed.go(Right);
    bed.frames(2);
    let way = at(&mut bed);
    bed.settle();
    let to = at(&mut bed);
    assert!(to < way && way < from, "{from} {way} {to}");
}

#[test]
fn the_shelf_moves_by_the_rules() {
    Testbed::walk(
        || bed(12),
        300,
        &[
            |bed| _ = bed.go(Right),
            |bed| _ = bed.go(Right),
            |bed| _ = bed.go(Left),
        ],
    );
}
