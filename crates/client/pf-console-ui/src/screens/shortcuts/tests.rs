use super::*;
use crate::library::LibraryShared;
use crate::pointer::PointerKind;
use crate::screens::Device as This;
use crate::screens::ScreenView;
use crate::store::{SettingsStore, SnapshotStore};
use crate::testbed::Testbed;
use crate::theme::space;
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use punktfunk_core::config::GamepadPref;
use skia_safe::Rect;

fn bits(names: &[&str]) -> Vec<u32> {
    names.iter().map(|n| button_bit(n).unwrap()).collect()
}

fn desktop() -> This {
    This::test()
}

/// An Android TV: a pad and a remote, no screen to touch.
fn tv() -> This {
    This {
        platform: Platform::Android,
        tv: true,
        ..This::test()
    }
}

/// `f` over `store`'s settings, on `device`. Each test keeps its own store.
fn with<R>(device: &This, store: &SnapshotStore, f: impl FnOnce(&mut Ctx) -> R) -> R {
    let mut settings = store.load();
    let library = LibraryShared::default();
    let mut ctx = Ctx {
        store,
        device,
        ..Ctx::test(&mut settings, &library)
    };
    f(&mut ctx)
}

/// The page on its own, on a desktop.
fn page(scope: Scope) -> Testbed<Hosted<ShortcutsScreen>> {
    let page = with(&desktop(), &store(), |ctx| ShortcutsScreen::new(ctx, scope));
    let mut bed = Testbed::new(Hosted::of(page), &[]);
    bed.frames(2);
    bed
}

type RowBed = Testbed<Hosted<ShortcutRowScreen>>;

/// What `open` gives, on its own on a desktop.
fn row(open: impl FnOnce(&Ctx) -> ShortcutRowScreen) -> RowBed {
    let row = with(&desktop(), &store(), |ctx| open(ctx));
    let mut bed = Testbed::new(Hosted::of(row), &[]);
    bed.frames(2);
    bed
}

/// The desktop's binding `i`.
fn edit(i: usize) -> RowBed {
    row(|ctx| ShortcutRowScreen::edit(ctx, Scope::Global, Client::Desktop, i))
}

fn add(device: Device) -> RowBed {
    row(|ctx| ShortcutRowScreen::add(ctx, Scope::Global, Client::Desktop, device))
}

fn tell(bed: &mut RowBed, msg: RowMsg) {
    bed.with(|s, ctx, fx| s.tell(msg, ctx, fx));
    bed.frames(1);
}

/// The row of `field`, as the screen hands it to the list.
fn field(bed: &mut RowBed, field: Field) -> RowSpec {
    bed.with(|s, ctx, _| s.spec(field, ctx))
}

/// Focus on `field`, by steps down from the top.
fn on(bed: &mut RowBed, field: Field) {
    while bed.focus() != Some(field.id()) {
        assert!(
            matches!(bed.go(MenuDir::Down), Some(MenuPulse::Move)),
            "{field:?}"
        );
    }
}

fn to_the_end(bed: &mut Testbed<Hosted<ShortcutsScreen>>) {
    while matches!(bed.go(MenuDir::Down), Some(MenuPulse::Move)) {}
}

fn store() -> SnapshotStore {
    SnapshotStore::new(Settings::default(), Vec::new())
}

fn pad(names: &[&str], hold: bool) -> Trigger {
    Trigger::Pad {
        buttons: bits(names),
        hold,
    }
}

fn saved(store: &SnapshotStore) -> Shortcuts {
    Shortcuts::parse(&store.load().shortcuts)
}

