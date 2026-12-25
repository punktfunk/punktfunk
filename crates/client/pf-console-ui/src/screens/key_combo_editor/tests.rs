use super::*;
use crate::input::Key as Hard;
use crate::screens::Nav;
use crate::store::SnapshotStore;
use crate::testbed::Testbed;
use crate::view::Hosted;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_client_core::overlay_actions::{chord_chip, key_legend, RingPlatform, SlotId};
use skia_safe::Rect;

type Bed = Testbed<Hosted<KeyComboEditorScreen>>;

fn bed(draft: ShortcutDraft) -> Bed {
    let mut editor = KeyComboEditorScreen::new(None, Scope::Global);
    editor.draft = draft;
    let mut bed = Testbed::new(Hosted::of(editor), &[]);
    bed.frames(1);
    bed
}

fn on(bed: &mut Bed, field: Field) {
    for _ in 0..FIELDS.len() {
        bed.go(MenuDir::Up);
    }
    while bed.focus() != Some(field.id()) {
        let pulse = bed.go(MenuDir::Down);
        assert!(matches!(pulse, Some(MenuPulse::Move)), "{field:?}");
    }
}

fn tell(bed: &mut Bed, msg: Msg) {
    bed.with(|s, ctx, fx| s.tell(msg, ctx, fx));
}

fn ok(bed: &mut Bed) {
    let pulse = bed.pad(MenuEvent::Confirm);
    let up = bed.screen.picking;
    assert!(match pulse {
        Some(MenuPulse::Open) => up,
        Some(MenuPulse::Toggle(_) | MenuPulse::Confirm) => !up,
        _ => false,
    });
    bed.frames(1);
}

/// `ring` is what the settings hold.
fn keep(bed: &mut Bed, ring: String) {
    bed.settings.overlay_actions = ring;
    bed.store = SnapshotStore::new(bed.settings.clone(), Vec::new());
}

fn ring(bed: &Bed) -> OverlayConfig {
    OverlayConfig::parse(&bed.settings.overlay_actions, RingPlatform::Desktop)
}

/// A name, two modifiers and a key, saved: the combination is in the first empty slot, reads back
/// as it was made, and Remove takes it out of both.
#[test]
fn a_new_shortcut_lands_in_the_blob_and_the_first_empty_slot() {
    let mut bed = bed(ShortcutDraft::default());
    let ring_with_a_gap = r#"{"v":2,"ring":["end_stream",null,null,null,null,null]}"#;
    keep(&mut bed, ring_with_a_gap.into());
    assert_eq!(bed.focus(), Some(Field::Key.id()), "it starts with its key");
    ok(&mut bed);
    assert_eq!(bed.focus().as_deref(), Some("key escape"));
    ok(&mut bed);
    assert_eq!(bed.focus(), Some(Field::Key.id()));
    on(&mut bed, Field::Name);
    ok(&mut bed);
    bed.text("Task Manager");
    bed.key(Hard::Return);
    bed.frames(1);
    for field in [Field::Modifier(0), Field::Modifier(2)] {
        on(&mut bed, field);
        ok(&mut bed);
    }
    on(&mut bed, Field::Save);
    ok(&mut bed);
    assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
    let saved = ring(&bed);
    assert_eq!(saved.shortcuts.len(), 1);
    assert_eq!(saved.shortcuts[0].label, "Task Manager");
    assert_eq!(saved.shortcuts[0].keys, vec!["ctrl", "shift", "escape"]);
    assert_eq!(saved.ring[1], Some(SlotId::Shortcut("s1".into())));

    let again = ShortcutDraft::of(&saved.shortcuts[0]);
    assert_eq!(again.id.as_deref(), Some("s1"));
    assert_eq!(again.chord.mods, [true, false, true, false]);
    assert_eq!(again.chord.key.as_deref(), Some("escape"));
    let blob = bed.settings.overlay_actions.clone();
    let mut bed = self::bed(again);
    keep(&mut bed, blob);
    assert_eq!(bed.focus(), Some(Field::Name.id()));
    on(&mut bed, Field::Remove);
    ok(&mut bed);
    assert!(ring(&bed).shortcuts.is_empty());
    assert_eq!(ring(&bed).ring[1], None);
}

#[test]
fn saving_without_a_key_asks_for_one() {
    let mut bed = bed(ShortcutDraft::default());
    on(&mut bed, Field::Save);
    ok(&mut bed);
    assert!(bed.fx.toast.is_some() && bed.fx.nav.is_none());
    assert_eq!(
        bed.focus().as_deref(),
        Some("key escape"),
        "the keys are up"
    );
    assert_eq!(bed.pad(MenuEvent::Back), Some(MenuPulse::Back));
    let hint = bed.with(|s, ctx, _| s.hints(ctx)).remove(0);
    assert_eq!(hint.label, con::console_shortcut_hint_choose_key());
    assert_eq!(bed.focus(), Some(Field::Key.id()));
}

