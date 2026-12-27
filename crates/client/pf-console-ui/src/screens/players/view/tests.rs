use super::*;
use crate::screens::players::tests::{bed, four_sides, Bed, RIGHT};
use pf_client_core::menu_nav::{MenuDir, MenuEvent};

/// Each side's heading, and which of the row's cards is its first.
fn heads(b: &mut Bed) -> Vec<(Heading, usize)> {
    let board = b.with(|s, ctx, _| s.props(ctx));
    let last = board.groups.len() - 1;
    let mut first = 0;
    let head = |(i, side): (usize, Side)| {
        let cards = side.cards.len();
        first += cards;
        let heading = Heading {
            title: side.title,
            plays: side.plays,
            cards,
            last: i == last,
        };
        (heading, first - cards)
    };
    board.groups.into_iter().enumerate().map(head).collect()
}

/// A split board in the Deck's quarter, the least quarter and 1080p, walked to its end, at every
/// frame of the walk: the groups stand one gap apart, a heading stays between the column's left
/// and a control gap before the side's right edge, and a heading that shows holds its side's
/// name whole. Focus on a card whose group and heading stand whole moves nothing.
#[test]
fn side_headings_keep_to_their_room() {
    let fonts = crate::theme::build_fonts().unwrap();
    let rooms = [
        (640.0, 400.0, 0.9),
        (534.0, 450.0, 0.9),
        (1920.0, 1080.0, 1.35),
    ];
    let walk = |lang: &str, (w, h, k): (f32, f32, f64)| {
        let (pads, split) = four_sides();
        let mut b = bed(Platform::Desktop, &pads);
        (b.k, b.split) = (k, Some(split));
        b.rect = Rect::from_xywh(0.0, 88.0 * k as f32, w, h - 174.0 * k as f32);
        let (edge, at) = (b.ui.edge(k), format!("{lang} {w}x{h}"));
        let gap = space::CONTROL_GAP * k;
        let column = (edge, f64::from(w) - gap);
        let heads = heads(&mut b);
        assert_eq!(heads.len(), 4, "{at}");
        let (mut drawn, mut scrolled, dot) = (0, false, dot_width(&fonts, k));
        // Focus is on the first controller, which this side does not have.
        b.drive(&[MenuEvent::Move(MenuDir::Left)]);
        b.settle();
        for next in 1..=pads.len() {
            let before = b.cards();
            let (h, first) = &heads[next.min(pads.len() - 1)];
            let left = f64::from(before[*first].left);
            let right = f64::from(before[first + h.cards - 1].right);
            let whole =
                left >= edge && right.max(left + head_width(&fonts, h, k).0) <= f64::from(w) - edge;
            b.drive(&[RIGHT]);
            for _ in 0..90 {
                b.frames(1);
                let rects = b.cards();
                scrolled |= f64::from(rects[0].left) < edge - 1.0;
                let gaps: Vec<f32> = (heads.iter().skip(1))
                    .map(|(_, first)| rects[*first].left - rects[first - 1].right)
                    .collect();
                assert!(
                    gaps.iter().all(|g| (g - gaps[0]).abs() < 1.01),
                    "{at}: {gaps:?}"
                );
                for (h, first) in &heads {
                    let left = rects[*first].left.into();
                    let Some(r) = h.place(&fonts, &b.ui, left, b.rect, k) else {
                        continue;
                    };
                    drawn += 1;
                    assert!(
                        r.x >= column.0 - 0.01 && r.end <= column.1 + 0.01,
                        "{at}: {} to {}",
                        r.x,
                        r.end
                    );
                    let name = width(&fonts, Kind::Band, false, h.title, k);
                    assert!(r.name_end - r.x >= name - 0.01, "{at}: {}", h.title);
                    // A note shows at least half of itself, or the dot alone, or nothing.
                    let note = r.end - r.name_end - gap;
                    let full = head_width(&fonts, h, k).1;
                    assert!(
                        note <= dot + 0.01 || note >= full / 2.0 - 0.01,
                        "{at}: {} note {note} of {full}",
                        h.title
                    );
                }
            }
            // What stands is drawn, also where its first card has left the view. Whether it stands
            // is up to where it is between two pixels.
            let (runs, rects) = b.read();
            for (h, first) in &heads {
                let [near, far] = [-0.5, 0.5].map(|by| {
                    let left = f64::from(rects[*first].left) + by;
                    h.place(&fonts, &b.ui, left, b.rect, k).is_some()
                });
                let drawn = runs.iter().any(|r| r.text == h.title);
                assert!(drawn == near || drawn == far, "{at}: {}", h.title);
            }
            if whole && next < pads.len() {
                assert_eq!(b.cards(), before, "{at}: {next} stood whole");
            }
        }
        assert!(drawn >= pads.len() * 90, "{at}: {drawn} headings");
        // The quarters are narrower than the row: the walk scrolls the board.
        assert!(scrolled || w > 1000.0, "{at}: never scrolled");
    };
    for lang in ["en", "de", "fr"] {
        pf_l10n::with_language(lang, || rooms.into_iter().for_each(|room| walk(lang, room)));
    }
}