/// Every default binding has a row of its own, under its device, with Add rows for keys and
/// the pad and Reset last. A desktop lists touch rows fixed; a TV has no screen to touch.
#[test]
fn the_page_lists_the_defaults_rows_for_a_desktop_and_a_tv() {
    for device in [desktop(), tv()] {
        let store = store();
        let page = with(&device, &store, |ctx| {
            ShortcutsScreen::new(ctx, Scope::Global)
        });
        let lines = with(&device, &store, |ctx| page.lines(ctx));
        let want = defaults(page.client, false, "auto").bindings.len();
        let mut bound: Vec<usize> = (lines.iter())
            .filter_map(|(l, _)| match l {
                Line::Binding(i) => Some(*i),
                _ => None,
            })
            .collect();
        bound.sort_unstable();
        assert_eq!(
            bound,
            (0..want).collect::<Vec<_>>(),
            "{:?}",
            device.platform
        );
        let adds: Vec<_> = (lines.iter())
            .filter_map(|(l, _)| match l {
                Line::Add(d) => Some(*d),
                _ => None,
            })
            .collect();
        assert_eq!(adds, [Device::Keyboard, Device::Pad]);
        assert_eq!(lines.last().map(|(l, _)| *l), Some(Line::Reset));
        let fixed = lines.iter().filter(|(l, _)| *l == Line::Fixed);
        assert!(fixed.clone().all(|(_, r)| !r.enabled && r.note.is_some()));
        assert_eq!(fixed.count() > 0, !device.tv, "{:?}", device.platform);
        let headers: Vec<&str> = lines.iter().filter_map(|(_, r)| r.header).collect();
        assert_eq!(headers.first(), Some(&c::controls_group_keyboard()));
        assert!(headers.last().unwrap().starts_with(c::controls_group_pad()));
    }
}

/// With every key removed the keyboard has no group, but its Add row keeps a heading.
#[test]
fn a_keyboard_with_nothing_bound_still_offers_add() {
    let store = SnapshotStore::new(
        Settings {
            shortcuts: r#"{"v":1,"bindings":[{"on":"pad","keys":["select","a"],"do":"ring"}]}"#
                .into(),
            ..Settings::default()
        },
        Vec::new(),
    );
    let device = desktop();
    let page = with(&device, &store, |ctx| {
        ShortcutsScreen::new(ctx, Scope::Global)
    });
    let lines = with(&device, &store, |ctx| page.lines(ctx));
    let (line, row) = &lines[0];
    assert_eq!(*line, Line::Add(Device::Keyboard));
    assert_eq!(row.header, Some(c::controls_group_keyboard()));
    assert!(lines.iter().any(|(l, _)| *l == Line::Add(Device::Pad)));
}

/// An iPhone's keys come with a keyboard, over the rows that were there, and focus stays on its row.
#[test]
fn a_keyboard_brings_its_rows_and_moves_nothing_else() {
    // A Mac's own build of this test would take the Mac for the client.
    let phone = with(&desktop(), &store(), |ctx| ShortcutsScreen {
        client: Client::Apple,
        ..ShortcutsScreen::new(ctx, Scope::Global)
    });
    let mut bed = Testbed::new(Hosted::of(phone), &[]);
    bed.frames(2);
    bed.go(MenuDir::Down);
    let (on, hints) = (bed.focus(), bed.hints());
    let rows =
        |bed: &mut Testbed<Hosted<ShortcutsScreen>>| bed.with(|s, ctx, _| s.lines(ctx).len());
    let was = rows(&mut bed);
    bed.keyboard = true;
    bed.settle();
    assert!(rows(&mut bed) > was);
    assert_eq!((bed.focus(), bed.hints()), (on, hints));
}

#[test]
fn the_page_moves_by_the_rules() {
    let make = || page(Scope::Global);
    Testbed::walk(
        make,
        300,
        &[
            |s| {
                s.go(MenuDir::Down);
            },
            |s| {
                s.go(MenuDir::Down);
                s.go(MenuDir::Down);
            },
            |s| {
                s.go(MenuDir::Up);
            },
            |s| {
                s.go(MenuDir::Up);
            },
        ],
    );
}

/// The dial's own entry leads Input in the picker; the empty slot is the dial's alone.
#[test]
fn the_picker_offers_quick_actions_and_no_empty_slot() {
    let groups = actions(&Settings::default(), Platform::Desktop);
    let input = groups.iter().find(|g| g.id == GroupId::Input).unwrap();
    assert_eq!(input.entries[0].id, "ring");
    assert_eq!(input.entries[0].label, c::ring_open_ring());
    assert!(groups.iter().all(|g| g.id != GroupId::Empty));
    assert_eq!(
        action_label(&groups, &Action::Unknown("later".into())),
        None,
        "an action from a newer client"
    );
}

