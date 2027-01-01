use super::*;
use crate::pointer::{Pointer, PointerKind};
use crate::render::{Axis, Group};
use crate::theme::{test_fonts, Tone, Type};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use skia_safe::{AlphaType, ColorType, Contains, IPoint, IRect, ImageInfo};
use std::cell::Cell;
use std::fmt::Write;
use taffy::{NodeId, TraversePartialTree};

mod crossfade;
mod drawn;
mod flight;
mod headed;
mod keys;
mod modal;
mod moving;
mod page;
mod reduced;
mod scopes;
mod sheet;
mod trays;

impl Tree {
    /// The nodes as text, `column(row(text(One)))`, without the places held for others.
    pub(crate) fn outline(&self) -> String {
        self.outlined(self.root()).unwrap_or_default()
    }

    fn outlined(&self, node: NodeId) -> Option<String> {
        let name = match &self.node(node).kind {
            Kind::Str(words, ..) => return Some(words.clone()),
            Kind::Gap => return None,
            Kind::Column => "column",
            Kind::Row => "row",
            Kind::Scroll(_) => "scroll",
            Kind::Window(_) => "window",
            Kind::Paint(_) => "paint",
            Kind::Text(..) => "text",
            Kind::Mount(_) => "mount",
        };
        let inside: Vec<_> = (self.stay(node)).filter_map(|n| self.outlined(n)).collect();
        Some(format!("{name}({})", inside.join(" ")))
    }

    /// A line for each node, further in than the one it stands in: what it is, what it was told
    /// and what it listens for. The places held for others have none.
    pub(crate) fn described(&self) -> String {
        let mut to = String::new();
        self.describe(self.root(), 0, &mut to);
        to
    }

    fn describe(&self, node: NodeId, deep: usize, to: &mut String) {
        let n = self.node(node);
        let dim = |tone: &Tone| if *tone == Tone::TEXT { "" } else { " dim" };
        write!(to, "{:deep$}", "").unwrap();
        match &n.kind {
            Kind::Gap => return to.truncate(to.len() - deep),
            Kind::Str(words, _, tone) => write!(to, "{words:?}{}", dim(tone)),
            Kind::Text(_, tone) => write!(to, "text{}", dim(tone)),
            Kind::Column => write!(to, "column"),
            Kind::Row => write!(to, "row"),
            Kind::Scroll(_) => write!(to, "scroll"),
            Kind::Window(_) => write!(to, "window"),
            Kind::Paint(_) => write!(to, "paint"),
            Kind::Mount(_) => write!(to, "mount"),
        }
        .unwrap();
        let (l, style) = (&n.lengths, self.nodes.style(node).unwrap());
        let lengths = [
            ("width", l.width),
            ("height", l.height),
            ("gap", l.gap),
            ("padding", l.padding),
        ];
        for (name, v) in lengths {
            if let Some(v) = v {
                write!(to, " {name}={v}").unwrap();
            }
        }
        let center = style.align_items == taffy::AlignItems::CENTER;
        for (on, what) in [(style.flex_grow > 0.0, " grow"), (center, " center")] {
            to.push_str(if on { what } else { "" });
        }
        if let Some(id) = &n.id {
            write!(to, " #{id}").unwrap();
        }
        if let Some(corner) = n.focusable {
            write!(to, " focusable={corner}").unwrap();
        }
        to.push_str(if n.autofocus { " autofocus" } else { "" });
        if let Some(label) = &n.label {
            write!(to, " label={label}").unwrap();
        }
        if let Some(group) = n.group {
            write!(to, " {group:?}").unwrap();
        }
        let mut listens = n.listens.clone();
        listens.sort_unstable();
        for what in listens {
            write!(to, " on{what}").unwrap();
        }
        to.push('\n');
        for child in self.stay(node) {
            self.describe(child, deep + 1, to);
        }
    }

    /// What `node` holds, without what its owner has removed.
    fn stay(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let all = (0..self.nodes.child_count(node)).map(move |i| self.child(node, i));
        all.filter(|n| !self.node(*n).removed)
    }

    /// Where the last layout has each node, in tree order, without the places held for others.
    pub(crate) fn rects(&self) -> Vec<Rect> {
        fn add(tree: &Tree, node: NodeId, to: &mut Vec<Rect>) {
            if !matches!(tree.node(node).kind, Kind::Gap) {
                to.push(tree.node(node).rect);
            }
            for child in tree.stay(node) {
                add(tree, child, to);
            }
        }
        let mut all = Vec::new();
        add(self, self.root(), &mut all);
        all
    }

    /// The name of the node called `id`.
    pub(crate) fn name_of(&self, id: &str) -> Option<usize> {
        let on = self.find(self.root(), &|n| n.id.as_deref() == Some(id))?;
        Some(self.node(on).name)
    }

    /// What the node that has focus is called, and where it stands.
    pub(crate) fn focused(&self) -> Option<(String, Rect)> {
        let on = self.focus?;
        let id = self.node(on).id.clone().unwrap_or_default();
        Some((id, self.on_screen(on)))
    }

    /// Where the last frame drew the node that has focus, all of it, and the part of that which nothing
    /// lies over, neither the end of its scroll nor what stands on that.
    pub(crate) fn focused_shown(&self) -> Option<(Rect, Rect)> {
        let on = tree::id(self.focus?);
        let at = self.places.placed.iter().find(|p| p.id == on)?;
        Some((at.rect, at.visible))
    }

    /// The node that has focus shows it, so that a plate is on it or on its way there. A key of a
    /// tray of names shows it by itself, and so does a row that is lifted out of its list.
    pub(crate) fn has_plate(&self) -> bool {
        let lifted = |on: NodeId| self.lifted.iter().any(|l| l.0 == on);
        self.shows_focus()
            .is_some_and(|on| !self.node(on).bare && !lifted(on))
    }

    /// The plate still travels, fades or dips.
    pub(crate) fn plate_busy(&self) -> bool {
        self.plate.busy()
    }

    /// Where the plate is, before its outset, and its corner. `None` once it has faded out.
    pub(crate) fn plate_rect(&self) -> Option<(Rect, f32)> {
        self.plate.rect().filter(|_| self.plate.visible())
    }

    /// Where the modal node on top stands.
    pub(crate) fn modal_rect(&self) -> Option<Rect> {
        self.modal().map(|m| self.on_screen(m))
    }

    /// The corner that the modal node on top cuts what it holds to, design units.
    pub(crate) fn modal_corner(&self) -> Option<f64> {
        let on = self.find(self.modal()?, &|n| n.cut.is_some())?;
        self.node(on).cut
    }

    /// Where the last frame drew each target that focus can go to, px.
    pub(crate) fn reached(&self) -> Vec<Rect> {
        let on = |n: &NodeId| self.places.rect(tree::id(*n));
        self.reach().iter().filter_map(on).collect()
    }

    /// Each part that a painter tells apart ([`Painter::parts`]), px, as the last frame drew it.
    pub(crate) fn parts(&self) -> Vec<Rect> {
        let k = self.places.k;
        let all = self.surfaces.iter();
        all.flat_map(|s| {
            (s.parts.iter()).map(move |p| {
                Rect::from_xywh(p.left * k, p.top * k, p.width() * k, p.height() * k)
                    .with_offset((s.rect.left, s.rect.top))
            })
        })
        .collect()
    }

    /// Where each node called `id` that listens for a pointer was last drawn, px, and in it what its
    /// painter tells apart ([`Painter::parts`]).
    pub(crate) fn heard(&self, id: &str) -> Vec<(Rect, Vec<Rect>)> {
        let named = |s: &&tree::Surface| self.node(s.node).id.as_deref() == Some(id);
        let k = self.places.k;
        let on = |s: &tree::Surface, p: &Rect| {
            let (left, top) = (s.rect.left + p.left * k, s.rect.top + p.top * k);
            Rect::from_xywh(left, top, p.width() * k, p.height() * k)
        };
        let all = self.surfaces.iter().filter(named);
        all.map(|s| (s.rect, s.parts.iter().map(|p| on(s, p)).collect()))
            .collect()
    }

    /// Where the target called `id` was drawn last frame.
    pub(crate) fn rect(&self, id: &str) -> Option<Rect> {
        let called = |t: &&NodeId| self.node(**t).id.as_deref() == Some(id);
        let on = self.targets().iter().find(called)?;
        self.places.rect(tree::id(*on))
    }
}

/// A block of a fixed height, as wide as it is let.
#[derive(PartialEq)]
struct Block(f32);

impl Painter for Block {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(40.0), self.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, _: f64, look: &Look) {
        canvas.draw_rect(
            rect,
            &crate::theme::fill(ui.ink(if look.focus > 0.5 {
                Tone::FULL
            } else {
                Tone::THIRD
            })),
        );
    }
}

/// `count` blocks 50 high in a scroll that fills the tree.
fn list(count: usize) -> (Tree, NodeId, Vec<NodeId>) {
    let mut tree = Tree::default();
    let scroll = tree.create(Kind::Scroll(Default::default()));
    tree.set(scroll, Attr::Grow(true));
    tree.set(scroll, Attr::Recoil(Some(Recoil::Each(Axis::Vertical))));
    tree.append(tree.root(), scroll);
    let blocks: Vec<_> = (0..count)
        .map(|i| {
            let b = block(&mut tree, 50.0);
            tree.name(b, i);
            tree.append(scroll, b);
            b
        })
        .collect();
    (tree, scroll, blocks)
}

fn block(tree: &mut Tree, height: f32) -> NodeId {
    let b = tree.create(Kind::Paint(None));
    tree.set(b, Attr::Painter(Some(Painted::new(Block(height)))));
    tree.set(b, Attr::Focusable(Some(14.0)));
    tree.listen(b, "activate", true);
    b
}

fn frame(tree: &mut Tree) {
    frame_at(tree, (400.0, 300.0), 1.0);
}

fn frame_at(tree: &mut Tree, size: (f32, f32), k: f64) {
    frame_heard(tree, size, k, &mut |_, _| false);
}

fn frame_heard(tree: &mut Tree, size: (f32, f32), k: f64, fire: Fire) {
    frame_with(tree, size, k, &Frame::default(), fire);
}

/// A frame under Reduce Motion.
fn frame_reduced(tree: &mut Tree) {
    let ui = Frame::new(Frame::default().ink, true, false, 0.0);
    frame_with(tree, (400.0, 300.0), 1.0, &ui, &mut |_, _| false);
}

fn frame_with(tree: &mut Tree, size: (f32, f32), k: f64, ui: &Frame, fire: Fire) {
    let mut surface =
        skia_safe::surfaces::raster_n32_premul((size.0 as i32, size.1 as i32)).unwrap();
    let rect = Rect::from_wh(size.0, size.1);
    FONTS.with(|fonts| tree.frame(surface.canvas(), ui, fonts, rect, k, 1.0 / 60.0, fire));
}

thread_local! {
    /// Reading the faces takes longer than a frame does.
    static FONTS: Fonts = test_fonts(&[]);
}

fn at(x: f64, y: f64, kind: PointerKind) -> Pointer {
    Pointer { x, y, kind }
}

#[test]
fn a_frame_with_no_edit_lays_nothing_out() {
    let (mut tree, _, blocks) = list(3);
    frame(&mut tree);
    assert_eq!(tree.done.layouts, 1);
    frame(&mut tree);
    assert_eq!(tree.done, tree::Work::default());

    tree.set(blocks[0], Attr::Label(Some("One".into())));
    frame(&mut tree);
    let done = tree.done;
    assert_eq!((done.edits, done.layouts), (1, 0), "a label has no size");

    tree.set(blocks[0], Attr::Painter(Some(Painted::new(Block(70.0)))));
    frame(&mut tree);
    assert_eq!((tree.done.edits, tree.done.layouts), (1, 1));
    assert_eq!(tree.node(blocks[1]).rect.top, 70.0);

    frame_at(&mut tree, (400.0, 300.0), 2.0);
    assert_eq!(tree.done.layouts, 1, "a new scale");
    assert_eq!(tree.node(blocks[1]).rect.top, 140.0);
}

#[test]
fn a_direction_moves_focus_until_the_end_refuses() {
    let (mut tree, _, blocks) = list(2);
    let down = MenuEvent::Move(MenuDir::Down);
    let mut heard = Vec::new();
    let mut fire = |name, ev| {
        heard.push((name, ev));
        true
    };
    // Before the first frame no block has a place; tree order answers.
    assert!(matches!(tree.menu(down, &mut fire), Some(MenuPulse::Move)));
    assert_eq!(tree.focus, Some(blocks[1]));
    let refused = tree.menu(down, &mut fire);
    assert!(matches!(refused, Some(MenuPulse::Boundary)));
    assert!(tree.bump.vel < 0.0, "the list recoils");

    frame(&mut tree);
    let up = MenuEvent::Move(MenuDir::Up);
    assert!(matches!(tree.menu(up, &mut fire), Some(MenuPulse::Move)));
    let side = tree.menu(MenuEvent::Move(MenuDir::Left), &mut fire);
    assert!(matches!(side, Some(MenuPulse::Boundary)));
    tree.menu(MenuEvent::Confirm, &mut fire);
    assert_eq!(
        heard,
        [(0, Event::Activate)],
        "only what a node listens for"
    );
}

#[test]
fn a_listener_that_acts_on_a_direction_keeps_focus() {
    let (mut tree, scroll, blocks) = list(2);
    tree.name(scroll, 9);
    tree.listen(scroll, "move", true);
    let down = MenuEvent::Move(MenuDir::Down);
    let taken = tree.menu(down, &mut |name, _| name == 9);
    assert!(taken.is_none());
    assert_eq!(tree.focus, Some(blocks[0]));
    let passed = tree.menu(down, &mut |_, _| false);
    assert!(matches!(passed, Some(MenuPulse::Move)));
}

/// A row of tabs takes a jump from anything under it. What nobody takes goes along a row, and is
/// nothing in a list.
#[test]
fn a_listener_that_acts_on_a_jump_keeps_focus() {
    let (back, on) = (MenuEvent::JumpBack, MenuEvent::JumpForward);
    let (mut tree, scroll, blocks) = list(8);
    tree.name(scroll, 9);
    tree.listen(scroll, "jump", true);
    let mut heard = Vec::new();
    for ev in [on, back] {
        let pulse = tree.menu(ev, &mut |name, ev| {
            heard.push((name, ev));
            true
        });
        assert!(pulse.is_none(), "the listener's owner answers");
    }
    assert_eq!(heard, [(9, Event::Jump(1)), (9, Event::Jump(-1))]);
    assert!(tree.menu(on, &mut |_, _| false).is_none(), "nobody's");
    assert_eq!(tree.focus, Some(blocks[0]));

    let (mut tree, [row, _], cards) = page(8, Follow::Start);
    tree.listen(row, "jump", true);
    frame(&mut tree);
    assert!(tree.menu(on, &mut |_, _| true).is_none());
    assert_eq!(tree.focus, Some(cards[0]), "taken");
    let passed = tree.menu(on, &mut |_, _| false);
    assert!(matches!(passed, Some(MenuPulse::Move)));
    assert_eq!(tree.focus, Some(cards[5]));
}

/// A wheel goes to what listens around focus, and steps where nothing does.
#[test]
fn a_listener_that_acts_on_a_wheel_keeps_focus() {
    let (mut tree, scroll, blocks) = list(3);
    frame(&mut tree);
    let turn = |up| at(10.0, 10.0, PointerKind::Scroll { up });
    assert!(tree.pointer(turn(false), &mut |_, _| false));
    assert_eq!(tree.focus, Some(blocks[1]));
    tree.listen(scroll, "wheel", true);
    let mut heard = None;
    let fire: Fire = &mut |_, ev| {
        heard = Some(ev);
        true
    };
    assert!(tree.pointer(turn(true), fire));
    assert!(matches!(heard, Some(Event::Wheel(-1))));
    assert_eq!(tree.focus, Some(blocks[1]));
}

/// The pad's other verbs go up from what has focus to the first node that takes them.
#[test]
fn a_verb_goes_up_from_the_focused_node() {
    let (mut tree, scroll, blocks) = list(2);
    tree.name(scroll, 9);
    tree.listen(scroll, "secondary", true);
    tree.listen(blocks[1], "secondary", true);
    tree.listen(scroll, "tertiary", true);
    tree.listen(scroll, "menu", true);
    tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    let mut heard = Vec::new();
    for (ev, taker) in [
        (MenuEvent::Secondary, 1),
        (MenuEvent::Secondary, 9),
        (MenuEvent::Tertiary, 9),
        (MenuEvent::Menu, 9),
    ] {
        let pulse = tree.menu(ev, &mut |name, ev| {
            heard.push((name, ev));
            name == taker
        });
        assert!(pulse.is_none(), "the listener's owner answers");
    }
    use Event::{Menu, Secondary, Tertiary};
    assert_eq!(heard[..2], [(1, Secondary), (1, Secondary)]);
    assert_eq!(heard[2..], [(9, Secondary), (9, Tertiary), (9, Menu)]);
}

/// What a list is made of: rows a gap apart, a band above some of them, each row as wide as it may
/// be and in the middle.
#[test]
fn a_list_lays_out_its_rhythm() {
    let (mut tree, scroll, _) = list(0);
    tree.set(scroll, Attr::Gap(Some(6.0)));
    tree.set(scroll, Attr::Center(true));
    let rows = [false, false, true, false, true].map(|headed| {
        let row = block(&mut tree, 50.0);
        tree.set(row, Attr::Width(Some(300.0)));
        let around = tree.create(Kind::Column);
        if headed {
            let band = tree.create(Kind::Column);
            tree.set(band, Attr::Height(Some(34.0)));
            tree.append(around, band);
        }
        tree.append(around, row);
        tree.append(scroll, around);
        row
    });
    frame_at(&mut tree, (400.0, 600.0), 1.0);
    let rects = rows.map(|r| tree.node(r).rect);
    assert_eq!(rects.map(|r| r.top), [0.0, 56.0, 146.0, 202.0, 292.0]);
    assert_eq!(rects.map(|r| (r.left, r.width())), [(50.0, 300.0); 5]);
    assert_eq!(tree.scrolled(scroll).unwrap().scroll.max, 0.0, "it fits");
}

/// The node a pointer at `(x, y)` is for.
fn hit(tree: &Tree, x: f32, y: f32) -> Option<NodeId> {
    tree.places.hit(x, y).map(|i| NodeId::from(i.0))
}

#[test]
fn a_scroll_answers_for_what_shows_of_it() {
    let (mut tree, scroll, blocks) = list(20);
    let above = tree.create(Kind::Column);
    tree.set(above, Attr::Height(Some(100.0)));
    tree.insert(scroll, above, false);
    frame(&mut tree);
    drag(&mut tree, -125.0);
    frame(&mut tree);
    assert_eq!(tree.places.rect(tree::id(blocks[2])).unwrap().top, 75.0);
    assert_eq!(hit(&tree, 10.0, 110.0), Some(blocks[2]));
    assert_eq!(hit(&tree, 10.0, 90.0), None, "half of it is cut off");

    // Its content gets shorter than where it stands, and it goes back to the end.
    for b in &blocks[8..] {
        tree.remove(*b);
    }
    frame(&mut tree);
    assert_eq!(tree.scrolled(scroll).unwrap().scroll.offset, 125.0);
    for b in &blocks[5..8] {
        tree.remove(*b);
    }
    frame(&mut tree);
    let offset = tree.scrolled(scroll).unwrap().scroll.offset;
    assert!(offset > 100.0 && offset < 125.0, "{offset}");
    rest_after(&mut tree, &[]);
    assert_eq!(tree.scrolled(scroll).unwrap().scroll.offset, 50.0);
}