#[test]
fn the_rows_follow_the_draft() {
    let mut e = KeyComboEditorScreen::new(None, Scope::Global);
    e.picking = true;
    assert_eq!(e.fields().last(), Some(&Field::Save));
    assert_eq!(e.row(Field::Name).header, Some("Shortcut"));
    let key = e.row(Field::Key);
    assert_eq!(key.value.as_deref(), Some("Choose…"));
    assert!(key.value_dim && key.caret);
    let modifiers = |e: &KeyComboEditorScreen| [0, 1, 2, 3].map(|i| e.row(Field::Modifier(i)));
    assert_eq!(modifiers(&e)[0].header, Some(c::ring_shortcut_modifiers()));
    assert!(modifiers(&e)
        .iter()
        .all(|m| m.adjustable && m.value.as_deref() == Some("Off")));
    assert!(!e.row(Field::Save).enabled, "no key, nothing to add");
    e.draft.chord.mods[3] = true;
    assert!(e.row(Field::Save).enabled, "Win alone is a combination");
    assert_eq!(chord_chip(&e.draft.chord.keys()), "Win");
    e.draft.chord.mods = [false, true, false, false];
    e.draft.chord.key = Some("escape".into());
    e.draft.id = Some("s1".into());
    e.typing = Some(Typing::default());
    assert_eq!(e.fields().last(), Some(&Field::Remove));
    assert!(e.row(Field::Name).caret);
    assert_eq!(e.row(Field::Key).value, Some(key_legend("escape")));
    assert_eq!(e.row(Field::Modifier(1)).value.as_deref(), Some("On"));
    assert!(e.row(Field::Save).enabled);
    assert_eq!(e.row(Field::Remove).label, "Remove key combination");
}

/// The shell's content on a screen of `w` by `h` px: under its 88 dp title band, over its 86 dp
/// hint band.
fn side((w, h): (i32, i32), k: f64) -> Bed {
    let mut bed = bed(ShortcutDraft::default());
    let kf = k as f32;
    bed.surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
    (bed.rect, bed.k) = (
        Rect::from_ltrb(0.0, 88.0 * kf, w as f32, h as f32 - 86.0 * kf),
        k,
    );
    bed
}

/// With the key tray up the Key row stays in view over it, at the console's own size and at a
/// side's: a half, and a quarter at the side floor. Where the tray leaves less than two rows the
/// form rides up in place of the preview; where it leaves more, nothing moves.
#[test]
fn the_key_row_stays_over_the_key_tray() {
    let floor = crate::theme::SIDE_FLOOR;
    for (size, k, rides) in [
        ((1280, 800), 1.0, false),
        ((710, 800), 1.0, false),
        ((960, 540), floor, true),
    ] {
        let mut bed = side(size, k);
        ok(&mut bed);
        bed.settle();
        // The tray alone takes input now: the row is only drawn.
        let drawn = bed.screen.tree().stand();
        let key = drawn.iter().find(|n| n.1 == "Key").unwrap().2;
        let tray = bed.screen.tree().modal_rect().unwrap();
        assert!(
            key.top >= bed.rect.top - 0.5 && key.bottom <= tray.top + 0.5,
            "{size:?}: the Key row {key:?} lies between {} and {tray:?}",
            bed.rect.top
        );
        let under_preview = bed.rect.top + 122.0 * k as f32;
        assert_eq!(key.top < under_preview, rides, "{size:?}: {key:?}");
    }
}

/// The tray of keys comes and goes, on a screen too low for the preview beside it, and then the
/// keyboard. Closed before its plate has settled, that hands the plate back to the wide row.
#[test]
fn it_moves_by_the_rules() {
    let steps: [fn(&mut Bed); 6] = [
        |bed| tell(bed, Msg::Choose(Field::Key)),
        |bed| tell(bed, Msg::Key("f5")),
        |bed| {
            bed.go(MenuDir::Up);
        },
        |bed| tell(bed, Msg::Turn(Field::Modifier(0), true)),
        |bed| tell(bed, Msg::Choose(Field::Name)),
        |bed| _ = bed.pad(MenuEvent::Back),
    ];
    let low = || {
        let mut bed = bed(ShortcutDraft::default());
        bed.rect.bottom = 560.0;
        bed
    };
    Testbed::walk(low, 300, &steps);
}

/// `PF_CONSOLE_DUMP=dir cargo test -p pf-console-ui --lib dump_key_combo -- --ignored`
/// writes the editor with its key tray up, at `PF_DUMP_SIZE` (1280x800 when unset) and
/// `PF_DUMP_SCALE` (the shell's rule on the height when unset).
#[test]
#[ignore]
fn dump_key_combo() {
    let dump = crate::dump::Dump::from_env((1280, 800));
    let mut draft = ShortcutDraft::default();
    draft.chord.mods[0] = true;
    draft.chord.key = Some("escape".into());
    let mut bed = bed(draft);
    (bed.rect, bed.k) = (Rect::from_wh(dump.w as f32, dump.h as f32), dump.k());
    bed.surface = dump.surface();
    on(&mut bed, Field::Key);
    ok(&mut bed);
    bed.settle();
    let color = skia_safe::Color::from_rgb(18, 20, 28);
    bed.surface.canvas().clear(color);
    bed.frames(1);
    dump.save(&mut bed.surface, "key-combo-keys");
}