/// Buttons held when recording starts belong to the press that opened it; the chord is
/// what was held when the first button lifted.
#[test]
fn record_takes_the_set_when_held_shrinks() {
    let held = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    let mut r = Recorder::default();
    assert_eq!(r.feed(&held(&["A"])), None, "the A that opened it");
    assert_eq!(r.feed(&held(&[])), None);
    assert_eq!(r.feed(&held(&["Back"])), None);
    assert_eq!(r.feed(&held(&["Back", "Start", "LT"])), None);
    let took = r.feed(&held(&["Start"])).expect("Back lifted");
    assert_eq!(took, bits(&["select", "start"]));

    let mut r = Recorder::default();
    assert_eq!(
        r.feed(&held(&["Start"])),
        None,
        "no A: the gesture has begun"
    );
    assert_eq!(r.feed(&held(&[])), Some(vec![button_bit("start").unwrap()]));
}

/// A recorded set lands on the row; one button is a hold.
#[test]
fn a_recorded_button_saves_as_a_hold() {
    let mut bed = edit(1);
    bed.pads = vec![pad_info(GamepadPref::Xbox360)];
    bed.device.platform = Platform::Desktop;
    on(&mut bed, Field::Press);
    bed.pad(MenuEvent::Confirm);
    assert!(bed.screen.recording());
    for held in [&[][..], &["Y"], &[]] {
        let state = PadTestState {
            held: held.iter().map(|h| h.to_string()).collect(),
            axes: Vec::new(),
            ..PadTestState::default()
        };
        bed.with(|s, ctx, fx| s.pad_test(&state, ctx, fx));
    }
    assert!(!bed.screen.recording());
    assert_eq!(saved(&bed.store).bindings[1].trigger, pad(&["y"], true));
}

/// A press on the screen while recording leaves the recorder open; Back closes it.
#[test]
fn the_recorder_closes_on_back_only() {
    let mut bed = edit(1);
    bed.screen.state_mut().start_recording();
    for at in [(640.0, 400.0), (20.0, 20.0)] {
        assert!(bed.point(at.into(), PointerKind::Press));
        assert!(bed.screen.recording(), "a press is not Back");
    }
    bed.pad(MenuEvent::Back);
    assert!(!bed.screen.recording());
}

/// The recorder's title is as far under its sheet's top as the buttons held so far are over its foot. The
/// keys of a tray are as far from its top as from its foot, in the middle of a tray that is as wide for
/// every set of keys.
#[test]
fn what_lies_over_a_binding_is_as_far_in_at_the_top_as_at_the_foot() {
    let held = Recorder {
        armed: true,
        chord: bits(&["select", "a"]),
    };
    // A key's outline is too faint to be found: its letter stands so far over it.
    let letter = (crate::glyphs::chord_height(1.0) - 11.5) / 2.0;
    for (over, inset, letter) in [
        (Over::Recorder(held), space::CARD_INSET, letter),
        (Over::Buttons, space::LIST_INSET, 0.0),
        (Over::Keys, space::LIST_INSET, 0.0),
    ] {
        let mut bed = edit(1);
        bed.screen.state_mut().over = Some(over);
        bed.settle();
        let (card, keys) = {
            let tree = bed.screen.peek();
            (tree.modal_rect().expect("it is up"), tree.reached())
        };
        let found = crate::testbed::insets(&mut bed.surface, card, &keys, 3.0);
        let [left, top, right, foot] = found;
        let near = |v: f32, to: f64| (v - to as f32).abs() <= 1.0;
        let ends = near(top, inset) && near(foot, inset + letter);
        assert!(ends, "{found:?}");
        assert!(letter > 0.0 || near(left - right, 0.0), "{found:?}");
    }
}

