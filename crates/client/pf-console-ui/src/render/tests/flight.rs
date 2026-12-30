//! A picture that two pages share ([`Attr::FliesAs`]), a millisecond at a time by the rules of
//! [`crate::motionprobe`]: three pages in one tree, each a component as a screen has it, and a shell
//! that puts one in the place of another as the console's does.

use super::*;
use crate::anim::springs;
use crate::motionprobe::{Rules, DT};
use crate::render::{Absent, Align, Follow, Mounted, Pin, ScopeKey, Speed};
use crate::view::prelude::*;
use crate::view::{Host, SharedTree};
use skia_safe::{Color, Color4f, Point, Surface};
use std::cell::RefCell;

/// The most a side changes its speed by in a millisecond, design units. A spring over the longest way
/// here does so by 0.05, and takes the last quarter of a unit at once.
const JOLT: f32 = 0.3;

thread_local! {
    /// What each picture's painter was asked to draw since the frame began: its page, its key, and
    /// where on the surface.
    static DREW: RefCell<Vec<(&'static str, String, Rect)>> = const { RefCell::new(Vec::new()) };
}

/// The picture `key` as `page` draws it: one colour.
#[derive(PartialEq)]
struct Art {
    page: &'static str,
    key: String,
    tint: Color,
}

impl Painter for Art {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(40.0), 40.0)
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, _: &Fonts, rect: Rect, _: f64, _: &Look) {
        let on = canvas.local_to_device_as_3x3().map_rect(rect).0;
        DREW.with_borrow_mut(|all| all.push((self.page, self.key.clone(), on)));
        canvas.draw_rect(rect, &crate::theme::fill(Color4f::from(self.tint)));
        let foot = Rect::from_ltrb(
            rect.left,
            rect.bottom - rect.height() / 4.0,
            rect.right,
            rect.bottom,
        );
        canvas.draw_rect(foot, &crate::theme::fill(Color4f::new(0.0, 0.0, 0.0, 0.3)));
    }
}

/// What a page shows. The number is that of a title, whose picture has one shape on every page but
/// [`Page::Tall`].
#[derive(Clone, PartialEq)]
enum Page {
    /// Its cover among those of twelve, the one with focus, and how many covers there are.
    Covers(usize, usize),
    /// Its wide picture, or none yet.
    Title(usize, bool),
    /// Its picture at another place, or a second one of the same.
    Wait(usize, bool),
    /// Its picture in another shape.
    Tall(usize),
    /// Its picture as [`Page::Wait`] has it, with a green line under it that belongs to it.
    Framed(usize),
    /// Its picture as the room, which comes and goes as one with a shade, and a green word on it. Another
    /// number is another picture of the title, which stands at once under the last one that fades.
    Worded(usize, usize),
}

const COVERS: usize = 0;
const TITLE: usize = 1;
const WAIT: usize = 2;

const RED: Color = Color::from_rgb(200, 0, 0);
const BLUE: Color = Color::from_rgb(0, 0, 200);

fn art(page: &'static str, i: usize, tint: Color) -> Painted {
    let key = format!("title {i}");
    Painted::new(Art { page, key, tint })
}

const ALL: Pin = Pin {
    x: Align::Fill,
    y: Align::Fill,
    air: 0.0,
};

