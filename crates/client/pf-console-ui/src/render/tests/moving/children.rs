//! What a container holds goes to its new place ([`Attr::MovesChildren`]), a millisecond at a time
//! by the rules of [`crate::motionprobe`]: no side of a thing jumps, or changes its speed by more
//! than a spring does, and a plate that rests on a thing stays on it.

use super::*;
use crate::view::prelude::*;
use crate::view::Host;

/// The most a side changes its speed by in a millisecond, design units. A spring over the longest way
/// here does so by 0.3, and a scroll goes the last half of a pixel at once.
const JOLT: f32 = 0.55;

/// A target `width` wide and 50 high that is called `id`.
fn named(tree: &mut Tree, id: &str, width: Option<f32>) -> NodeId {
    let node = block(tree, 50.0);
    tree.set(node, Attr::Width(width));
    tree.set(node, Attr::Id(Some(id.into())));
    node
}

/// Where the node called `id` is drawn.
fn place(tree: &Tree, id: &str) -> Rect {
    let called = |n: &tree::Node| n.id.as_deref() == Some(id);
    tree.on_screen(tree.find(tree.root(), &called).expect("a node"))
}

fn walk(tree: Tree, k: f64) -> Walk {
    let mut walk = Walk::new(tree, k, false, JOLT);
    walk.at_once = true;
    walk.settle();
    walk
}

/// Draws until nothing moves. Only the first frame may lay anything out, and all is as large then as
/// that made it.
fn arrives(walk: &mut Walk) {
    walk.run(1);
    while walk.tree.animating() {
        walk.run(1);
        assert_eq!(walk.tree.done, tree::Work::default());
    }
    assert!(walk.settle() < 3);
    for (node, name, at, _) in walk.tree.stand() {
        let laid = walk.tree.node(node.into()).rect;
        let off = (at.width() - laid.width()).abs() + (at.height() - laid.height()).abs();
        assert!(off < 0.01, "{name} is as large as laid out");
    }
}

/// A list of `count` rows 50 high in a view of 300: in the scroll itself, or in a column in it.
fn rows(count: usize, inner: bool) -> (Tree, NodeId, Vec<NodeId>) {
    let (mut tree, scroll, _) = list(0);
    let held = match inner {
        true => {
            let column = tree.create(Kind::Column);
            tree.append(scroll, column);
            column
        }
        false => scroll,
    };
    tree.set(held, Attr::MovesChildren(true));
    let rows = (0..count).map(|i| {
        let row = named(&mut tree, &format!("row {i}"), None);
        tree.append(held, row);
        row
    });
    let rows = rows.collect();
    (tree, scroll, rows)
}

/// A row goes at once, and the ones that stay close the gap, also while the last gap still closes. The
/// focused row stands still on screen wherever the list lets it.
#[test]
fn a_list_closes_up_round_a_row_that_goes() {
    for (inner, k) in [(false, 1.0), (true, 1.0), (true, 1.35)] {
        let (tree, _, rows) = rows(20, inner);
        let mut w = walk(tree, k);
        // A row can be a pixel higher in another place.
        let top = |w: &Walk, id: &str| place(&w.tree, id).top;
        w.act(|t| assert!(t.focus_on("row 9", &mut |_, _| false)));
        w.settle();
        let stood = top(&w, "row 9");
        for (gone, ms) in [(7, 60), (11, 45), (2, 30), (8, 0)] {
            let was = ["row 9", "row 10", "row 12"].map(|id| top(&w, id));
            w.act(|t| t.remove(rows[gone]));
            for n in 0..ms {
                w.run(1);
                assert_eq!(w.tree.done.layouts, usize::from(n == 0));
                let now = top(&w, "row 9");
                assert!((now - stood).abs() < 0.5, "{now} {stood}");
                if n == 0 {
                    let now = ["row 9", "row 10", "row 12"].map(|id| top(&w, id));
                    let gone = was.iter().zip(now).map(|(a, b)| (a - b).abs());
                    assert!(gone.fold(0.0, f32::max) < 1.0, "it sets out from there");
                }
            }
        }
        arrives(&mut w);
        assert_eq!(top(&w, "row 9"), stood);
        // The focused one goes, and the next one takes its place, also before that has got there.
        for (gone, next) in [(9, 10), (10, 12)] {
            w.act(|t| t.remove(rows[gone]));
            w.run(20);
            assert_eq!(w.tree.focus, Some(rows[next]));
        }
        arrives(&mut w);
        assert_eq!(top(&w, "row 12"), stood);
    }
}