/// A trigger another row already has asks first; Replace drops that row.
#[test]
fn replace_drops_the_old_row() {
    let before = defaults(Client::Desktop, false, "auto");
    let mut bed = edit(1);
    let stats = bed.screen.draft.action.clone();
    let taken = before.bindings[0].trigger.clone();
    let take = |bed: &mut RowBed| {
        bed.screen.state_mut().draft.trigger = taken.clone();
        bed.screen.state_mut().over = Some(Over::Buttons);
        bed.frames(1);
        bed.pad(MenuEvent::Back);
        assert_eq!(bed.screen.replace, Some(0));
        assert_eq!(bed.focus(), Some(Field::Replace.id()));
    };
    take(&mut bed);
    assert!(
        bed.store.load().shortcuts.is_empty(),
        "nothing saved before the answer"
    );
    let fields = bed.with(|s, ctx, _| s.fields(ctx));
    assert_eq!(fields, [Field::Replace, Field::Cancel]);
    let question = bed.with(|s, ctx, _| s.question(ctx)).unwrap();
    assert!(question.contains("Select + A"), "{question}");

    // Back is the same no as Cancel: the trigger is the saved one again.
    bed.pad(MenuEvent::Back);
    assert!(bed.fx.nav.is_none() && bed.screen.replace.is_none());
    assert_eq!(bed.screen.draft.trigger, before.bindings[1].trigger);
    assert_eq!(bed.focus(), Some(Field::Press.id()));

    take(&mut bed);
    bed.pad(MenuEvent::Confirm);
    let after = saved(&bed.store);
    assert_eq!(after.bindings.len(), before.bindings.len() - 1);
    assert_eq!(after.bindings[0].trigger, before.bindings[0].trigger);
    assert_eq!(after.bindings[0].action, stats);
    assert_eq!(bed.screen.index, Some(0), "the row follows its binding");
    assert_eq!(bed.focus(), Some(Field::Press.id()));
}

/// A press inside a longer chord would fire first: refused, with both chords named.
#[test]
fn a_subset_is_refused() {
    let mut bed = edit(1);
    bed.screen.state_mut().draft.trigger = pad(&["lb", "rb"], false);
    bed.screen.state_mut().over = Some(Over::Buttons);
    bed.pad(MenuEvent::Back);
    let line = bed.screen.line.clone().expect("refused");
    assert!(line.starts_with("L1 + R1 would trigger before"), "{line}");
    assert!(bed.store.load().shortcuts.is_empty());
    assert_eq!(bed.screen.replace, None);
}

/// Reset asks for a second press, then stores the empty blob: this client's defaults. In a
/// preset's scope it pins the empty blob on the preset instead.
#[test]
fn reset_writes_the_empty_blob() {
    let mut bed = page(Scope::Global);
    bed.settings.shortcuts = r#"{"v":1,"bindings":[]}"#.into();
    bed.store.save(&bed.settings);
    bed.settle();
    to_the_end(&mut bed);
    bed.pad(MenuEvent::Confirm);
    assert!(
        !bed.store.load().shortcuts.is_empty(),
        "the first press arms"
    );
    bed.go(MenuDir::Up);
    bed.go(MenuDir::Down);
    bed.pad(MenuEvent::Confirm);
    assert!(!bed.store.load().shortcuts.is_empty(), "the row was left");
    bed.pad(MenuEvent::Confirm);
    assert_eq!(bed.store.load().shortcuts, "");

    let draft = super::super::preset::PresetDraft {
        id: "p1".into(),
        name: "Couch".into(),
        overlay: Default::default(),
    };
    let mut bed = page(Scope::Preset(std::sync::Arc::new(Mutex::new(draft))));
    to_the_end(&mut bed);
    bed.pad(MenuEvent::Confirm);
    bed.pad(MenuEvent::Confirm);
    let fx = &bed.fx;
    let Some(crate::model::ConsoleCmd::SavePreset { overrides, .. }) = fx.cmds.last() else {
        panic!("a preset saves through the host");
    };
    assert_eq!(overrides["shortcuts"], "");
}

/// A key is always a press, and one button always a hold: neither offers the other.
#[test]
fn the_row_offers_no_hold_for_a_key_and_no_press_for_one_button() {
    let list = defaults(Client::Desktop, false, "auto");
    let key = (list.bindings.iter())
        .position(|b| b.trigger.device() == Device::Keyboard)
        .unwrap();
    let mut bed = edit(key);
    let fires = field(&mut bed, Field::FiresOn);
    assert!(!fires.adjustable);
    assert_eq!(fires.value.as_deref(), Some(c::shortcuts_fires_press()));
    on(&mut bed, Field::FiresOn);
    assert!(matches!(bed.go(MenuDir::Right), Some(MenuPulse::Boundary)));
    assert!(!bed.screen.draft.trigger.hold());
    let fields = bed.with(|s, ctx, _| s.fields(ctx));
    assert!(fields.contains(&Field::Modifier(0)) && !fields.contains(&Field::Choose));

    let mut bed = add(Device::Pad);
    assert!(
        matches!(bed.screen.over, Some(Over::Actions)),
        "Add picks the action first"
    );
    tell(&mut bed, RowMsg::Action("stats".into()));
    assert!(
        matches!(bed.screen.over, Some(Over::Buttons)),
        "no recorder here: the grid"
    );
    tell(&mut bed, RowMsg::Key("start"));
    bed.pad(MenuEvent::Back);
    let fires = field(&mut bed, Field::FiresOn);
    assert_eq!(fires.value.as_deref(), Some(c::shortcuts_fires_hold()));
    assert!(!fires.enabled && !fires.adjustable);
    assert_eq!(fires.note.as_deref(), Some(c::shortcuts_one_button_hold()));
    on(&mut bed, Field::FiresOn);
    assert!(matches!(bed.go(MenuDir::Left), Some(MenuPulse::Boundary)));
    let last = saved(&bed.store).bindings.pop().unwrap();
    assert_eq!(last.trigger, pad(&["start"], true));
    assert_eq!(last.action, Action::parse("stats"));
}

