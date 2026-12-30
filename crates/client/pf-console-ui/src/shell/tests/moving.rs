//! How the shell moves, by the rules of [`crate::motionprobe`]: a screen that takes the place of
//! another, also one that turns round or that another one overtakes, the plate between the tabs and
//! the screen under them, a toast that comes meanwhile.

use super::*;
use crate::motionprobe::{Broken, Rules, DT};
use crate::render::Attr;
use crate::theme::shapes;

use skia_safe::PictureRecorder;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tracing::field::{Field, Visit};
use MenuDir::{Down, Left, Right, Up};

const SIZE: (u32, u32) = (1280, 800);

struct Walk {
    s: Shell,
    rules: Rules,
    fonts: crate::theme::Fonts,
    /// How strong each screen stood in the last frame.
    stood: BTreeMap<String, f32>,
    /// The frames left in which a screen that comes may bring a plate.
    fresh: u8,
}

impl Walk {
    fn new(k: f64, still: bool) -> Walk {
        let (s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
        Walk::over(s, k, still)
    }

    fn over(mut s: Shell, k: f64, still: bool) -> Walk {
        s.settings.reduce_motion = still;
        s.fake_clock = Some((100.0, 1.0 / 60.0));
        let mut walk = Walk {
            s,
            rules: Rules::new(k, still, 0.5),
            fonts: crate::theme::build_fonts().unwrap(),
            stood: BTreeMap::new(),
            fresh: 0,
        };
        // It comes to rest before it is looked at.
        (0..60).for_each(|_| _ = walk.frame(k));
        walk.rules = Rules::new(k, still, 0.5);
        walk.s.fake_clock = Some((200.0, DT));
        walk
    }

    fn rests(&self) -> bool {
        let tree = self.s.picture.tree();
        let still = !tree.borrow().animating();
        still && matches!(self.s.motion, Motion::None) && self.s.parting.is_empty()
    }

    fn frame(&mut self, k: f64) -> Vec<Broken> {
        crate::render::frame_begins();
        let vp = crate::console::Viewport {
            scale: Some(k),
            ..crate::console::Viewport::plain(SIZE.0, SIZE.1)
        };
        let mut rec = PictureRecorder::new();
        let canvas = rec.begin_recording(Rect::from_wh(SIZE.0 as f32, SIZE.1 as f32), false);
        self.s.render_in(canvas, &vp, &self.fonts, None, None, &[]);
        let picture = &self.s.picture;
        let around = picture.around().entered();
        let mut drew = Vec::new();
        let mut stand = BTreeMap::new();
        for key in picture.standing().iter().copied().chain([around]) {
            let mut tree = picture.tree().borrow_mut();
            let all = tree.enter(key).stand().into_iter();
            drew.extend(all.map(|(node, id, rect, o)| {
                // A legend with other hints is another one.
                let wide = if id == "legend" { rect.width() } else { 0.0 };
                (format!("{id} {node} {wide}"), rect, o)
            }));
            stand.insert(format!("{key:?}"), tree.strength());
            tree.enter(around);
        }
        let reach = self.s.reach.get();
        let trays = Rect::from_ltrb(0.0, reach.0, 0.0, reach.1);
        drew.push(("trays".into(), trays, 1.0));
        let mut broken = self.rules.frame(drew);
        // The plate of a screen comes with it, and shows once that does.
        let comes = stand.keys().any(|key| !self.stood.contains_key(key));
        self.fresh = if comes {
            3
        } else {
            self.fresh.saturating_sub(1)
        };
        broken.retain(|b| self.fresh == 0 || b.0 != "a plate comes from nowhere");
        for (key, was) in &self.stood {
            if *was > 0.05 && !stand.contains_key(key) {
                broken.push((format!("{key} is gone at once"), *was));
            }
        }
        self.stood = stand;
        broken
    }
}

/// Each script with 50, 100, 200 and 300 ms between its inputs, and with some of them at a broken
/// scale and under Reduce Motion.
fn walk(acts: &[fn(&mut Shell)]) {
    walk_from(Walk::new, acts);
}

fn walk_from(from: impl Fn(f64, bool) -> Walk, acts: &[fn(&mut Shell)]) {
    crate::textprobe::set_bare(true);
    let some = [50, 200].as_slice();
    let all = [50, 100, 200, 300].as_slice();
    for (k, still, waits) in [(1.0, false, all), (1.35, false, some), (1.0, true, some)] {
        for &ms in waits {
            let mut w = from(k, still);
            let step = |w: &mut Walk, n: usize, act: usize| {
                for i in 0..n {
                    let broken = w.frame(k);
                    let when = format!("{i} ms after act {act}, {ms} ms apart, at {k}, {still}");
                    assert!(broken.is_empty(), "{broken:?} {when}");
                }
            };
            for (i, act) in acts.iter().enumerate() {
                w.rules.acted();
                act(&mut w.s);
                step(&mut w, ms, i + 1);
            }
            // Then until it rests.
            for _ in 0..30 {
                step(&mut w, 50, acts.len());
                if w.rests() {
                    break;
                }
            }
            assert!(matches!(w.s.motion, Motion::None));
            assert_eq!(w.s.picture.standing().len(), 1, "one screen stands");
            assert!(w.s.parting.is_empty(), "what left is let go");
            let off = w.rules.rest(|n| !n.starts_with("plate") && n != "trays");
            assert!(off.is_empty(), "{off:?} at {k}");
        }
    }
    crate::textprobe::set_bare(false);
}

fn push(s: &mut Shell) {
    s.apply_nav(Nav::Push(Box::new(naming())));
}

fn replace(s: &mut Shell) {
    s.apply_nav(Nav::Replace(Box::new(naming())));
}

fn back(s: &mut Shell) {
    s.handle_menu(MenuEvent::Back);
}

fn toast(s: &mut Shell) {
    s.show_toast("Saved".into());
}

fn go(s: &mut Shell, dir: MenuDir) {
    s.handle_menu(MenuEvent::Move(dir));
}

/// To a title's page and back, with its wide picture behind it and with its cover on it.
#[test]
fn a_page_of_a_title_comes_and_goes() {
    let details: fn(&mut Shell) = |s| _ = s.handle_menu(MenuEvent::Tertiary);
    for bare in [&[][..], &[0]] {
        let from = |k, still| {
            let d = Dump::blind((SIZE.0 as i32, SIZE.1 as i32), Some(k));
            let (mut s, _console) = super::title::on_home(&d, bare, false);
            for act in [details, back] {
                act(&mut s);
                super::home::settle(&mut s, &d, &mut Default::default());
            }
            Walk::over(s, k, still)
        };
        walk_from(from, &[details, back, details, back]);
    }
}

/// How strong the page that comes stands, and the one that leaves, in each of so many frames of a
/// millisecond. No page's strength jumps from one frame to the next.
fn strengths(w: &mut Walk, frames: usize) -> Vec<(f32, f32)> {
    let mut all = Vec::new();
    for i in 0..frames {
        let was = w.stood.clone();
        w.frame(1.0);
        for (key, now) in &w.stood {
            let jump = was.get(key).map_or(0.0, |was| (now - was).abs());
            assert!(i == 0 || jump < 0.03, "{key} jumps by {jump} at {i} ms");
        }
        let mut both = (0.0, 0.0);
        for key in w.s.picture.standing() {
            let mut tree = w.s.picture.tree().borrow_mut();
            let around = tree.entered();
            let page = tree.enter(*key);
            match page.is_leaving() {
                true => both.1 = page.strength(),
                false => both.0 = page.strength(),
            }
            tree.enter(around);
        }
        all.push(both);
    }
    all
}

/// A page that leaves is as good as gone while the one that comes still has a fifth of its way to go, on
/// a push and on a pop, for a title's page as for any other. Back in the middle turns both round: how
/// strong a page is goes by how far it is on its way, and neither jumps. Under Reduce Motion the two
/// cross evenly.
#[test]
fn a_page_that_leaves_is_gone_first() {
    let titles = |still| {
        let d = Dump::blind((SIZE.0 as i32, SIZE.1 as i32), Some(1.0));
        let (s, _console) = super::title::on_home(&d, &[], false);
        Walk::over(s, 1.0, still)
    };
    let details: fn(&mut Shell) = |s| _ = s.handle_menu(MenuEvent::Tertiary);
    type Way<'a> = (&'a dyn Fn(bool) -> Walk, fn(&mut Shell));
    let from: [Way; 2] = [(&|still| Walk::new(1.0, still), push), (&titles, details)];
    for (from, open) in from {
        let mut w = from(false);
        // A page that a pop comes back to starts at 0.4.
        for (act, starts) in [(open, 0.0), (back as fn(&mut Shell), 0.4)] {
            act(&mut w.s);
            let way = strengths(&mut w, 700);
            let far = |comes: f32| (comes - starts) / (1.0 - starts);
            let near = way.iter().find(|w| far(w.0) >= 0.8).expect("it comes");
            assert!(near.1 < 0.05, "from {starts}: {near:?}");
            assert_eq!(way[699], (1.0, 0.0));
        }
        open(&mut w.s);
        let there = strengths(&mut w, 60);
        let was = w.stood.clone();
        back(&mut w.s);
        w.frame(1.0);
        for (key, now) in &w.stood {
            let jump = (now - was[key]).abs();
            assert!(jump < 0.03, "{key} turns with a jump of {jump}");
        }
        assert!(there[59].0 > 0.1 && there[59].1 > 0.1, "{:?}", there[59]);
        assert_eq!(strengths(&mut w, 700)[699], (1.0, 0.0));

        let mut w = from(true);
        open(&mut w.s);
        for (comes, goes) in strengths(&mut w, 700) {
            assert!((comes + goes - 1.0).abs() < 0.01, "{comes} {goes}");
        }
    }
}

