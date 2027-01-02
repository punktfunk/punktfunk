use super::*;
use crate::motionprobe::DT;
use crate::pointer::PointerKind;
use crate::ring::tests::Moves;
use crate::ring::LABEL_H;
use crate::screens::{Nav, ScreenView as _};
use crate::testbed::Testbed;
use crate::theme::Frame;
use crate::view::Drawn;
use crate::widgets::picker;
use pf_client_core::menu_nav::MenuEvent::{self, Back, Confirm, Move, Secondary, Sector};
use skia_safe::{Point, Rect};
use MenuDir::{Down, Left, Right, Up};

type Bed = Testbed<Hosted<RingEditorScreen>>;

const COMBO: &str = r#"{"v":2,"ring":["stats","mic",null,null,null,null],
    "shortcuts":[{"id":"s1","label":"Desk","keys":["win","d"]}]}"#;

/// The editor of the ring that `blob` describes, on a desktop and at rest.
fn page(blob: &str) -> Bed {
    let mut bed = Testbed::new(Hosted::of(RingEditorScreen::new(Scope::Global)), &[]);
    bed.settings.overlay_actions = blob.into();
    bed.store = crate::store::SnapshotStore::new(bed.settings.clone(), Vec::new());
    bed.settle();
    bed
}

fn ring(bed: &Bed) -> Vec<Option<String>> {
    let cfg = ring_config(&bed.settings.overlay_actions, bed.device.platform);
    cfg.ring
        .iter()
        .map(|s| s.as_ref().map(SlotId::id))
        .collect()
}

/// The middle of disc `i`.
fn disc(bed: &mut Bed, i: usize) -> Point {
    let at = bed.screen.tree().parts()[i];
    Point::new(at.center_x(), at.center_y())
}

fn all(bed: &mut Bed, evs: &[MenuEvent]) {
    for ev in evs {
        bed.pad(*ev);
    }
}

#[test]
fn the_picker_marks_the_current_pick_and_empty_empties_the_slot() {
    let mut bed = page(COMBO);
    bed.pad(Confirm);
    bed.settle();
    let props = bed.with(|s, ctx, _| s.props(ctx));
    let (groups, current) = props.picker.expect("the picker");
    let rows = picker::rows(groups, &current);
    let (_, row) = rows.iter().find(|(id, _)| id == "stats").unwrap();
    assert_eq!(row.value.as_deref(), Some("Current"));
    assert_eq!(bed.spoken().as_deref(), Some("Statistics, Current"));
    assert_eq!(rows.last().map(|(id, _)| id.as_str()), Some(""));
    assert_eq!(rows[0].1.header, Some("Stream"));
    all(&mut bed, &vec![Move(Down); rows.len()]);
    bed.pad(Confirm);
    assert_eq!(
        ring(&bed)[0],
        None,
        "the empty entry's id is the empty slot"
    );
    assert_eq!(bed.screen.picking, None);
}

#[test]
fn the_editor_picks_lifts_and_swaps_without_ever_firing() {
    let mut bed = page(COMBO);
    assert_eq!(bed.screen.slot, 0, "a pad has somewhere to start");
    assert_eq!(bed.pad(Confirm), Some(MenuPulse::Open));
    assert_eq!(bed.screen.picking, Some(0));
    assert!(bed.fx.cmds.is_empty() && bed.fx.nav.is_none());
    bed.pad(Back);
    bed.pad(Secondary);
    assert!(bed.screen.carries());
    all(&mut bed, &[Move(Right), Move(Right), Confirm]);
    let after = [
        None,
        Some("mic".into()),
        Some("stats".into()),
        None,
        None,
        None,
    ];
    assert_eq!(ring(&bed), after);
    assert!(!bed.screen.carries());
    bed.pad(Secondary);
    assert!(
        matches!(bed.pad(Back), Some(MenuPulse::Back)),
        "B puts it down"
    );
    assert!(!bed.screen.carries() && bed.fx.nav.is_none());
    bed.pad(Back);
    assert!(
        matches!(bed.fx.nav, Some(Nav::Pop)),
        "with nothing lifted B is the screen's"
    );
}

