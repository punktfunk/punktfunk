//! A console's one tree with more than one scope in it: the shell's, and that of each screen.

use super::*;
use crate::render::{Absent, Align, FadesAs, Mounted, Pin, ScopeKey, Speed};
use skia_safe::{Color, Surface};

/// Fills its node with one colour.
#[derive(PartialEq)]
struct Fill(Color);

impl Painter for Fill {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(40.0), 40.0)
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, _: &Fonts, rect: Rect, _: f64, _: &Look) {
        canvas.draw_rect(rect, &crate::theme::fill(self.0.into()));
    }
}

const RED: Color = Color::from_rgb(255, 0, 0);
const GREEN: Color = Color::from_rgb(0, 255, 0);

fn fill(tree: &mut Tree, colour: Color, height: f32) -> NodeId {
    let n = tree.create(Kind::Paint(None));
    tree.set(n, Attr::Painter(Some(Painted::new(Fill(colour)))));
    tree.set(n, Attr::Height(Some(height)));
    n
}

/// A shell 400 × 300 with a band of 60 over the room of one screen, and the screen: two blocks 50
/// high, each called as those of every other screen are.
struct Rig {
    tree: Tree,
    shell: ScopeKey,
    screen: ScopeKey,
    band: NodeId,
    page: Surface,
    dt: f64,
}

impl Rig {
    fn new() -> Rig {
        let mut tree = Tree::default();
        let shell = tree.entered();
        let root = tree.root();
        let band = fill(&mut tree, RED, 60.0);
        tree.append(root, band);
        let screen = tree.add_scope();
        for of in [Mounted::Whole(screen), Mounted::Over(screen)] {
            let mount = tree.create(Kind::Mount(None));
            tree.set(mount, Attr::Scope(Some(of)));
            tree.set(mount, Attr::Grow(matches!(of, Mounted::Whole(_))));
            tree.append(root, mount);
        }
        blocks(tree.enter(screen));
        let page = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
        Rig {
            tree,
            shell,
            screen,
            band,
            page,
            dt: 1.0 / 60.0,
        }
    }

    /// One frame of the shell, and of the screen in the room that has for it.
    fn frame(&mut self) {
        let (ui, k, dt) = (Frame::default(), 1.0, self.dt);
        let fire: Fire = &mut |_, _| false;
        FONTS.with(|fonts| {
            let all = Rect::from_wh(400.0, 300.0);
            let shell = self.tree.enter(self.shell);
            shell.aim(&ui, fonts, all, k, dt, fire);
            let room = shell.mount(self.screen).expect("mounted");
            assert_eq!(room, Rect::from_ltrb(0.0, 60.0, 400.0, 300.0));
            shell.advance(k, dt);
            let screen = self.tree.enter(self.screen);
            screen.aim(&ui, fonts, room, k, dt, fire);
            screen.advance(k, dt);
            self.page.canvas().clear(Color::WHITE);
            let shell = self.tree.enter(self.shell);
            shell.paint(self.page.canvas(), &ui, fonts, k, dt);
            shell.rested(&ui, fire);
            self.tree.enter(self.screen).rested(&ui, fire);
        });
    }

    fn pixel(&mut self, x: i32, y: i32) -> Color {
        let page = self.page.image_snapshot();
        page.peek_pixels().unwrap().get_color((x, y))
    }
}

fn blocks(tree: &mut Tree) {
    let root = tree.root();
    for (i, id) in ["one", "two"].into_iter().enumerate() {
        let b = fill(tree, GREEN, 50.0);
        tree.set(b, Attr::Focusable(Some(14.0)));
        tree.listen(b, "activate", true);
        tree.set(b, Attr::Id(Some(id.into())));
        tree.set(b, Attr::Autofocus(i == 1));
        tree.append(root, b);
    }
}