/// At its end a list that gets shorter comes down, and the rows under the gap stay at its foot.
#[test]
fn a_list_closes_up_at_its_end() {
    let (tree, scroll, rows) = rows(12, true);
    let mut w = walk(tree, 1.0);
    w.act(|t| assert!(t.focus_on("row 11", &mut |_, _| false)));
    w.settle();
    let foot = place(&w.tree, "row 11");
    w.act(|t| t.remove(rows[9]));
    while w.tree.work.edits > 0 || w.tree.animating() {
        w.run(1);
        let now = place(&w.tree, "row 11");
        assert!((now.top - foot.top).abs() < 0.5, "{now:?} {foot:?}");
    }
    assert_eq!(w.tree.scrolled(scroll).unwrap().scroll.offset, 250.0);
}

/// A row that comes has no place to set out from and stands in its own at once, and the ones under it
/// move aside. Both ways of a row that comes and goes again are one motion.
#[test]
fn a_list_makes_room_for_a_row() {
    let (tree, _, rows) = rows(5, true);
    let mut w = walk(tree, 1.0);
    let new = named(&mut w.tree, "new", None);
    w.act(|t| t.insert(rows[2], new, false));
    w.run(1);
    assert_eq!(place(&w.tree, "new").top, 100.0);
    assert!((place(&w.tree, "row 2").top - 100.0).abs() < 1.0);
    w.run(70);
    let at = place(&w.tree, "row 2").top;
    assert!(at > 110.0 && at < 145.0, "{at}");
    w.act(|t| t.remove(new));
    w.run(5);
    assert!(place(&w.tree, "row 2").top > at, "it turns round");
    arrives(&mut w);
    assert_eq!(place(&w.tree, "row 2").top, 100.0);
}

/// Puts the cells `order` in rows of three, as a component does: a row keeps its node, and a cell that
/// goes to another row is a new node with the same name.
fn deal(tree: &mut Tree, grid: NodeId, order: &[usize], on: usize) {
    let dealt: Vec<_> = order.chunks(3).collect();
    for r in 0..tree.nodes.child_count(grid).max(dealt.len()) {
        if r >= tree.nodes.child_count(grid) {
            let row = tree.create(Kind::Row);
            tree.set(row, Attr::Gap(Some(10.0)));
            tree.append(grid, row);
        }
        let row = tree.child(grid, r);
        let had = (0..tree.nodes.child_count(row)).map(|i| tree.child(row, i));
        let had: Vec<_> = had.collect();
        let mut held = Vec::new();
        for i in dealt.get(r).copied().unwrap_or_default() {
            let id = format!("cell {i}");
            let own = had.iter().find(|n| tree.node(**n).id.as_ref() == Some(&id));
            held.push(own.copied().unwrap_or_else(|| {
                let cell = named(tree, &id, Some(100.0));
                tree.set(cell, Attr::Autofocus(*i == on));
                cell
            }));
        }
        for cell in &held {
            tree.append(row, *cell);
        }
        for cell in had.into_iter().filter(|c| !held.contains(c)) {
            tree.remove(cell);
        }
    }
}