#[component]
fn Shown(page: Page) -> Element {
    match page {
        Page::Covers(on, count) => rsx! {
            scroll { grow: true, gap: 10.0, follow: Follow::AsNeeded,
                for row in 0..count.div_ceil(3) {
                    row { key: "{row}", gap: 10.0,
                        for i in row * 3..count.min(row * 3 + 3) {
                            paint { key: "{i}", width: 120.0, height: 72.0, focusable: 14.0, cut: 14.0,
                                autofocus: i == on, painter: art("covers", i, RED),
                                flies_as: "title {i}" }
                        }
                    }
                }
            }
        },
        Page::Title(i, there) => rsx! {
            column { grow: true,
                column { height: 30.0 }
                if there {
                    paint { height: 240.0, cut: 24.0, painter: art("title", i, BLUE),
                        flies_as: "title {i}" }
                }
            }
        },
        Page::Wait(i, again) => rsx! {
            column { grow: true, padding: 100.0,
                if again {
                    paint { width: 100.0, height: 60.0, painter: art("wait", i, RED),
                        flies_as: "title {i}" }
                } else {
                    paint { width: 150.0, height: 90.0, painter: art("wait", i, RED),
                        flies_as: "title {i}" }
                }
            }
        },
        Page::Tall(i) => rsx! {
            column { grow: true, padding: 100.0,
                paint { width: 60.0, height: 90.0, painter: art("wait", i, RED), flies_as: "title {i}" }
            }
        },
        Page::Framed(i) => rsx! {
            column { grow: true, padding: 100.0,
                column { width: 150.0, height: 90.0,
                    paint { pin: ALL, painter: art("wait", i, RED), flies_as: "title {i}" }
                    paint { pin: ALL, painter: Painted::new(Green::Edge), lands_with: "title {i}" }
                }
            }
        },
        Page::Worded(i, n) => {
            let all = ALL;
            rsx! {
                column { grow: true,
                    for n in [n] {
                        column { key: "{n}", pin: all, exit: Absent::FADED, fades_whole: true,
                            paint { height: 240.0, painter: art("title", i, BLUE), flies_as: "title {i}" }
                            paint { height: 1.0, painter: Painted::new(Green::Foot) }
                        }
                    }
                    column { height: f64::from(WORD.top) }
                    row {
                        column { width: f64::from(WORD.left) }
                        paint {
                            width: f64::from(WORD.right - WORD.left),
                            height: f64::from(WORD.bottom - WORD.top),
                            painter: Painted::new(Green::Word),
                        }
                    }
                }
            }
        }
    }
}

/// Where a [`Page::Worded`] has its word, design units.
const WORD: Rect = Rect {
    left: 100.0,
    top: 80.0,
    right: 140.0,
    bottom: 160.0,
};

/// The word of a [`Page::Worded`], what shades the last 90 units of all that shows, or the line under the
/// picture of a [`Page::Framed`].
#[derive(PartialEq)]
enum Green {
    Word,
    Foot,
    Edge,
}

impl Painter for Green {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, _: &Fonts, rect: Rect, _: f64, _: &Look) {
        let mut on = rect;
        if *self == Green::Foot {
            on = canvas.local_clip_bounds().unwrap_or(rect);
            on.top = on.bottom - 90.0;
        }
        if *self == Green::Edge {
            on = Rect::from_ltrb(rect.left, rect.bottom, rect.right, rect.bottom + 12.0);
        }
        canvas.draw_rect(on, &crate::theme::fill(Color4f::new(0.0, 1.0, 0.0, 1.0)));
    }
}

/// Each page that stands, the lowest first.
#[component]
fn Shell(pages: Vec<ScopeKey>) -> Element {
    rsx! {
        for page in pages {
            column { key: "{page:?}", pin: ALL,
                mount { scope: Mounted::Whole(page), grow: true }
            }
        }
    }
}

struct Pages {
    tree: SharedTree,
    shell: Host<ShellProps>,
    hosts: [Host<ShownProps>; 3],
    shows: [Page; 3],
    /// The pages that are drawn, the lowest first, and whether they share pictures.
    standing: Vec<usize>,
    shares: bool,
    surface: Surface,
    rules: Rules,
    /// How blue the middle of the picture was in the last frame that had one in the air.
    blue: Option<u8>,
    ui: Frame,
    k: f64,
    dt: f64,
}

impl Pages {
    /// In a window 400 units wide, where the picture of [`Page::Title`] has the shape of its cover. In any
    /// other shape it would not fly.
    fn new(k: f64) -> Pages {
        let size = ((400.0 * k) as i32, (300.0 * k) as i32);
        let tree = SharedTree::default();
        let mut shell = Host::new(Shell);
        shell.join(&tree);
        let hosts = [(); 3].map(|()| {
            let mut host = Host::new(Shown);
            host.join(&tree);
            host
        });
        let mut pages = Pages {
            tree,
            shell,
            hosts,
            shows: [
                Page::Covers(4, 12),
                Page::Title(4, true),
                Page::Wait(4, false),
            ],
            standing: vec![COVERS],
            shares: true,
            surface: skia_safe::surfaces::raster_n32_premul(size).unwrap(),
            rules: Rules::new(k, false, JOLT),
            blue: None,
            ui: Frame::default(),
            k,
            dt: 0.1,
        };
        pages.run(20);
        (pages.rules, pages.dt) = (Rules::new(k, false, JOLT), DT);
        pages.run(3);
        pages
    }