/// A screen stands in its mount's room, and answers for its own nodes alone. A frame without an edit
/// lays neither scope out.
#[test]
fn a_scope_is_drawn_in_the_room_of_its_mount() {
    let mut rig = Rig::new();
    rig.frame();
    assert_eq!(rig.pixel(5, 30), RED);
    let one = Rect::from_xywh(0.0, 60.0, 400.0, 50.0);
    assert_eq!(rig.tree.enter(rig.screen).rect("one"), Some(one));
    assert!(rig.tree.enter(rig.shell).rect("one").is_none());
    let second = rig.tree.add_scope();
    blocks(rig.tree.enter(second));
    rig.frame();
    for scope in [rig.shell, rig.screen] {
        assert_eq!(rig.tree.enter(scope).done, tree::Work::default());
    }
    let confirmed = |tree: &mut Tree| {
        let mut heard = 0;
        tree.menu(MenuEvent::Confirm, &mut |_, _| {
            heard += 1;
            true
        });
        heard
    };
    assert_eq!(confirmed(rig.tree.enter(rig.screen)), 1);
    assert_eq!(confirmed(rig.tree.enter(rig.shell)), 0);
}

/// A screen that is covered is neither laid out nor drawn, and has its focus when it is back.
#[test]
fn a_covered_scope_keeps_its_focus() {
    let mut rig = Rig::new();
    rig.frame();
    let up = MenuEvent::Move(MenuDir::Up);
    rig.tree.enter(rig.screen).menu(up, &mut |_, _| false);
    let on = rig.tree.enter(rig.screen).focus;
    let away = Absent {
        y: 30.0,
        ..Absent::FADED
    };
    rig.tree.enter(rig.screen).leave(away);
    for _ in 0..60 {
        rig.frame();
    }
    let page = rig.tree.enter(rig.screen);
    assert!(page.gone() && page.painted().is_empty());
    assert_eq!(rig.pixel(5, 80), Color::WHITE);
    assert!(!rig.tree.enter(rig.screen).is_there());
    rig.tree.enter(rig.screen).come(away);
    (0..5).for_each(|_| rig.frame());
    assert_ne!(rig.pixel(5, 80), Color::WHITE);
    let page = rig.tree.enter(rig.screen);
    assert!(page.on_screen(page.root()).top > 60.0, "from below");
    page.be_there();
    assert!(page.is_there());
    rig.frame();
    let page = rig.tree.enter(rig.screen);
    assert_eq!(page.focus, on);
    assert_eq!(page.on_screen(page.root()).top, 60.0);
}

/// A scope that comes fades as one picture: what lies on something else does not show it through.
/// What it has over the shell's trays fades with it, and does not move.
#[test]
fn a_scope_fades_as_one_picture() {
    let mut rig = Rig::new();
    let screen = rig.tree.enter(rig.screen);
    let root = screen.root();
    let both = screen.create(Kind::Column);
    screen.append(root, both);
    let under = fill(screen, GREEN, 100.0);
    screen.append(both, under);
    let on = fill(screen, RED, 100.0);
    screen.append(both, on);
    let whole = Pin {
        x: Align::Fill,
        y: Align::Fill,
        air: 0.0,
    };
    screen.set(on, Attr::Pin(Some(whole)));
    let over = fill(screen, GREEN, 20.0);
    screen.set(over, Attr::Over(true));
    screen.append(root, over);
    screen.come(Absent {
        x: 200.0,
        ..Absent::FADED
    });
    rig.frame();
    rig.frame();
    let part = rig.pixel(300, 200);
    assert_eq!(part.r(), 255, "red on white keeps all its red");
    assert!(
        (60..250).contains(&part.g()) && part.g() == part.b(),
        "{part:?}"
    );
    assert_eq!(rig.pixel(5, 200), Color::WHITE, "it comes from the right");
    let bar = rig.pixel(5, 270);
    assert!(bar.g() == 255 && bar.r() == part.g(), "{bar:?} {part:?}");
}