#[test]
fn the_editor_takes_a_click_as_a_pick_and_a_carry_as_a_swap() {
    use PointerKind::{Cancel, Move, Press, Release};
    let mut bed = page(COMBO);
    let (from, to) = (disc(&mut bed, 0), disc(&mut bed, 1));
    let near = |at: Point, x: f32, y: f32| Point::new(at.x + x, at.y + y);
    let beside = near(from, 60.0, -10.0);
    bed.point(beside, Press);
    bed.point(beside, Release);
    let none = !bed.screen.carries() && bed.screen.picking.is_none();
    assert!(none, "between the discs");
    assert!(bed.point(from, Press));
    assert_eq!(bed.fx.cue, None, "a disc may go along");
    assert!(bed.point(near(from, 2.0, 1.0), Release));
    assert_eq!(bed.fx.cue, Some(MenuPulse::Open));
    assert_eq!(bed.screen.picking, Some(0));
    bed.pad(Back);
    bed.settle();
    assert!(bed.point(from, Press));
    assert!(bed.point(near(from, 60.0, 40.0), Move));
    assert!(bed.screen.carries());
    bed.settle();
    assert!(bed.screen.tree().parts()[0].is_empty(), "under the pointer");
    assert!(bed.point(to, Release));
    let after = [
        Some("mic".into()),
        Some("stats".into()),
        None,
        None,
        None,
        None,
    ];
    assert_eq!(ring(&bed), after);
    assert!(!bed.screen.carries());

    // Let go beside the slots, or lost: it is back in its own.
    for end in [Release, Cancel] {
        bed.point(from, Press);
        bed.point(beside, Move);
        bed.point(beside, end);
        assert_eq!(ring(&bed), after);
        assert!(!bed.screen.carries() && bed.screen.picking.is_none());
    }
}

/// How far a pointer goes before it carries is a length on the glass, whatever the scale.
#[test]
fn a_carry_starts_at_the_same_length_on_every_display() {
    for (k, carries) in [(1.0, true), (2.0, false)] {
        let mut bed = page(COMBO);
        bed.k = k;
        bed.settle();
        let from = disc(&mut bed, 0);
        bed.point(from, PointerKind::Press);
        bed.point(Point::new(from.x + 15.0, from.y), PointerKind::Move);
        bed.point(Point::new(from.x + 15.0, from.y), PointerKind::Release);
        assert_eq!(bed.screen.picking.is_none(), carries, "15 px at {k}");
    }
}

#[test]
fn the_stick_points_at_a_slot_and_the_dpad_steps_only_when_it_lets_go() {
    let mut bed = page(COMBO);
    bed.pad(Sector(Some(2)));
    assert_eq!(bed.screen.slot, 2);
    bed.pad(Move(Left));
    assert_eq!(bed.screen.slot, 2, "held: the move is the stick's");
    bed.pad(Sector(None));
    assert_eq!(
        bed.screen.slot, 2,
        "the centre is inert here, so the slot stays"
    );
    bed.pad(Move(Left));
    assert_eq!(bed.screen.slot, 1);
    // Let go while the picker is up counts too.
    all(
        &mut bed,
        &[Sector(Some(4)), Confirm, Sector(None), Back, Move(Left)],
    );
    assert_eq!(bed.screen.slot, 3);
}

/// Down from the slot at the foot goes on to the rows, and up from the first of them goes back. A
/// stick pushed down does that with one push, and the step that comes along moves nothing more.
#[test]
fn the_ring_and_the_rows_are_one_way() {
    let mut bed = page(COMBO);
    all(&mut bed, &[Move(Down), Move(Down)]);
    assert_eq!(bed.focus().as_deref(), Some("s1"));
    all(&mut bed, &[Move(Down), Move(Up), Move(Up)]);
    assert_eq!(bed.focus().as_deref(), Some(RING));
    assert_eq!(bed.screen.slot, LOWEST);
    all(&mut bed, &[Sector(Some(LOWEST as u8)), Move(Down)]);
    assert_eq!(bed.focus().as_deref(), Some("s1"), "one push, one step");
    all(&mut bed, &[Move(Down)]);
    assert_eq!(bed.focus().as_deref(), Some("add"));
    // What is lifted has no place on the rows.
    let mut bed = page(COMBO);
    all(&mut bed, &[Move(Down), Secondary, Move(Down)]);
    assert_eq!(
        (bed.focus().as_deref(), bed.screen.slot),
        (Some(RING), LOWEST)
    );
}