    /// The page `to` is opened over the one in front.
    fn push(&mut self, to: usize) {
        self.pass(to, true, true);
    }

    /// Back to the page `to`, from what was opened over it.
    fn pop(&mut self, to: usize) {
        self.pass(to, false, true);
    }

    /// The page `to` comes from `over` the one in front or from under it, which `shares` its pictures.
    fn pass(&mut self, to: usize, over: bool, shares: bool) {
        let (k, c) = springs::NAV.kc();
        let away = |y, scale| Absent {
            y,
            scale,
            speed: Speed::Spring(k, c),
            ..Absent::FADED
        };
        let (above, below) = (away(28.0, 0.96), away(0.0, 1.04));
        let (comes, goes) = if over { (above, below) } else { (below, above) };
        self.shares = shares;
        let mut tree = self.tree.borrow_mut();
        tree.share_pictures(shares);
        for i in self.standing.iter().filter(|i| **i != to) {
            tree.enter(self.hosts[*i].scope()).leave(goes);
        }
        tree.enter(self.hosts[to].scope()).come(comes);
        if !self.standing.contains(&to) {
            let at = if over { self.standing.len() } else { 0 };
            self.standing.insert(at, to);
        }
    }

    /// Draws `frames` frames and answers with where the last one had the picture of title 4.
    fn run(&mut self, frames: usize) -> Rect {
        let mut at = Rect::new_empty();
        for _ in 0..frames {
            at = self.frame();
        }
        at
    }

    fn frame(&mut self) -> Rect {
        crate::render::frame_begins();
        DREW.with_borrow_mut(Vec::clear);
        let tree = self.tree.clone();
        self.standing
            .retain(|i| !tree.borrow_mut().enter(self.hosts[*i].scope()).gone());
        let (k, dt) = (self.k, self.dt);
        let all = Rect::from_wh(self.surface.width() as f32, self.surface.height() as f32);
        FONTS.with(|fonts| {
            let ui = &Frame::new(self.ui.ink, self.ui.reduce_motion, false, 0.0);
            let keys = self.standing.iter().map(|i| self.hosts[*i].scope());
            let props = ShellProps::builder()
                .pages(keys.collect::<Vec<_>>())
                .build();
            let same = props.clone();
            let step = |_: &mut Pages, (): ()| same.clone();
            Host::lay(self, |p| &mut p.shell, props, ui, fonts, all, k, dt, step);
            for i in self.standing.clone() {
                let room = self.shell.peek().mount(self.hosts[i].scope()).unwrap();
                let props = ShownProps::builder().page(self.shows[i].clone()).build();
                let same = props.clone();
                let step = |_: &mut Pages, (): ()| same.clone();
                Host::lay(
                    self,
                    |p| &mut p.hosts[i],
                    props,
                    ui,
                    fonts,
                    room,
                    k,
                    dt,
                    step,
                );
            }
            let canvas = self.surface.canvas();
            canvas.clear(Color::WHITE);
            self.shell.tree().paint(canvas, ui, fonts, k, dt);
            self.shell.rested::<()>(ui);
            self.standing
                .iter()
                .for_each(|i| _ = self.hosts[*i].rested::<()>(ui));
        });
        self.follows_the_rules()
    }

