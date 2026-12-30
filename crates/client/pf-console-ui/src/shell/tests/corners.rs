//! A rounded rectangle in the corner of a rounded rectangle shares its centre: the outer corner
//! is `corner::nest(inner corner, inset)`, and the inset is one length on every side the inner
//! shape meets. Read from what the kit draws, not from its constants. A sheet's rows stand in
//! the list's own column, far from the card's corners, so no sheet is drawn here.

use super::board::trio;
use super::dump_sides_map::{self as map, Case};
use super::{finish_motion, shell, Shell};
use crate::console::Viewport;
use crate::dump::Dump;
use crate::screens::home::HomeScreen;
use crate::screens::pad_menu::{PadMenuScreen, Row};
use crate::screens::Screen;
use crate::shell::Tab;
use crate::theme::corner;
use crate::theme::shapes::{self, Shape};
use crate::view::Hosted;
use pf_client_core::menu_nav::PadInfo;

/// A device px of slack for the rounding between a layout and a draw.
const SLACK: f32 = 1.0;

/// The sizes drawn, px and scale: the Deck whole and a side of four on it.
const SIZES: [((i32, i32), Option<f64>); 2] = [((1280, 800), None), ((640, 400), Some(0.9))];

/// A capsule's corner is half its height: it follows no rule.
fn capsule(s: &Shape) -> bool {
    s.corner >= s.rect.width().min(s.rect.height()) / 2.0 - SLACK
}

/// The smallest of `all` that holds `inner` with room on every side.
fn holder(all: &[Shape], inner: &Shape) -> Option<Shape> {
    let holds = |o: &Shape| {
        let (o, i) = (o.rect, inner.rect);
        let room = [
            i.left - o.left,
            i.top - o.top,
            o.right - i.right,
            o.bottom - i.bottom,
        ];
        room.iter().all(|r| *r > SLACK / 2.0)
    };
    let area = |s: &Shape| s.rect.width() * s.rect.height();
    (all.iter().filter(|o| holds(o)).copied()).min_by(|a, b| area(a).total_cmp(&area(b)))
}

/// What is wrong with `inner` in `outer`, or `None` where the rule does not hold it. The rule
/// holds an inner shape whose corner lies in the outer's: two neighbouring sides nearer the
/// outer's edge than the outer's corner. A row in the middle of a list is not held.
fn nesting(outer: &Shape, inner: &Shape) -> Option<Option<String>> {
    let (o, i) = (outer.rect, inner.rect);
    let room = [
        i.left - o.left,
        i.top - o.top,
        o.right - i.right,
        o.bottom - i.bottom,
    ];
    let reach = room.map(|r| r < outer.corner);
    let corner = (0..4).find(|&n| reach[n] && reach[(n + 1) % 4])?;
    let inset = room[corner];
    if (0..4).any(|n| reach[n] && (room[n] - inset).abs() > SLACK) {
        return Some(Some(format!(
            "insets {room:?} differ where it meets the edge"
        )));
    }
    let want = corner::nest(f64::from(inner.corner), f64::from(inset)) as f32;
    Some(((outer.corner - want).abs() > SLACK).then(|| {
        format!(
            "corner {:.1} px, nest({:.1}, {inset:.1}) = {want:.1}",
            outer.corner, inner.corner
        )
    }))
}

/// Every rounded shape of the frame drawn between `begin` and here, and each focused element
/// with its corner.
fn drawn() -> Vec<Shape> {
    let mut all = shapes::end();
    let targets = crate::render::drawn().into_iter().map(|d| Shape {
        rect: d.rect,
        corner: d.corner,
    });
    all.extend(targets);
    all
}

/// Each pair of the frame `judge` holds: a rounded shape, the smallest that holds it, and what
/// is wrong.
fn pairs(all: &[Shape], judge: Judge) -> Vec<(Shape, Shape, Option<String>)> {
    let rounded: Vec<Shape> = all.iter().filter(|s| !capsule(s)).copied().collect();
    (rounded.iter())
        .filter_map(|inner| Some((holder(&rounded, inner)?, *inner)))
        .filter_map(|(outer, inner)| Some((outer, inner, judge(&outer, &inner)?)))
        .collect()
}

/// What is wrong with an inner shape in an outer one, or `None` where the rule does not hold it.
type Judge = fn(&Shape, &Shape) -> Option<Option<String>>;

