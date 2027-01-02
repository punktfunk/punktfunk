use super::*;
use crate::model::ConsoleCmd;
use crate::platform::Platform;
use crate::pointer::PointerKind;
use crate::screens::preset::PresetDraft;
use crate::screens::Nav;
use crate::store::SnapshotStore;
use crate::testbed::Testbed;
use crate::view::{Drawn as _, Hosted};
use pf_client_core::menu_nav::MenuEvent::{self, Back, Confirm, Move, Secondary};
use pf_client_core::overlay_actions::SlotId;
use skia_safe::Point;
use std::sync::{Arc, Mutex};
use MenuDir::{Down, Left, Right, Up};

type Bed = Testbed<Hosted<KeyRowEditorScreen>>;

/// A ring, a key combination and a row that nobody edited.
const NO_ROW: &str = r#"{"v":2,"ring":["stats","mic",null,null,null,null],
    "shortcuts":[{"id":"s1","label":"Desk","keys":["win","d"]}]}"#;
const ROW: &str = r#"{"v":2,"ring":["stats",null,null,null,null,null],
    "shortcuts":[{"id":"s1","label":"Desk","keys":["win","d"]}],
    "row":["key:tab","key:f5","mic","shortcut:s1"]}"#;
/// More than a line holds, one button twice, and a name that is longer than a narrow page.
const LONG: &str = r#"{"v":2,"ring":["stats",null,null,null,null,null],
    "shortcuts":[{"id":"s1","label":"Every window to the other screen at once","keys":["win","d"]},
        {"id":"s2","keys":["ctrl","shift","escape"]}],
    "row":["key:escape","key:tab","key:ctrl","key:alt","key:shift","key:win","key:left","key:up",
        "key:down","key:right","key:delete","key:home","key:end","key:pageup","key:pagedown",
        "key:f1","key:f2","key:f3","key:f4","key:f5","key:f6","shortcut:s1","shortcut:s2",
        "host:power.sleep","host:power.reboot","key:tab"]}"#;

/// The editor of the row in `blob`, on a PS5 and at rest.
fn page(blob: &str) -> Bed {
    let mut bed = Testbed::new(Hosted::of(KeyRowEditorScreen::new(Scope::Global)), &[]);
    bed.device.platform = Platform::Ps5;
    bed.settings.overlay_actions = blob.into();
    bed.store = SnapshotStore::new(bed.settings.clone(), Vec::new());
    bed.settle();
    bed
}

/// A row that fills several lines, in a preset, for a walk through the console's pages.
pub(crate) fn long() -> KeyRowEditorScreen {
    KeyRowEditorScreen::new(preset(LONG))
}

fn preset(blob: &str) -> Scope {
    let mut draft = PresetDraft {
        id: "p1".into(),
        name: "Couch".into(),
        overlay: Default::default(),
    };
    draft.overlay.overlay_actions = Some(blob.into());
    Scope::Preset(Arc::new(Mutex::new(draft)))
}

fn cfg(bed: &Bed) -> OverlayConfig {
    ring_config(&bed.settings.overlay_actions, bed.device.platform)
}

/// The stored row, by what it is stored as.
fn stored(bed: &Bed) -> Option<Vec<String>> {
    let row = cfg(bed).row?;
    Some(row.iter().map(RowSlot::id).collect())
}

fn is(bed: &Bed, row: &[&str]) {
    let want: Vec<String> = row.iter().map(|id| (*id).to_owned()).collect();
    assert_eq!(stored(bed), Some(want));
}

fn all(bed: &mut Bed, evs: &[MenuEvent]) {
    for ev in evs {
        bed.pad(*ev);
    }
}

/// From the page to the picker's `n`th entry from the top, and OK there.
fn pick(bed: &mut Bed, n: usize) {
    assert_eq!(bed.pad(Confirm), Some(MenuPulse::Open));
    bed.settle();
    all(bed, &[Move(Up); 40]);
    all(bed, &vec![Move(Down); n]);
    bed.pad(Confirm);
    bed.settle();
}

/// A row that nobody edited is empty here: the plus alone. The first key stores one, and the ring and
/// the key combinations stay as they were. Focus stays on the plus for the next button.
#[test]
fn the_first_key_makes_a_row() {
    for blob in ["", NO_ROW] {
        let mut bed = page(blob);
        let before = cfg(&bed);
        assert_eq!(before.row, None);
        assert_eq!(bed.focus().as_deref(), Some(ADD));
        assert_eq!(bed.hints(), [HintKey::Confirm, HintKey::Back]);
        pick(&mut bed, 0);
        assert_eq!(bed.screen.over, Some(Over::Keys));
        assert_eq!(bed.focus().as_deref(), Some("key escape"));
        bed.pad(Confirm);
        is(&bed, &["key:escape"]);
        bed.settle();
        assert_eq!(bed.focus().as_deref(), Some(ADD));
        // One more, from the row at the foot of the keys: the modifiers are there.
        pick(&mut bed, 0);
        all(&mut bed, &[Move(Down); 5]);
        all(&mut bed, &[Move(Left); 11]);
        bed.pad(Confirm);
        is(&bed, &["key:escape", "key:ctrl"]);
        let after = cfg(&bed);
        let rest = |cfg: OverlayConfig| OverlayConfig { row: None, ..cfg };
        assert_eq!(rest(after), before);
    }
}