    /// The picture is drawn in one place, and by each node at most once. That place never jumps, on the
    /// way and as it sets out and lands.
    fn follows_the_rules(&mut self) -> Rect {
        let drew = DREW.with_borrow(Vec::clone);
        let own = drew.iter().filter(|d| d.1 == "title 4");
        let own: Vec<_> = own.map(|d| (d.0, d.2)).collect();
        if self.ui.reduce_motion || !self.shares {
            return own.last().map_or(Rect::new_empty(), |d| d.1);
        }
        for (i, (page, at)) in own.iter().enumerate() {
            let again = own[..i].iter().any(|d| d.0 == *page);
            // That page has a second node for it.
            let again = again && !matches!(self.shows[WAIT], Page::Wait(_, true));
            let again = again && !matches!(self.shows[TITLE], Page::Worded(_, 1));
            let off = sides(*at).into_iter().zip(sides(own[0].1));
            let off = off.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(!again && off < 0.01, "one picture in one place: {own:?}");
        }
        let Some((_, at)) = own.first().copied() else {
            return Rect::new_empty();
        };
        let mut broken = self.rules.frame([("picture".to_owned(), at, 1.0)]);
        broken.retain(|b| !b.0.starts_with("plate"));
        assert!(broken.is_empty(), "{broken:?}");
        // Nothing of it blinks.
        let blue = (self.flies() > 0).then(|| self.pixel(at.center_x(), at.center_y()).b());
        if let Some((now, was)) = blue.zip(self.blue) {
            assert!(now.abs_diff(was) < 4, "{was}, then {now}");
        }
        self.blue = blue;
        at
    }

    fn flies(&self) -> usize {
        self.tree.borrow().in_flight().len()
    }

    /// Draws until nothing is on its way, and answers with how many milliseconds that took. The first
    /// frame builds the page that comes, and the shell takes one away that is gone. No other frame edits
    /// anything or lays anything out.
    fn lands(&mut self) -> usize {
        let mut ms = 1;
        self.frame();
        while self.flies() > 0 {
            let stood = self.standing.len();
            self.frame();
            ms += 1;
            assert!(ms < 3000, "it lands");
            if self.standing.len() != stood {
                continue;
            }
            let all = [self.shell.scope()].into_iter();
            for key in all.chain(self.standing.iter().map(|i| self.hosts[*i].scope())) {
                let done = self.tree.borrow_mut().enter(key).last();
                assert_eq!(done, tree::Work::default(), "after {ms} ms");
            }
        }
        ms
    }

    /// Where the page has the picture, once nothing moves.
    fn stands(&self, page: usize) -> Rect {
        let tree = self.tree.borrow();
        let on = match self.hosts[page].scope() {
            key if key.at() == tree.at => &tree.now,
            key => tree.others[key.at()].as_ref().unwrap(),
        };
        let has = |n: &tree::Node| n.flies_as.as_deref() == Some("title 4");
        let node = tree.find(on.root, &has).expect("a picture");
        let (rect, _) = motion::stands(&tree.nodes, node, Some(on.root));
        rect.with_offset(on.origin)
    }

    fn pixel(&mut self, x: f32, y: f32) -> Color {
        let page = self.surface.image_snapshot();
        page.peek_pixels().unwrap().get_color((x as i32, y as i32))
    }
}

fn sides(r: Rect) -> [f32; 4] {
    [r.left, r.top, r.right, r.bottom]
}

fn near(a: Rect, b: Rect, by: f32) -> bool {
    let off = sides(a)
        .into_iter()
        .zip(sides(b))
        .map(|(a, b)| (a - b).abs());
    off.fold(0.0, f32::max) < by
}

/// Which pages' painters drew the picture of title 4 in the last frame.
fn painters() -> Vec<&'static str> {
    let own = |all: &Vec<(&'static str, String, Rect)>| {
        let own = all.iter().filter(|d| d.1 == "title 4");
        own.map(|d| d.0).collect()
    };
    DREW.with_borrow(own)
}

/// The colour in the middle of `at` is one page's, the other's or between the two: nothing shows
/// through the picture.
fn is_whole(p: &mut Pages, at: Rect) {
    let c = p.pixel(at.center_x(), at.center_y());
    let of = i32::from(c.r()) + i32::from(c.b());
    assert!(c.g() < 3 && (of - 200).abs() < 4, "{c:?}");
}