/// A grid is sorted and filtered, the second time while its cells still go: each cell goes on from
/// where it is, as fast as it went, also into another row. The plate and the look of focus go along.
#[test]
fn the_cells_of_a_grid_go_to_their_new_places() {
    for k in [1.0, 1.35] {
        let (mut tree, scroll, _) = list(0);
        let grid = tree.create(Kind::Column);
        tree.set(grid, Attr::Gap(Some(10.0)));
        tree.set(grid, Attr::MovesChildren(true));
        tree.append(scroll, grid);
        let all: Vec<_> = (0..12).collect();
        deal(&mut tree, grid, &all, 4);
        let mut w = walk(tree, k);
        w.act(|t| assert!(t.focus_on("cell 4", &mut |_, _| false)));
        w.settle();
        let sorted = [4, 11, 0, 7, 3, 9, 1, 5, 10, 2, 8, 6];
        for (order, ms) in [(&sorted[..], 70), (&[3, 9, 4, 0, 10][..], 50), (&all, 0)] {
            w.act(|t| deal(t, grid, order, 4));
            for n in 0..ms {
                w.run(1);
                assert_eq!(w.tree.done.layouts, usize::from(n == 0));
                let (on, plate) = (place(&w.tree, "cell 4"), w.tree.plate_rect().unwrap().0);
                assert!((on.center() - plate.center()).length() < 0.01);
                assert_eq!(w.tree.focused().unwrap().0, "cell 4");
                assert_eq!(w.tree.node(w.tree.focus.unwrap()).lit, 1.0);
            }
        }
        arrives(&mut w);
        let at = place(&w.tree, "cell 4");
        let cell = |i: f64| (i * k).round() as f32;
        assert_eq!((at.left, at.top), (cell(110.0), cell(60.0)));
    }
}

/// How large its painter was last told to draw.
#[derive(Clone)]
struct Drawn(Rc<Cell<Rect>>);

impl PartialEq for Drawn {
    fn eq(&self, other: &Drawn) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Painter for Drawn {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), 50.0)
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, rect: Rect, _: f64, _: &Look) {
        self.0.set(rect);
    }
}

/// The cover in focus opens wide and the one before it closes, while focus goes on along the row: no
/// gap between two covers changes, a painter draws as wide as its cover is at that time, and the plate
/// lies on the cover.
#[test]
fn a_row_moves_aside_for_the_cover_that_opens() {
    use MenuDir::{Left, Right};
    for follow in [Follow::Start, Follow::Centre, Follow::AsNeeded] {
        let (tree, [row, _], cards) = page(9, follow);
        let mut w = Walk::new(tree, 1.0, false, JOLT);
        w.tree.set(row, Attr::MovesChildren(true));
        let covers = &cards[..9];
        let seen: Vec<_> = covers.iter().map(|_| Drawn(Rc::default())).collect();
        for (i, card) in covers.iter().enumerate() {
            let painter = Painted::new(seen[i].clone());
            w.tree.set(*card, Attr::Painter(Some(painter)));
            w.tree.set(*card, Attr::Id(Some(format!("cover {i}"))));
        }
        let open = |t: &mut Tree| {
            for card in covers {
                let wide = if t.focus == Some(*card) { 260.0 } else { 100.0 };
                t.set(*card, Attr::Width(Some(wide)));
            }
        };
        w.act(|t| t.reseat(&mut |_, _| false));
        w.act(open);
        w.settle();
        for (dir, ms) in [
            (Right, 80),
            (Right, 50),
            (Left, 120),
            (Right, 30),
            (Right, 900),
            (Right, 60),
            (Left, 900),
        ] {
            w.go(dir);
            w.act(open);
            for n in 0..ms {
                w.run(1);
                assert_eq!(w.tree.done.layouts, usize::from(n == 0));
                let at: Vec<_> = covers.iter().map(|c| w.tree.on_screen(*c)).collect();
                for pair in at.windows(2) {
                    let gap = pair[1].left - pair[0].right;
                    assert!((gap - 20.0).abs() < 0.3, "{follow:?}: {gap} at {n}");
                }
                for (at, seen) in at.iter().zip(&seen).filter(|(at, _)| at.right > 0.0) {
                    let drawn = seen.0.get().width();
                    assert!(at.left > 400.0 || (drawn - at.width()).abs() < 0.01);
                }
            }
        }
        assert!(!w.tree.animating());
        assert_eq!(w.tree.focus, Some(cards[3]));
        // The plate rests on the cover, and stays on each side of it.
        for (wide, ms) in [(150.0, 70), (260.0, 900)] {
            w.tree.set(cards[3], Attr::Width(Some(wide)));
            w.run(ms);
        }
        let (on, plate) = (w.tree.on_screen(cards[3]), w.tree.plate_rect().unwrap().0);
        assert_eq!((on.width(), plate), (260.0, on));
    }
}