#[test]
fn a_list_lags_past_its_end_and_springs_back() {
    let (mut tree, scroll, _) = list(20);
    frame(&mut tree);
    let offset = |t: &mut Tree| t.scrolled(scroll).unwrap().scroll.offset;
    let finger =
        |tree: &mut Tree, kind| assert!(tree.pan(at(100.0, 200.0, kind), &mut |_, _| false));
    finger(&mut tree, PointerKind::PanStart { horizontal: false });
    for past in [-50.0..-49.0, -70.0..-55.0] {
        finger(&mut tree, PointerKind::Pan { dx: 0.0, dy: 50.0 });
        let at = offset(&mut tree);
        assert!(past.contains(&at), "{at}");
    }
    let lags = offset(&mut tree);
    frame(&mut tree);
    assert_eq!(offset(&mut tree), lags, "held there");
    finger(&mut tree, PointerKind::Fling { vx: 0.0, vy: 0.0 });
    rest_after(&mut tree, &[]);
    assert_eq!((offset(&mut tree), tree.animating()), (0.0, false));

    drag(&mut tree, -600.0);
    finger(&mut tree, PointerKind::PanStart { horizontal: false });
    finger(
        &mut tree,
        PointerKind::Fling {
            vx: 0.0,
            vy: -3_000.0,
        },
    );
    let mut furthest = 0.0_f32;
    for _ in 0..180 {
        frame(&mut tree);
        furthest = furthest.max(offset(&mut tree));
    }
    assert!((701.0..850.0).contains(&furthest), "{furthest}");
    assert_eq!((offset(&mut tree), tree.animating()), (700.0, false));
}

/// The nearer one stands to the side.
#[test]
fn a_step_goes_first_to_what_shares_its_columns() {
    let mut tree = Tree::default();
    let root = tree.root();
    let upper = cell(&mut tree, root);
    let aside = tree.create(Kind::Row);
    tree.append(root, aside);
    let gap = tree.create(Kind::Column);
    tree.set(gap, Attr::Width(Some(120.0)));
    tree.append(aside, gap);
    let near = cell(&mut tree, aside);
    let far = cell(&mut tree, root);
    frame(&mut tree);
    let mut go = |dir| {
        tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
        tree.focus.unwrap()
    };
    assert_eq!(go(MenuDir::Down), far);
    assert_eq!(go(MenuDir::Up), upper);
    assert_eq!(go(MenuDir::Right), near);
}

#[test]
fn focus_waits_while_nothing_can_have_it() {
    let (mut tree, scroll, blocks) = list(4);
    frame(&mut tree);
    rest_after(&mut tree, &[MenuDir::Down; 2]);
    for b in blocks {
        tree.remove(b);
    }
    rest_after(&mut tree, &[]);
    assert_eq!((tree.focus, tree.plate_rect()), (None, None));
    let come = [0; 4].map(|_| {
        let b = block(&mut tree, 50.0);
        tree.append(scroll, b);
        b
    });
    frame(&mut tree);
    assert_eq!(tree.focus, Some(come[2]), "the nearest to where it was");
}

/// A target grows to 44 dp each way where nothing else is near, and halfway to the next one where
/// something is. Nothing grows out of the scroll it stands in.
#[test]
fn a_small_target_answers_on_44_dp() {
    for k in [0.75, 3.0] {
        let size = ((400.0 * k) as f32, (300.0 * k) as f32);
        let chips = |tree: &mut Tree, around, gap, side| {
            tree.set(around, Attr::Gap(Some(gap)));
            [0; 2].map(|_| {
                let chip = block(tree, side);
                tree.set(chip, Attr::Width(Some(side)));
                tree.append(around, chip);
                chip
            })
        };
        let dp = |tree: &Tree, x: f64, y: f64| hit(tree, (x * k) as f32, (y * k) as f32);

        let mut tree = Tree::default();
        let row = tree.create(Kind::Row);
        tree.set(row, Attr::Padding(Some(40.0)));
        tree.append(tree.root(), row);
        let [a, b] = chips(&mut tree, row, 6.0, 32.0);
        frame_at(&mut tree, size, k);
        assert_eq!(dp(&tree, 74.3, 56.0), Some(a), "short of the middle, {k}");
        assert_eq!(dp(&tree, 75.7, 56.0), Some(b), "past the middle, {k}");
        assert_eq!(dp(&tree, 56.0, 34.5), Some(a), "6 dp above, {k}");
        assert_eq!(dp(&tree, 56.0, 33.5), None, "past 44 dp, {k}");
        assert_eq!(dp(&tree, 115.5, 56.0), Some(b), "the free side, {k}");

        let mut tree = Tree::default();
        let around = tree.create(Kind::Column);
        tree.set(around, Attr::Padding(Some(100.0)));
        let row = tree.create(Kind::Scroll(Default::default()));
        tree.set(row, Attr::Sideways(true));
        tree.append(around, row);
        tree.append(tree.root(), around);
        let [chip, _] = chips(&mut tree, row, 60.0, 24.0);
        frame_at(&mut tree, size, k);
        let view = tree.places.rect(tree::id(row)).unwrap();
        assert_eq!(dp(&tree, 133.0, 112.0), Some(chip), "into the row, {k}");
        assert_eq!(hit(&tree, view.left - 1.0, view.center_y()), None, "{k}");
        assert_eq!(hit(&tree, view.left + 1.0, view.top - 1.0), None, "{k}");
    }
}

#[test]
fn a_removed_focus_goes_to_its_nearest_neighbour() {
    let (mut tree, _, blocks) = list(4);
    frame(&mut tree);
    let down = MenuEvent::Move(MenuDir::Down);
    tree.menu(down, &mut |_, _| false);
    tree.menu(down, &mut |_, _| false);
    tree.remove(blocks[2]);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(blocks[3]), "it took the place");
    tree.remove(blocks[3]);
    tree.menu(MenuEvent::Confirm, &mut |_, _| true);
    assert_eq!(tree.focus, Some(blocks[1]), "without a frame between");
}

/// The next card took its place, though before a layout the one before it is as near.
#[test]
fn a_removed_card_hands_focus_to_the_one_that_took_its_place() {
    let (mut tree, _, cards) = page(5, Follow::Start);
    rest_after(&mut tree, &[MenuDir::Right, MenuDir::Right]);
    tree.remove(cards[2]);
    tree.menu(MenuEvent::Confirm, &mut |_, _| true);
    assert_eq!(tree.focus, Some(cards[3]));
}

#[test]
fn a_node_hears_that_focus_landed_on_it() {
    let (mut tree, _, blocks) = list(3);
    for b in &blocks {
        tree.listen(*b, "focus", true);
    }
    let landed = |tree: &mut Tree| {
        let mut heard = Vec::new();
        frame_heard(tree, (400.0, 300.0), 1.0, &mut |name, ev| {
            heard.push((name, ev));
            true
        });
        heard
    };
    assert_eq!(landed(&mut tree), [(0, Event::Focus)], "the first");
    assert_eq!(landed(&mut tree), [], "once");
    tree.remove(blocks[0]);
    assert_eq!(
        landed(&mut tree),
        [(1, Event::Focus)],
        "the one before went"
    );
    tree.remove(blocks[1]);
    tree.remove(blocks[2]);
    assert_eq!(landed(&mut tree), [], "nothing to land on");
    assert_eq!(tree.focus, None);
}

/// The current choice of a list has focus, and is in view, in the first frame. A target that comes
/// later and asks for focus gets it once.
#[test]
fn a_node_asks_for_focus_when_it_comes() {
    let (mut tree, scroll, blocks) = list(20);
    tree.set(blocks[12], Attr::Autofocus(true));
    tree.set(blocks[15], Attr::Autofocus(true));
    frame(&mut tree);
    assert_eq!(tree.focus, Some(blocks[12]), "the first that asks");
    assert_eq!(tree.target_rect(12).unwrap().top, 125.0, "in the middle");
    tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    tree.set(blocks[3], Attr::Autofocus(true));
    frame(&mut tree);
    assert_eq!(tree.focus, Some(blocks[13]), "it stood there before");

    let opens = |tree: &mut Tree| {
        let choice = block(tree, 50.0);
        tree.set(choice, Attr::Autofocus(true));
        tree.append(scroll, choice);
        choice
    };
    opens(&mut tree);
    tree.menu(MenuEvent::Move(MenuDir::Up), &mut |_, _| false);
    assert_eq!(tree.focus, Some(blocks[19]), "a step counts from it");
    frame(&mut tree);
    assert_eq!(tree.focus, Some(blocks[19]), "once");
}

/// A block 100 wide and 40 high in `parent`.
fn cell(tree: &mut Tree, parent: NodeId) -> NodeId {
    let cell = block(tree, 40.0);
    tree.set(cell, Attr::Width(Some(100.0)));
    tree.append(parent, cell);
    cell
}

/// Two rows of three cells, the lower one half a cell further right: straight up from its first
/// lies the second of the upper one, and coming back goes to the one that was left.
#[test]
fn a_group_hands_focus_back_to_the_node_it_left() {
    let left_at = |group: Option<Group>| {
        let mut tree = Tree::default();
        let rows = [0.0, 60.0].map(|air| {
            let row = tree.create(Kind::Row);
            tree.set(row, Attr::Group(group));
            tree.append(tree.root(), row);
            if air > 0.0 {
                let gap = tree.create(Kind::Column);
                tree.set(gap, Attr::Width(Some(air)));
                tree.append(row, gap);
            }
            [0; 3].map(|_| cell(&mut tree, row))
        });
        frame(&mut tree);
        let mut go = |dir| {
            tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
            tree.focus.unwrap()
        };
        let (left, right) = (MenuDir::Left, MenuDir::Right);
        assert_eq!(go(right), rows[0][1]);
        assert_eq!(go(right), rows[0][2]);
        assert_eq!(go(MenuDir::Down), rows[1][1], "nothing to go back to");
        assert_eq!(go(left), rows[1][0]);
        let up = go(MenuDir::Up);
        rows[0].iter().position(|c| *c == up).unwrap()
    };
    assert_eq!(left_at(None), 1, "the nearest");
    assert_eq!(left_at(Some(Group::Row)), 2, "the one it had");
}

/// A chip lies between two cells of a column, and is the nearest under the first.
#[test]
fn a_group_is_searched_before_what_lies_nearer() {
    for (group, inside) in [
        (None, false),
        (Some(Group::Row), false),
        (Some(Group::Column), true),
    ] {
        let mut tree = Tree::default();
        let column = tree.create(Kind::Column);
        tree.set(column, Attr::Gap(Some(100.0)));
        tree.set(column, Attr::Group(group));
        tree.append(tree.root(), column);
        let cells = [0; 2].map(|_| cell(&mut tree, column));
        let root = tree.root();
        let chip = cell(&mut tree, root);
        let (x, y) = (Align::Start, Align::Start);
        tree.set(chip, Attr::Pin(Some(Pin { x, y, air: 60.0 })));
        frame(&mut tree);
        tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
        let to = if inside { cells[1] } else { chip };
        assert_eq!(tree.focus, Some(to), "{group:?}");
    }
}

/// The node that loses focus hears it before the one that gets it does. One that is gone hears
/// nothing, and one that only stopped taking focus does.
#[test]
fn a_node_hears_that_focus_left_it() {
    let (mut tree, _, blocks) = list(4);
    for b in &blocks {
        tree.listen(*b, "focus", true);
        tree.listen(*b, "blur", true);
    }
    let mut heard = Vec::new();
    let mut hear = |name, ev| {
        heard.push((name, ev));
        true
    };
    frame_heard(&mut tree, (400.0, 300.0), 1.0, &mut hear);
    tree.menu(MenuEvent::Move(MenuDir::Down), &mut hear);
    tree.set(blocks[1], Attr::Focusable(None));
    frame_heard(&mut tree, (400.0, 300.0), 1.0, &mut hear);
    tree.remove(blocks[2]);
    frame_heard(&mut tree, (400.0, 300.0), 1.0, &mut hear);
    use Event::{Blur, Focus};
    assert_eq!(heard[..3], [(0, Focus), (0, Blur), (1, Focus)]);
    assert_eq!(heard[3..5], [(1, Blur), (2, Focus)], "it takes none");
    assert_eq!(heard[5..], [(3, Focus)], "gone");
}

/// Focus goes to the node that is named, if it takes any.
#[test]
fn focus_goes_to_a_node_by_its_name() {
    let (mut tree, scroll, blocks) = list(3);
    for (b, id) in blocks.iter().zip(["a", "b", "c"]) {
        tree.set(*b, Attr::Id(Some(id.into())));
        tree.listen(*b, "focus", true);
    }
    tree.set(scroll, Attr::Id(Some("list".into())));
    frame(&mut tree);
    let mut heard = Vec::new();
    let mut hear = |name, ev| {
        heard.push((name, ev));
        true
    };
    assert!(tree.focus_on("c", &mut hear));
    assert!(!tree.focus_on("list", &mut hear), "it takes no focus");
    assert_eq!(heard, [(2, Event::Focus)]);
    rest_after(&mut tree, &[]);
    assert_eq!(tree.focus, Some(blocks[2]));
    assert_eq!(tree.plate_rect().unwrap().0, tree.rect("c").unwrap());

    let from = tree.room_from("b").unwrap();
    assert_eq!(from, Rect::from_ltrb(0.0, 50.0, 400.0, 300.0));
}

#[test]
fn a_pointer_focuses_what_it_is_over_and_a_press_acts() {
    let (mut tree, _, blocks) = list(3);
    frame(&mut tree);
    let over = |kind| at(100.0, 75.0, kind);
    assert!(tree.pointer(over(PointerKind::Move), &mut |_, _| false));
    assert_eq!(tree.focus, Some(blocks[1]));
    assert!(!tree.pointer(over(PointerKind::Move), &mut |_, _| false));
    let mut pressed = None;
    let took = tree.pointer(at(100.0, 110.0, PointerKind::Press), &mut |name, ev| {
        pressed = Some((name, ev));
        true
    });
    assert!(took);
    assert_eq!(pressed, Some((2, Event::Activate)));
    assert_eq!(tree.focus, Some(blocks[2]));
    let past = tree.pointer(at(100.0, 290.0, PointerKind::Press), &mut |_, _| false);
    assert!(!past, "below the last block");
}

/// A pointer has the pulse of the pad's event that does the same, and none where a node took it or
/// nothing came of it.
#[test]
fn a_pointers_pulse_is_what_the_tree_did() {
    let (mut tree, _, blocks) = list(3);
    frame(&mut tree);
    let mut did = |y, kind| tree.point(at(100.0, y, kind), &mut |_, _| false).1;
    assert_eq!(did(75.0, PointerKind::Move), Some(MenuPulse::Move));
    assert_eq!(did(75.0, PointerKind::Move), None);
    assert_eq!(did(110.0, PointerKind::Press), Some(MenuPulse::Confirm));
    assert_eq!(did(290.0, PointerKind::Press), None, "beside the list");
    let down = PointerKind::Scroll { up: false };
    assert_eq!(did(75.0, down), Some(MenuPulse::Boundary));
    let up = PointerKind::Scroll { up: true };
    assert_eq!(did(75.0, up), Some(MenuPulse::Move));
    tree.set(blocks[2], Attr::Aims(true));
    let press = at(100.0, 110.0, PointerKind::Press);
    assert_eq!(
        tree.point(press, &mut |_, _| false).1,
        Some(MenuPulse::Move)
    );
    tree.listen(blocks[2], "pointer", true);
    frame(&mut tree);
    assert_eq!(tree.point(press, &mut |_, _| true).1, None);
}

/// A frame says that a finger has a scroll past its end, by its throw as by its drag. In range and
/// at a step it says nothing.
#[test]
fn a_scroll_that_a_finger_took_past_its_end_says_so() {
    use PointerKind::{Fling, Pan, PanStart};
    let (mut tree, _, _) = list(30);
    rest_after(&mut tree, &[MenuDir::Up]);
    assert!(!tree.take_past_end(), "a refused step");
    let mut go = |kinds: &[PointerKind]| {
        for kind in kinds {
            tree.pan(at(200.0, 150.0, *kind), &mut |_, _| false);
        }
        rest_after(&mut tree, &[]);
        (tree.take_past_end(), tree.take_past_end())
    };
    let start = PanStart { horizontal: false };
    let fling = |vy| Fling { vx: 0.0, vy };
    let pan = |dy| Pan { dx: 0.0, dy };
    assert_eq!(go(&[start, fling(-1000.0)]), (false, false), "in range");
    assert_eq!(go(&[start, fling(9000.0)]), (true, false));
    assert_eq!(go(&[start, pan(-60.0)]), (false, false));
    assert_eq!(go(&[pan(90.0), fling(0.0)]), (true, false));
}

/// A node tells a click from OK where its listener acts on one. The plate dips for both.
#[test]
fn a_press_is_an_activation_where_nobody_takes_it() {
    for takes in [true, false] {
        let (mut tree, _, blocks) = list(2);
        for b in &blocks {
            tree.listen(*b, "press", true);
        }
        frame(&mut tree);
        let mut heard = Vec::new();
        let mut fire = |_: usize, ev: Event| {
            heard.push(ev.clone());
            ev != Event::Press || takes
        };
        assert!(tree.pointer(at(100.0, 25.0, PointerKind::Press), &mut fire));
        assert!(tree.flash == 1.0, "it dips");
        tree.menu(MenuEvent::Confirm, &mut fire);
        let click = match takes {
            true => vec![Event::Press],
            false => vec![Event::Press, Event::Activate],
        };
        assert_eq!(heard, [click, vec![Event::Activate]].concat());
    }
}

/// A finger moves what it is on by `dy` and lifts at rest.
fn drag(tree: &mut Tree, dy: f64) {
    for kind in [
        PointerKind::PanStart { horizontal: false },
        PointerKind::Pan { dx: 0.0, dy },
        PointerKind::Fling { vx: 0.0, vy: 0.0 },
    ] {
        assert!(
            tree.pan(at(100.0, 200.0, kind), &mut |_, _| false),
            "{kind:?}"
        );
    }
}

#[test]
fn a_drag_parks_the_list_until_focus_moves() {
    let (mut tree, scroll, _) = list(20);
    frame(&mut tree);
    let offset = |t: &mut Tree| t.scrolled(scroll).unwrap().scroll.offset;
    drag(&mut tree, -300.0);
    for _ in 0..60 {
        frame(&mut tree);
    }
    assert_eq!(offset(&mut tree), 300.0);
    for _ in 0..4 {
        tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    }
    for _ in 0..90 {
        frame(&mut tree);
    }
    assert_eq!(offset(&mut tree), 75.0, "the fifth block in the middle");
    let aside = PointerKind::PanStart { horizontal: true };
    assert!(!tree.pan(at(100.0, 200.0, aside), &mut |_, _| false));
}

/// The first blocks share the list's start as their target, so a step between two of them asks
/// for no new place.
#[test]
fn a_step_after_a_drag_brings_the_focused_node_back() {
    let (mut tree, scroll, blocks) = list(20);
    frame(&mut tree);
    drag(&mut tree, -300.0);
    for _ in 0..60 {
        frame(&mut tree);
    }
    tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    for _ in 0..90 {
        frame(&mut tree);
    }
    assert_eq!(tree.focus, Some(blocks[1]));
    assert_eq!(tree.scrolled(scroll).unwrap().scroll.offset, 0.0);
}