/// The picture goes straight from its cover to its place on the page that opens, on the spring of the
/// flight, whatever the pages do meanwhile. The one page's drawing gives way to the other's.
#[test]
fn a_picture_flies_to_the_page_that_opens() {
    for k in [1.0, 1.35] {
        let mut p = Pages::new(k);
        let from = p.stands(COVERS);
        p.push(TITLE);
        let mut way = crate::anim::Spring::rest(0.0);
        for ms in 1..=450 {
            let at = p.frame();
            assert_eq!(p.flies(), 1);
            way.step_spec(1.0, springs::ARRIVE, DT);
            let to = sides(p.stands(TITLE));
            let goal = sides(from).into_iter().zip(to);
            let goal = goal.map(|(a, b)| a + (b - a) * way.pos as f32);
            let off = goal.zip(sides(at)).map(|(a, b)| (a - b).abs());
            let off = off.fold(0.0, f32::max);
            assert!(off < 0.5, "{off} px off after {ms} ms");
            is_whole(&mut p, at);
            match ms {
                1..=250 => assert_eq!(painters(), ["covers", "title"]),
                320.. => assert_eq!(painters(), ["title"]),
                _ => {}
            }
            assert!(ms < 430 || at == p.stands(TITLE), "at rest after {ms} ms");
            if ms == 400 {
                let corner = p.pixel(at.left + 3.0, at.top + 3.0);
                assert!(corner.g() > 200, "a round corner: {corner:?}");
            }
        }
        p.lands();
        assert_eq!(p.run(5), p.stands(TITLE));
        assert_eq!(painters(), ["title"]);
        assert_eq!(p.standing, [TITLE]);
        assert!(!p.tree.borrow().animating());
    }
}

/// It goes back the same way, to where the page that was covered has it.
#[test]
fn a_picture_flies_back() {
    let mut p = Pages::new(1.0);
    p.push(TITLE);
    p.lands();
    let from = p.run(5);
    p.pop(COVERS);
    assert!(near(p.frame(), from, 0.5));
    assert_eq!((p.flies(), painters()), (1, vec!["title", "covers"]));
    p.lands();
    assert_eq!(p.run(5), p.stands(COVERS));
    assert_eq!((painters(), p.standing), (vec!["covers"], vec![COVERS]));
}

/// Back while it flies: it goes on for a moment as fast as it was, and comes round. So it does as often
/// as it is sent the other way.
#[test]
fn a_flight_turns_round_where_it_is() {
    for ms in [1, 40, 120, 250, 420, 650] {
        let mut p = Pages::new(1.0);
        p.push(TITLE);
        let last = p.run(ms);
        let speed = p.frame().right - last.right;
        p.pop(COVERS);
        let turned = p.frame();
        let now = turned.right - last.right - speed;
        assert!(
            (now - speed).abs() < 0.2,
            "{speed} px a ms, then {now}, after {ms}"
        );
        assert_eq!(p.flies(), 1);
        p.run(60);
        p.push(TITLE);
        p.run(90);
        p.pop(COVERS);
        p.lands();
        assert_eq!(p.run(5), p.stands(COVERS));
        assert_eq!((painters(), p.standing), (vec!["covers"], vec![COVERS]));
    }
}

/// It is sent back and forth, each time a moment after or before the one drawing is all gone.
#[test]
fn a_flight_that_turns_round_twice_does_not_blink() {
    for ms in (20..400).step_by(20) {
        let mut p = Pages::new(1.0);
        p.push(TITLE);
        p.run(120);
        p.pop(COVERS);
        p.run(ms);
        p.push(TITLE);
        p.lands();
        assert_eq!((painters(), p.run(1)), (vec!["title"], p.stands(TITLE)));
    }
}

/// A third page while it flies: it goes on to that from where it is, and back again.
#[test]
fn a_flight_goes_on_to_a_third_page() {
    for ms in [30, 120, 300, 500] {
        let mut p = Pages::new(1.0);
        p.push(TITLE);
        let last = p.run(ms);
        p.push(WAIT);
        assert!(near(p.frame(), last, 5.0));
        assert_eq!(p.flies(), 1);
        is_whole(&mut p, last);
        p.lands();
        assert_eq!(p.run(5), p.stands(WAIT));
        assert_eq!((painters(), &p.standing[..]), (vec!["wait"], &[WAIT][..]));
        p.pop(TITLE);
        p.run(ms);
        p.pop(COVERS);
        p.lands();
        assert_eq!(p.run(5), p.stands(COVERS));
    }
}