/// A tag in a corner of a card or a cell stands as far from the one edge of that corner as from
/// the other. A tag less than its own width from both edges stands in the corner; the tags
/// after it in a row do not.
fn square_in_its_corner(outer: &Shape, inner: &Shape) -> Option<Option<String>> {
    let (o, i) = (outer.rect, inner.rect);
    let side = (i.left - o.left).min(o.right - i.right);
    let end = (i.top - o.top).min(o.bottom - i.bottom);
    let cornered = side.max(end) < i.width();
    let wrong = (side - end).abs() > SLACK;
    (tag_in_a_corner(outer, inner) && cornered)
        .then(|| wrong.then(|| format!("insets {side:.1} and {end:.1} px")))
}

/// A player's tag in the corner of a card or a cell: a square more than twice as short as
/// what holds it. A chip's tags fill the chip's height.
fn tag_in_a_corner(outer: &Shape, inner: &Shape) -> bool {
    let (o, i) = (outer.rect, inner.rect);
    (i.width() - i.height()).abs() < SLACK && o.height() > 2.0 * i.height()
}

/// Settled frames of `s` at `size`, then the shapes of one more.
fn settled(
    s: &mut Shell,
    (size, scale): ((i32, i32), Option<f64>),
    pads: &[PadInfo],
) -> Vec<Shape> {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
    let viewport = Viewport {
        scale,
        ..Viewport::plain(size.0 as u32, size.1 as u32)
    };
    let name = pads.first().map(|p| p.name.as_str());
    let pref = pads.first().map(|p| p.pref);
    for _ in 0..60 {
        s.render_in(surface.canvas(), &viewport, &fonts, name, pref, pads);
    }
    shapes::begin();
    s.render_in(surface.canvas(), &viewport, &fonts, name, pref, pads);
    drawn()
}

/// The scenes: what each draws, and the least count of nested pairs and of tags in a corner.
fn scenes(size: ((i32, i32), Option<f64>)) -> Vec<(&'static str, Vec<Shape>, [usize; 2])> {
    let pads = trio();
    let mut out = Vec::new();
    // The board: its cards with their tags, and the chip with its tags.
    let (mut s, _c, _l) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    assert!(s.switch_tab(Tab::Players));
    finish_motion(&mut s);
    out.push(("the board", settled(&mut s, size, &pads), [1, 3]));
    // A controller's menu: its card and its rows.
    let rows = vec![Row::Player, Row::Identify, Row::ChangeOrder, Row::Forget];
    let menu = Screen::PadMenu(Hosted::of(PadMenuScreen::new(&pads[1], rows)));
    let (mut s, _c, _l) = shell(vec![Screen::Home(HomeScreen::new()), menu]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    out.push(("a controller's menu", settled(&mut s, size, &pads), [1, 0]));
    // The map's cells and their tags, with one side, two and four. Its title and its keys keep the
    // cells out of the sheet's corners.
    let rig = map::Rig::new(Dump::probe(size.0, size.1));
    for (name, n) in [("the map of one side", 1), ("of two", 2), ("of four", 4)] {
        let mut m = Case::new(n, n as u8).open(&rig);
        m.draw(map::SETTLE);
        shapes::begin();
        m.draw(1);
        out.push((name, drawn(), [0, n]));
    }
    out
}

/// What `judge` finds wrong in every scene at every size, and each scene where it holds fewer
/// pairs than the scene's `least[which]`.
fn check(judge: Judge, which: usize) -> String {
    crate::textprobe::set_bare(true);
    let mut report = String::new();
    for size in SIZES {
        let ((w, h), _) = size;
        for (scene, all, least) in scenes(size) {
            let at = format!("{scene} at {w}x{h}");
            let pairs = pairs(&all, judge);
            for (outer, inner, wrong) in &pairs {
                if let Some(wrong) = wrong {
                    report += &format!("{at}: {:?} in {:?}: {wrong}\n", inner.rect, outer.rect);
                }
            }
            if pairs.len() < least[which] {
                let (n, least) = (pairs.len(), least[which]);
                report += &format!("{at}: the rule holds {n} pairs, {least} expected\n");
            }
        }
    }
    crate::textprobe::set_bare(false);
    report
}

/// A controller's menu and its rows, the chip and its tags.
#[test]
fn nested_corners_share_a_centre() {
    let nested = |o: &Shape, i: &Shape| (!tag_in_a_corner(o, i)).then(|| nesting(o, i)).flatten();
    let report = check(nested, 0);
    assert!(report.is_empty(), "\n{report}");
}

/// A tag in a board card's corner and in a map cell's. A player's tag keeps its own shape
/// everywhere, so the card does not nest on it; it stands square in the card's corner.
#[test]
fn a_tag_stands_square_in_its_corner() {
    let report = check(square_in_its_corner, 1);
    assert!(report.is_empty(), "\n{report}");
}