/// A text field whose caret stands 30 px from its left.
#[derive(PartialEq)]
struct Typed;

impl Painter for Typed {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (200.0, 40.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, _: f64, _: &Look) {
        let on = canvas.local_to_device_as_3x3().map_rect(rect).0;
        ui.caret.set(Some((on, 30.0)));
    }
}

/// What is typed goes to the open field and up from there, though focus is on a row. The field says
/// what the platform's keyboard asks: what it is called, what it holds, where it and its caret are.
#[test]
fn an_open_field_takes_what_is_typed() {
    let (mut tree, scroll, _) = list(2);
    tree.name(scroll, 9);
    let field = tree.create(Kind::Paint(None));
    tree.set(field, Attr::Painter(Some(Painted::new(Typed))));
    tree.name(field, 5);
    for event in ["text", "key", "preedit"] {
        tree.listen(field, event, true);
        tree.listen(scroll, event, true);
    }
    tree.append(scroll, field);
    let holds = |text: Option<&str>| {
        let text = text.map(Into::into);
        Some(Input {
            label: "Name".into(),
            text,
            digits: false,
            system: false,
        })
    };
    frame(&mut tree);
    assert!(!tree.text("a", &mut |_, _| true) && tree.field().is_none());

    tree.set(field, Attr::Input(holds(Some("ab"))));
    let mut heard = Vec::new();
    let mut hear = |name, ev: Event| {
        heard.push((name, ev.clone()));
        name == 5 && ev != Event::Key(Key::Left)
    };
    assert!(tree.text("c", &mut hear) && tree.key(Key::Backspace, &mut hear));
    assert!(tree.preedit("d", &mut hear));
    assert!(!tree.key(Key::Left, &mut hear), "nobody's: a direction");
    let left = |at| (at, Event::Key(Key::Left));
    let text = |words: &str| Event::Text(Zeroizing::new(words.into()));
    assert_eq!(heard[0], (5, text("c")));
    assert_eq!(heard[1], (5, Event::Key(Key::Backspace)));
    assert_eq!(heard[2], (5, Event::Preedit("d".into())));
    assert_eq!(heard[3..], [left(5), left(9)]);

    let mut surface = skia_safe::surfaces::raster_n32_premul((500, 400)).unwrap();
    surface.canvas().translate((50.0, 20.0));
    let (ui, rect) = (Frame::default(), Rect::from_wh(400.0, 300.0));
    FONTS.with(|fonts| {
        tree.frame(surface.canvas(), &ui, fonts, rect, 1.0, 0.0, &mut |_, _| {
            false
        });
    });
    assert_eq!(tree.done.layouts, 0, "what it holds is for no layout");
    let open = tree.field().unwrap();
    assert_eq!(open.input, &holds(Some("ab")).unwrap());
    assert_eq!(open.rect, Rect::from_xywh(50.0, 120.0, 400.0, 40.0));
    assert_eq!(open.caret, Some(30.0));

    tree.set(field, Attr::Input(holds(None)));
    assert!(!tree.preedit("e", &mut |_, _| panic!("a secret shows nothing")));
    assert!(tree.text("f", &mut |_, ev| ev == text("f")));
    tree.set(field, Attr::Input(None));
    frame(&mut tree);
    assert!(tree.field().is_none(), "closed");
    tree.set(field, Attr::Input(holds(Some(""))));
    tree.remove(field);
    assert!(!tree.text("g", &mut |_, _| true) && tree.field().is_none());
}

/// A slider takes a press on the right half of it, and then has the pointer until the release. What
/// it leaves is the tree's.
#[test]
fn a_node_meets_the_pointer_in_its_own_rectangle() {
    use PointerKind::{Cancel, LongPress, Move, Press, Release};
    let (mut tree, scroll, blocks) = list(3);
    tree.name(scroll, 9);
    for node in [blocks[1], scroll] {
        tree.listen(node, "pointer", true);
    }
    frame_at(&mut tree, (400.0, 300.0), 2.0);
    let mut heard = Vec::new();
    let mut go = |tree: &mut Tree, x, y, kind| {
        heard.clear();
        let taken = tree.pointer(at(x, y, kind), &mut |name, ev| {
            let took = matches!(&ev, Event::Pointer(t) if name == 1 && t.x >= 100.0);
            heard.push((name, ev));
            took
        });
        (taken, std::mem::take(&mut heard))
    };
    let met = |name, kind, x, y, height| {
        let (width, height) = (200.0, height);
        let at = Touched {
            kind,
            x,
            y,
            width,
            height,
            part: None,
        };
        (name, Event::Pointer(at))
    };
    // The second block lies from 100 to 200 px, and a design unit is 2 px.
    let (_, first) = go(&mut tree, 40.0, 120.0, Move);
    let up = [
        met(1, Move, 20.0, 10.0, 50.0),
        met(9, Move, 20.0, 60.0, 150.0),
    ];
    assert_eq!(first, up, "its own first, then around it");
    assert_eq!(tree.focus, Some(blocks[1]), "a hover all the same");
    let (_, left) = go(&mut tree, 40.0, 120.0, Press);
    assert_eq!(
        left[2],
        (1, Event::Activate),
        "it left the press to the tree"
    );

    go(&mut tree, 40.0, 20.0, Move);
    assert_eq!(tree.focus, Some(blocks[0]));
    let taken = (true, vec![met(1, Press, 150.0, 10.0, 50.0)]);
    assert_eq!(go(&mut tree, 300.0, 120.0, Press), taken);
    assert_eq!(tree.focus, Some(blocks[1]), "with focus, and no more");
    let out = (true, vec![met(1, Move, -10.0, -40.0, 50.0)]);
    assert_eq!(go(&mut tree, -20.0, 20.0, Move), out, "wherever it goes");
    assert_eq!(go(&mut tree, 40.0, 20.0, Release).1.len(), 1);
    go(&mut tree, 40.0, 20.0, Move);
    assert_eq!(tree.focus, Some(blocks[0]), "it has let go");

    for ends in [Cancel, Release] {
        go(&mut tree, 300.0, 120.0, Press);
        go(&mut tree, 0.0, 0.0, ends);
        assert_eq!(go(&mut tree, 0.0, 0.0, ends), (false, vec![]));
    }
    assert!(go(&mut tree, 300.0, 120.0, LongPress).0, "a hold too");
    assert!(!go(&mut tree, 40.0, 120.0, LongPress).0, "it left that");
    // What lies over it takes its points.
    let root = tree.root();
    let over = cell(&mut tree, root);
    let (x, y) = (Align::End, Align::Start);
    tree.set(over, Attr::Pin(Some(Pin { x, y, air: 55.0 })));
    frame_at(&mut tree, (400.0, 300.0), 2.0);
    let (_, covered) = go(&mut tree, 280.0, 120.0, Press);
    assert_eq!(covered, [(0, Event::Activate)], "the slider hears nothing");
    assert_eq!(tree.focus, Some(over));
    // A held node that goes lets go of the pointer.
    go(&mut tree, 380.0, 110.0, Press);
    assert_eq!(tree.pressed, Some(blocks[1]));
    tree.remove(blocks[1]);
    go(&mut tree, 40.0, 20.0, Move);
    assert_eq!(tree.focus, Some(blocks[0]));
}

/// From the platform's pointer to what acts: a mouse acts on its press. A finger acts at its lift
/// and only where it stayed, and one that goes off takes the list along.
#[test]
fn a_click_acts_on_its_press_and_a_tap_at_its_lift() {
    use pf_client_core::console::{PointerButton::Primary, PointerInput};
    let (mut tree, scroll, _) = list(20);
    frame(&mut tree);
    let mut finger = crate::pointer::Touch::default();
    let mut feed = |tree: &mut Tree, input| {
        let mut acted = Vec::new();
        finger.feed(input, 1.0, 0.0, |p| match p.kind {
            PointerKind::PanStart { .. } | PointerKind::Pan { .. } | PointerKind::Fling { .. } => {
                tree.pan(p, &mut |_, _| false)
            }
            _ => tree.pointer(p, &mut |name, _| {
                acted.push(name);
                true
            }),
        });
        acted
    };
    let down = |y, touch| PointerInput::Down {
        x: 100.0,
        y,
        button: Primary,
        touch,
    };
    let up = |y| PointerInput::Up {
        x: 100.0,
        y,
        button: Primary,
    };
    let to = |y| PointerInput::Move { x: 100.0, y };
    let none: [usize; 0] = [];
    assert_eq!(feed(&mut tree, down(75.0, false)), [1], "a mouse at once");
    assert_eq!(feed(&mut tree, up(75.0)), none);

    assert_eq!(feed(&mut tree, down(125.0, true)), none);
    assert_eq!(feed(&mut tree, up(130.0)), [2], "a finger at its lift");
    frame(&mut tree);

    assert_eq!(feed(&mut tree, down(225.0, true)), none);
    assert_eq!(feed(&mut tree, to(150.0)), none);
    assert_eq!(feed(&mut tree, to(120.0)), none);
    assert_eq!(feed(&mut tree, up(120.0)), none, "it went off");
    assert!(tree.scrolled(scroll).unwrap().scroll.offset > 0.0);
    assert_eq!(tree.focus, Some(tree.targets()[2]));
}

#[test]
fn a_box_keeps_its_padding_at_every_side() {
    let mut tree = Tree::default();
    let tile = tree.create(Kind::Column);
    tree.set(tile, Attr::Padding(Some(12.0)));
    tree.append(tree.root(), tile);
    let inside = cell(&mut tree, tile);
    frame_at(&mut tree, (400.0, 300.0), 2.0);
    let rects = |tree: &Tree| (tree.node(tile).rect, tree.node(inside).rect);
    let (outer, inner) = rects(&tree);
    assert_eq!(outer, Rect::from_wh(400.0, 80.0 + 48.0));
    assert_eq!(inner, Rect::from_xywh(24.0, 24.0, 200.0, 80.0));
    tree.set(tile, Attr::Edge(true));
    frame_at(&mut tree, (400.0, 300.0), 2.0);
    let side = Frame::default().edge(2.0) as f32;
    assert_eq!((rects(&tree).1.left, rects(&tree).1.top), (side, 24.0));
}

#[test]
fn a_text_wraps_where_its_parent_ends() {
    let mut tree = Tree::default();
    let text = tree.create(Kind::Text(Type::BODY, Tone::TEXT));
    let words = tree.create(Kind::Str("Two words".into(), Type::BODY, Tone::TEXT));
    tree.append(text, words);
    tree.append(tree.root(), text);
    let after = block(&mut tree, 10.0);
    tree.append(tree.root(), after);
    frame(&mut tree);
    let line = tree.node(after).rect.top;
    assert!(line > 10.0, "a line has a height");
    tree.set_text(words, &"many words ".repeat(20));
    frame(&mut tree);
    assert!(tree.node(after).rect.top > 2.0 * line);
    tree.set_text(words, "Two words");
    tree.set(text, Attr::Style(Type::HERO));
    frame(&mut tree);
    assert!(tree.node(after).rect.top > 1.5 * line, "a larger style");
}

/// A row that wraps goes on in the next line, and what stands under it starts under its last one. One
/// that is wider than a line gives way in it.
#[test]
fn a_row_wraps_its_children_onto_lines() {
    let mut tree = Tree::default();
    let row = tree.create(Kind::Row);
    for set in [Attr::Fill(true), Attr::Wraps(true), Attr::Gap(Some(10.0))] {
        tree.set(row, set);
    }
    let children = [150.0, 150.0, 150.0, 500.0].map(|width| {
        let child = block(&mut tree, 20.0);
        tree.set(child, Attr::Width(Some(width)));
        tree.set(child, Attr::Least(Some(0.0)));
        tree.append(row, child);
        child
    });
    tree.append(tree.root(), row);
    let after = block(&mut tree, 20.0);
    tree.append(tree.root(), after);
    frame(&mut tree);
    let at = |n| {
        let r = tree.node(n).rect;
        (r.left, r.top, r.width())
    };
    let lines = [
        (0.0, 0.0, 150.0),
        (160.0, 0.0, 150.0),
        (0.0, 30.0, 150.0),
        (0.0, 60.0, 400.0),
    ];
    assert_eq!(children.map(at), lines);
    assert_eq!(at(after).1, 80.0);
}

/// A host hands over a face for a script that Geist lacks while the console runs.
#[test]
fn a_face_added_later_measures_the_words_again() {
    let mut tree = Tree::default();
    let text = tree.create(Kind::Text(Type::BODY, Tone::TEXT));
    let words = tree.create(Kind::Str("\u{e145}".into(), Type::BODY, Tone::TEXT));
    tree.append(text, words);
    let line = tree.create(Kind::Row);
    tree.append(line, text);
    tree.append(tree.root(), line);
    let mut fonts = test_fonts(&[]);
    let frame = |tree: &mut Tree, fonts: &Fonts| {
        let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
        let (ui, rect) = (Frame::default(), Rect::from_wh(400.0, 300.0));
        let canvas = surface.canvas();
        tree.frame(canvas, &ui, fonts, rect, 1.0, 0.0, &mut |_, _| false);
        (tree.done.layouts, tree.node(words).rect.width())
    };
    let (_, without) = frame(&mut tree, &fonts);
    assert_eq!(frame(&mut tree, &fonts).0, 0);
    fonts.add_fallback(&[crate::theme::TEST_FALLBACK]).unwrap();
    let (layouts, with) = frame(&mut tree, &fonts);
    assert_eq!(layouts, 1);
    assert_ne!(without, with, "the glyph has another advance");
}

#[test]
#[should_panic(expected = "words outside a text")]
#[cfg(debug_assertions)]
fn words_stand_in_a_text() {
    let mut tree = Tree::default();
    let words = tree.create(Kind::Str("Loose".into(), Type::BODY, Tone::TEXT));
    tree.append(tree.root(), words);
}

impl Look<'_> {
    /// The look without its swap and its numbers, which are the tree's own.
    fn kept(&self) -> Look<'static> {
        Look {
            room: self.room,
            view: self.view,
            focus: self.focus,
            on: self.on,
            pressed: self.pressed,
            arrived: self.arrived,
            line: None,
            strength: self.strength,
            recoil: self.recoil,
            number: self.number,
            numbers: &[],
            lent: self.lent,
            swap: None,
            to_sheet: self.to_sheet,
            t: self.t,
            age: self.age,
        }
    }
}

/// Draws nothing and keeps the look it was given last.
#[derive(Clone, Default)]
struct Seen(Rc<Cell<Option<Look<'static>>>>);

impl PartialEq for Seen {
    fn eq(&self, other: &Seen) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Painter for Seen {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(40.0), 50.0)
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, look: &Look) {
        self.0.set(Some(look.kept()));
    }
}

/// Every value goes from where it stands to its goal on its spring, and nothing else happens
/// in those frames.
#[test]
fn a_node_springs_to_a_new_goal_without_a_layout() {
    let kc = crate::anim::springs::FOCUS.kc();
    let all = [
        (Moves::X, 0.0, 30.0),
        (Moves::Y, 10.0, -20.0),
        (Moves::Scale, 1.0, 1.5),
        (Moves::Opacity, 1.0, 0.5),
        (Moves::Number, 2.0, 5.0),
    ];
    let (mut tree, _, blocks) = list(2);
    for (moves, from, _) in all {
        tree.set(blocks[1], Attr::Send(moves, Some(To(from, kc))));
    }
    let moved = |t: &Tree| {
        let m = t.node(blocks[1]).moved;
        let now = [m.by.0, m.by.1, m.scale.0, m.opacity].map(f64::from);
        [now[0], now[1], now[2], now[3], m.number.unwrap()]
    };
    frame(&mut tree);
    let from = all.map(|a| a.1);
    assert_eq!(moved(&tree), from, "it starts on its goal");

    for (moves, _, to) in all {
        tree.set(blocks[1], Attr::Send(moves, Some(To(to, kc))));
    }
    frame(&mut tree);
    assert_eq!((tree.done.edits, tree.done.layouts), (5, 0));
    let (first, to) = (moved(&tree), all.map(|a| a.2));
    for i in 0..5 {
        let gone = (first[i] - from[i]) / (to[i] - from[i]);
        assert!(gone > 0.0 && gone < 0.5, "value {i} went {gone} of its way");
    }
    let laid = tree.node(blocks[1]).rect;
    for _ in 0..90 {
        frame(&mut tree);
        assert_eq!(tree.done, tree::Work::default());
    }
    assert_eq!(moved(&tree), to);
    assert_eq!(tree.node(blocks[1]).rect, laid);

    // 50 high at 50, half as large again about its middle, which is 13 px a side, 20 up and 30 right.
    let drawn = tree.target_rect(1).unwrap();
    assert_eq!((drawn.top, drawn.bottom), (17.0, 93.0));
    let over = at(200.0, 90.0, PointerKind::Press);
    tree.pointer(over, &mut |_, _| false);
    assert_eq!(tree.focus, Some(blocks[1]), "a pointer meets it as drawn");
    for _ in 0..90 {
        frame(&mut tree);
    }
    assert_eq!(tree.plate.rect().unwrap().0, drawn, "and so does the plate");

    tree.set(blocks[1], Attr::Send(Moves::X, Some(To(0.0, kc))));
    frame_reduced(&mut tree);
    assert_eq!(moved(&tree)[0], 0.0, "Reduce Motion jumps");
    tree.set(blocks[1], Attr::Send(Moves::Scale, None));
    frame(&mut tree);
    assert_eq!(moved(&tree)[2], 1.0, "no goal, as laid out");
}

/// A node inside a moved one, in a scroll or not, is where both have it.
#[test]
fn a_moved_node_takes_what_it_holds_along() {
    let kc = crate::anim::springs::FOCUS.kc();
    let mut tree = Tree::default();
    let page = tree.create(Kind::Column);
    tree.set(page, Attr::Grow(true));
    let scroll = tree.create(Kind::Scroll(Default::default()));
    tree.set(scroll, Attr::Grow(true));
    tree.append(page, scroll);
    tree.append(tree.root(), page);
    let blocks: Vec<_> = (0..12).map(|_| block(&mut tree, 50.0)).collect();
    for b in &blocks {
        tree.append(scroll, *b);
    }
    tree.set(page, Attr::Send(Moves::Y, Some(To(-100.0, kc))));
    frame(&mut tree);
    let top = |t: &Tree, i: usize| t.target_rect(i).unwrap().top;
    assert_eq!((top(&tree, 0), top(&tree, 4)), (-100.0, 100.0));
    let taken = tree.pointer(at(200.0, 110.0, PointerKind::Move), &mut |_, _| false);
    assert!(taken && tree.focus == Some(blocks[4]));
    assert_eq!(tree.on_screen(blocks[4]).top, 100.0, "without a paint too");
    let below = at(200.0, 250.0, PointerKind::Move);
    assert!(!tree.pointer(below, &mut |_, _| false), "past the viewport");
}