/// A row opens the editor of its combination. Reset asks for a second press, and any other step
/// between takes that back.
#[test]
fn the_rows_open_an_editor_and_reset_on_a_second_press() {
    let mut bed = page(COMBO);
    all(&mut bed, &[Move(Down), Move(Down), Confirm]);
    let opened = |bed: &mut Bed| match bed.fx.nav.take() {
        Some(Nav::Push(on)) => matches!(*on, Screen::KeyComboEditor(_)),
        _ => false,
    };
    assert!(opened(&mut bed), "Desk");
    all(&mut bed, &[Move(Down), Confirm]);
    assert!(opened(&mut bed), "another one");
    all(&mut bed, &[Move(Down), Confirm, Move(Down), Confirm]);
    assert_eq!(bed.settings.overlay_actions, COMBO, "asked twice");
    all(&mut bed, &[Move(Up), Move(Down), Confirm]);
    assert_eq!(bed.settings.overlay_actions, COMBO, "and once more");
    all(&mut bed, &[Confirm]);
    assert_eq!(bed.settings.overlay_actions, "");
    assert!(bed.fx.toast.is_some());
}

/// Where the console's keyboard types into a stream, a row between Add and Reset opens the editor of the
/// keyboard row. With a key combination its button goes from that row too.
#[test]
fn the_keyboard_row_has_an_editor_and_loses_a_removed_combination() {
    const ROW: &str = r#"{"v":2,"ring":[null,null,null,null,null,null],
        "shortcuts":[{"id":"s1","label":"Desk","keys":["win","d"]}],
        "row":["key:tab","shortcut:s1","mic"]}"#;
    let mut bed = page(ROW);
    bed.device.platform = crate::platform::Platform::Switch;
    bed.settle();
    all(&mut bed, &[Move(Down); 4]);
    assert_eq!(bed.focus().as_deref(), Some("key row"));
    assert_eq!(bed.spoken().as_deref(), Some("Keyboard row"));
    bed.pad(Confirm);
    let opened = |bed: &mut Bed| match bed.fx.nav.take() {
        Some(Nav::Push(on)) => *on,
        _ => panic!("nothing opened"),
    };
    assert!(matches!(opened(&mut bed), Screen::KeyRowEditor(_)));
    bed.pad(Move(Down));
    assert_eq!(bed.focus().as_deref(), Some("reset"));

    all(&mut bed, &[Move(Up); 3]);
    bed.pad(Confirm);
    let Screen::KeyComboEditor(combo) = opened(&mut bed) else {
        panic!("Desk opens its editor");
    };
    let mut combo = Testbed::new(combo, &[]);
    combo.device = bed.device.clone();
    combo.store = crate::store::SnapshotStore::new(bed.settings.clone(), Vec::new());
    combo.settings = bed.settings.clone();
    combo.settle();
    for _ in 0..10 {
        combo.go(Down);
    }
    assert_eq!(combo.spoken().as_deref(), Some("Remove key combination"));
    combo.pad(Confirm);
    let cfg = ring_config(&combo.settings.overlay_actions, combo.device.platform);
    let row = cfg.row.expect("a row");
    let row: Vec<_> = row.iter().map(|b| b.id()).collect();
    assert_eq!(row, ["key:tab", "mic"]);
}

/// On a low screen the ring is smaller, and so is its label. The label's words are set at that size, so
/// it stands on whole pixels as anywhere.
#[test]
fn the_label_is_as_small_as_its_ring() {
    let mut bed = page(COMBO);
    let label = |bed: &mut Bed| {
        let all = bed.screen.tree().stand();
        all.into_iter().find(|s| s.1 == "label").unwrap().2
    };
    let whole = label(&mut bed);
    assert_eq!(whole.height(), LABEL_H.round());
    (bed.k, bed.rect) = (0.9, Rect::from_ltrb(0.0, 79.0, 960.0, 379.0));
    bed.settle();
    let small = label(&mut bed);
    let fit = view::fit(f64::MAX, 300.0 / 0.9);
    assert!(fit < 0.9, "{fit}");
    assert!((small.height() - LABEL_H * fit as f32 * 0.9).abs() <= 1.0);
    assert!(small.width() < whole.width() * 0.85, "{small:?} {whole:?}");
    for side in [small.left, small.top, small.right, small.bottom] {
        assert_eq!(side, side.round(), "{small:?}");
    }
}

