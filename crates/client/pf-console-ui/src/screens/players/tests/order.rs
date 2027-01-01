//! The places of the order beside the columns that they take the place of.

use super::*;
use crate::screens::change_order::ChangeOrderScreen;

/// The order with `waits` as the number whose turn it is, between the same bars as [`bed`].
fn order(pads: &[PadInfo], split: Option<&Split>, waits: u8) -> Testbed<Hosted<ChangeOrderScreen>> {
    let mut bed = Testbed::new(Hosted::of(ChangeOrderScreen), &[]);
    let pads = pads.iter().cloned();
    bed.pads = pads
        .map(|p| PadInfo {
            waits_on: Some(waits),
            ..p
        })
        .collect();
    bed.split = split.cloned();
    bed.rect = Rect::from_xywh(0.0, 104.0, 1280.0, 604.0);
    bed.settle();
    bed
}

fn numbered(n: u8) -> Vec<PadInfo> {
    (1..=n)
        .map(|i| PadInfo {
            id: i.to_string(),
            ..player(
                &format!("Jonas's controller {i}"),
                Some(i),
                PadLink::Bluetooth,
            )
        })
        .collect()
}

/// Every place stands where the column of a controller stood, also under headings, so that the page
/// does not jump as the order opens.
#[test]
fn each_place_stands_where_a_controller_did() {
    let (sided, split) = four_sides();
    let mut cases: Vec<(Vec<PadInfo>, Option<Split>)> =
        (1..=8).map(|n| (numbered(n), None)).collect();
    cases.push((sided, Some(split)));
    for (pads, split) in cases {
        let mut tab = Testbed::new(Hosted::of(PlayersScreen::default()), &[]);
        tab.pads = pads.clone();
        tab.split = split.clone();
        tab.rect = Rect::from_xywh(0.0, 104.0, 1280.0, 604.0);
        tab.settle();
        let was = tab.columns();
        let mut order = order(&pads, split.as_ref(), 1);
        let stands = order.screen.tree().stand();
        for (i, was) in was.iter().take(pads.len()).enumerate() {
            let is = ground(&stands, &format!("column place {}", i + 1));
            assert_eq!(is, *was, "{} controllers, place {}", pads.len(), i + 1);
        }
    }
}

/// With more places than fit, the one whose turn it is stands whole, in the longest words of every
/// language. The rest of the row runs past the edge.
#[test]
fn the_place_whose_turn_it_is_stands_whole() {
    for lang in ["en", "de", "es", "fr", "it", "pt-BR"] {
        pf_l10n::with_language(lang, || {
            for waits in 1..=8 {
                let mut order = order(&numbered(8), None, waits);
                let stands = order.screen.tree().stand();
                let on = ground(&stands, &format!("column place {waits}"));
                assert!(on.left >= 40.0 && on.right <= 1240.0, "{waits}: {on:?}");
                crate::textprobe::begin();
                order.frames(1);
                let runs = crate::textprobe::end();
                let prompt = runs.iter().filter(|r| r.x0 >= on.left && r.x0 < on.right);
                let words: Vec<_> = prompt.map(|r| r.text.trim()).collect();
                let says = pf_l10n::console::console_change_order_prompt();
                assert!(words.join(" ").contains(says), "{lang} {waits}: {words:?}");
                assert!(runs
                    .iter()
                    .all(|r| !(r.x0 >= on.left && r.x0 < on.right) || r.x1 <= on.right));
            }
        });
    }
}

/// OK ends it from the place that has focus and from none, once everyone has pressed.
#[test]
fn ok_ends_it_at_every_turn() {
    for waits in 1..=9 {
        let mut order = order(&numbered(8), None, waits);
        assert_eq!(
            order.hints(),
            [
                crate::glyphs::HintKey::Confirm,
                crate::glyphs::HintKey::Back
            ]
        );
        order.pad(OK);
        assert_eq!(order.fx.cmds, [PadAction::OrderDone.command("")], "{waits}");
        assert!(matches!(order.fx.nav, Some(Nav::Pop)), "{waits}");
    }
}