#[test]
fn a_painter_is_handed_its_number() {
    let mut tree = Tree::default();
    let seen = Seen::default();
    let node = tree.create(Kind::Paint(Some(Painted::new(seen.clone()))));
    tree.append(tree.root(), node);
    let number = || seen.0.get().unwrap().number;
    frame(&mut tree);
    assert_eq!(number(), None);
    let to = |to| {
        Attr::Send(
            Moves::Number,
            Some(To(to, crate::anim::springs::FOCUS.kc())),
        )
    };
    tree.set(node, to(1.0));
    frame(&mut tree);
    assert_eq!(number(), Some(1.0));
    tree.set(node, to(2.0));
    frame(&mut tree);
    assert!((1.0..1.5).contains(&number().unwrap()), "on its way");
}

/// Rows and cards arrive outward from the focused node; what has no place in the order, or comes
/// once all have arrived, stands at once.
#[test]
fn a_node_with_a_place_arrives() {
    let (mut tree, scroll, blocks) = list(6);
    let seen: Vec<_> = blocks.iter().map(|_| Seen::default()).collect();
    for (i, b) in blocks.iter().enumerate() {
        tree.set(*b, Attr::Painter(Some(Painted::new(seen[i].clone()))));
        let enter = if i < 3 { Enter::Row(i) } else { Enter::Card(i) };
        tree.set(*b, Attr::Enter((i != 2).then_some(enter)));
    }
    tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    let row = |i: usize| seen[i].0.get().unwrap().arrived;
    for _ in 0..8 {
        frame(&mut tree);
    }
    assert!(row(0).travel < row(1).travel && row(1).travel < 1.0);
    assert_eq!(row(2), EntranceAt::SETTLED, "it has no place");
    assert_eq!(
        tree.node(blocks[1]).moved,
        motion::Moved {
            arrived: Some(row(1)),
            ..motion::Moved::STILL
        }
    );
    let card = |t: &Tree, i: usize| t.node(blocks[i]).moved;
    let (near, far) = (card(&tree, 3), card(&tree, 5));
    assert_eq!(row(3), EntranceAt::SETTLED, "the tree draws it coming");
    assert!(near.scale.0 > far.scale.0 && far.scale.0 < 1.0 && far.by.1 > 0.0);
    assert!(near.opacity > far.opacity && far.opacity < 1.0);
    assert_eq!(tree.done, tree::Work::default());
    for _ in 0..60 {
        frame(&mut tree);
    }
    assert!(tree.entrance[0].is_none());
    assert_eq!(card(&tree, 5), motion::Moved::STILL);

    let [row, late] = [Enter::Row(6), Enter::Card(7)].map(|enter| {
        let late = block(&mut tree, 50.0);
        tree.set(late, Attr::Enter(Some(enter)));
        tree.append(scroll, late);
        late
    });
    frame(&mut tree);
    let now = |tree: &Tree| tree.node(late).moved;
    assert_eq!(tree.node(row).moved, motion::Moved::STILL);
    assert_eq!(now(&tree).opacity, 0.0, "a card arrives on its own");
    frame(&mut tree);
    let was = now(&tree);
    assert!(was.opacity > 0.0 && was.scale.0 < 1.0);
    // One comes in ahead of it.
    tree.set(late, Attr::Enter(Some(Enter::Card(8))));
    frame(&mut tree);
    assert!(now(&tree).opacity > was.opacity);
    for _ in 0..60 {
        frame(&mut tree);
    }
    assert_eq!(now(&tree), motion::Moved::STILL);
}

#[test]
fn a_node_under_reduce_motion_only_fades_in() {
    let (mut tree, _, blocks) = list(2);
    tree.set(blocks[1], Attr::Enter(Some(Enter::Card(1))));
    frame_reduced(&mut tree);
    frame_reduced(&mut tree);
    let moved = tree.node(blocks[1]).moved;
    assert_eq!((moved.by, moved.scale), ((0.0, 0.0), (1.0, 1.0)));
    assert!(moved.opacity > 0.0 && moved.opacity < 1.0);
}

/// Two columns side by side in a row that recoils sideways as one. The second also recoils
/// downwards, each target for itself.
#[test]
fn a_refused_move_recoils_in_its_container() {
    let mut tree = Tree::default();
    let row = tree.create(Kind::Row);
    tree.set(row, Attr::Recoil(Some(Recoil::Whole(Axis::Horizontal))));
    tree.append(tree.root(), row);
    let mut seen = Vec::new();
    let columns = [(); 2].map(|()| {
        let column = tree.create(Kind::Column);
        tree.set(column, Attr::Width(Some(100.0)));
        for _ in 0..2 {
            let look = Seen::default();
            let node = tree.create(Kind::Paint(Some(Painted::new(look.clone()))));
            tree.set(node, Attr::Focusable(Some(0.0)));
            tree.append(column, node);
            seen.push(look);
        }
        tree.append(row, column);
        column
    });
    tree.set(columns[1], Attr::Recoil(Some(Recoil::Each(Axis::Vertical))));
    frame(&mut tree);
    let recoil = |i: usize| seen[i].0.get().unwrap().recoil;
    let go = |t: &mut Tree, dir| {
        let pulse = t.menu(MenuEvent::Move(dir), &mut |_, _| false);
        frame(t);
        matches!(pulse, Some(MenuPulse::Move))
    };
    assert!(!go(&mut tree, MenuDir::Up));
    assert_eq!(tree.bump.pos, 0.0, "nothing around it recoils that way");

    assert!(!go(&mut tree, MenuDir::Left));
    let left = |t: &Tree, i: usize| t.target_rect(i).unwrap().left;
    assert!(left(&tree, 0) > 0.0, "pushed back to the right");
    assert_eq!(left(&tree, 2) - left(&tree, 0), 100.0, "the row as one");
    assert_eq!(recoil(0), 0.0);

    assert!(go(&mut tree, MenuDir::Right) && go(&mut tree, MenuDir::Down));
    assert!(!go(&mut tree, MenuDir::Down));
    assert!(
        recoil(3) < recoil(2) && recoil(2) < 0.0,
        "the focused one most"
    );
    assert_eq!((recoil(0), recoil(1)), (0.0, 0.0), "in its container only");
    assert_eq!(left(&tree, 0), 0.0, "one container recoils at a time");
    assert_eq!(tree.done, tree::Work::default());
    for _ in 0..120 {
        frame(&mut tree);
    }
    assert_eq!((recoil(3), tree.bump.vel), (0.0, 0.0));

    tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    frame_reduced(&mut tree);
    assert_eq!(recoil(3), 0.0, "Reduce Motion keeps it still");
}

/// `count` cards 100 wide and 20 apart in a sideways scroll that keeps `follow`, over a row of
/// four verbs 60 wide that keeps the focused one in the middle. Every target has its number as
/// its name.
fn page(count: usize, follow: Follow) -> (Tree, [NodeId; 2], Vec<NodeId>) {
    let mut tree = Tree::default();
    let mut all = Vec::new();
    let rows = [(count, 100.0, Some(follow)), (4, 160.0, None)].map(|(n, width, follow)| {
        let row = tree.create(Kind::Scroll(Default::default()));
        tree.set(row, Attr::Sideways(true));
        tree.set(row, Attr::Edge(true));
        tree.set(row, Attr::Gap(Some(20.0)));
        tree.set(row, Attr::Follow(follow));
        tree.set(row, Attr::Recoil(Some(Recoil::Whole(Axis::Horizontal))));
        tree.append(tree.root(), row);
        for _ in 0..n {
            let card = block(&mut tree, 50.0);
            tree.set(card, Attr::Width(Some(width)));
            tree.name(card, all.len());
            tree.append(row, card);
            all.push(card);
        }
        row
    });
    (tree, rows, all)
}

/// Beside a list stands the label of what it shows, lower than the last of its few rows. Down from there
/// stays out of the label, which is a step aside. What stands under the list is still a step down.
#[test]
fn a_step_down_a_list_does_not_go_to_what_stands_beside_it() {
    use MenuDir::{Down, Left};
    let mut tree = Tree::default();
    let target = |tree: &mut Tree, name: &str, high: f32, into: NodeId| {
        let node = block(tree, high);
        tree.set(node, Attr::Width(Some(100.0)));
        tree.set(node, Attr::Id(Some(name.into())));
        tree.append(into, node);
    };
    let beside = tree.create(Kind::Row);
    tree.append(tree.root(), beside);
    let labels = tree.create(Kind::Column);
    tree.append(beside, labels);
    let above = tree.create(Kind::Column);
    tree.set(above, Attr::Height(Some(120.0)));
    tree.append(labels, above);
    target(&mut tree, "label", 30.0, labels);
    let list = tree.create(Kind::Scroll(Default::default()));
    tree.set(list, Attr::Height(Some(200.0)));
    tree.append(beside, list);
    target(&mut tree, "first", 40.0, list);
    target(&mut tree, "last", 40.0, list);
    let go = |tree: &mut Tree, from: &str, dir| {
        assert!(tree.focus_on(from, &mut |_, _| false));
        frame(tree);
        tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
        let on = tree.focus.unwrap();
        tree.node(on).id.clone().unwrap()
    };
    frame(&mut tree);
    assert_eq!(go(&mut tree, "last", Down), "last");
    assert_eq!(go(&mut tree, "last", Left), "label");
    let under = tree.create(Kind::Row);
    tree.append(tree.root(), under);
    target(&mut tree, "aside", 30.0, under);
    target(&mut tree, "under", 30.0, under);
    frame(&mut tree);
    assert_eq!(go(&mut tree, "last", Down), "under");
}

/// A row of pills that scrolls, between a field and a button, over cards. A step from its last pill goes
/// on to the button and one from its first to the field, also while it still scrolls. The cards that lie
/// under its line are not beside it, and a row with nothing beside it refuses the step.
#[test]
fn a_step_past_the_end_of_a_row_goes_to_what_stands_beside_it() {
    use MenuDir::{Down, Left, Right};
    let mut tree = Tree::default();
    let target = |tree: &mut Tree, name: &str, into: NodeId| {
        let node = block(tree, 30.0);
        tree.set(node, Attr::Width(Some(90.0)));
        tree.set(node, Attr::Id(Some(name.into())));
        tree.append(into, node);
    };
    let pills = |tree: &mut Tree, into: NodeId, name: &str| {
        let row = tree.create(Kind::Scroll(Default::default()));
        tree.set(row, Attr::Sideways(true));
        tree.set(row, Attr::Grow(true));
        tree.set(row, Attr::Least(Some(0.0)));
        tree.append(into, row);
        (0..6).for_each(|i| target(tree, &format!("{name}{i}"), row));
    };
    let line = tree.create(Kind::Row);
    tree.set(line, Attr::Fill(true));
    tree.append(tree.root(), line);
    target(&mut tree, "field", line);
    pills(&mut tree, line, "pill");
    target(&mut tree, "button", line);
    let cards = tree.create(Kind::Column);
    tree.append(tree.root(), cards);
    pills(&mut tree, cards, "card");
    frame(&mut tree);
    let mut go = |from: &str, dir, frames: usize| {
        assert!(tree.focus_on(from, &mut |_, _| false));
        (0..frames).for_each(|_| frame(&mut tree));
        tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
        let on = tree.focus.unwrap();
        tree.node(on).id.clone().unwrap()
    };
    for frames in [0, 1, 90] {
        assert_eq!(go("pill5", Right, frames), "button");
        assert_eq!(go("pill0", Left, frames), "field");
        assert_eq!(go("pill2", Right, frames), "pill3");
        assert_eq!(go("card5", Right, frames), "card5");
        assert_eq!(go("card0", Left, frames), "card0");
    }
    assert!(go("pill0", Down, 90).starts_with("card"));
}

/// A row of two pills that scrolls, as wide as its screen, between a button at the right and a card under
/// that. A step up from the card and one down from the button both stop at the row, though no pill stands
/// over the card, and the next one goes on.
#[test]
fn a_step_up_or_down_does_not_pass_over_a_row() {
    use MenuDir::{Down, Up};
    let mut tree = Tree::default();
    let target = |tree: &mut Tree, name: &str, into: NodeId| {
        let node = block(tree, 30.0);
        tree.set(node, Attr::Width(Some(60.0)));
        tree.set(node, Attr::Id(Some(name.into())));
        tree.append(into, node);
    };
    let line = |tree: &mut Tree, kind| {
        let row = tree.create(kind);
        tree.set(row, Attr::Fill(true));
        tree.append(tree.root(), row);
        row
    };
    let at_right = |tree: &mut Tree, name: &str| {
        let row = line(tree, Kind::Row);
        let space = tree.create(Kind::Column);
        tree.set(space, Attr::Grow(true));
        tree.append(row, space);
        target(tree, name, row);
    };
    at_right(&mut tree, "button");
    let pills = line(&mut tree, Kind::Scroll(Default::default()));
    tree.set(pills, Attr::Sideways(true));
    target(&mut tree, "first", pills);
    target(&mut tree, "last", pills);
    at_right(&mut tree, "card");
    frame(&mut tree);
    assert!(tree.focus_on("card", &mut |_, _| false));
    for (dir, to) in [(Up, "last"), (Up, "button"), (Down, "last"), (Down, "card")] {
        frame(&mut tree);
        tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
        let on = tree.focus.unwrap();
        assert_eq!(tree.node(on).id.as_deref(), Some(to), "{dir:?}");
    }
}

fn rest_after(tree: &mut Tree, dirs: &[MenuDir]) {
    for dir in dirs {
        tree.menu(MenuEvent::Move(*dir), &mut |_, _| false);
    }
    for _ in 0..90 {
        frame(tree);
    }
}

fn lefts(tree: &Tree, of: std::ops::Range<usize>) -> Vec<f32> {
    of.map(|i| tree.target_rect(i).unwrap().left).collect()
}

#[test]
fn a_carousel_keeps_the_focused_card_at_its_start_until_its_end_shows() {
    use MenuDir::{Left, Right};
    let (mut tree, [row, _], cards) = page(8, Follow::Start);
    rest_after(&mut tree, &[]);
    let edge = Frame::default().edge(1.0) as f32;
    assert_eq!(lefts(&tree, 0..2), [edge, edge + 120.0]);
    assert_eq!(tree.node(row).rect.height(), 50.0, "as high as its cards");
    let view = tree.places.rect(tree::id(row)).unwrap();
    assert_eq!(
        (view.left, view.right),
        (-40.0, 440.0),
        "a push shows past the side"
    );
    rest_after(&mut tree, &[Right, Right]);
    assert_eq!(tree.focus, Some(cards[2]));
    assert_eq!(lefts(&tree, 2..3), [edge]);
    rest_after(&mut tree, &[Right; 5]);
    assert_eq!(tree.focus, Some(cards[7]));
    let last = tree.target_rect(7).unwrap();
    assert_eq!(last.right, 400.0 - edge, "the end keeps the margin too");

    tree.menu(MenuEvent::Move(Right), &mut |_, _| false);
    frame(&mut tree);
    assert!(
        tree.target_rect(7).unwrap().right < last.right,
        "it recoils"
    );
    rest_after(&mut tree, &[Left; 7]);
    assert_eq!(lefts(&tree, 0..1), [edge]);
    assert_eq!(tree.done, tree::Work::default());
}

/// Two rows that change places pass each other. One that does not glide is at its new place at
/// once, and so are both under Reduce Motion.
#[test]
fn a_row_glides_to_another_place() {
    for (glides, reduced) in [(true, false), (false, false), (true, true)] {
        let (mut tree, _, rows) = list(3);
        rows.iter().for_each(|r| tree.set(*r, Attr::Glides(glides)));
        let draw = if reduced { frame_reduced } else { frame };
        rest_after(&mut tree, &[]);
        let top = |tree: &Tree, i: usize| tree.on_screen(rows[i]).top;
        let was = [0, 1, 2].map(|i| top(&tree, i));
        tree.insert(rows[0], rows[1], false);
        draw(&mut tree);
        let gone = [0, 1].map(|i| (top(&tree, i) - was[i]).abs());
        match glides && !reduced {
            true => assert!(gone.iter().all(|by| (0.1..20.0).contains(by)), "{gone:?}"),
            false => assert_eq!(gone, [50.0; 2]),
        }
        assert_eq!(top(&tree, 2), was[2]);
        for _ in 0..90 {
            draw(&mut tree);
        }
        assert_eq!([1, 0, 2].map(|i| top(&tree, i)), was);
    }
}

/// The cards glide on the spring the carousel's cursor chases on, under Reduce Motion too.
#[test]
fn a_carousel_glides_on_the_cursors_spring() {
    use crate::anim::{Spring, SPRING_C, SPRING_K};
    let (mut tree, [row, _], cards) = page(8, Follow::Start);
    frame(&mut tree);
    tree.menu(MenuEvent::Move(MenuDir::Right), &mut |_, _| false);
    let mut chase = Spring::rest(0.0);
    let offset = |t: &mut Tree| t.scrolled(row).unwrap().scroll.offset;
    for _ in 0..6 {
        frame(&mut tree);
        chase.step(120.0, SPRING_K, SPRING_C, f64::from(1.0_f32 / 60.0));
        assert!((offset(&mut tree) - chase.pos as f32).abs() < 0.01);
    }
    rest_after(&mut tree, &[]);
    tree.menu(MenuEvent::Move(MenuDir::Right), &mut |_, _| false);
    frame_reduced(&mut tree);
    frame_reduced(&mut tree);
    let on = offset(&mut tree);
    assert!(on > 120.0 && on < 180.0, "{on}: it glides");

    let grow = |to| Attr::Send(Moves::Scale, Some(To(to, (SPRING_K, SPRING_C))));
    tree.set(cards[2], grow(1.0));
    frame_reduced(&mut tree);
    tree.set(cards[2], grow(2.0));
    frame_reduced(&mut tree);
    let grown = tree.node(cards[2]).moved.scale.0;
    assert!(grown > 1.0 && grown < 1.5, "{grown}: its card with it");
}

/// Reduce Motion takes any other scroll to its place at once.
#[test]
fn a_list_and_a_centred_row_jump_under_reduce_motion() {
    use MenuDir::{Down, Right};
    let (mut tree, scroll, _) = list(20);
    frame(&mut tree);
    for _ in 0..10 {
        tree.menu(MenuEvent::Move(Down), &mut |_, _| false);
    }
    frame_reduced(&mut tree);
    let s = tree.scrolled(scroll).unwrap().scroll;
    assert!(s.offset > 0.0 && !s.following());

    let (mut tree, [_, verbs], _) = page(3, Follow::Start);
    rest_after(&mut tree, &[Down]);
    for _ in 0..2 {
        tree.menu(MenuEvent::Move(Right), &mut |_, _| false);
    }
    frame_reduced(&mut tree);
    let s = tree.scrolled(verbs).unwrap().scroll;
    assert!(s.offset > 0.0 && !s.following());
}