#[test]
fn a_push_and_a_pop_turn_round() {
    walk(&[push, back, push, back, back]);
}

#[test]
fn a_pop_begun_during_a_pop_goes_on() {
    walk(&[push, push, back, back, push]);
}

#[test]
fn a_replaced_screen_comes_back() {
    walk(&[push, replace, back, replace, replace]);
}

#[test]
fn a_tab_change_overtakes_a_push() {
    walk(&[
        push,
        |s| _ = s.switch_tab(Tab::Players),
        |s| _ = s.switch_tab(Tab::Settings),
        push,
        |s| _ = s.switch_tab(Tab::Hosts),
    ]);
}

#[test]
fn a_toast_comes_during_a_transition() {
    walk(&[push, toast, back, toast, |s| _ = s.switch_tab(Tab::Players)]);
}

#[test]
fn the_plate_goes_between_the_tabs_and_the_screen() {
    walk(&[
        |s| go(s, Up),
        |s| go(s, Right),
        |s| go(s, Left),
        |s| go(s, Down),
        |s| go(s, Up),
        |s| go(s, Down),
    ]);
}

/// What a screen shares with the one that was opened from it flies as that goes back to it. What two tabs
/// share does not.
#[test]
fn a_picture_flies_between_screens_and_not_between_tabs() {
    let mut w = Walk::new(1.0, false);
    // Of all that has one shape in the screen in front the first painter is a picture.
    let mark = |w: &mut Walk| {
        w.s.fake_clock = Some((300.0, 1.0 / 60.0));
        (0..90).for_each(|_| _ = w.frame(1.0));
        w.s.fake_clock = Some((400.0, DT));
        let front = w.s.picture.standing()[0];
        let mut tree = w.s.picture.tree().borrow_mut();
        let around = tree.entered();
        let page = tree.enter(front);
        for (node, _, at, _) in page.stand() {
            let shape = format!("{:.2}", at.width() / at.height());
            page.set(node.into(), Attr::FliesAs(Some(shape)));
        }
        tree.enter(around);
    };
    let flies = |w: &mut Walk| {
        let broken = w.frame(1.0);
        assert!(broken.is_empty(), "{broken:?}");
        w.s.picture.tree().borrow().in_flight().len()
    };
    push(&mut w.s);
    mark(&mut w);
    push(&mut w.s);
    mark(&mut w);
    w.s.apply_nav(Nav::Pop);
    assert!(flies(&mut w) > 0);
    let ms = (1..3000).find(|_| flies(&mut w) == 0).expect("they land");
    assert!(ms > 200, "{ms}");
    w.s.apply_nav(Nav::Pop);
    mark(&mut w);
    w.s.switch_tab(Tab::Players);
    mark(&mut w);
    w.s.switch_tab(Tab::Hosts);
    assert_eq!(flies(&mut w), 0);
}