/// Back from the first pick of a new binding leaves the screen; from a later one only the list of
/// actions.
#[test]
fn back_from_the_first_pick_leaves_the_binding() {
    let mut bed = add(Device::Pad);
    bed.pad(MenuEvent::Back);
    assert!(matches!(bed.fx.nav, Some(crate::screens::Nav::Pop)));

    let mut bed = edit(0);
    let title = bed.screen.title();
    bed.pad(MenuEvent::Confirm);
    assert!(matches!(bed.screen.over, Some(Over::Actions)));
    bed.pad(MenuEvent::Back);
    assert!(bed.screen.over.is_none() && bed.fx.nav.is_none());
    tell(&mut bed, RowMsg::Action("stats".into()));
    assert_ne!(bed.screen.title(), title, "the action's name");
}

/// A new key needs Ctrl, Alt or Shift; the row stays open with the line until it has one.
#[test]
fn a_bare_key_stays_unsaved_with_its_line() {
    let mut bed = add(Device::Keyboard);
    tell(&mut bed, RowMsg::Action("mic".into()));
    tell(&mut bed, RowMsg::Key("k"));
    assert_eq!(
        bed.screen.line.as_deref(),
        Some(c::shortcuts_needs_modifier())
    );
    assert!(bed.store.load().shortcuts.is_empty());
    on(&mut bed, Field::Modifier(0));
    bed.pad(MenuEvent::Confirm);
    assert_eq!(bed.screen.line, None);
    let last = saved(&bed.store).bindings.pop().unwrap();
    assert_eq!(last.trigger.label(Client::Desktop), "Ctrl+K");
}

fn pad_info(pref: GamepadPref) -> pf_client_core::menu_nav::PadInfo {
    pf_client_core::menu_nav::PadInfo {
        name: "Pad".into(),
        key: "pad".into(),
        pref,
        forwarded: true,
        ..Default::default()
    }
}

/// A row names the buttons of the pad driving the legend; while keys drive, the first pad's.
#[test]
fn a_row_names_the_buttons_of_the_pad_in_hand() {
    let mut bed = edit(0);
    bed.pads = vec![
        pad_info(GamepadPref::DualSense),
        pad_info(GamepadPref::SwitchPro),
    ];
    for (glyphs, names) in [
        (GlyphStyle::Nintendo, Client::Switch),
        (GlyphStyle::Keyboard, Client::Ps5),
    ] {
        bed.ui.glyphs = glyphs;
        let want = bed.screen.draft.trigger.chord(names);
        assert_eq!(
            field(&mut bed, Field::Press).value,
            Some(want),
            "{glyphs:?}"
        );
    }
}

/// The list, the Press field and an open row take the legend's names, not those of the first
/// pad's host kind, and follow another pad taking over.
#[test]
fn the_editor_follows_the_legend_over_the_first_pads_kind() {
    // An Xbox pad first; or an Xbox 360 host kind under Nintendo letters.
    let mut bed = edit(0);
    bed.pads = vec![pad_info(GamepadPref::Xbox360)];
    for (glyphs, names) in [
        (GlyphStyle::Shapes, Client::Ps5),
        (GlyphStyle::Nintendo, Client::Switch),
        (GlyphStyle::Letters, Client::Desktop),
    ] {
        bed.ui.glyphs = glyphs;
        let (i, shown) = bed.with(|_, ctx, _| {
            let page = ShortcutsScreen::new(ctx, Scope::Global);
            (page.lines(ctx).into_iter())
                .find_map(|(line, row)| match line {
                    Line::Binding(i) if row.value.is_some() => {
                        let trigger = page_binding(ctx, i).trigger;
                        (trigger.device() == Device::Pad).then_some((trigger, row.value))
                    }
                    _ => None,
                })
                .unwrap()
        });
        assert_eq!(shown, Some(i.label(names)), "{glyphs:?}");

        let want = bed.screen.draft.trigger.chord(names);
        assert_eq!(
            field(&mut bed, Field::Press).value,
            Some(want),
            "{glyphs:?}"
        );
        let grid = bed.with(|_, ctx, _| pad_names(ctx, Client::Desktop));
        assert_eq!(grid, names, "the buttons to choose from: {glyphs:?}");
    }
}