/// Over the rows the ring's card is as wide as theirs, on half a window and on a phone.
#[test]
fn the_rings_card_is_as_wide_as_the_rows() {
    for wide in [710.0, 390.0] {
        let mut bed = page(COMBO);
        bed.rect.right = wide;
        bed.settle();
        let ring = bed.place(RING);
        all(&mut bed, &[Move(Down), Move(Down), Move(Down), Move(Down)]);
        bed.settle();
        let row = bed.screen.tree().focused().expect("a row has focus");
        assert_ne!(row.0, RING);
        let inset = crate::theme::space::LIST_INSET as f32;
        let card = (row.1.left - inset, row.1.right + inset);
        let off = (card.0 - ring.left).abs() + (card.1 - ring.right).abs();
        assert!(off < 2.0, "at {wide}: {ring:?} over {card:?}");
    }
}

/// The ring and its rows, a pick, a lift, a swap and the picker move by the rules, with inputs from
/// 50 to 300 ms apart, and beside each other on a low screen too.
#[test]
fn the_editor_moves_by_the_rules() {
    fn tell(bed: &mut Bed, msg: Msg) {
        bed.with(|s, ctx, fx| s.state_mut().step(msg, ctx, fx));
    }
    // An OK dips the plate at once, so the screen hears what it says and not the OK.
    let acts: [fn(&mut Bed); 18] = [
        |b| all(b, &[Sector(Some(1))]),
        |b| all(b, &[Sector(Some(2))]),
        |b| all(b, &[Sector(None)]),
        |b| all(b, &[Secondary]),
        |b| all(b, &[Move(Right)]),
        |b| tell(b, Msg::Slot),
        |b| all(b, &[Move(Down)]),
        |b| all(b, &[Move(Down)]),
        |b| all(b, &[Move(Down)]),
        |b| all(b, &[Move(Down)]),
        |b| tell(b, Msg::Choose(2)),
        |b| all(b, &[Move(Up)]),
        |b| all(b, &[Move(Up), Move(Up)]),
        |b| tell(b, Msg::Slot),
        |b| all(b, &[Move(Down)]),
        |b| all(b, &[Back]),
        |b| tell(b, Msg::Slot),
        |b| tell(b, Msg::Pick("mic".into())),
    ];
    crate::textprobe::set_bare(true);
    for (k, reduced) in [(1.35, false), (1.0, true)] {
        for (ms, high) in [(50, 800.0), (100, 520.0), (200, 800.0), (300, 520.0)] {
            let mut bed = page(COMBO);
            (bed.k, bed.dt, bed.rect.bottom) = (k, DT, high);
            bed.ui = Frame::new(bed.ui.ink, reduced, false, 0.0);
            let mut moves = Moves::new(k, reduced);
            let mut frame = |bed: &mut Bed, act: Option<fn(&mut Bed)>| {
                if let Some(act) = act {
                    moves.acted();
                    act(bed);
                }
                crate::render::frame_begins();
                bed.frames(1);
                bed.ui = crate::theme::Frame::new(bed.ui.ink, reduced, false, 0.0);
                moves.frame(&bed.screen.tree());
            };
            (0..ms).for_each(|_| frame(&mut bed, None));
            for act in acts {
                frame(&mut bed, Some(act));
                (1..ms).for_each(|_| frame(&mut bed, None));
            }
            while bed.screen.moves() {
                frame(&mut bed, None);
            }
            moves.rest();
        }
    }
    crate::textprobe::set_bare(false);
}

/// A ring nobody edited has Keyboard on it where the console's own keyboard types into a stream, in the
/// place of Send text, which no console has.
#[test]
fn a_console_starts_with_the_keyboard_on_its_ring() {
    use crate::platform::Platform;
    for platform in Platform::ALL {
        let last = ring_config("", platform).ring[5].clone();
        let console = matches!(platform, Platform::Ps5 | Platform::Switch | Platform::Kodi);
        let want = match (console, ring_platform(platform)) {
            (true, _) => SlotId::Keyboard,
            (false, RingPlatform::Touch) => SlotId::Pad,
            (false, _) => SlotId::SendText,
        };
        assert_eq!(last, Some(want), "{platform:?}");
    }
}