/// The row tells the card it goes by when that card stands: once for each card, wherever focus
/// has gone since, and never the ones it passes.
#[test]
fn a_carousel_tells_its_card_that_it_rests() {
    use MenuDir::{Down, Right};
    let (mut tree, [row, _], cards) = page(12, Follow::Start);
    let kc = crate::anim::springs::FOCUS.kc();
    for card in &cards {
        tree.listen(*card, "rest", true);
    }
    let run = |tree: &mut Tree, frames: usize| {
        let mut heard = Vec::new();
        for _ in 0..frames {
            frame_heard(tree, (400.0, 300.0), 1.0, &mut |name, ev| {
                heard.push((name, ev));
                true
            });
        }
        heard
    };
    let rests = |card| (card, Event::Rest);
    assert_eq!(
        run(&mut tree, 60),
        [rests(0)],
        "the row stands from the start"
    );
    tree.menu(MenuEvent::Move(Right), &mut |_, _| false);
    assert_eq!(run(&mut tree, 5), [], "it glides");
    tree.menu(MenuEvent::Move(Right), &mut |_, _| false);
    tree.menu(MenuEvent::Move(Down), &mut |_, _| false);
    let heard = run(&mut tree, 90);
    assert_eq!(heard, [rests(13), rests(2)], "the verb has less to go");

    // At the row's end nothing scrolls, and the card's own motion counts.
    let last = cards[11];
    tree.set(last, Attr::Send(Moves::Scale, Some(To(1.0, kc))));
    tree.menu(MenuEvent::Move(MenuDir::Up), &mut |_, _| false);
    for _ in 0..8 {
        tree.menu(MenuEvent::Move(Right), &mut |_, _| false);
    }
    run(&mut tree, 90);
    tree.menu(MenuEvent::Move(Right), &mut |_, _| false);
    tree.set(last, Attr::Send(Moves::Scale, Some(To(1.1, kc))));
    assert_eq!(run(&mut tree, 5), [], "it grows");
    assert_eq!(run(&mut tree, 90), [rests(11)]);
    tree.remove(last);
    assert_eq!(run(&mut tree, 90), [rests(10)], "what took its place");
    assert_eq!(tree.current(row), Some(cards[10]));
}

/// A card has come to rest in the frame in which the spring of the cursor would have less than a
/// twentieth of a step to go: where the row scrolls, and where its end holds it and only the card
/// moves.
#[test]
fn a_card_rests_before_the_last_of_its_glide() {
    let kc = (crate::anim::SPRING_K, crate::anim::SPRING_C);
    let mut cursor = crate::anim::Spring::rest(0.0);
    let spring = (1..).find(|_| {
        cursor.step(1.0, kc.0, kc.1, 1.0 / 60.0);
        (cursor.pos - 1.0).abs() < motion::LEFT
    });
    for from in [0, 6] {
        let (mut tree, _, cards) = page(8, Follow::Start);
        tree.set(cards[from + 1], Attr::Send(Moves::Scale, Some(To(1.0, kc))));
        rest_after(&mut tree, &[MenuDir::Right; 6][..from]);
        tree.listen(cards[from + 1], "rest", true);
        tree.menu(MenuEvent::Move(MenuDir::Right), &mut |_, _| false);
        tree.set(
            cards[from + 1],
            Attr::Send(Moves::Scale, Some(To(1.04, kc))),
        );
        let rested = (1..200).find(|_| {
            let mut heard = false;
            frame_heard(&mut tree, (400.0, 300.0), 1.0, &mut |_, ev| {
                heard |= ev == Event::Rest;
                true
            });
            heard
        });
        assert_eq!(rested, spring, "from card {from}");
    }
}

/// A card that comes in before the row's own one moves the row along, also from the row below.
#[test]
fn a_carousel_keeps_its_card_when_one_comes_before_it() {
    let (mut tree, [row, _], cards) = page(12, Follow::Start);
    rest_after(&mut tree, &[MenuDir::Right, MenuDir::Down]);
    let was = tree.scrolled(row).unwrap().scroll.offset;
    let new = block(&mut tree, 80.0);
    tree.set(new, Attr::Width(Some(100.0)));
    tree.insert(cards[0], new, false);
    rest_after(&mut tree, &[]);
    let now = tree.scrolled(row).unwrap().scroll.offset;
    assert_eq!(tree.current(row), Some(cards[1]));
    assert_eq!(now, 2.0 * was);
}

/// What comes and goes in a carousel moves nothing in one frame. The current card does not move at
/// all, and the others glide to their places. A card that is gone leaves its place to the next.
#[test]
fn a_carousel_holds_still_round_its_card() {
    let (mut tree, [row, _], cards) = page(12, Follow::Start);
    let place = |tree: &Tree, i: usize| tree.on_screen(cards[i]).left;
    rest_after(&mut tree, &[MenuDir::Right; 2]);
    let was: Vec<_> = (0..12).map(|i| place(&tree, i)).collect();
    let card = |tree: &mut Tree| {
        let new = block(tree, 50.0);
        tree.set(new, Attr::Width(Some(100.0)));
        new
    };
    let new = [card(&mut tree), card(&mut tree)];
    tree.insert(cards[0], new[0], false);
    tree.insert(cards[3], new[1], false);
    frame(&mut tree);
    for (i, was) in was.iter().enumerate() {
        assert!((place(&tree, i) - was).abs() < 10.0, "card {i}");
    }
    for _ in 0..90 {
        assert_eq!(place(&tree, 2), was[2], "the row's own one");
        frame(&mut tree);
    }
    assert_eq!([place(&tree, 1), place(&tree, 3)], [was[1], was[4]]);
    assert_eq!(tree.scrolled(row).unwrap().scroll.offset, 3.0 * 120.0);

    let own = [place(&tree, 2), place(&tree, 3)];
    let gone = tree.on_screen(cards[2]);
    tree.set(cards[2], Attr::Exit(Some(Absent::FADED)));
    tree.remove(cards[2]);
    frame(&mut tree);
    assert!(tree.node(cards[2]).moved.opacity > 0.5, "it fades out");
    assert_eq!(tree.on_screen(cards[2]), gone, "where it was");
    assert!(tree.painted().contains(&IRect::from_ltrb(
        gone.left as i32 - 2,
        gone.top as i32 - 2,
        gone.right as i32 + 2,
        gone.bottom as i32 + 2
    )));
    assert!((place(&tree, 3) - own[1]).abs() < 10.0);
    rest_after(&mut tree, &[]);
    assert!(tree.leaving.is_empty());
    assert_eq!(
        tree.focus,
        Some(new[1]),
        "the next one after the one that is gone"
    );
    assert_eq!(tree.on_screen(new[1]).left, own[0]);
}

/// Focus that went elsewhere by name leaves nothing for the next one that is gone.
#[test]
fn a_heir_lasts_no_longer_than_the_focus_it_is_for() {
    let (mut tree, _, all) = page(3, Follow::Start);
    let [first, second] = ["first", "second"].map(|id| {
        let below = block(&mut tree, 50.0);
        tree.set(below, Attr::Id(Some(id.into())));
        tree.append(tree.root(), below);
        below
    });
    rest_after(&mut tree, &[MenuDir::Down]);
    assert_eq!(tree.focus, Some(all[3]));
    tree.remove(all[3]);
    assert!(tree.focus_on("first", &mut |_, _| false));
    frame(&mut tree);
    tree.remove(first);
    frame(&mut tree);
    assert_eq!(tree.focus, Some(second), "the nearest, and no verb");
}

/// A press on a card that only aims brings focus to it. It acts on the row's own card, also from
/// the row below.
#[test]
fn a_press_on_a_card_that_aims_acts_once_it_is_current() {
    let (mut tree, _, cards) = page(3, Follow::Start);
    for card in &cards {
        tree.set(*card, Attr::Aims(true));
    }
    frame(&mut tree);
    let press = |tree: &mut Tree, card: usize| {
        let on = tree.target_rect(card).unwrap().center();
        let mut acted = false;
        let p = at(f64::from(on.x), f64::from(on.y), PointerKind::Press);
        assert!(tree.pointer(p, &mut |_, ev| {
            acted |= ev == Event::Activate;
            true
        }));
        assert_eq!(tree.focus, Some(cards[card]));
        acted
    };
    assert!(!press(&mut tree, 1));
    assert!(press(&mut tree, 1));
    tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    assert!(press(&mut tree, 1), "the row still goes by it");
}

/// Seven rows of eight cards, each row in a sideways scroll, in a list that shows two of them.
/// Focus goes down to a row and along it: the list brings the row, and the row brings the card.
#[test]
fn each_scroll_around_the_focused_node_follows_it() {
    let (mut tree, list, _) = list(0);
    let rows = [0; 7].map(|_| {
        let row = tree.create(Kind::Scroll(Default::default()));
        tree.set(row, Attr::Sideways(true));
        tree.append(list, row);
        let cards = [0; 8].map(|_| {
            let card = block(&mut tree, 120.0);
            tree.set(card, Attr::Width(Some(100.0)));
            tree.append(row, card);
            card
        });
        (row, cards)
    });
    let (down, right) = (MenuDir::Down, MenuDir::Right);
    let offset = |tree: &mut Tree, n| tree.scrolled(n).unwrap().scroll.offset;
    rest_after(&mut tree, &[down, down, down]);
    assert_eq!(tree.focus, Some(rows[3].1[0]));
    let stood = offset(&mut tree, list);
    // Rows 3 and 4 share the view: a third one does not fit.
    assert_eq!(stood, 3.0 * 120.0 - 30.0);

    rest_after(&mut tree, &[right, right, right, right]);
    assert_eq!(tree.focus, Some(rows[3].1[4]));
    let middle = 4.0 * 100.0 + 50.0 - 200.0;
    assert_eq!(offset(&mut tree, rows[3].0), middle);
    assert_eq!(offset(&mut tree, list), stood, "it is the same row");

    drag(&mut tree, 100.0);
    frame(&mut tree);
    assert_eq!(offset(&mut tree, list), stood - 100.0, "a finger's");
    rest_after(&mut tree, &[down]);
    assert_eq!(offset(&mut tree, list), stood + 120.0);
    assert_eq!(offset(&mut tree, rows[3].0), 0.0, "without focus");
    for _ in 0..60 {
        frame(&mut tree);
        assert_eq!(tree.done, tree::Work::default());
    }
}

/// The focused row goes, and a direction toward where it was comes before the next frame. Its
/// owner may take focus to another row between the two.
#[test]
fn a_step_never_goes_to_a_node_that_is_gone() {
    for owned in [false, true] {
        for (dir, to) in [(MenuDir::Up, 0), (MenuDir::Down, 3)] {
            let (mut tree, _, blocks) = list(4);
            tree.set(blocks[2], Attr::Id(Some("two".into())));
            frame(&mut tree);
            tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
            frame(&mut tree);
            tree.remove(blocks[1]);
            assert!(!owned || tree.focus_on("two", &mut |_, _| false));
            tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
            assert_eq!(tree.focus, Some(blocks[to]), "{dir:?} {owned}");
        }
    }
}

/// A pointer that comes before the next frame meets what stands under it, and no node that went.
#[test]
fn a_pointer_never_meets_a_node_that_is_gone() {
    let (mut tree, _, blocks) = list(3);
    for b in &blocks {
        tree.listen(*b, "pointer", true);
    }
    frame(&mut tree);
    tree.remove(blocks[0]);
    let mut met = Vec::new();
    for y in [25.0, 75.0, 125.0] {
        let press = at(50.0, y, PointerKind::Press);
        tree.pointer(press, &mut |name, ev| {
            met.extend(matches!(ev, Event::Pointer(_)).then_some(name));
            false
        });
    }
    assert_eq!(met, [1, 2]);
}

/// A short list in a long one. The finger drags the long one from anywhere until the short one has
/// something to scroll.
#[test]
fn a_drag_goes_to_the_next_scroll_that_has_somewhere_to_go() {
    let (mut tree, long, _) = list(0);
    let short = tree.create(Kind::Scroll(Default::default()));
    tree.set(short, Attr::Height(Some(250.0)));
    tree.append(long, short);
    for (n, scroll) in [(2, short), (8, long)] {
        for _ in 0..n {
            let row = block(&mut tree, 50.0);
            tree.append(scroll, row);
        }
    }
    frame(&mut tree);
    let offset = |tree: &mut Tree, n| tree.scrolled(n).unwrap().scroll.offset;
    drag(&mut tree, -40.0);
    assert_eq!(
        (offset(&mut tree, short), offset(&mut tree, long)),
        (0.0, 40.0)
    );
    for _ in 0..6 {
        let row = block(&mut tree, 50.0);
        tree.append(short, row);
    }
    frame(&mut tree);
    let stood = offset(&mut tree, long);
    drag(&mut tree, -40.0);
    assert_eq!(
        (offset(&mut tree, short), offset(&mut tree, long)),
        (40.0, stood)
    );
}

#[test]
fn a_centred_row_goes_back_to_its_start_without_focus() {
    use MenuDir::{Down, Right, Up};
    let (mut tree, [_, verbs], all) = page(3, Follow::Start);
    rest_after(&mut tree, &[Right, Down]);
    let offset = |t: &mut Tree| t.scrolled(verbs).unwrap().scroll.offset;
    assert_eq!(
        offset(&mut tree),
        0.0,
        "the first verb is as far as its end lets it"
    );
    rest_after(&mut tree, &[Right]);
    let on = tree.places.rect(tree::id(tree.focus.unwrap())).unwrap();
    assert_eq!(on.center_x(), 200.0);
    rest_after(&mut tree, &[Up]);
    assert_eq!(tree.focus, Some(all[1]), "the card focus left from");
    assert_eq!(offset(&mut tree), 0.0);
}

/// A grid of `rows` rows of two cells that is centred on focus, and a button under it. A cell is a
/// target 40 high over a caption 20 high. The cells are called by their number, and the other one
/// `button`.
fn grid(rows: usize) -> (Tree, NodeId, Vec<NodeId>) {
    let mut tree = Tree::default();
    let scroll = tree.create(Kind::Scroll(Default::default()));
    tree.set(scroll, Attr::Grow(true));
    tree.set(scroll, Attr::Follow(Some(Follow::Centre)));
    tree.append(tree.root(), scroll);
    let mut cells = Vec::new();
    for _ in 0..rows {
        let row = tree.create(Kind::Row);
        tree.append(scroll, row);
        for _ in 0..2 {
            let cell = tree.create(Kind::Column);
            let on = block(&mut tree, 40.0);
            let caption = block(&mut tree, 20.0);
            tree.set(caption, Attr::Focusable(None));
            tree.set(on, Attr::Width(Some(100.0)));
            tree.set(on, Attr::Id(Some(cells.len().to_string())));
            tree.append(row, cell);
            tree.append(cell, on);
            tree.append(cell, caption);
            cells.push(on);
        }
    }
    let button = block(&mut tree, 60.0);
    tree.set(button, Attr::Id(Some("button".into())));
    tree.append(tree.root(), button);
    (tree, scroll, cells)
}

/// A grid that is centred on focus has the whole row there, with what stands under its targets.
#[test]
fn a_centred_grid_shows_the_caption_of_its_row() {
    let (mut tree, scroll, cells) = grid(9);
    assert!(tree.focus_on("8", &mut |_, _| false));
    rest_after(&mut tree, &[]);
    let on = tree.places.rect(tree::id(cells[8])).unwrap();
    let view = tree.places.rect(tree::id(scroll)).unwrap();
    assert_eq!((on.top + on.bottom + 20.0) / 2.0, view.center_y());
}

/// A centred grid rests on its end while focus is under it.
#[test]
fn a_centred_grid_stands_whole_beside_focus_under_it() {
    let (mut tree, scroll, _) = grid(9);
    let rest = |t: &mut Tree, on| {
        assert!(t.focus_on(on, &mut |_, _| false));
        rest_after(t, &[]);
        let s = &t.scrolled(scroll).unwrap().scroll;
        (s.offset, s.max)
    };
    assert_eq!(rest(&mut tree, "0").0, 0.0);
    let (end, max) = rest(&mut tree, "button");
    assert!(max > 0.0 && end == max, "{end} of {max}");
}

/// A centred grid stays where it is while focus is over it.
#[test]
fn a_centred_grid_stays_put_under_what_has_focus() {
    let (mut tree, scroll, _) = grid(9);
    let over = block(&mut tree, 40.0);
    tree.set(over, Attr::Id(Some("over".into())));
    tree.insert(scroll, over, false);
    let mut rest = |on| {
        assert!(tree.focus_on(on, &mut |_, _| false));
        rest_after(&mut tree, &[]);
        tree.scrolled(scroll).unwrap().scroll.offset
    };
    assert_eq!(rest("over"), 0.0);
    let there = rest("8");
    assert!(there > 0.0);
    assert_eq!(rest("over"), there);
}

/// A centred grid stays where a finger left it, until a tap gives focus another place in it.
#[test]
fn a_tap_after_a_drag_centres_what_it_is_on() {
    let (mut tree, scroll, cells) = grid(9);
    let offset = |t: &mut Tree| t.scrolled(scroll).unwrap().scroll.offset;
    rest_after(&mut tree, &[]);
    drag(&mut tree, -170.0);
    rest_after(&mut tree, &[]);
    assert_eq!(offset(&mut tree), 170.0);
    let on = tree.on_screen(cells[6]).center();
    let tap = at(on.x.into(), on.y.into(), PointerKind::Press);
    assert!(tree.pointer(tap, &mut |_, _| false));
    assert_eq!(tree.focus, Some(cells[6]));
    rest_after(&mut tree, &[]);
    let tapped = offset(&mut tree);
    assert!(tapped < 170.0, "{tapped}");
    rest_after(&mut tree, &[MenuDir::Right]);
    assert_eq!(offset(&mut tree), tapped);
}

/// A group that is called something goes back to the child it left by name, also once both have gone
/// and come back.
#[test]
fn a_group_remembers_what_it_left_by_name() {
    let mut tree = Tree::default();
    let over = block(&mut tree, 40.0);
    tree.append(tree.root(), over);
    let cells = |tree: &mut Tree| {
        let row = tree.create(Kind::Row);
        tree.set(row, Attr::Group(Some(Group::Row)));
        tree.set(row, Attr::Id(Some("cells".into())));
        tree.append(tree.root(), row);
        for i in 0..3 {
            let cell = block(tree, 40.0);
            tree.set(cell, Attr::Width(Some(100.0)));
            tree.set(cell, Attr::Id(Some(i.to_string())));
            tree.append(row, cell);
        }
        row
    };
    let row = cells(&mut tree);
    assert!(tree.focus_on("0", &mut |_, _| false));
    rest_after(&mut tree, &[]);
    rest_after(&mut tree, &[MenuDir::Up]);
    assert_eq!(tree.focus, Some(over));
    tree.remove(row);
    rest_after(&mut tree, &[]);
    cells(&mut tree);
    rest_after(&mut tree, &[]);
    rest_after(&mut tree, &[MenuDir::Down]);
    assert_eq!(tree.focused().unwrap().0, "0");
}

/// A list whose edges are told to be less deep hides less of the row at its foot.
#[test]
fn a_list_can_have_shallow_edges() {
    let ink = |deep: Option<f32>| {
        let (mut tree, scroll, _) = list(9);
        tree.set(scroll, Attr::Soft(deep));
        let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
        let (ui, rect) = (Frame::default(), Rect::from_wh(400.0, 300.0));
        let canvas = surface.canvas();
        FONTS.with(|f| tree.frame(canvas, &ui, f, rect, 1.0, 1.0 / 60.0, &mut |_, _| false));
        let alpha = |y| surface.peek_pixels().unwrap().get_color((200, y)).a();
        [280, 298].map(alpha)
    };
    let (every, shallow) = (ink(None), ink(Some(8.0)));
    assert!(every[0] < shallow[0], "in the edge: {every:?} {shallow:?}");
    assert!(shallow[1] < shallow[0], "over it: {shallow:?}");
}