/// The tray of keys stands at the foot of the screen, and over it the row that opened it, wherever
/// that stands in the list.
#[test]
fn the_row_that_opened_a_tray_stands_over_it() {
    for high in [458.0, 380.0] {
        let mut bed = add(Device::Keyboard);
        bed.rect = Rect::from_xywh(0.0, 40.0, 1280.0, high);
        tell(&mut bed, RowMsg::Action("overlay".into()));
        bed.pad(MenuEvent::Back);
        bed.settle();
        on(&mut bed, Field::Press);
        bed.pad(MenuEvent::Confirm);
        bed.settle();
        assert!(matches!(bed.screen.over, Some(Over::Keys)));
        let tray = bed.screen.tree().modal_rect().unwrap();
        assert_eq!((tray.bottom, tray.height()), (bed.rect.bottom, 286.0));
        let row = bed
            .screen
            .tree()
            .stand()
            .into_iter()
            .find(|r| r.1 == "lifted");
        let row = row.unwrap().2;
        assert!(row.top >= bed.rect.top, "{high}: {row:?}");
        assert_eq!(tray.top - row.bottom, 12.0, "{high}: {row:?}");
        assert_eq!((row.left, row.right), (40.0, 680.0), "as its list");
        assert_eq!((tray.left, tray.right), (40.0, 680.0), "as its list");
    }
}

/// The rows, the question, a tray, the list of actions and the recorder come and go by the rules.
#[test]
fn the_row_moves_by_the_rules() {
    // The walk draws every frame itself, so that it sees each.
    fn tell(bed: &mut RowBed, msg: RowMsg) {
        bed.with(|s, ctx, fx| s.tell(msg, ctx, fx));
    }
    let make = || edit(1);
    let low = || {
        let mut bed = edit(1);
        bed.rect.bottom = bed.rect.top + 400.0;
        bed
    };
    let tray: &[fn(&mut RowBed)] = &[
        |s| on(s, Field::Press),
        |s| tell(s, RowMsg::Choose(1)),
        |s| {
            s.pad(MenuEvent::Back);
        },
    ];
    Testbed::walk(low, 300, tray);
    Testbed::walk(
        make,
        300,
        &[
            |s| {
                s.go(MenuDir::Down);
            },
            |s| tell(s, RowMsg::Choose(1)),
            |s| {
                s.go(MenuDir::Right);
            },
            |s| {
                s.pad(MenuEvent::Back);
            },
            |s| tell(s, RowMsg::Choose(0)),
            |s| {
                s.pad(MenuEvent::Back);
            },
            |s| s.screen.state_mut().start_recording(),
            |s| tell(s, RowMsg::Held(vec!["Back".into()])),
            |s| tell(s, RowMsg::Held(vec!["Back".into(), "A".into()])),
            |s| tell(s, RowMsg::Held(vec!["Back".into()])),
            |s| {
                assert!(s.screen.replace.is_some(), "Select + A opens Quick actions");
                s.pad(MenuEvent::Back);
            },
        ],
    );
}

fn page_binding(ctx: &Ctx, i: usize) -> Binding {
    bindings(ctx.settings, Client::Desktop, ctx.device.platform).bindings[i].clone()
}