/// A frame in which nothing changes edits no node and lays nothing out, on each tab and in a pushed
/// screen.
#[test]
fn a_frame_of_an_unchanged_console_does_no_work() {
    let mut w = Walk::new(1.0, false);
    let acts: [fn(&mut Shell); 4] = [
        |_| {},
        |s| _ = s.switch_tab(Tab::Players),
        |s| _ = s.switch_tab(Tab::Settings),
        push,
    ];
    for (at, act) in acts.into_iter().enumerate() {
        act(&mut w.s);
        w.s.fake_clock = Some((300.0 + at as f64, 1.0 / 60.0));
        (0..180).for_each(|_| _ = w.frame(1.0));
        for _ in 0..30 {
            w.frame(1.0);
            let done = w.s.picture.last();
            assert_eq!((done.edits, done.layouts), (0, 0), "after act {at}");
        }
    }
}

/// The capsules of the hint bars, the chip and a toast stand on whole pixels at rest, also at a broken
/// scale and round two lines.
#[test]
fn what_rests_is_drawn_on_whole_pixels() {
    let scenes: [fn(&mut Shell); 4] = [
        |_| {},
        toast,
        |s| s.show_toast("Living Room PC is not reachable. ".repeat(5)),
        |s| s.set_connecting(Some("Living Room PC".into())),
    ];
    let mut off = Vec::new();
    for k in [0.9, 1.0, 1.25, 1.6] {
        for (at, scene) in scenes.into_iter().enumerate() {
            let mut w = Walk::new(k, false);
            scene(&mut w.s);
            w.s.fake_clock = Some((200.0, 1.0 / 60.0));
            (0..90).for_each(|_| _ = w.frame(k));
            shapes::begin();
            w.frame(k);
            let sides = |r: Rect| [r.left, r.top, r.right, r.bottom];
            let whole = |r: Rect| sides(r).iter().all(|v| (v - v.round()).abs() < 0.01);
            let all = shapes::end().into_iter().map(|s| s.rect);
            off.extend(all.filter(|r| !whole(*r)).map(|r| (k, at, r)));
        }
    }
    assert!(off.is_empty(), "{off:?}");
}