/// A screen that leaves while it still comes goes out from where it is, though it is to go elsewhere
/// than back.
#[test]
fn a_scope_leaves_from_where_it_is() {
    let from = Absent {
        x: 90.0,
        opacity: 0.4,
        scale: 0.9,
        ..Absent::FADED
    };
    let to = Absent {
        y: 60.0,
        ..Absent::FADED
    };
    for after in 1..20 {
        let mut rig = Rig::new();
        rig.tree.enter(rig.screen).come(from);
        let stands = |rig: &mut Rig| {
            let page = rig.tree.enter(rig.screen);
            let root = page.root();
            (page.on_screen(root), page.node(root).moved.opacity)
        };
        (0..after).for_each(|_| rig.frame());
        let mut last = stands(&mut rig);
        rig.tree.enter(rig.screen).leave(to);
        while !rig.tree.enter(rig.screen).gone() {
            rig.frame();
            let now = stands(&mut rig);
            let sides = |r: Rect| [r.left, r.top, r.right, r.bottom];
            let by = sides(now.0).into_iter().zip(sides(last.0));
            let most = by.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(most < 16.0, "after {after}: {last:?} to {now:?}");
            let fades = (now.1 - last.1).abs();
            assert!(fades < 0.2, "after {after}: {last:?} to {now:?}");
            last = now;
        }
        assert!(last.1 < 0.02 && last.0.top > 110.0, "{last:?}");
    }
}

/// It keeps its speed then, however often it is sent elsewhere.
#[test]
fn a_scope_that_is_sent_elsewhere_keeps_its_speed() {
    let way = |x, y| Absent {
        x,
        y,
        speed: Speed::Spring(220.0, 26.0),
        ..Absent::FADED
    };
    for after in [40, 80, 160] {
        let mut rig = Rig::new();
        rig.dt = 0.001;
        rig.tree.enter(rig.screen).come(way(900.0, 0.0));
        let mut was: Vec<(f32, f32)> = Vec::new();
        for i in 0..900 {
            let screen = rig.tree.enter(rig.screen);
            match i {
                _ if i == after => screen.leave(way(-900.0, 300.0)),
                _ if i == 2 * after => screen.come(way(0.0, 0.0)),
                _ if i == 3 * after => screen.leave(way(0.0, -700.0)),
                _ => {}
            }
            rig.frame();
            let screen = rig.tree.enter(rig.screen);
            let root = screen.root();
            let at = screen.node(root).moved.by;
            if let [.., a, b] = was[..] {
                let jolt = |a: f32, b: f32, c: f32| ((c - b) - (b - a)).abs();
                let most = jolt(a.0, b.0, at.0).max(jolt(a.1, b.1, at.1));
                assert!(most < 1.0, "{after}, {i}: {a:?} {b:?} {at:?}");
            }
            was.push(at);
            if screen.gone() {
                break;
            }
        }
    }
}

/// Focus that goes to another scope takes the plate along from where it is on screen, and back.
#[test]
fn the_plate_goes_from_scope_to_scope() {
    let mut rig = Rig::new();
    (0..30).for_each(|_| rig.frame());
    let shell = rig.tree.enter(rig.shell);
    shell.set(rig.band, Attr::Focusable(Some(14.0)));
    shell.rests(true);
    let place = |rig: &mut Rig, at| rig.tree.enter(at).plate_rect().map(|p| p.0);
    let two = Rect::from_xywh(0.0, 110.0, 400.0, 50.0);
    let (shell, screen) = (rig.shell, rig.screen);
    assert_eq!(place(&mut rig, screen), Some(two));
    let band = Rect::from_wh(400.0, 60.0);
    for (from, to, was, is) in [(screen, shell, two, band), (shell, screen, band, two)] {
        rig.tree.pass_plate(from, to);
        let mut last = was.center_y();
        for n in 0..60 {
            rig.frame();
            assert!(place(&mut rig, from).is_none(), "one plate shows");
            let now = place(&mut rig, to).expect("it goes on").center_y();
            assert!((now - last).abs() < 30.0, "frame {n}: {last} to {now}");
            last = now;
        }
        assert_eq!(place(&mut rig, to), Some(is));
    }
}