/// An edge of its own depth only fades: the air between two rows stays clear there, which the blur of
/// every list's edge fills.
#[test]
fn an_edge_of_its_own_depth_does_not_blur() {
    let ink = |deep: Option<f32>| {
        let (mut tree, scroll, _) = list(9);
        tree.set(scroll, Attr::Gap(Some(10.0)));
        tree.set(scroll, Attr::Soft(deep));
        let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
        let (ui, rect) = (Frame::default(), Rect::from_wh(400.0, 300.0));
        let canvas = surface.canvas();
        FONTS.with(|f| tree.frame(canvas, &ui, f, rect, 1.0, 1.0 / 60.0, &mut |_, _| false));
        // The fifth row ends at 290.
        surface.peek_pixels().unwrap().get_color((200, 291)).a()
    };
    assert!(ink(None) > 0);
    assert_eq!(ink(Some(40.0)), 0);
}

#[test]
fn a_wheel_and_a_finger_run_along_a_sideways_scroll() {
    let (mut tree, [row, _], cards) = page(12, Follow::Start);
    frame(&mut tree);
    let wheel = at(100.0, 200.0, PointerKind::Scroll { up: false });
    tree.pointer(wheel, &mut |_, _| false);
    assert_eq!(tree.focus, Some(cards[1]));
    let (x, y) = (200.0, 25.0);
    for kind in [
        PointerKind::PanStart { horizontal: true },
        PointerKind::Pan {
            dx: -300.0,
            dy: 9.0,
        },
    ] {
        assert!(tree.pan(at(x, y, kind), &mut |_, _| false), "{kind:?}");
    }
    rest_after(&mut tree, &[]);
    let offset = |tree: &mut Tree| tree.scrolled(row).unwrap().scroll.offset;
    assert_eq!(offset(&mut tree), 300.0, "where the finger holds it");
    tree.pan(
        at(x, y, PointerKind::Fling { vx: 0.0, vy: 0.0 }),
        &mut |_, _| false,
    );
    rest_after(&mut tree, &[]);
    rest_after(&mut tree, &[MenuDir::Right]);
    assert_eq!(offset(&mut tree), 360.0);
}

/// A wheel goes along a list and never out of it, though a step does. Over a list that focus has left
/// for a row over it, it goes on from the one that had it, and focus is back in the list.
#[test]
fn a_wheel_stays_in_the_list() {
    let (mut tree, scroll, blocks) = list(8);
    let row = tree.create(Kind::Scroll(Default::default()));
    tree.set(row, Attr::Sideways(true));
    let tab = block(&mut tree, 40.0);
    tree.append(row, tab);
    tree.insert(scroll, row, false);
    tree.set(blocks[0], Attr::Autofocus(true));
    let wheel = |tree: &mut Tree, y: f64, up: bool| {
        frame(tree);
        let turn = at(200.0, y, PointerKind::Scroll { up });
        assert!(tree.pointer(turn, &mut |_, _| false), "{y}");
        tree.focus
    };
    assert_eq!(wheel(&mut tree, 200.0, true), Some(blocks[0]));
    assert!(tree.bump.vel != 0.0, "it recoils there");
    assert_eq!(wheel(&mut tree, 20.0, false), Some(blocks[1]));
    rest_after(&mut tree, &[MenuDir::Up, MenuDir::Up]);
    assert_eq!(tree.focus, Some(tab));
    assert_eq!(
        wheel(&mut tree, 20.0, false),
        Some(tab),
        "not over the list"
    );
    assert_eq!(wheel(&mut tree, 200.0, false), Some(blocks[1]));
}

/// A card of rows that all fit has nothing for a wheel to scroll, which goes on along the page around it
/// into the next card. A card that scrolls keeps the wheel.
#[test]
fn a_wheel_passes_over_a_list_that_fits() {
    let last = |high: Option<f32>| {
        let (mut tree, page, _) = list(0);
        let mut rows = Vec::new();
        for _ in 0..2 {
            let card = tree.create(Kind::Scroll(Default::default()));
            tree.set(card, Attr::Height(high));
            tree.append(page, card);
            for _ in 0..4 {
                let row = block(&mut tree, 50.0);
                tree.append(card, row);
                rows.push(row);
            }
        }
        tree.set(rows[0], Attr::Autofocus(true));
        for _ in 0..rows.len() {
            frame(&mut tree);
            let turn = at(200.0, 60.0, PointerKind::Scroll { up: false });
            tree.pointer(turn, &mut |_, _| false);
        }
        rows.iter().position(|row| tree.focus == Some(*row))
    };
    assert_eq!(last(None), Some(7), "into the next card, to its end");
    assert_eq!(last(Some(100.0)), Some(3), "to the end of its own");
}

/// A carousel that a finger lets go of lands with a card at its start, which has focus from the lift
/// on: the nearest after a drag, and one ahead after a flick. It goes on at the finger's speed,
/// and into its end it runs over that and back.
#[test]
fn a_carousel_let_go_lands_on_a_card() {
    let (mut tree, [row, verbs], cards) = page(12, Follow::Start);
    tree.set(verbs, Attr::Hangs(true));
    rest_after(&mut tree, &[]);
    let offset = |tree: &mut Tree| tree.scrolled(row).unwrap().scroll.offset;
    // From the start of the row, by `dx` with the finger lifted at `vx`. How far the row went in
    // each frame after that.
    let drag = |tree: &mut Tree, y: f64, dx: f64, vx: f64| -> Vec<f32> {
        for kind in [
            PointerKind::PanStart { horizontal: true },
            PointerKind::Pan { dx, dy: 0.0 },
            PointerKind::Fling { vx, vy: 0.0 },
        ] {
            assert!(tree.pan(at(60.0, y, kind), &mut |_, _| false));
        }
        let mut was = offset(tree);
        let mut step = |_| {
            frame(tree);
            offset(tree) - std::mem::replace(&mut was, offset(tree))
        };
        (0..90).map(&mut step).collect()
    };
    drag(&mut tree, 25.0, -200.0, 0.0);
    assert_eq!((tree.focus, offset(&mut tree)), (Some(cards[2]), 240.0));

    let steps = drag(&mut tree, 25.0, -10.0, -900.0);
    assert_eq!((tree.focus, offset(&mut tree)), (Some(cards[3]), 360.0));
    assert!((steps[0] - 900.0 / 60.0).abs() < 2.0, "{steps:?}");

    // On the verbs, which have no way to go of their own: the card stays the same, and so does
    // what has focus.
    tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    let verb = tree.focus;
    drag(&mut tree, 75.0, 30.0, 0.0);
    assert_eq!((tree.focus, offset(&mut tree)), (verb, 360.0));

    let max = tree.scrolled(row).unwrap().scroll.max;
    drag(&mut tree, 25.0, 0.0, -6000.0);
    let over = drag(&mut tree, 25.0, 0.0, -6000.0);
    assert_eq!(offset(&mut tree), max);
    assert!(
        over.iter().any(|s| *s < 0.0),
        "it comes back from past the end"
    );
}

/// A tap on a row that still flies only catches it.
#[test]
fn a_tap_on_a_flying_carousel_acts_on_nothing() {
    let (mut tree, _, cards) = page(12, Follow::Start);
    for card in &cards {
        tree.set(*card, Attr::Aims(true));
    }
    rest_after(&mut tree, &[]);
    for kind in [
        PointerKind::PanStart { horizontal: true },
        PointerKind::Pan { dx: -40.0, dy: 0.0 },
        PointerKind::Fling {
            vx: -900.0,
            vy: 0.0,
        },
    ] {
        tree.pan(at(60.0, 25.0, kind), &mut |_, _| false);
    }
    frame(&mut tree);
    let tap = |tree: &mut Tree| {
        let on = tree.on_screen(tree.focus.unwrap()).center();
        let mut acted = false;
        let p = at(f64::from(on.x), f64::from(on.y), PointerKind::Press);
        tree.pointer(p, &mut |_, ev| {
            acted |= ev == Event::Activate;
            true
        });
        acted
    };
    assert!(!tap(&mut tree));
    rest_after(&mut tree, &[]);
    assert!(tap(&mut tree));
}

/// Three steps between two frames: the way back up leads to the card focus went down from.
#[test]
fn a_quick_step_down_still_remembers_its_card() {
    let (mut tree, _, cards) = page(3, Follow::Start);
    frame(&mut tree);
    for dir in [MenuDir::Right, MenuDir::Down, MenuDir::Up] {
        tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
    }
    assert_eq!(tree.focus, Some(cards[1]));
}

/// The verbs start under the row's card, wherever it stands, and scroll once they reach past the
/// side. The wheel and a jump go along the cards.
#[test]
fn a_row_hangs_from_the_card_it_belongs_to() {
    use MenuDir::{Down, Left, Right};
    let (mut tree, [_, verbs], cards) = page(8, Follow::Start);
    for (attr, value) in [(Attr::Hangs as fn(bool) -> Attr, true), (Attr::Edge, false)] {
        tree.set(verbs, attr(value));
    }
    tree.set(verbs, Attr::Bleed(Some(32.0)));
    rest_after(&mut tree, &[]);
    let edge = Frame::default().edge(1.0) as f32;
    assert_eq!(tree.node(verbs).rect.left, -32.0);
    let under = |tree: &Tree, card: usize| {
        let at = lefts(tree, 0..12);
        assert!((at[8] - at[card]).abs() < 0.001, "in every frame");
        at[card]
    };
    assert_eq!(under(&tree, 0), edge);
    for i in 1..8 {
        tree.menu(MenuEvent::Move(Right), &mut |_, _| false);
        for _ in 0..5 {
            frame(&mut tree);
            under(&tree, i);
        }
    }
    rest_after(&mut tree, &[]);
    tree.menu(MenuEvent::Move(Right), &mut |_, _| false);
    frame(&mut tree);
    assert!(under(&tree, 7) < 300.0 - edge, "it recoils with the row");
    rest_after(&mut tree, &[]);
    assert_eq!(under(&tree, 7), 300.0 - edge, "it stands at the row's end");

    rest_after(&mut tree, &[Down, Right, Right, Right]);
    let last = tree.target_rect(11).unwrap();
    assert_eq!(last.right, 400.0, "the last verb ends at the side");
    rest_after(&mut tree, &[Left]);
    let mid = (400.0 - 32.0) / 2.0;
    assert_eq!(tree.target_rect(10).unwrap().center_x(), mid);

    let wheel = |up| at(200.0, 25.0, PointerKind::Scroll { up });
    tree.pointer(wheel(false), &mut |_, _| false);
    assert_eq!(tree.focus, Some(cards[7]), "at the end back to the card");
    rest_after(&mut tree, &[Down]);
    tree.menu(MenuEvent::JumpBack, &mut |_, _| false);
    assert_eq!(tree.focus, Some(cards[2]));
}

/// A card takes the width it wants, and on a narrow screen the share of the row that lets the
/// next one show.
/// A pinned node counts from its parent's corner, edge or middle. It moves nothing beside it, and
/// what it holds keeps its own width on the side it stands at.
#[test]
fn a_pinned_node_stands_at_its_parents_corner() {
    let mut tree = Tree::default();
    let under = block(&mut tree, 10.0);
    tree.set(under, Attr::Grow(true));
    tree.append(tree.root(), under);
    let (wide, narrow) = (block(&mut tree, 20.0), block(&mut tree, 20.0));
    tree.set(wide, Attr::Width(Some(80.0)));
    tree.set(narrow, Attr::Width(Some(30.0)));
    let column = tree.create(Kind::Column);
    tree.set(column, Attr::Gap(Some(5.0)));
    tree.append(column, wide);
    tree.append(column, narrow);
    tree.append(tree.root(), column);
    // Pinned, where the two blocks start and the top of the first, in a tree of 400 by 300.
    use Align::{End, Middle, Start};
    for ((x, y), lefts, top) in [
        ((Start, Start), [20.0, 20.0], 20.0),
        ((End, Start), [220.0, 320.0], 20.0),
        ((Start, End), [20.0, 20.0], 190.0),
        ((Middle, End), [120.0, 170.0], 190.0),
        ((End, Middle), [220.0, 320.0], 105.0),
    ] {
        tree.set(column, Attr::Pin(Some(Pin { x, y, air: 10.0 })));
        frame_at(&mut tree, (400.0, 300.0), 2.0);
        let (a, b) = (tree.node(wide).rect, tree.node(narrow).rect);
        assert_eq!([a.left, b.left], lefts, "{x:?} {y:?}");
        assert_eq!((a.top, b.top), (top, top + 50.0), "{x:?} {y:?}");
        assert_eq!(tree.node(under).rect, Rect::from_wh(400.0, 300.0));
    }
    tree.set(column, Attr::Pin(None));
    frame_at(&mut tree, (400.0, 300.0), 2.0);
    let rects = [under, wide, narrow].map(|n| tree.node(n).rect);
    assert_eq!(rects.map(|r| r.top), [0.0, 210.0, 260.0], "in the flow");
}

/// A pinned column stands beside the panel in the other corner while each node it holds fits
/// there, a gap clear. Once one doesn't, the whole column starts a gap under the panel.
#[test]
fn a_pinned_column_clears_the_panel_beside_it() {
    let mut tree = Tree::default();
    let pin = |x| {
        let y = Align::Start;
        Attr::Pin(Some(Pin { x, y, air: 10.0 }))
    };
    // 10 to 150 across, 10 to 70 down.
    let panel = block(&mut tree, 60.0);
    tree.set(panel, Attr::Width(Some(140.0)));
    tree.set(panel, pin(Align::Start));
    tree.append(tree.root(), panel);
    let column = tree.create(Kind::Column);
    tree.set(column, Attr::Gap(Some(8.0)));
    tree.set(column, pin(Align::End));
    let blocks = [0; 3].map(|_| {
        let b = block(&mut tree, 30.0);
        tree.append(column, b);
        b
    });
    tree.append(tree.root(), column);
    // Each block's width, and where the first one starts, in a tree of 400 by 300.
    for (widths, clear, top) in [
        ([232.0, 232.0, 232.0], Some(8.0), 10.0),
        ([233.0, 100.0, 100.0], Some(8.0), 78.0),
        ([100.0, 233.0, 100.0], Some(8.0), 78.0),
        // The third starts at 86, a gap clear of the panel's foot.
        ([100.0, 100.0, 380.0], Some(8.0), 10.0),
        ([380.0, 100.0, 100.0], None, 10.0),
    ] {
        tree.set(column, Attr::Clear(clear));
        for (b, w) in blocks.iter().zip(widths) {
            tree.set(*b, Attr::Width(Some(w)));
        }
        frame(&mut tree);
        let rects = blocks.map(|b| tree.node(b).rect);
        assert_eq!(rects.map(|r| r.top), [top, top + 38.0, top + 76.0]);
        assert_eq!(rects.map(|r| r.right), [390.0; 3], "{widths:?}");
    }
}

/// New data in a painter with a width and a height draws without a layout, and it stands where a
/// layout would have it. Without one of the two, or growing, it is measured again.
#[test]
fn a_painter_of_a_set_size_changes_without_a_layout() {
    for (width, height, grow, layouts) in [
        (Some(60.0), Some(30.0), false, 0),
        (Some(60.0), None, false, 1),
        (None, Some(30.0), false, 1),
        (Some(60.0), Some(30.0), true, 1),
    ] {
        let mut tree = Tree::default();
        let (painted, under) = (block(&mut tree, 10.0), block(&mut tree, 20.0));
        tree.set(painted, Attr::Width(width));
        tree.set(painted, Attr::Height(height));
        tree.set(painted, Attr::Grow(grow));
        tree.append(tree.root(), painted);
        tree.append(tree.root(), under);
        frame(&mut tree);
        tree.set(painted, Attr::Painter(Some(Painted::new(Block(50.0)))));
        frame(&mut tree);
        let what = format!("{width:?} {height:?} {grow}");
        assert_eq!((tree.done.edits, tree.done.layouts), (1, layouts), "{what}");
        let stood = [painted, under].map(|n| tree.node(n).rect);
        frame_at(&mut tree, (500.0, 300.0), 1.0);
        frame(&mut tree);
        assert_eq!([painted, under].map(|n| tree.node(n).rect), stood, "{what}");
    }
}

/// Wraps to as many lines of 10 as `words` of 40 take.
#[derive(PartialEq)]
struct Wraps {
    words: usize,
    said: &'static str,
}

impl Painter for Wraps {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        let whole = self.words as f32 * 40.0;
        let wide = width.map_or(whole, |w| w.min(whole));
        (wide, 10.0 * (whole / wide).ceil())
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, _: &Look) {
        assert!(!self.said.is_empty());
    }
}

/// New data in a painter or a text that comes out as large as the old draws without a layout. It
/// still lays out when any width the tree has been would give it another size.
#[test]
fn content_that_measures_the_same_changes_without_a_layout() {
    let wraps = |words, said| Attr::Painter(Some(Painted::new(Wraps { words, said })));
    let build = |words, said| {
        let mut tree = Tree::default();
        let (painted, under) = (tree.create(Kind::Paint(None)), block(&mut tree, 20.0));
        tree.set(painted, wraps(words, said));
        tree.append(tree.root(), painted);
        tree.append(tree.root(), under);
        (tree, painted, under)
    };
    let (mut tree, painted, under) = build(5, "one");
    let top = |tree: &Tree, n| tree.node(n).rect.top;
    frame_at(&mut tree, (100.0, 300.0), 1.0);
    assert_eq!((tree.done.layouts, top(&tree, under)), (1, 20.0));
    tree.set(painted, wraps(5, "two"));
    frame_at(&mut tree, (100.0, 300.0), 1.0);
    assert_eq!((tree.done.edits, tree.done.layouts), (1, 0));

    // Four words take the same two lines at this width, but not at the next one.
    tree.set(painted, wraps(4, "three"));
    for width in [100.0, 180.0, 100.0] {
        frame_at(&mut tree, (width, 300.0), 1.0);
        let (mut new, _, below) = build(4, "three");
        frame_at(&mut new, (width, 300.0), 1.0);
        assert_eq!(top(&tree, under), top(&new, below), "{width}");
    }
    tree.set(painted, wraps(5, "four"));
    frame_at(&mut tree, (100.0, 300.0), 1.0);
    frame_at(&mut tree, (180.0, 300.0), 1.0);
    assert_eq!(top(&tree, under), 20.0, "as it stood at this width before");

    let text = tree.create(Kind::Text(Type::BODY, Tone::TEXT));
    let words = tree.create(Kind::Str("Ready".into(), Type::BODY, Tone::TEXT));
    tree.append(text, words);
    tree.append(tree.root(), text);
    frame(&mut tree);
    tree.set_text(words, "Ready");
    tree.set(text, Attr::Tone(Tone::THIRD));
    frame(&mut tree);
    assert_eq!((tree.done.edits, tree.done.layouts), (2, 0));
    tree.set_text(words, "Not ready");
    frame(&mut tree);
    assert_eq!((tree.done.edits, tree.done.layouts), (1, 1));
}

/// Content that changed goes with its node.
#[test]
fn a_changed_node_can_go_before_the_next_frame() {
    let (mut tree, _, blocks) = list(2);
    frame(&mut tree);
    tree.set(blocks[0], Attr::Painter(Some(Painted::new(Block(70.0)))));
    tree.remove(blocks[0]);
    frame(&mut tree);
    assert_eq!(tree.node(blocks[1]).rect.top, 0.0);
}