/// Halfway in, a takeover's card is as strong in every pixel: none of what it covers shows through
/// its words.
#[test]
fn a_card_comes_as_one() {
    let fonts = crate::theme::build_fonts().unwrap();
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let vp = crate::console::Viewport::plain(1280, 800);
    // The clock stands, so nothing but the card changes.
    let mut frames = |s: &mut Shell, n: usize| {
        for _ in 0..n {
            s.fake_clock = Some((200.0, 1.0 / 60.0));
            s.render_in(surface.canvas(), &vp, &fonts, None, None, &[]);
        }
        let pix = surface.peek_pixels().unwrap();
        // Between the band over the screen and the one under it.
        let rows = 120 * 1280..660 * 1280;
        pix.pixels::<[u8; 4]>().unwrap()[rows].to_vec()
    };
    let under = frames(&mut s, 90);
    s.set_connecting(Some("Living Room PC".into()));
    let half = frames(&mut s, 3);
    let up = s
        .picture
        .shown()
        .as_ref()
        .unwrap()
        .card
        .as_ref()
        .unwrap()
        .appear;
    assert!((0.2..0.8).contains(&up), "{up}");
    let whole = frames(&mut s, 90);
    let of = |i: usize, c: usize| f64::from(under[i][c]) * (1.0 - up) + f64::from(whole[i][c]) * up;
    let all = (0..half.len()).flat_map(|i| (0..3).map(move |c| (i, c)));
    let off = all.map(|(i, c)| (f64::from(half[i][c]) - of(i, c)).abs());
    let most = off.fold(0.0, f64::max);
    assert!(most <= 2.0, "{most} of 255 off at {up}");
}