/// What stands on the picture of the page that opens stands on it while it flies there and back: as strong
/// as that page is, and never under the picture.
#[test]
fn a_picture_flies_under_the_words_on_it() {
    let mut p = Pages::new(1.0);
    p.shows[TITLE] = Page::Worded(4, 0);
    // The page moves with its word, whose middle is in it all the way.
    let word = WORD.center();
    let mut on_it = 0;
    for (to, over) in [(TITLE, true), (COVERS, false)] {
        p.pass(to, over, true);
        for ms in 0..500 {
            let at = p.frame();
            let title = p.hosts[TITLE].scope();
            let there = p.tree.borrow_mut().enter(title).strength();
            if p.flies() == 0 || !at.contains(word) || there < 0.02 {
                continue;
            }
            on_it += 1;
            let green = f32::from(p.pixel(word.x, word.y).g()) / 255.0;
            assert!(
                (green - there).abs() < 0.02,
                "{green} of {there} after {ms}"
            );
            assert!(is_blue(p.pixel(word.x + 60.0, word.y)), "{ms}");
            // The page under it is white, or the red of a cover.
            let foot = f32::from(p.pixel(399.0, 296.0).r()) / 255.0;
            assert!(
                (1.0 - foot - there).abs() < 0.02,
                "{foot}, {there} after {ms}"
            );
        }
    }
    assert!(on_it > 200, "{on_it}");
}

/// A page takes another picture of its title for its room while the first one is on its way there: the
/// shade of the page lies over both all the time.
#[test]
fn a_picture_that_changes_on_its_way_stays_under_the_shade() {
    let mut p = Pages::new(1.0);
    p.shows[TITLE] = Page::Worded(4, 0);
    p.push(TITLE);
    let mut on_it = 0;
    for ms in 0..700 {
        if ms == 150 {
            p.shows[TITLE] = Page::Worded(4, 1);
        }
        let at = p.frame();
        let title = p.hosts[TITLE].scope();
        let there = p.tree.borrow_mut().enter(title).strength();
        // The picture reaches into the shade, which is green.
        if p.flies() == 0 || !at.contains(Point::new(300.0, 225.0)) {
            continue;
        }
        on_it += 1;
        let shade = f32::from(p.pixel(300.0, 225.0).g()) / 255.0;
        assert!(shade > there - 0.02, "{shade} of {there} after {ms}");
    }
    assert!(on_it > 100, "{on_it}");
}

/// Nothing but the picture shows there.
fn is_blue(c: Color) -> bool {
    c.g() < 3 && c.r() < 210
}

/// Without the key in the page that comes nothing flies, and each page takes its own picture along.
#[test]
fn a_picture_that_one_page_has_stays_in_it() {
    let mut p = Pages::new(1.0);
    p.shows[TITLE] = Page::Title(40, true);
    let from = p.stands(COVERS);
    p.push(TITLE);
    for _ in 0..80 {
        p.frame();
        assert_eq!((p.flies(), painters()), (0, vec!["covers"]));
    }
    assert!(!near(p.frame(), from, 1.0), "it goes with its page");
    let own = DREW.with_borrow(|all| all.iter().filter(|d| d.1 == "title 40").count());
    assert_eq!(own, 1);
}

/// Neither does one that the page which comes has in another shape: each page keeps its own. One in the
/// air on its way to a page with its shape fades, where it is sent to such a page.
#[test]
fn a_picture_does_not_fly_into_another_shape() {
    let mut p = Pages::new(1.0);
    p.shows[WAIT] = Page::Tall(4);
    for (to, own) in [(WAIT, ["covers", "wait"]), (COVERS, ["wait", "covers"])] {
        p.shares = false;
        p.pass(to, to == WAIT, true);
        p.shares = false;
        p.frame();
        let mut drew = painters();
        drew.sort_by_key(|page| own.iter().position(|own| own == page));
        assert_eq!((p.flies(), drew), (0, own.to_vec()));
        p.run(600);
    }

    p.shares = true;
    p.push(TITLE);
    p.run(100);
    assert_eq!(p.flies(), 1);
    p.pass(WAIT, true, true);
    p.shares = false;
    let mut last = 1.0;
    for _ in 0..600 {
        p.frame();
        let now = p.tree.borrow().in_flight().first().copied().unwrap_or(0.0);
        assert!(now <= last, "{now}");
        last = now;
    }
    assert_eq!((last, painters()), (0.0, vec!["wait"]));
}