/// A column that joins has the others move aside, and gives each less room: what stands in one goes
/// along with its sides. Words keep the width that they were broken for.
#[test]
fn what_stands_in_a_column_goes_along_with_its_sides() {
    let mut tree = Tree::default();
    let row = tree.create(Kind::Row);
    tree.set(row, Attr::Fill(true));
    tree.set(row, Attr::Gap(Some(20.0)));
    tree.set(row, Attr::MovesChildren(true));
    tree.append(tree.root(), row);
    let column = |tree: &mut Tree| {
        let column = tree.create(Kind::Column);
        tree.set(column, Attr::Grow(true));
        tree.set(column, Attr::Center(true));
        let face = block(tree, 50.0);
        tree.set(face, Attr::Fill(true));
        tree.append(column, face);
        let text = tree.create(Kind::Text(Type::BODY, Tone::TEXT));
        let words = tree.create(Kind::Str("A name".into(), Type::BODY, Tone::TEXT));
        tree.append(text, words);
        tree.append(column, text);
        (column, face, words)
    };
    let [a, b] = [column(&mut tree), column(&mut tree)];
    tree.append(row, a.0);
    tree.append(row, b.0);
    let mut w = walk(tree, 1.0);
    assert_eq!(
        w.tree.on_screen(b.1),
        Rect::from_xywh(210.0, 0.0, 190.0, 50.0)
    );
    let words = w.tree.on_screen(b.2).width();
    for ms in [90, 0] {
        let new = column(&mut w.tree).0;
        w.act(|t| t.insert(b.0, new, false));
        let mut last = f32::MAX;
        for _ in 0..ms {
            w.run(1);
            for (column, face, text) in [a, b] {
                let [column, face, text] = [column, face, text].map(|n| w.tree.on_screen(n));
                assert!((column.left - face.left).abs() < 0.01);
                assert!((column.right - face.right).abs() < 0.01);
                let off = text.center_x() - column.center_x();
                assert!(off.abs() < 1.5, "in the middle: {off}");
                assert_eq!(text.width(), words);
            }
            let wide = w.tree.on_screen(a.0).width();
            assert!(wide <= last, "{wide} {last}");
            last = wide;
        }
    }
    arrives(&mut w);
    assert_eq!(w.tree.on_screen(a.1), Rect::from_xywh(0.0, 0.0, 85.0, 50.0));
}

/// Under Reduce Motion all stands at its new place in the first frame, also what was on its way there.
#[test]
fn reduce_motion_puts_each_child_at_its_place_at_once() {
    let (tree, _, rows) = rows(5, true);
    let mut w = walk(tree, 1.0);
    let tops = |t: &Tree| [1, 2, 3, 4].map(|i| t.on_screen(rows[i]).top);
    w.act(|t| t.set(rows[1], Attr::Painter(Some(Painted::new(Block(90.0))))));
    w.run(40);
    assert!(tops(&w.tree)[1] < 135.0);
    let mut tree = w.tree;
    frame_reduced(&mut tree);
    assert_eq!(tops(&tree), [50.0, 140.0, 190.0, 240.0]);
    tree.insert(rows[1], rows[4], false);
    frame_reduced(&mut tree);
    assert_eq!(tops(&tree), [100.0, 190.0, 240.0, 50.0]);
    let on = tree.focus.unwrap();
    assert_eq!(tree.plate_rect().unwrap().0, tree.on_screen(on));

    let (mut tree, [row, _], cards) = page(6, Follow::Start);
    tree.set(row, Attr::MovesChildren(true));
    rest_after(&mut tree, &[MenuDir::Right; 2]);
    let was = tree.on_screen(cards[2]).left;
    tree.set(cards[2], Attr::Width(Some(260.0)));
    tree.remove(cards[0]);
    frame_reduced(&mut tree);
    let lefts = [1, 2, 3].map(|i| tree.on_screen(cards[i]).left);
    assert_eq!(lefts, [was - 120.0, was, was + 280.0]);
}