/// A mount outlives its screen by the frame in which the shell hears of it.
#[test]
fn a_dropped_scope_shows_nothing() {
    let mut rig = Rig::new();
    rig.frame();
    let held = rig.tree.nodes.total_node_count();
    rig.tree.drop_scope(rig.screen);
    assert_eq!(rig.tree.nodes.total_node_count(), held - 3);
    let ui = Frame::default();
    rig.page.canvas().clear(Color::WHITE);
    FONTS.with(|fonts| {
        let shell = rig.tree.enter(rig.shell);
        shell.paint(rig.page.canvas(), &ui, fonts, 1.0, 0.0);
    });
    assert_eq!(rig.pixel(5, 80), Color::WHITE);
    assert_eq!(rig.pixel(5, 30), RED);
}

/// What belongs to a screen is as strong as that stands. Where two share it, it holds still while one
/// takes the place of the other.
#[test]
fn a_node_fades_as_the_scopes_it_belongs_to() {
    let mut tree = Tree::default();
    let (shell, root) = (tree.entered(), tree.root());
    let screens = [tree.add_scope(), tree.add_scope()];
    for of in [vec![screens[0]], screens.to_vec()] {
        let row = tree.create(Kind::Column);
        tree.set(row, Attr::FadesAs(Some(FadesAs(of))));
        let bar = fill(&mut tree, GREEN, 40.0);
        tree.append(row, bar);
        tree.append(root, row);
    }
    let mut page = skia_safe::surfaces::raster_n32_premul((40, 80)).unwrap();
    // How strong the bar of the first screen is drawn, and the one that both share.
    let mut frame = |tree: &mut Tree| {
        let (ui, k, dt) = (Frame::default(), 1.0, 1.0 / 60.0);
        page.canvas().clear(Color::WHITE);
        FONTS.with(|fonts| {
            for scope in [screens[0], screens[1], shell] {
                let all = Rect::from_wh(40.0, 80.0);
                tree.enter(scope)
                    .aim(&ui, fonts, all, k, dt, &mut |_, _| false);
                tree.advance(k, dt);
            }
            tree.paint(page.canvas(), &ui, fonts, k, dt);
        });
        let page = page.image_snapshot();
        let pixels = page.peek_pixels().unwrap();
        [20, 60].map(|y| 255 - pixels.get_color((20, y)).r())
    };
    tree.enter(screens[0]).be_there();
    tree.enter(screens[1]).be_gone();
    assert_eq!(frame(&mut tree), [255, 255]);
    tree.enter(screens[0]).leave(Absent::FADED);
    tree.enter(screens[1]).come(Absent::FADED);
    for _ in 0..4 {
        let [own, shared] = frame(&mut tree);
        assert!((1..250).contains(&own) && shared > 252, "{own} {shared}");
    }
    tree.enter(screens[0]).be_gone();
    assert_eq!(frame(&mut tree)[0], 0, "it went with its screen");
}

/// What had focus can go from a screen that leaves. When the screen turns round, focus rests on what
/// is left.
#[test]
fn a_screen_that_leaves_lets_go_of_focus() {
    let mut rig = Rig::new();
    let screen = rig.tree.enter(rig.screen);
    let list = screen.create(Kind::Scroll(Default::default()));
    let root = screen.root();
    screen.append(root, list);
    let row = fill(screen, GREEN, 50.0);
    screen.set(row, Attr::Focusable(Some(14.0)));
    screen.append(list, row);
    rig.frame();
    let fire: Fire = &mut |_, _| false;
    let screen = rig.tree.enter(rig.screen);
    screen.menu(MenuEvent::Move(MenuDir::Down), fire);
    assert_eq!((screen.focus, screen.stops()), (Some(row), 3));
    screen.leave(Absent::FADED);
    screen.remove(row);
    rig.frame();
    rig.tree.enter(rig.screen).come(Absent::FADED);
    rig.frame();
    let on = rig.tree.enter(rig.screen).focused().map(|on| on.0);
    assert_eq!(on.as_deref(), Some("two"));
}