/// The names of the components that ran: the framework has a span for each run.
#[derive(Clone, Default)]
struct Ran(Arc<Mutex<Vec<String>>>);

impl Visit for Ran {
    fn record_debug(&mut self, _: &Field, name: &dyn std::fmt::Debug) {
        let name = format!("{name:?}");
        let last = name.rsplit("::").next().unwrap_or_default();
        self.0.lock().unwrap().push(last.to_owned());
    }
}

impl tracing::Subscriber for Ran {
    fn enabled(&self, m: &tracing::Metadata<'_>) -> bool {
        m.name() == "render" && m.is_span()
    }
    fn new_span(&self, of: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        of.record(&mut self.clone());
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, _: &tracing::Event<'_>) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// The shell's own component runs where something that the shell shows changed, and of what it holds
/// only what reads that, once a frame. What stood is not built again. The first frame of a takeover
/// takes the screen's hints away and has hints of its own. A new minute begins while nothing happens.
#[test]
fn a_change_runs_only_what_reads_it() {
    let ran = Ran::default();
    let _on = tracing::subscriber::set_default(ran.clone());
    let mut w = Walk::new(1.0, false);
    // Each root is built the first time that it shows.
    for tab in [Tab::Players, Tab::Hosts] {
        w.s.switch_tab(tab);
        w.s.fake_clock = Some((200.0, 1.0 / 60.0));
        (0..90).for_each(|_| _ = w.frame(1.0));
    }
    let minute = |s: &Shell| s.now_ms() / 60_000;
    w.s.fake_clock = Some((239.5, 1.0 / 60.0));
    let before = minute(&w.s);
    type Act = fn(&mut Shell);
    let acts: [(&str, Act, &[&str]); 4] = [
        ("nothing", |_| {}, &[]),
        ("a toast", toast, &["root", "ToastLine"]),
        (
            "a tab change",
            |s| _ = s.switch_tab(Tab::Players),
            &["root", "Over", "Bar", "Strip", "Keys", "Legend", "Legend"],
        ),
        (
            "a takeover",
            |s| s.set_connecting(Some("Living Room PC".into())),
            &[
                "root", "Notice", "Keys", "Keys", "Legend", "Legend", "Legend",
            ],
        ),
    ];
    for (name, act, runs) in acts {
        let card = name == "a takeover";
        let painters = |s: &Shell| -> Vec<u64> {
            let all = s.picture.around().stand().into_iter();
            let all = all.filter(|(_, id, ..)| !card || id != "legend");
            all.map(|(node, ..)| node).collect()
        };
        let stood = painters(&w.s);
        assert_eq!(minute(&w.s) > before, name != "nothing");
        act(&mut w.s);
        for i in 0..60 {
            ran.0.lock().unwrap().clear();
            w.frame(1.0);
            let all = ran.0.lock().unwrap().clone();
            let of = |all: &[&str], name: &str| all.iter().filter(|n| **n == name).count();
            let now: Vec<&str> = all.iter().map(String::as_str).collect();
            let more = now.iter().find(|n| of(&now, n) > of(runs, n));
            assert!(more.is_none(), "{all:?} in frame {i} of {name}");
            if i == 0 {
                let now = painters(&w.s);
                assert!(stood.iter().all(|n| now.contains(n)), "{name}");
            }
        }
    }
}

/// The rules see a screen that is cut.
#[test]
#[should_panic(expected = "is gone at once")]
fn a_cut_is_seen() {
    walk(&[
        push,
        |s| s.motion = Motion::None,
        push,
        |s| {
            s.stack.truncate(1);
            s.motion = Motion::None;
        },
    ]);
}