/// Nothing sets out in a first layout, with another size or scale of the tree, with a scroll, or when
/// the container goes elsewhere with all it holds. A part that is hidden stands at its new places once
/// it is back.
#[test]
fn only_another_place_in_the_container_moves_a_child() {
    let (mut tree, scroll, rows) = rows(20, true);
    let held = tree.child(scroll, 0);
    let above = named(&mut tree, "above", None);
    tree.insert(held, above, false);
    let stands = |tree: &Tree, what: &str| {
        for row in &rows {
            if tree.nodes.get_node_context(*row).is_some() {
                assert_eq!(tree.node(*row).moved.by, (0.0, 0.0), "{what}");
                assert!(tree.node(*row).motion.is_none(), "{what}");
            }
        }
    };
    frame(&mut tree);
    stands(&tree, "a first layout");
    for (size, k) in [
        ((500.0, 300.0), 1.0),
        ((500.0, 280.0), 1.5),
        ((400.0, 300.0), 1.0),
    ] {
        frame_at(&mut tree, size, k);
        assert_eq!(tree.done.layouts, 1);
        stands(&tree, "a room");
    }
    drag(&mut tree, -120.0);
    frame(&mut tree);
    assert_eq!(tree.on_screen(rows[0]).top, 50.0 - 120.0);
    stands(&tree, "a scroll");
    tree.set(above, Attr::Painter(Some(Painted::new(Block(83.4)))));
    frame(&mut tree);
    assert_eq!(tree.done.layouts, 1);
    stands(&tree, "a place of the whole");

    tree.set(held, Attr::Shown(false));
    for _ in 0..60 {
        frame(&mut tree);
    }
    tree.remove(rows[0]);
    frame(&mut tree);
    stands(&tree, "a part that is hidden");
    tree.remove(rows[1]);
    tree.set(held, Attr::Shown(true));
    frame(&mut tree);
    stands(&tree, "a part that is back");
}

/// A pointer finds a row where it is drawn, and one that takes no focus of its own hears how large it
/// is there.
#[test]
fn a_pointer_finds_a_child_where_it_is_drawn() {
    let (mut tree, _, rows) = rows(5, true);
    frame(&mut tree);
    tree.insert(rows[0], rows[4], false);
    for _ in 0..4 {
        frame(&mut tree);
    }
    let at = tree.on_screen(rows[1]);
    assert!(at.top > 55.0 && at.top < 95.0, "{at:?}");
    assert_eq!(tree.places.rect(tree::id(rows[1])), Some(at));
    assert_eq!(hit(&tree, 10.0, at.bottom - 1.0), Some(rows[1]));
}