#[test]
fn a_card_keeps_to_its_share_of_the_row() {
    let (mut tree, _, cards) = page(3, Follow::Start);
    let row = 400.0 - 2.0 * Frame::default().edge(1.0) as f32;
    for card in &cards {
        tree.set(*card, Attr::MaxShare(Some(0.5)));
    }
    for (wants, gets) in [(100.0, 100.0), (900.0, row / 2.0)] {
        tree.set(cards[0], Attr::Width(Some(wants)));
        frame(&mut tree);
        assert_eq!(tree.target_rect(0).unwrap().width(), gets);
    }
}

/// A finger beside a row takes hold of none, though what the row holds shows there.
#[test]
fn a_row_shows_what_hangs_over_it_and_takes_no_drag_there() {
    let (mut tree, [row, _], cards) = page(3, Follow::Start);
    tree.set(
        cards[1],
        Attr::Send(Moves::Scale, Some(To(3.0, (1.0, 1.0)))),
    );
    frame(&mut tree);
    let card = tree::id(cards[1]);
    let shows = tree.places.placed.iter().find(|p| p.id == card).unwrap();
    assert_eq!(shows.visible.height(), 150.0);
    let hold = |y| tree.places.scroll_at(200.0, y, Axis::Horizontal);
    assert_eq!((hold(25.0), hold(-30.0)), (Some(tree::id(row)), None));
}

/// A jump passes five cards, or as many as there are, and recoils where there is none.
#[test]
fn a_jump_goes_along_the_row() {
    let (mut tree, _, cards) = page(8, Follow::Start);
    frame(&mut tree);
    let mut go = |ev, from: usize| {
        let pulse = tree.menu(ev, &mut |_, _| false);
        let at = cards.iter().position(|n| Some(*n) == tree.focus).unwrap();
        assert_eq!(matches!(pulse, Some(MenuPulse::Move)), at != from);
        assert_eq!(tree.bump.vel != 0.0, at == from);
        at
    };
    use MenuEvent::{JumpBack, JumpForward};
    assert_eq!(go(JumpForward, 0), 5);
    assert_eq!(go(JumpForward, 5), 7);
    assert_eq!(go(JumpBack, 7), 2);
    assert_eq!(go(JumpBack, 2), 0);
    assert_eq!(go(JumpBack, 0), 0);
    let (mut tree, _, blocks) = list(8);
    let pulse = tree.menu(JumpForward, &mut |_, _| false);
    assert!(
        pulse.is_none() && tree.focus == Some(blocks[0]),
        "not a list's"
    );
}

/// Before the first frame nothing has a place, and the rows still are rows.
#[test]
fn a_step_before_the_first_frame_keeps_to_its_row() {
    use MenuDir::{Down, Left, Right, Up};
    let (mut tree, _, all) = page(3, Follow::Start);
    let mut go = |dir| {
        tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
        all.iter().position(|n| Some(*n) == tree.focus).unwrap()
    };
    assert_eq!([Right, Right, Right].map(&mut go), [1, 2, 2]);
    assert_eq!([Left, Down, Left, Right, Up].map(&mut go), [1, 3, 3, 4, 2]);
}

/// Each kind of motion on its own asks for frames, and stops once it has landed.
#[test]
fn a_tree_says_whether_it_still_moves() {
    let (mut tree, [row, _], cards) = page(8, Follow::Start);
    assert!(tree.animating(), "nothing is drawn yet");
    let settle = |t: &mut Tree, what: &str| {
        assert!(t.animating(), "{what} moves");
        let mut n = 0;
        while t.animating() {
            frame(t);
            n += 1;
            assert!(n < 200, "{what} lands");
        }
        assert_eq!(t.done, tree::Work::default());
    };
    frame(&mut tree);
    frame(&mut tree);
    assert!(!tree.animating(), "no node arrives");

    let kc = crate::anim::springs::FOCUS.kc();
    for to in [1.0, 2.0] {
        tree.set(cards[7], Attr::Send(Moves::Scale, Some(To(to, kc))));
        frame(&mut tree);
    }
    settle(&mut tree, "a goal");
    tree.press();
    settle(&mut tree, "a press");
    tree.menu(MenuEvent::Move(MenuDir::Left), &mut |_, _| false);
    settle(&mut tree, "a recoil");
    tree.menu(MenuEvent::Move(MenuDir::Right), &mut |_, _| false);
    frame(&mut tree);
    settle(&mut tree, "a step");
    let to = tree.scrolled(row).unwrap();
    to.scroll.pan(40.0);
    to.scroll.release(300.0);
    settle(&mut tree, "a fling");

    let (mut tree, _, blocks) = list(1);
    tree.set(blocks[0], Attr::Enter(Some(Enter::Row(0))));
    frame(&mut tree);
    settle(&mut tree, "an arrival");
}

/// OK on a target that shows no plate dips it, and it springs back though there has been no plate.
#[test]
fn a_press_ends_where_there_is_no_plate() {
    let (mut tree, _, blocks) = list(1);
    tree.set(blocks[0], Attr::Bare(true));
    frame(&mut tree);
    tree.press();
    for _ in 0..60 {
        frame(&mut tree);
    }
    assert_eq!(tree.plate.press_scale(), 1.0);
    assert!(!tree.animating());
}

/// What a tree is drawn with, for the tests that ask first whether to.
struct Stage {
    rect: Rect,
    k: f64,
    fonts: Fonts,
}

impl Stage {
    fn needs(&self, tree: &Tree) -> bool {
        tree.needs_frame(&Frame::default(), &self.fonts, self.rect, self.k)
    }

    /// Draws a frame and answers its pixels.
    fn draw(&self, tree: &mut Tree) -> Vec<u8> {
        let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
        let (ui, canvas) = (Frame::default(), surface.canvas());
        let (rect, k) = (self.rect, self.k);
        tree.frame(
            canvas,
            &ui,
            &self.fonts,
            rect,
            k,
            1.0 / 60.0,
            &mut |_, _| false,
        );
        let mut bytes = vec![0_u8; 400 * 300 * 4];
        let info = surface.image_info();
        assert!(surface.read_pixels(&info, &mut bytes, 400 * 4, (0, 0)));
        bytes
    }
}

/// Whatever changes the picture asks for frames until it stands. Then nothing asks for one: one
/// drawn all the same has the pixels of the last, and does no work.
#[test]
fn a_tree_asks_for_a_frame_only_when_one_would_differ() {
    type Act = fn(&mut Tree, &mut Stage, &[NodeId]);
    fn right(x: f64) -> Attr {
        Attr::Send(Moves::X, Some(To(x, crate::anim::springs::FOCUS.kc())))
    }
    let (mut tree, _, mut nodes) = list(8);
    let text = tree.create(Kind::Text(Type::BODY, Tone::TEXT));
    let words = tree.create(Kind::Str("One".into(), Type::BODY, Tone::TEXT));
    tree.append(text, words);
    tree.append(tree.root(), text);
    nodes.push(words);
    tree.set(nodes[0], right(0.0));
    tree.set(nodes[1], Attr::Id(Some("second".into())));
    let mut on = Stage {
        rect: Rect::from_wh(400.0, 300.0),
        k: 1.0,
        fonts: test_fonts(&[]),
    };
    let acts: [(&str, Act); 11] = [
        ("the first frame", |_, _, _| {}),
        ("a painter", |t, _, n| {
            t.set(n[1], Attr::Painter(Some(Painted::new(Block(60.0)))));
        }),
        ("words", |t, _, n| t.set_text(n[8], "Two")),
        ("a goal", |t, _, n| t.set(n[0], right(30.0))),
        ("a step", |t, _, _| {
            t.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
        }),
        ("a press", |t, _, _| t.press()),
        // The finger is up again before a frame: nothing is held and nothing flies.
        ("a finger's drag", |t, _, _| drag(t, -80.0)),
        ("a list that follows again", |t, _, _| {
            assert!(t.focus_on("second", &mut |_, _| false));
        }),
        ("a new size", |_, on, _| on.rect.bottom = 280.0),
        ("a new place", |_, on, _| on.rect.offset((0.0, 7.0))),
        ("a new scale", |_, on, _| on.k = 1.25),
    ];
    for (what, act) in acts {
        act(&mut tree, &mut on, &nodes);
        assert!(on.needs(&tree), "{what} asks for a frame");
        let mut last = on.draw(&mut tree);
        for n in 0.. {
            if !on.needs(&tree) {
                break;
            }
            assert!(n < 200, "{what} lands");
            last = on.draw(&mut tree);
        }
        assert_eq!(tree.work, tree::Work::default(), "asking edits nothing");
        assert!(on.draw(&mut tree) == last, "{what} left more to draw");
        assert_eq!(tree.done, tree::Work::default());
        assert!(!on.needs(&tree));
    }
    let pale = crate::theme::Ink::of(crate::palette::palette("paper"));
    let looks: [(&str, Frame); 4] = [
        ("another palette", Frame::new(pale, false, false, 0.0)),
        ("less of each colour", Frame::default().dim(0.5)),
        (
            "still motion",
            Frame::new(Frame::default().ink, true, false, 0.0),
        ),
        (
            "another legend",
            Frame {
                glyphs: crate::glyphs::GlyphStyle::Shapes,
                ..Frame::default()
            },
        ),
    ];
    for (what, ui) in looks {
        let asks = |tree: &Tree| tree.needs_frame(&ui, &on.fonts, on.rect, on.k);
        assert!(asks(&tree), "{what} asks for a frame");
        let mut off = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
        let (canvas, dt) = (off.canvas(), 1.0 / 60.0);
        tree.frame(canvas, &ui, &on.fonts, on.rect, on.k, dt, &mut |_, _| false);
        assert!(!asks(&tree), "{what} asks once");
        on.draw(&mut tree);
        assert!(!on.needs(&tree));
    }
    let faces = [crate::theme::TEST_FALLBACK];
    on.fonts.add_fallback(&faces).unwrap();
    assert!(on.needs(&tree), "a face added");
    on.draw(&mut tree);
    assert!(!on.needs(&tree));
    pf_l10n::with_language("en-XA", || {
        assert!(on.needs(&tree), "another language");
    });
}

/// Draws `tree` on a surface with room around it, moved there as a part of a window is. Fails on
/// a pixel with any ink outside every rectangle the tree names.
fn assert_covered(tree: &mut Tree, k: f64, what: &str) {
    const AIR: f32 = 80.0;
    let (w, h) = (400.0 + 2.0 * AIR, 300.0 + 2.0 * AIR);
    let of = |t| ImageInfo::new((w as i32, h as i32), t, AlphaType::Premul, None);
    let mut surface = skia_safe::surfaces::raster(&of(ColorType::RGBAF16), None, None).unwrap();
    let canvas = surface.canvas();
    canvas.translate((AIR, AIR));
    let (ui, fonts) = (Frame::default(), test_fonts(&[crate::theme::TEST_FALLBACK]));
    let rect = Rect::from_wh(400.0, 300.0);
    tree.frame(canvas, &ui, &fonts, rect, k, 1.0 / 60.0, &mut |_, _| false);
    let row = w as usize * 16;
    let mut px = vec![0_u8; row * h as usize];
    assert!(surface.read_pixels(&of(ColorType::RGBAF32), &mut px, row, (0, 0)));
    let mut ink = 0;
    for (i, texel) in px.chunks_exact(16).enumerate() {
        if f32::from_ne_bytes(texel[12..16].try_into().unwrap()) > 0.0 {
            let at = IPoint::new((i % w as usize) as i32, (i / w as usize) as i32);
            let named = tree.painted().iter().any(|r| r.contains(at));
            assert!(named, "{what}: ink at {at:?} outside {:?}", tree.painted());
            ink += 1;
        }
    }
    assert!(ink > 0, "{what} draws");
}

/// Whatever moves, cuts or shades a node, the tree names each pixel it draws on, and no more
/// than two past a painter's node.
/// A tree in the right half of a window names the same pixels, whether its owner hands it that
/// half or moves the canvas there.
#[test]
fn what_was_painted_counts_from_the_surface() {
    let painted = |moved: f32, left: f32| {
        let (mut tree, _, _) = list(1);
        let mut surface = skia_safe::surfaces::raster_n32_premul((800, 300)).unwrap();
        let (canvas, ui) = (surface.canvas(), Frame::default());
        canvas.translate((moved, 0.0));
        let rect = Rect::from_xywh(left, 0.0, 400.0, 300.0);
        FONTS.with(|fonts| tree.frame(canvas, &ui, fonts, rect, 1.0, 0.0, &mut |_, _| false));
        tree.painted().to_vec()
    };
    let right = painted(0.0, 400.0);
    assert!(
        !right.is_empty() && right.iter().all(|r| r.left > 300),
        "{right:?}"
    );
    assert_eq!(painted(400.0, 0.0), right);
}

#[test]
fn a_tree_names_the_rectangles_it_painted() {
    let kc = crate::anim::springs::FOCUS.kc();
    let mut tree = Tree::default();
    let bare = block(&mut tree, 40.5);
    tree.set(bare, Attr::Focusable(None));
    tree.set(bare, Attr::Width(Some(100.0)));
    tree.append(tree.root(), bare);
    assert_covered(&mut tree, 1.0, "a block");
    let named = tree.painted().to_vec();
    assert_eq!(named, [IRect::new(78, 78, 182, 123)], "at (80, 80)");

    for (moves, to) in [
        (Moves::X, 33.3),
        (Moves::Y, -20.0),
        (Moves::Scale, 1.3),
        (Moves::Opacity, 0.4),
    ] {
        tree.set(bare, Attr::Send(moves, Some(To(to, kc))));
        assert_covered(&mut tree, 1.25, "a moved block");
    }
    for style in [Type::CAPTION, Type::BODY, Type::HERO] {
        let mut tree = Tree::default();
        let text = tree.create(Kind::Text(style, Tone::TEXT));
        let said = "Ǻccéntéd ŶÿĴ ǅ gjpqy \u{e58a}";
        let words = tree.create(Kind::Str(said.into(), style, Tone::TEXT));
        tree.append(text, words);
        tree.append(tree.root(), text);
        assert_covered(&mut tree, 2.0, "words");
    }

    // The plate waits a frame, then shows. Its shadow falls past the list, and a list's soft edge
    // blurs its blocks into the gaps between them.
    let (mut list, scroll, _) = list(8);
    list.set(scroll, Attr::Gap(Some(30.0)));
    let (mut row, _, _) = page(8, Follow::Start);
    let (down, right) = (MenuDir::Down, MenuDir::Right);
    for (tree, dir, what) in [(&mut list, down, "a list"), (&mut row, right, "a row")] {
        for n in 0..40 {
            if n % 8 == 3 {
                tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
            }
            if n == 20 {
                tree.press();
            }
            assert_covered(tree, 1.0, what);
        }
    }
    // Far enough under the focused block for its plate to cover none of it.
    let (mut tree, scroll, _) = self::list(1);
    tree.set(scroll, Attr::Recoil(Some(Recoil::Drawn)));
    let air = tree.create(Kind::Column);
    tree.set(air, Attr::Height(Some(100.0)));
    tree.append(scroll, air);
    let bare = block(&mut tree, 40.0);
    tree.set(bare, Attr::Focusable(None));
    tree.append(scroll, bare);
    frame(&mut tree);
    tree.menu(MenuEvent::Move(MenuDir::Up), &mut |_, _| false);
    for _ in 0..6 {
        assert_covered(&mut tree, 1.0, "a pushed block");
    }
}

/// What a person sees of a pointer: it takes focus where it hovers, and a press dips the focused
/// node with its plate. A painter draws neither.
#[test]
fn a_hover_lights_a_node_and_a_press_dips_it() {
    let (mut tree, _, blocks) = list(3);
    frame(&mut tree);
    let over = |kind| at(100.0, 75.0, kind);
    tree.pointer(over(PointerKind::Move), &mut |_, _| false);
    for _ in 0..90 {
        frame(&mut tree);
    }
    assert_eq!(tree.node(blocks[1]).lit, 1.0);
    let picture = |t: &mut Tree| {
        let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
        let (ui, rect) = (Frame::default(), Rect::from_wh(400.0, 300.0));
        let fonts = test_fonts(&[]);
        let canvas = surface.canvas();
        t.frame(canvas, &ui, &fonts, rect, 1.0, 1.0 / 60.0, &mut |_, _| {
            false
        });
        let mut bytes = vec![0_u8; 400 * 300 * 4];
        let info = surface.image_info();
        assert!(surface.read_pixels(&info, &mut bytes, 400 * 4, (0, 0)));
        bytes
    };
    let rest = picture(&mut tree);
    tree.pointer(over(PointerKind::Press), &mut |_, _| false);
    assert_ne!(picture(&mut tree), rest, "it dips");
    assert_eq!(
        tree.target_rect(1),
        Some(Rect::from_xywh(0.0, 50.0, 400.0, 50.0))
    );
    for _ in 0..90 {
        frame(&mut tree);
    }
    assert_eq!(picture(&mut tree), rest);
}

/// A window of `count` items 50 high and 10 apart in a scroll that fills the tree, and the items
/// it holds. An item listens for focus and has its place as its name.
struct Long {
    tree: Tree,
    window: NodeId,
    count: usize,
    held: std::collections::BTreeMap<usize, NodeId>,
    span: Span,
    on: usize,
    /// How often the owner brought the window up to date.
    runs: usize,
}

/// The name of a [`Long`]'s window.
const WINDOW: usize = usize::MAX;

impl Long {
    fn new(count: usize) -> Long {
        let mut tree = Tree::default();
        let scroll = tree.create(Kind::Scroll(Default::default()));
        tree.set(scroll, Attr::Grow(true));
        tree.set(scroll, Attr::Recoil(Some(Recoil::Each(Axis::Vertical))));
        tree.append(tree.root(), scroll);
        let window = tree.create(Kind::Window(Default::default()));
        tree.name(window, WINDOW);
        tree.listen(window, "range", true);
        tree.set(window, Attr::Count(count));
        tree.set(window, Attr::Extent(Some(50.0)));
        tree.set(window, Attr::Gap(Some(10.0)));
        tree.append(scroll, window);
        let mut long = Long {
            tree,
            window,
            count,
            held: Default::default(),
            span: Span::default(),
            on: 0,
            runs: 0,
        };
        long.hold();
        long
    }

    /// Puts the items in the window that it asked for, and takes the others out.
    fn hold(&mut self) {
        let want: Vec<_> = self.span.with(self.on, self.count).collect();
        if want.iter().eq(self.held.keys()) {
            return;
        }
        self.runs += 1;
        let gone: Vec<_> = (self.held.keys().copied())
            .filter(|i| !want.contains(i))
            .collect();
        for i in gone {
            self.tree.remove(self.held.remove(&i).unwrap());
        }
        for i in want {
            if self.held.contains_key(&i) {
                continue;
            }
            let item = block(&mut self.tree, 10.0);
            self.tree.set(item, Attr::At(Some(i)));
            self.tree.set(item, Attr::Id(Some(i.to_string())));
            self.tree.listen(item, "focus", true);
            self.tree.name(item, i);
            match self.held.range(i..).next() {
                Some((_, after)) => self.tree.insert(*after, item, false),
                None => self.tree.append(self.window, item),
            }
            self.held.insert(i, item);
        }
    }

    /// Does `act` with the tree, and what came of it.
    fn act<T>(&mut self, act: impl FnOnce(&mut Tree, Fire) -> T) -> T {
        let (mut span, mut on) = (self.span, self.on);
        let did = act(&mut self.tree, &mut |name, ev| {
            match ev {
                Event::Range(to) => span = to,
                Event::Focus => on = name,
                _ => return false,
            }
            true
        });
        (self.span, self.on) = (span, on);
        self.hold();
        did
    }