/// On a pale palette the recorder's prompt is light on its dark plate, as every sheet's is.
#[test]
fn the_recorder_prompt_reads_on_a_pale_palette() {
    let paper = crate::palette::palette("paper");
    let mut bed = edit(1);
    bed.ui = crate::theme::Frame::new(crate::theme::Ink::of(paper), false, false, 0.0);
    bed.surface = skia_safe::surfaces::raster_n32_premul((640, 400)).unwrap();
    bed.rect = Rect::from_wh(640.0, 400.0);
    bed.screen.state_mut().start_recording();
    bed.settle();
    let (r, g, b) = paper.ground;
    let ground = skia_safe::Color4f::new(r as f32, g as f32, b as f32, 1.0);
    bed.surface.canvas().clear(ground);
    bed.frames(1);
    // The card is 170 tall, centred: its title band spans y 130..175, its plate shows at its foot.
    let px = bed.surface.peek_pixels().unwrap();
    let at = |x: i32, y: i32| skia_safe::Color4f::from(px.get_color((x, y)));
    let plate = at(80, 270);
    let best = (130..175)
        .flat_map(|y| (180..460).map(move |x| (x, y)))
        .map(|(x, y)| crate::theme::contrast(at(x, y), plate))
        .fold(1.0, f64::max);
    assert!(best >= 4.5, "the prompt reaches {best:.2}:1 on its plate");
}

/// `PF_CONSOLE_DUMP=dir cargo test -p pf-console-ui --lib dump_shortcuts -- --ignored`
/// writes the page and a row for a look, at `PF_DUMP_SIZE` (1280x800 when unset) and
/// `PF_DUMP_SCALE` (the shell's rule on the height when unset).
#[test]
#[ignore]
fn dump_shortcuts() {
    let dump = crate::dump::Dump::from_env((1280, 800));
    let fonts = crate::theme::build_fonts().unwrap();
    let store = store();
    let device = desktop();
    let rect = Rect::from_xywh(0.0, 0.0, dump.w as f32, dump.h as f32);
    fn shoot<S: crate::view::Drawn>(name: &str, view: &mut Hosted<S>) {
        let dump = crate::dump::Dump::from_env((1280, 800));
        let fonts = crate::theme::build_fonts().unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, dump.w as f32, dump.h as f32);
        let mut surface = dump.surface();
        for _ in 0..30 {
            let canvas = surface.canvas();
            canvas.clear(skia_safe::Color::from_rgb(18, 20, 28));
            with(&desktop(), &self::store(), |ctx| {
                view.render(canvas, rect, dump.k(), 1.0 / 30.0, &fonts, ctx)
            });
        }
        dump.save(&mut surface, name);
    }
    let page = with(&device, &store, |ctx| {
        ShortcutsScreen::new(ctx, Scope::Global)
    });
    shoot("shortcuts", &mut Hosted::of(page));
    let row = with(&device, &store, |ctx| {
        ShortcutRowScreen::edit(ctx, Scope::Global, Client::Desktop, 1)
    });
    let mut row = Hosted::of(row);
    shoot("shortcut-row", &mut row);
    row.state_mut().over = Some(Over::Buttons);
    shoot("shortcut-buttons", &mut row);
    row.state_mut().over = Some(Over::Recorder(Recorder {
        armed: true,
        chord: bits(&["select", "a"]),
    }));
    shoot("shortcut-record", &mut row);
    // The recorder over Paper: a sheet's text on its dark plate.
    let paper = crate::palette::palette("paper");
    let ui = crate::theme::Frame::new(crate::theme::Ink::of(paper), false, false, 0.0);
    let (r, g, b) = paper.ground;
    let (mut settings, library) = (store.load(), LibraryShared::default());
    let mut ctx = Ctx {
        store: &store,
        device: &device,
        ui: &ui,
        ..Ctx::test(&mut settings, &library)
    };
    let mut surface = dump.surface();
    for _ in 0..30 {
        let canvas = surface.canvas();
        canvas.clear(skia_safe::Color4f::new(r as f32, g as f32, b as f32, 1.0));
        row.render(canvas, rect, dump.k(), 1.0 / 30.0, &fonts, &mut ctx);
    }
    dump.save(&mut surface, "shortcut-record-paper");
    let mut keys = with(&device, &store, |ctx| {
        ShortcutRowScreen::add(ctx, Scope::Global, Client::Desktop, Device::Keyboard)
    });
    keys.draft.trigger = Trigger::Key {
        modifiers: vec!["ctrl".into()],
        key: "k".into(),
    };
    keys.over = Some(Over::Keys);
    shoot("shortcut-keys", &mut Hosted::of(keys));
}