/// A card that has a way out leaves in its place while the others close the gap, and one that comes
/// back before it has left goes on from there to where it now belongs.
#[test]
fn the_others_close_up_while_a_child_leaves() {
    for follow in [Follow::Start, Follow::Centre] {
        let (mut tree, [row, _], cards) = page(6, follow);
        tree.set(row, Attr::MovesChildren(true));
        for (i, card) in cards[..6].iter().enumerate() {
            tree.set(*card, Attr::Id(Some(format!("card {i}"))));
            tree.set(*card, Attr::Exit(Some(Absent::FADED)));
        }
        let mut w = Walk::new(tree, 1.0, false, JOLT);
        w.settle();
        w.act(|t| t.remove(cards[1]));
        w.run(60);
        assert!(w.tree.node(cards[1]).moved.opacity < 0.9);
        let new = named(&mut w.tree, "card 1", Some(100.0));
        w.tree.set(new, Attr::Exit(Some(Absent::FADED)));
        w.act(|t| t.insert(cards[3], new, false));
        w.settle();
        assert!(w.tree.leaving.is_empty());
        let edge = Frame::default().edge(1.0) as f32;
        assert_eq!(place(&w.tree, "card 1").left, edge + 240.0);
        assert_eq!(place(&w.tree, "card 2").left, edge + 120.0);
    }
}

/// The titles of a library in rows of three, as a screen has them: a window holds the rows in view, and
/// a cell is called by its title. What tells the cells of a row apart is the title too, or the column.
#[component]
fn Library(titles: Vec<usize>, by_column: bool) -> Element {
    let mut span = use_signal(Span::default);
    let count = titles.len().div_ceil(3);
    let cells = |r: usize| {
        let row = titles.chunks(3).nth(r).unwrap_or_default();
        let key = |(column, title)| (if by_column { column } else { title }, title);
        row.iter().copied().enumerate().map(key).collect::<Vec<_>>()
    };
    rsx! {
        scroll { grow: true,
            window {
                moves_children: true,
                count,
                extent: 50,
                gap: 10,
                onrange: move |e: crate::view::prelude::Event<Span>| span.set(*e.data()),
                for r in span().with(0, count) {
                    row { key: "{r}", at: r, gap: 10,
                        for (key, title) in cells(r) {
                            row {
                                key: "{key}",
                                id: "{title}",
                                focusable: 4.0,
                                width: 100,
                                height: 50,
                                text { "{title}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A screen sorts and filters its library: each title in view goes to its new place, whichever node
/// shows it there, and the plate jumps with none of them.
#[test]
fn a_screen_sorts_its_library() {
    for by_column in [false, true] {
        let mut host = Host::new(Library);
        let mut rules = Rules::new(1.0, false, JOLT);
        let ui = Frame::default();
        let rect = Rect::from_wh(400.0, 300.0);
        let canvas = skia_safe::utils::new_null_canvas();
        let mut run = |titles: &[usize], ms: usize| {
            let props = LibraryProps {
                titles: titles.to_vec(),
                by_column,
            };
            for n in 0.. {
                crate::render::frame_begins();
                let step = |_: &mut Host<LibraryProps>, (): ()| props.clone();
                let (host, first) = (&mut host, props.clone());
                FONTS.with(|f| {
                    Host::frame(host, |h| h, first, &canvas, &ui, f, rect, 1.0, DT, step);
                });
                let drew = host.tree().stand();
                let broken = rules.frame(drew.into_iter().map(|d| (d.1, d.2, d.3)));
                assert!(broken.is_empty(), "{broken:?} at {n} ms");
                if n == ms || !host.tree().animating() {
                    break;
                }
                assert!(n == 0 || host.tree().last() == tree::Work::default());
            }
            host.tree().stand()
        };
        let all: Vec<_> = (0..60).collect();
        run(&all, 2000);
        let mixed: Vec<_> = (0..60).map(|i| (i * 7) % 60).collect();
        let was = run(&mixed, 0);
        // Title 7 comes from the third row to the first.
        let row = |all: &[(u64, String, Rect, f32)]| {
            let seven = all.iter().find(|d| d.1 == "7").expect("in view");
            (seven.2.center_y() / 60.0).floor()
        };
        assert_eq!(row(&was), 2.0);
        run(&mixed, 70);
        let few: Vec<_> = mixed.iter().copied().filter(|t| t % 2 == 1).collect();
        run(&few, 40);
        let rests = run(&mixed, 2000);
        assert_eq!(row(&rests), 0.0);
    }
}