    fn frames(&mut self, n: usize) -> tree::Work {
        let mut all = tree::Work::default();
        for _ in 0..n {
            self.act(|tree, fire| frame_heard(tree, (400.0, 300.0), 1.0, fire));
            all.edits += self.tree.done.edits;
            all.layouts += self.tree.done.layouts;
        }
        all
    }

    fn go(&mut self, dir: MenuDir) -> Option<MenuPulse> {
        self.act(|tree, fire| tree.menu(MenuEvent::Move(dir), fire))
    }

    /// The owner takes focus to `item`, which it holds first.
    fn jump(&mut self, item: usize) {
        self.on = item;
        self.hold();
        assert!(self.act(|tree, fire| tree.focus_on(&item.to_string(), fire)));
    }

    fn offset(&mut self) -> f32 {
        let scroll = self.tree.scrolls()[0];
        self.tree.scrolled(scroll).unwrap().scroll.offset
    }

    fn top(&self, item: usize) -> f32 {
        self.tree.rect(&item.to_string()).unwrap().top
    }
}

/// A view 300 high shows five items and a part of one, and holds half a view more each way.
#[test]
fn a_window_holds_the_items_in_view() {
    let mut long = Long::new(2_000);
    long.frames(3);
    assert_eq!(long.span, Span { from: 0, to: 8 });
    let scroll = long.tree.scrolls()[0];
    let max = long.tree.scrolled(scroll).unwrap().scroll.max;
    assert_eq!(max, 2_000.0 * 60.0 - 10.0 - 300.0, "as long as all of them");
    assert_eq!((long.top(0), long.top(7)), (0.0, 420.0));

    let runs = long.runs;
    drag(&mut long.tree, -150.0);
    let done = long.frames(1);
    assert_eq!((done, long.top(3)), (Default::default(), 30.0));
    drag(&mut long.tree, -40.0);
    long.frames(2);
    assert_eq!((long.runs, long.span), (runs + 1, Span { from: 0, to: 11 }));
    assert_eq!(long.top(3), -10.0, "an item that stays does not move");
    assert_eq!(long.frames(30), Default::default());
}

#[test]
fn a_fling_runs_through_a_window() {
    let mut long = Long::new(2_000);
    long.frames(3);
    let runs = long.runs;
    for kind in [
        PointerKind::PanStart { horizontal: false },
        PointerKind::Fling {
            vx: 0.0,
            vy: -6_000.0,
        },
    ] {
        assert!(long.tree.pan(at(100.0, 200.0, kind), &mut |_, _| false));
    }
    let mut most = 0;
    for _ in 0..240 {
        long.frames(1);
        most = most.max(long.held.len());
    }
    let crossed = long.offset() / 60.0;
    println!("{crossed} items, {} runs, {most} held", long.runs - runs);
    assert!(crossed > 30.0 && most <= 14);
    assert!(((long.runs - runs) as f32) < crossed, "not one an item");
    assert_eq!(long.frames(30), Default::default(), "it rests");
}

#[test]
fn focus_goes_to_an_item_the_window_did_not_hold() {
    let mut long = Long::new(2_000);
    long.frames(3);
    long.jump(1_500);
    long.frames(1);
    assert!(long.held.contains_key(&1_500), "held before it shows");
    long.frames(180);
    assert_eq!((long.on, long.top(1_500)), (1_500, 125.0), "in the middle");
    assert!(long.span.from <= 1_497 && long.span.to >= 1_504);
    assert_eq!(
        long.tree.plate_rect().unwrap().0,
        long.tree.rect("1500").unwrap()
    );
}

/// A finger takes the focused item far out of view, and the next step goes on from it.
#[test]
fn an_item_with_focus_stays_held_out_of_view() {
    let mut long = Long::new(2_000);
    long.frames(3);
    long.jump(10);
    long.frames(90);
    for _ in 0..6 {
        drag(&mut long.tree, -900.0);
        long.frames(30);
    }
    assert!(long.span.from > 80, "{:?}", long.span);
    assert_eq!(
        long.held.keys().copied().take(3).collect::<Vec<_>>(),
        [9, 10, 11]
    );
    assert!(matches!(long.go(MenuDir::Down), Some(MenuPulse::Move)));
    long.frames(120);
    assert_eq!((long.on, long.top(11)), (11, 125.0));
}

#[test]
fn an_item_that_goes_hands_focus_to_the_one_in_its_place() {
    let mut long = Long::new(40);
    long.frames(3);
    long.jump(39);
    long.frames(90);
    long.count = 39;
    long.tree.set(long.window, Attr::Count(39));
    let gone = long.held.remove(&39).unwrap();
    long.tree.remove(gone);
    long.frames(90);
    assert_eq!(long.on, 38);
    assert_eq!(long.top(38), 300.0 - 50.0, "the end closes up");
    assert!(matches!(long.go(MenuDir::Down), Some(MenuPulse::Boundary)));
}

/// A tree drawn in what another one scrolls: the plate stays on its node as the tree's corner
/// moves.
#[test]
fn the_plate_goes_where_the_tree_goes() {
    let mut tree = Tree::default();
    let on = block(&mut tree, 50.0);
    tree.append(tree.root(), on);
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
    for n in 0..60 {
        let rect = Rect::from_xywh(20.0, 200.0 - 3.0 * n as f32, 300.0, 100.0);
        let (ui, fonts) = (Frame::default(), test_fonts(&[]));
        tree.frame(
            surface.canvas(),
            &ui,
            &fonts,
            rect,
            1.0,
            1.0 / 60.0,
            &mut |_, _| false,
        );
        let node = tree.target_rect(0).unwrap();
        assert_eq!((node.left, node.top), (rect.left, rect.top));
        if n > 1 {
            assert_eq!(tree.plate_rect().unwrap().0, node, "frame {n}");
        }
    }
}

/// Whatever moves a node takes along the plate that is on it: its own motion, and a layout. A plate
/// still on its way to the node has as far to go as before.
#[test]
fn a_node_takes_its_plate_along() {
    let mut tree = Tree::default();
    let blocks = [(); 2].map(|()| {
        let b = block(&mut tree, 50.0);
        tree.append(tree.root(), b);
        b
    });
    let on = |tree: &Tree, i| (tree.plate_rect().unwrap().0, tree.target_rect(i).unwrap());
    rest_after(&mut tree, &[]);
    tree.set(
        blocks[0],
        Attr::Send(Moves::Scale, Some(To(1.04, (200.0, 24.0)))),
    );
    tree.set(
        blocks[0],
        Attr::Send(Moves::Y, Some(To(40.0, (200.0, 24.0)))),
    );
    tree.set(blocks[0], Attr::Enter(Some(Enter::Card(0))));
    for n in 0..60 {
        if n == 20 {
            let above = block(&mut tree, 30.0);
            tree.insert(blocks[0], above, false);
        }
        frame(&mut tree);
        let (plate, node) = on(&tree, usize::from(n >= 20));
        let off = [
            plate.left - node.left,
            plate.top - node.top,
            plate.bottom - node.bottom,
        ];
        assert!(off.iter().all(|d| d.abs() < 0.001), "frame {n}: {off:?}");
    }
    tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    frame(&mut tree);
    let left = |tree: &Tree| on(tree, 2).1.top - on(tree, 2).0.top;
    let was = left(&tree);
    tree.set(blocks[0], Attr::Painter(Some(Painted::new(Block(250.0)))));
    frame(&mut tree);
    let now = left(&tree);
    assert!(now > 0.0 && now < was, "from {was} to go to {now}");
}

/// A plate comes in with the node it is on, and one that was whole somewhere else stays whole on
/// its way to a node that is still coming in.
#[test]
fn a_plate_fades_with_its_node_unless_it_comes_from_elsewhere() {
    let shown = |tree: &mut Tree| {
        crate::render::frame_begins();
        frame(tree);
        crate::render::drawn().first().map_or(0.0, |p| p.shown)
    };
    let mut tree = Tree::default();
    let row = tree.create(Kind::Scroll(Default::default()));
    tree.set(row, Attr::Sideways(true));
    tree.set(row, Attr::Height(Some(50.0)));
    tree.append(tree.root(), row);
    let (outer, inner) = (block(&mut tree, 50.0), block(&mut tree, 50.0));
    tree.append(tree.root(), outer);
    tree.append(row, inner);
    tree.set(inner, Attr::Enter(Some(Enter::Card(0))));
    let mut was = 0.0;
    for _ in 0..60 {
        let now = shown(&mut tree);
        assert!((now - was).abs() < 0.3, "from {was} to {now}");
        was = now;
    }
    assert_eq!(was, 1.0);
    tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    tree.set(
        row,
        Attr::Send(Moves::Opacity, Some(To(0.0, (200.0, 24.0)))),
    );
    rest_after(&mut tree, &[]);
    tree.set(
        row,
        Attr::Send(Moves::Opacity, Some(To(1.0, (200.0, 24.0)))),
    );
    tree.menu(MenuEvent::Move(MenuDir::Up), &mut |_, _| false);
    assert!((0..60).all(|_| shown(&mut tree) == 1.0));
}

/// At any scale: what has come to rest has whole pixels for its sides, on screen, whether a layout,
/// a scroll or its own motion put it there. On the way nothing is rounded.
#[test]
fn what_rests_stands_on_whole_pixels() {
    let whole = |r: Rect| {
        [r.left, r.top, r.right, r.bottom]
            .iter()
            .all(|v| (v - v.round()).abs() < 0.001)
    };
    let (ui, fonts) = (Frame::default(), test_fonts(&[]));
    let mut surface = skia_safe::surfaces::raster_n32_premul((600, 500)).unwrap();
    for k in [1.0, 1.1, 1.35] {
        crate::render::frame_begins();
        let (mut tree, _, cards) = page(8, Follow::Start);
        let mut run = |tree: &mut Tree, frames: usize| {
            for _ in 0..frames {
                let rect = Rect::from_xywh(0.0, (31.0 * k) as f32, 540.0, 420.0);
                tree.frame(
                    surface.canvas(),
                    &ui,
                    &fonts,
                    rect,
                    k,
                    1.0 / 60.0,
                    &mut |_, _| false,
                );
            }
        };
        for (i, card) in cards.iter().enumerate() {
            tree.set(*card, Attr::Width(Some(101.3)));
            let to = if i == 3 { 1.04 } else { 1.0 };
            tree.set(*card, Attr::Send(Moves::Scale, Some(To(to, (200.0, 24.0)))));
        }
        tree.menu(MenuEvent::JumpForward, &mut |_, _| false);
        run(&mut tree, 90);
        tree.set(
            tree.root(),
            Attr::Send(Moves::Y, Some(To(-7.3, (200.0, 24.0)))),
        );
        tree.menu(MenuEvent::Move(MenuDir::Left), &mut |_, _| false);
        run(&mut tree, 4);
        assert!(!whole(tree.on_screen(cards[0])), "it glides at {k}");
        run(&mut tree, 90);
        for card in &cards {
            let at = tree.on_screen(*card);
            assert!(whole(at), "{at:?} at {k}");
        }
        let plate = crate::render::drawn()[0].rect;
        assert!(whole(plate), "the plate on {plate:?} at {k}");
    }
}

/// A node's sides are the whole pixels nearest to its place, which may make it narrower than it
/// measured. Its painter is told the width it measured, wherever in a row it stands: words with less
/// room are cut.
#[test]
fn whole_pixels_leave_words_the_room_they_measured() {
    #[derive(PartialEq)]
    struct Label(Rc<Cell<(Rect, Rect)>>);
    impl Painter for Label {
        fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
            (33.4, 20.3)
        }
        fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, r: Rect, _: f64, look: &Look) {
            self.0.set((r, look.room));
        }
    }
    let mut short = 0;
    for k in [0.75, 0.9, 1.0, 1.35] {
        let mut tree = Tree::default();
        let row = tree.create(Kind::Row);
        tree.set(row, Attr::Gap(Some(7.3)));
        tree.append(tree.root(), row);
        let labels: Vec<_> = (0..6)
            .map(|_| {
                let seen = Rc::new(Cell::default());
                let label = tree.create(Kind::Paint(Some(Painted::new(Label(seen.clone())))));
                tree.append(row, label);
                seen
            })
            .collect();
        frame_at(&mut tree, (400.0, 300.0), k);
        for (i, label) in labels.iter().enumerate() {
            let (r, room) = label.get();
            let left = (i as f64 * (33.4 + 7.3) * k) as f32;
            let exact = [left, left + (33.4 * k) as f32];
            for ((side, room), exact) in [(r.left, room.left), (r.right, room.right)]
                .into_iter()
                .zip(exact)
            {
                assert!((room - exact).abs() < 0.001, "{room} for {exact} at {k}");
                assert_eq!(side, exact.round(), "at {k}");
            }
            short += usize::from(r.width() < room.width());
        }
    }
    assert!(short > 0);
}

/// A plate that loses its target fades out on the card it was on, in the row that goes back to its
/// start: nothing puts it somewhere else.
#[test]
fn a_lost_plate_fades_out_where_it_was() {
    let (mut tree, _, cards) = page(8, Follow::Start);
    rest_after(&mut tree, &[MenuDir::Right, MenuDir::Right]);
    for target in tree.targets().to_vec() {
        tree.set(target, Attr::Focusable(None));
    }
    frame(&mut tree);
    assert_eq!(tree.plate_rect().unwrap().0, tree.on_screen(cards[2]));
    assert!(tree.focus.is_none() && tree.plate_busy(), "it fades");
    rest_after(&mut tree, &[]);
    assert!(tree.plate_rect().is_none() && !tree.animating());
}

#[test]
fn a_refused_move_pushes_only_the_drawing() {
    let mut tree = Tree::default();
    let above = block(&mut tree, 40.0);
    tree.set(above, Attr::Focusable(None));
    tree.append(tree.root(), above);
    let all = tree.create(Kind::Column);
    tree.set(all, Attr::Recoil(Some(Recoil::Drawn)));
    tree.append(tree.root(), all);
    let seen = Rc::new(Cell::new((0.0, 0.0)));
    let card = tree.create(Kind::Paint(Some(Painted::new(Where(seen.clone())))));
    tree.set(card, Attr::Focusable(Some(4.0)));
    tree.append(all, card);
    for _ in 0..30 {
        frame(&mut tree);
    }
    let at = tree.target_rect(0).unwrap();
    for (dir, push) in [(MenuDir::Right, (-1.0, 0.0)), (MenuDir::Up, (0.0, 1.0))] {
        tree.menu(MenuEvent::Move(dir), &mut |_, _| false);
        frame(&mut tree);
        let (x, y) = seen.get();
        assert_eq!((sign(x), sign(y)), push, "{dir:?}");
        assert_eq!(tree.target_rect(0), Some(at));
        assert_eq!(tree.plate_rect().unwrap().0, at);
        for _ in 0..90 {
            frame(&mut tree);
        }
        assert_eq!(seen.get(), (0.0, 0.0), "back again");
        assert_eq!(tree.done, tree::Work::default());
    }
}

fn sign(v: f32) -> f32 {
    if v == 0.0 {
        0.0
    } else {
        v.signum()
    }
}

/// Says how far the canvas is moved when it draws.
#[derive(PartialEq)]
struct Where(Rc<Cell<(f32, f32)>>);

impl Painter for Where {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (100.0, 50.0)
    }

    fn paint(&self, canvas: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, _: &Look) {
        let m = canvas.local_to_device_as_3x3();
        self.0.set((m.translate_x(), m.translate_y()));
    }
}

/// Says what it was drawn by.
struct Looked(Seeing);

impl PartialEq for Looked {
    fn eq(&self, other: &Looked) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Painter for Looked {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (100.0, 50.0)
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, look: &Look) {
        self.0.set(Some(look.kept()));
    }
}

type Seeing = Rc<Cell<Option<Look<'static>>>>;

/// Two cells, one under the other.
fn cells() -> (Tree, [NodeId; 2], [Seeing; 2]) {
    let mut tree = Tree::default();
    let looks = [Seeing::default(), Seeing::default()];
    let nodes = [0, 1].map(|i| {
        let painter = Painted::new(Looked(looks[i].clone()));
        let cell = tree.create(Kind::Paint(Some(painter)));
        tree.set(cell, Attr::Focusable(Some(4.0)));
        tree.set(cell, Attr::Aims(true));
        tree.listen(cell, "activate", true);
        tree.append(tree.root(), cell);
        cell
    });
    (tree, nodes, looks)
}

#[test]
fn the_cells_of_a_grid_arrive_a_step_after_each_other() {
    let (mut tree, nodes, _) = cells();
    let there = |tree: &Tree, i: usize| tree.node(nodes[i]).moved.opacity;
    frame(&mut tree);
    assert_eq!(there(&tree, 1), 1.0, "nothing says that it arrives");
    for (i, n) in nodes.into_iter().enumerate() {
        tree.set(n, Attr::Enter(Some(Enter::Cell(4 * i))));
    }
    frame(&mut tree);
    assert_eq!([0, 1].map(|i| there(&tree, i)), [0.0; 2]);
    for _ in 0..8 {
        frame(&mut tree);
    }
    let (first, second) = (there(&tree, 0), there(&tree, 1));
    assert!(first > second, "{first} {second}");
    for _ in 0..90 {
        frame(&mut tree);
    }
    assert_eq!([0, 1].map(|i| there(&tree, i)), [1.0; 2]);
}

#[test]
fn a_look_changes_at_once_with_focus() {
    let (mut tree, _, looks) = cells();
    let on = |i: usize| looks[i].get().unwrap().on;
    frame(&mut tree);
    assert_eq!((on(0), on(1)), (true, false));
    tree.menu(MenuEvent::Move(MenuDir::Down), &mut |_, _| false);
    frame(&mut tree);
    assert_eq!((on(0), on(1)), (false, true));
}

#[test]
fn a_press_on_a_card_outside_a_scroll_acts_once_it_has_focus() {
    let (mut tree, _, _) = cells();
    frame(&mut tree);
    let mut acts = 0;
    for _ in 0..2 {
        let press = at(50.0, 75.0, PointerKind::Press);
        tree.pointer(press, &mut |_, ev| {
            acts += usize::from(ev == Event::Activate);
            true
        });
    }
    assert_eq!(acts, 1);
}

/// Of two that are as near across the first one is it, whatever their sides are rounded to: these are
/// 100.3 and 100.4 px off, and drawn 100.5 and 100 px off.
#[test]
fn the_first_of_two_as_near_across_is_it() {
    let mut tree = Tree::default();
    for (id, x, wide) in [("on", 100.0, 100.0), ("a", 0.0, 99.4), ("b", 200.4, 100.0)] {
        let row = tree.create(Kind::Row);
        let b = tree.create(Kind::Column);
        tree.set(b, Attr::Id(Some(id.into())));
        tree.set(b, Attr::Focusable(Some(4.0)));
        tree.set(b, Attr::Height(Some(20.0)));
        tree.set(b, Attr::Width(Some(wide)));
        let room = tree.create(Kind::Column);
        tree.set(room, Attr::Width(Some(x)));
        for n in [room, b] {
            tree.append(row, n);
        }
        tree.append(tree.root(), row);
    }
    frame(&mut tree);
    let of = ["a", "b"].map(String::from);
    assert_eq!(tree.across(&of).as_deref(), Some("a"));
}