/// Neither does one that a scroll has out of view, in the page that leaves or in the one that comes.
#[test]
fn a_picture_out_of_view_does_not_fly() {
    let mut p = Pages::new(1.0);
    p.shows[COVERS] = Page::Covers(4, 30);
    p.shows[TITLE] = Page::Title(28, true);
    p.run(5);
    for to in [TITLE, COVERS] {
        p.pass(to, to == TITLE, true);
        for _ in 0..600 {
            p.frame();
            assert_eq!(p.flies(), 0);
        }
    }
    // Once focus has it in view, it does. The scroll takes the last half of a pixel at once.
    p.rules.jolt = 0.6;
    let covers = p.hosts[COVERS].scope();
    let mut tree = p.tree.borrow_mut();
    let on = tree.enter(covers).targets()[28];
    tree.focus = Some(on);
    drop(tree);
    p.run(1500);
    p.push(TITLE);
    p.frame();
    assert_eq!(p.flies(), 1);
}

/// Two tabs do not share what both have. Where a page is gone at once, so is what flew to it.
#[test]
fn a_picture_flies_only_between_pages_that_open() {
    let mut p = Pages::new(1.0);
    p.pass(TITLE, true, false);
    p.frame();
    assert_eq!(p.flies(), 0);

    let mut p = Pages::new(1.0);
    p.push(TITLE);
    p.run(100);
    assert_eq!(p.flies(), 1);
    p.shares = false;
    for (page, there) in [(TITLE, false), (COVERS, true)] {
        let mut tree = p.tree.borrow_mut();
        let page = tree.enter(p.hosts[page].scope());
        if there {
            page.be_there();
        } else {
            page.be_gone();
        }
    }
    p.frame();
    assert_eq!((p.flies(), painters()), (0, vec!["covers"]));
}

/// Under Reduce Motion each page has its own picture, in its place from the first frame on. So it has
/// once a person asks for that while one flies.
#[test]
fn under_reduce_motion_nothing_flies() {
    let mut p = Pages::new(1.0);
    p.push(TITLE);
    p.run(100);
    assert_eq!(p.flies(), 1);
    for to in [TITLE, COVERS, TITLE, WAIT, TITLE] {
        p.ui.reduce_motion = true;
        p.pass(to, to != COVERS, true);
        for _ in 0..600 {
            p.frame();
            assert_eq!(p.flies(), 0);
            for (page, _, at) in DREW.with_borrow(Vec::clone) {
                let own = ["covers", "title", "wait"]
                    .iter()
                    .position(|own| *own == page);
                let own = p.stands(own.unwrap());
                let covers = page == "covers";
                assert!(covers || near(at, own, 0.01), "{page} at {at:?}");
            }
        }
    }
}

/// The page that it goes to has another place for it, in another node: it goes there from where it is.
/// Once that has none, it fades out, and no copy of it comes back.
#[test]
fn a_flight_keeps_up_with_its_page() {
    let mut p = Pages::new(1.0);
    p.push(WAIT);
    p.run(150);
    p.shows[WAIT] = Page::Wait(4, true);
    p.lands();
    assert_eq!(p.run(5), p.stands(WAIT));

    p.push(TITLE);
    p.run(150);
    p.shows[TITLE] = Page::Title(4, false);
    let mut last = p.frame();
    for _ in 0..1000 {
        let at = p.frame();
        assert!(at.is_empty() || near(at, last, 5.0));
        last = at;
    }
    assert_eq!((p.flies(), painters().len()), (0, 0));
}

/// It has no place on the page that comes next: it goes on and fades, and the page that leaves does not
/// show it again.
#[test]
fn a_flight_without_a_page_fades() {
    for shares in [true, false] {
        let mut p = Pages::new(1.0);
        p.push(TITLE);
        p.run(120);
        p.shows[WAIT] = Page::Wait(40, false);
        p.pass(WAIT, true, shares);
        let mut strength = 1.0;
        while p.flies() > 0 {
            p.frame();
            let now = p.tree.borrow().in_flight().first().copied().unwrap_or(0.0);
            assert!(now <= strength, "{now}");
            strength = now;
        }
        p.frame();
        assert_eq!((painters().len(), p.standing), (0, vec![WAIT]));
    }
}