#[test]
fn an_action_is_added_from_the_picker_of_the_ring() {
    let mut bed = page(NO_ROW);
    bed.pad(Confirm);
    let (groups, current) = bed.with(|s, ctx, _| s.actions(ctx));
    assert_eq!(current, "");
    let ids: Vec<_> = groups.iter().flat_map(|g| &g.entries).collect();
    assert_eq!((ids[0].id.as_str(), ids[0].label.as_str()), (KEY, "Key"));
    assert!(ids.iter().any(|e| e.id == "shortcut:s1"));
    assert!(
        ids.iter().all(|e| e.id != REMOVE),
        "nothing there to remove"
    );
    bed.pad(Back);
    bed.settle();
    assert_eq!(stored(&bed), None, "looked at, not edited");
    pick(&mut bed, 1);
    is(&bed, &["end_stream"]);
    assert_eq!(bed.focus().as_deref(), Some(ADD));
}

/// The picker and the keys open at what the button is. Back from the keys is the picker again.
#[test]
fn a_button_is_changed_in_its_place() {
    let mut bed = page(ROW);
    bed.pad(Move(Right));
    assert_eq!(bed.focus().as_deref(), Some("key:f5#0"));
    bed.pad(Confirm);
    bed.settle();
    assert_eq!(bed.spoken().as_deref(), Some("Key, Current · F5"));
    bed.pad(Confirm);
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("key f5"));
    bed.pad(Back);
    bed.settle();
    assert_eq!(bed.screen.over, Some(Over::Actions));
    all(&mut bed, &[Confirm]);
    bed.settle();
    all(&mut bed, &[Move(Right), Confirm]);
    bed.settle();
    is(&bed, &["key:tab", "key:f6", "mic", "shortcut:s1"]);
    assert_eq!(bed.focus().as_deref(), Some("key:f6#0"));
    assert_eq!(bed.screen.on, 1);
    // A key for an action.
    pick(&mut bed, 1);
    is(&bed, &["key:tab", "end_stream", "mic", "shortcut:s1"]);
    assert_eq!(bed.focus().as_deref(), Some("end_stream#0"));
}

/// Remove is the picker's last entry. The next button has focus then, and after the last one the plus.
/// An empty row stays a stored one.
#[test]
fn a_button_is_removed_from_its_picker() {
    let mut bed = page(ROW);
    for left in [
        &["key:f5", "mic", "shortcut:s1"][..],
        &["mic", "shortcut:s1"],
        &["shortcut:s1"],
        &[],
    ] {
        let was = bed.focus();
        let (groups, _) = bed.with(|s, ctx, _| s.actions(ctx));
        let entries = groups.iter().map(|g| g.entries.len()).sum::<usize>();
        assert_eq!(groups.last().unwrap().entries[0].label, "Remove");
        pick(&mut bed, entries - 1);
        is(&bed, left);
        assert_ne!(bed.focus(), was);
        assert_eq!(bed.screen.on, 0);
    }
    assert_eq!(bed.focus().as_deref(), Some(ADD));
    assert_eq!(cfg(&bed).shortcuts.len(), 1, "the combination itself stays");
}

/// OK on another button puts the lifted one at its place, and the others close up. On the plus it goes
/// to the end. B and Y both put it back.
#[test]
fn a_lifted_button_goes_to_the_place_of_another() {
    let mut bed = page(ROW);
    bed.pad(Secondary);
    let keys = [HintKey::Confirm, HintKey::Secondary, HintKey::Back];
    assert_eq!(bed.hints(), keys);
    all(&mut bed, &[Move(Right), Move(Right), Confirm]);
    is(&bed, &["key:f5", "mic", "key:tab", "shortcut:s1"]);
    assert_eq!(bed.focus().as_deref(), Some("key:tab#0"), "it keeps focus");
    assert_eq!((bed.screen.on, bed.screen.lifted), (2, None));
    all(&mut bed, &[Secondary, Move(Left), Move(Left), Confirm]);
    is(&bed, &["key:tab", "key:f5", "mic", "shortcut:s1"]);
    all(&mut bed, &[Secondary, Move(Right)]);
    for down in [Back, Secondary] {
        assert_eq!(bed.screen.lifted, Some(0));
        assert_eq!(bed.pad(down), Some(MenuPulse::Back));
        assert_eq!(bed.screen.lifted, None);
        assert!(bed.fx.nav.is_none());
        all(&mut bed, &[Move(Left), Secondary]);
    }
    all(&mut bed, &[Move(Right); 4]);
    assert_eq!(bed.focus().as_deref(), Some(ADD));
    bed.pad(Confirm);
    is(&bed, &["key:f5", "mic", "shortcut:s1", "key:tab"]);
    assert_eq!(bed.screen.over, None);
    bed.pad(Move(Right));
    assert_eq!(bed.pad(Secondary), Some(MenuPulse::Boundary), "the plus");
    bed.pad(Back);
    assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
}

