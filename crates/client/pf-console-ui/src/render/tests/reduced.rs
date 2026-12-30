//! Reduce Motion: what stands in place of each kind of motion that [`crate::anim`] names.
//!
//! Travel jumps, and a child that gets another place with it: `a_list_and_a_centred_row_jump_under_reduce_motion`,
//! `reduce_motion_puts_each_child_at_its_place_at_once`. What arrives or leaves only fades:
//! `a_node_under_reduce_motion_only_fades_in`. No picture flies: `under_reduce_motion_nothing_flies`. A
//! spinner turns on: `a_painter_says_what_it_does_under_reduce_motion`. The push of a page is
//! `reduce_motion_freezes_the_field_and_shortens_the_transition`, of the shell. The rest is here.

use super::*;
use crate::anim::PRESS_SCALE;

/// The dip of what is pressed.
#[test]
fn a_press_does_not_dip() {
    for (reduced, dips) in [(false, true), (true, false)] {
        let (mut tree, _, _) = list(3);
        let draw = if reduced { frame_reduced } else { frame };
        draw(&mut tree);
        tree.press();
        draw(&mut tree);
        let scale = tree.plate.press_scale();
        assert_eq!(scale < 1.0, dips, "{scale}");
        assert!(f64::from(scale) >= PRESS_SCALE);
    }
}

/// The recoil of a refused move. The pulse says all the same that it was refused.
#[test]
fn a_refused_move_only_pulses() {
    for reduced in [false, true] {
        let (mut tree, _, _) = list(3);
        let draw = if reduced { frame_reduced } else { frame };
        draw(&mut tree);
        let up = MenuEvent::Move(MenuDir::Up);
        let pulse = tree.menu(up, &mut |_, _| false);
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));
        draw(&mut tree);
        assert_eq!(tree.bump.pos == 0.0, reduced);
    }
}

/// A finger's scroll. A fling runs on, but the scroll ends at its end: a drag does not stretch it, a
/// fling does not run over it, and nothing springs back. That the finger got there is still said.
#[test]
fn a_scroll_stops_at_its_end() {
    use PointerKind::{Fling, Pan, PanStart};
    let (mut tree, scroll, _) = list(30);
    frame_reduced(&mut tree);
    let offset = |tree: &mut Tree| tree.scrolled(scroll).unwrap().scroll.offset;
    let send = |tree: &mut Tree, kind| {
        tree.pan(at(200.0, 150.0, kind), &mut |_, _| false);
    };
    send(&mut tree, PanStart { horizontal: false });
    send(&mut tree, Pan { dx: 0.0, dy: 90.0 });
    frame_reduced(&mut tree);
    assert_eq!(offset(&mut tree), 0.0, "it is not stretched");
    assert!(tree.take_past_end());
    send(
        &mut tree,
        Fling {
            vx: 0.0,
            vy: -900.0,
        },
    );
    let mut last = 0.0;
    for _ in 0..10 {
        frame_reduced(&mut tree);
        assert!(offset(&mut tree) > last, "it runs on");
        last = offset(&mut tree);
    }
    assert!(!tree.take_past_end());
    send(&mut tree, PanStart { horizontal: false });
    send(
        &mut tree,
        Fling {
            vx: 0.0,
            vy: -9000.0,
        },
    );
    let mut way = Vec::new();
    for _ in 0..60 {
        frame_reduced(&mut tree);
        way.push(offset(&mut tree));
    }
    let end = *way.last().unwrap();
    assert!(way.iter().all(|o| *o <= end), "never past {end}: {way:?}");
    assert!(tree.take_past_end());
    assert!(!tree.animating());
}