/// The plate stays with its page. A press that still dips the cover does not make the picture jump, also
/// when the page opens in the frame of the press.
#[test]
fn the_plate_is_no_part_of_a_flight() {
    for ms in [0, 1, 40] {
        let mut p = Pages::new(1.0);
        // The press itself sets the cover off at once.
        p.rules.jolt = 2.0;
        let covers = p.hosts[COVERS].scope();
        p.tree.borrow_mut().enter(covers).press();
        let last = p.run(ms);
        p.push(TITLE);
        let first = p.frame();
        assert!(
            ms == 0 || near(first, last, 0.3),
            "{first:?} after {last:?}"
        );
        let at = p.run(120);
        let plates = crate::render::drawn();
        let on = p.tree.borrow_mut().enter(covers).target_rect(4);
        assert!(plates.iter().all(|p| !near(p.rect, at, 20.0)));
        let on = on.expect("its cover").center();
        let own = plates.iter().any(|p| (p.rect.center() - on).length() < 6.0);
        assert!(own, "{plates:?} on {on:?}");
    }
}

/// Ignored eyeball dump: a push at five moments, and one that turns round.
/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_a_flight`.
#[test]
#[ignore]
fn dump_a_flight() {
    let dir = std::path::PathBuf::from(std::env::var("PF_CONSOLE_DUMP").expect("a folder"));
    let save = |p: &mut Pages, name: &str| {
        let png = skia_safe::EncodedImageFormat::PNG;
        let data = p.surface.image_snapshot().encode(None, png, None).unwrap();
        std::fs::write(dir.join(format!("{name}.png")), data.as_bytes()).unwrap();
    };
    for (turns, ats) in [
        (None, &[0, 80, 160, 320, 640][..]),
        (Some(160), &[200, 320]),
    ] {
        let mut p = Pages::new(800.0 / 300.0);
        for ms in 0..=640 {
            if ms == 1 {
                p.push(TITLE);
            }
            if turns == Some(ms) {
                p.pop(COVERS);
            }
            p.frame();
            if ats.contains(&ms) {
                let name = turns.map_or("push", |_| "turn");
                save(&mut p, &format!("{name}-{ms:03}"));
            }
        }
    }
}

/// What belongs to a picture that flies comes as that lands and goes as it sets out: nowhere on the way is
/// there an empty frame. It does not blink where the picture turns round.
#[test]
fn a_frame_comes_with_the_picture_that_lands_in_it() {
    let mut p = Pages::new(1.0);
    p.shows[WAIT] = Page::Framed(4);
    let goal = Rect::from_xywh(100.0, 100.0, 150.0, 90.0);
    let mut was = 0.0;
    // How strong the line is, and how far the picture is from it.
    let mut line = |p: &mut Pages| {
        let at = p.frame();
        let far = (sides(at).into_iter().zip(sides(goal))).map(|(a, b)| (a - b).abs());
        // The page rises into place, so the line is anywhere below.
        let page = p.surface.image_snapshot();
        let page = page.peek_pixels().unwrap();
        let green = (0..300).map(|y| page.get_color((125, y)));
        let green = green.map(|c| c.g().saturating_sub(c.r())).max();
        let there = f32::from(green.unwrap()) / 255.0;
        assert!((there - was).abs() < 0.08, "{was}, then {there}");
        was = there;
        (there, far.fold(0.0, f32::max))
    };
    p.push(WAIT);
    for ms in 0..500 {
        let (there, far) = line(&mut p);
        assert!(far < 15.0 || there < 0.01, "{there} at {ms} ms, {far} away");
    }
    assert_eq!(line(&mut p), (1.0, 0.0));
    p.pop(COVERS);
    (0..60).for_each(|_| _ = line(&mut p));
    assert!(line(&mut p).0 < 0.01, "the picture is gone from it");
    p.push(WAIT);
    (0..600).for_each(|_| _ = line(&mut p));
    assert_eq!(line(&mut p), (1.0, 0.0));
}