/// A press opens the picker of the button under it. With one lifted, as by a finger that is held, it
/// puts that one there.
#[test]
fn a_press_opens_a_button_or_puts_the_lifted_one_there() {
    let mut bed = page(ROW);
    let middle = |bed: &mut Bed, id| {
        let at = bed.place(id);
        Point::new(at.center_x(), at.center_y())
    };
    let mic = middle(&mut bed, "mic#0");
    assert!(bed.point(mic, PointerKind::Press));
    assert_eq!((bed.screen.on, bed.screen.over), (2, Some(Over::Actions)));
    bed.pad(Back);
    bed.settle();
    bed.pad(Secondary);
    let tab = middle(&mut bed, "key:tab#0");
    bed.point(tab, PointerKind::Press);
    is(&bed, &["mic", "key:tab", "key:f5", "shortcut:s1"]);
    assert_eq!(bed.screen.over, None);
}

#[test]
fn a_preset_keeps_its_own_row() {
    let mut bed = page(ROW);
    bed.screen = Hosted::of(KeyRowEditorScreen::new(preset(NO_ROW)));
    bed.settle();
    pick(&mut bed, 1);
    assert_eq!(bed.settings.overlay_actions, ROW, "the device's own stays");
    let Some(ConsoleCmd::SavePreset { overrides, .. }) = bed.fx.cmds.last() else {
        panic!("a preset saves through the host");
    };
    let blob = overrides["overlay_actions"].as_str().expect("the blob");
    let kept = ring_config(blob, Platform::Ps5);
    assert_eq!(kept.row, Some(vec![RowSlot::Action(SlotId::EndStream)]));
    assert_eq!(kept.ring, ring_config(NO_ROW, Platform::Ps5).ring);
}

/// Every button of a long row stands in view on a wide and on a narrow page, one line under the other.
/// A name that is longer than its line is cut there. To the right is the next one in the row, also at
/// the end of a line.
#[test]
fn a_long_row_shows_every_button() {
    for (wide, least) in [(1280.0, 2), (390.0, 5)] {
        let mut bed = page(LONG);
        bed.rect.right = wide;
        bed.settle();
        let row = cfg(&bed).row.expect("a row");
        let mut tops = Vec::new();
        for (i, id) in names(&row).into_iter().enumerate() {
            assert_eq!(bed.focus().as_deref(), Some(id.as_str()), "{i} at {wide}");
            let at = bed.place(&id);
            assert!(at.left >= 0.0 && at.right <= wide, "{id}: {at:?}");
            tops.push(at.top as i32);
            bed.pad(Move(Right));
        }
        assert_eq!(bed.pad(Move(Right)), Some(MenuPulse::Boundary));
        assert!(tops.is_sorted(), "{tops:?}");
        tops.dedup();
        assert!(tops.len() >= least, "{} lines at {wide}", tops.len());
    }
}

/// What a button shows: the keycap's word, a combination's name or else its keys, an action's short
/// word with the icon that tells two of them apart.
#[test]
fn a_button_shows_its_short_word() {
    let mut bed = page(LONG);
    let faces = bed.with(|s, ctx, _| s.props(ctx)).faces;
    let words = |i: usize| faces[i].words.as_str();
    assert_eq!((words(0), words(6)), ("Esc", "←"));
    assert_eq!(words(21), "Every window to the other screen at once");
    assert_eq!(words(22), "Ctrl+Shift+Esc");
    assert_eq!((words(23), words(24)), ("Power", "Power"));
    assert!(faces[23].icon.is_some() && faces[23].icon != faces[24].icon);
}

/// The buttons go to their places and the picker and the keys come and go by the rules of motion.
#[test]
fn it_moves_by_the_rules() {
    fn tell(bed: &mut Bed, msg: Msg) {
        bed.with(|s, ctx, fx| s.tell(msg, ctx, fx));
    }
    // Its key is in the first row of the keys. They come from under the screen, and the rules know a
    // plate that goes 800 units at the most: to the last row it is further.
    const F1: usize = 14;
    let steps: [fn(&mut Bed); 9] = [
        |bed| all(bed, &[Secondary]),
        |bed| all(bed, &[Move(Down)]),
        |bed| tell(bed, Msg::Choose(20)),
        |bed| tell(bed, Msg::Choose(F1)),
        |bed| tell(bed, Msg::Pick(KEY.into())),
        |bed| tell(bed, Msg::Key("f5")),
        |bed| tell(bed, Msg::Choose(2)),
        |bed| tell(bed, Msg::Pick(REMOVE.into())),
        |bed| all(bed, &[Move(Right)]),
    ];
    let bed = || {
        let mut bed = page(LONG);
        // Under Reduce Motion a button is at once where it goes.
        bed.jumps = true;
        bed
    };
    Testbed::walk(bed, 300, &steps);
}
