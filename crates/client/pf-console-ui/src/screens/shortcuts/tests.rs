use super::*;
use crate::library::LibraryShared;
use crate::screens::Device as This;
use crate::store::{SettingsStore, SnapshotStore};
use crate::testbed::Testbed;
use pf_client_core::menu_nav::MenuDir;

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
    bed.frames(1);
    bed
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
    bed.frames(1);
    bed.go(MenuDir::Down);
    let (on, hints) = (bed.focus(), bed.hints());
    let rows =
        |bed: &mut Testbed<Hosted<ShortcutsScreen>>| bed.with(|s, ctx, _| s.lines(ctx).len());
    let was = rows(&mut bed);
    bed.screen.set_keyboard(true);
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
    let store = store();
    let device = desktop();
    let mut row = with(&device, &store, |ctx| {
        ShortcutRowScreen::edit(ctx, Scope::Global, Client::Desktop, 1)
    });
    row.start_recording();
    let mut fx = Outbox::default();
    for held in [&[][..], &["Y"], &[]] {
        let state = PadTestState {
            held: held.iter().map(|h| h.to_string()).collect(),
            axes: Vec::new(),
            ..PadTestState::default()
        };
        with(&device, &store, |ctx| row.pad_test(&state, ctx, &mut fx));
    }
    assert!(!row.recording());
    assert_eq!(saved(&store).bindings[1].trigger, pad(&["y"], true));
}

/// A press on the screen while recording leaves the recorder open; Back closes it.
#[test]
fn the_recorder_closes_on_back_only() {
    let (store, device) = (store(), desktop());
    let mut row = with(&device, &store, |ctx| {
        ShortcutRowScreen::edit(ctx, Scope::Global, Client::Desktop, 1)
    });
    row.start_recording();
    let mut fx = Outbox::default();
    let p = Pointer {
        x: 640.0,
        y: 400.0,
        kind: crate::pointer::PointerKind::Press,
    };
    assert!(with(&device, &store, |ctx| row.pointer(p, ctx, &mut fx)));
    assert!(row.recording(), "a press is not Back");
    with(&device, &store, |ctx| {
        row.menu(MenuEvent::Back, ctx, &mut fx)
    });
    assert!(!row.recording());
}

/// A trigger another row already has asks first; Replace drops that row.
#[test]
fn replace_drops_the_old_row() {
    let store = store();
    let device = desktop();
    let before = defaults(Client::Desktop, false, "auto");
    let mut row = with(&device, &store, |ctx| {
        ShortcutRowScreen::edit(ctx, Scope::Global, Client::Desktop, 1)
    });
    let stats = row.draft.action.clone();
    row.draft.trigger = before.bindings[0].trigger.clone();
    let mut fx = Outbox::default();
    with(&device, &store, |ctx| row.commit(None, ctx, &mut fx));
    assert_eq!(row.replace, Some(0));
    assert!(
        store.load().shortcuts.is_empty(),
        "nothing saved before the answer"
    );
    let fields = with(&device, &store, |ctx| row.fields(ctx));
    assert_eq!(fields, [Field::Replace, Field::Cancel]);
    let question = with(&device, &store, |ctx| row.question(ctx)).unwrap();
    assert!(question.contains("Select + A"), "{question}");

    with(&device, &store, |ctx| {
        row.activate(Field::Replace, ctx, &mut fx)
    });
    let after = saved(&store);
    assert_eq!(after.bindings.len(), before.bindings.len() - 1);
    assert_eq!(after.bindings[0].trigger, before.bindings[0].trigger);
    assert_eq!(after.bindings[0].action, stats);
    assert_eq!(row.index, Some(0), "the row follows its binding");
}

/// A press inside a longer chord would fire first: refused, with both chords named.
#[test]
fn a_subset_is_refused() {
    let store = store();
    let device = desktop();
    let mut row = with(&device, &store, |ctx| {
        ShortcutRowScreen::edit(ctx, Scope::Global, Client::Desktop, 1)
    });
    row.draft.trigger = pad(&["lb", "rb"], false);
    let mut fx = Outbox::default();
    with(&device, &store, |ctx| row.commit(None, ctx, &mut fx));
    let line = row.line.clone().expect("refused");
    assert!(line.starts_with("L1 + R1 would trigger before"), "{line}");
    assert!(store.load().shortcuts.is_empty());
    assert_eq!(row.replace, None);
}

/// Reset asks for a second press, then stores the empty blob: this client's defaults. In a
/// preset's scope it pins the empty blob on the preset instead.
#[test]
fn reset_writes_the_empty_blob() {
    let mut bed = page(Scope::Global);
    bed.settings.shortcuts = r#"{"v":1,"bindings":[]}"#.into();
    bed.store.save(&bed.settings);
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
    let store = store();
    let device = desktop();
    let list = defaults(Client::Desktop, false, "auto");
    let key = (list.bindings.iter())
        .position(|b| b.trigger.device() == Device::Keyboard)
        .unwrap();
    let mut row = with(&device, &store, |ctx| {
        ShortcutRowScreen::edit(ctx, Scope::Global, Client::Desktop, key)
    });
    let fires = with(&device, &store, |ctx| row.spec(Field::FiresOn, ctx));
    assert!(!fires.adjustable);
    assert_eq!(fires.value.as_deref(), Some(c::shortcuts_fires_press()));
    let mut fx = Outbox::default();
    let pulse = with(&device, &store, |ctx| {
        row.adjust(Field::FiresOn, 1, ctx, &mut fx)
    });
    assert!(matches!(pulse, MenuPulse::Boundary));
    assert!(!row.draft.trigger.hold());
    let fields = with(&device, &store, |ctx| row.fields(ctx));
    assert!(fields.contains(&Field::Modifier(0)) && !fields.contains(&Field::Choose));

    let mut row = with(&device, &store, |ctx| {
        ShortcutRowScreen::add(ctx, Scope::Global, Client::Desktop, Device::Pad)
    });
    assert!(row.picker.is_some(), "Add picks the action first");
    with(&device, &store, |ctx| {
        row.picked(Picked::Chose("stats".into()), ctx, &mut fx)
    });
    assert_eq!(row.tray, Some(Tray::Buttons), "no recorder here: the grid");
    with(&device, &store, |ctx| {
        row.tray_msg(TrayMsg::Pick("start"), ctx, &mut fx);
        row.tray_msg(TrayMsg::Close, ctx, &mut fx);
    });
    let fires = with(&device, &store, |ctx| row.spec(Field::FiresOn, ctx));
    assert_eq!(fires.value.as_deref(), Some(c::shortcuts_fires_hold()));
    assert!(!fires.enabled && !fires.adjustable);
    assert_eq!(fires.note.as_deref(), Some(c::shortcuts_one_button_hold()));
    let pulse = with(&device, &store, |ctx| {
        row.adjust(Field::FiresOn, -1, ctx, &mut fx)
    });
    assert!(matches!(pulse, MenuPulse::Boundary));
    let last = saved(&store).bindings.pop().unwrap();
    assert_eq!(last.trigger, pad(&["start"], true));
    assert_eq!(last.action, Action::parse("stats"));
}

/// A new key needs Ctrl, Alt or Shift; the row stays open with the line until it has one.
#[test]
fn a_bare_key_stays_unsaved_with_its_line() {
    let store = store();
    let device = desktop();
    let mut row = with(&device, &store, |ctx| {
        ShortcutRowScreen::add(ctx, Scope::Global, Client::Desktop, Device::Keyboard)
    });
    let mut fx = Outbox::default();
    with(&device, &store, |ctx| {
        row.picked(Picked::Chose("mic".into()), ctx, &mut fx);
        row.tray_msg(TrayMsg::Pick("k"), ctx, &mut fx);
    });
    assert_eq!(row.line.as_deref(), Some(c::shortcuts_needs_modifier()));
    assert!(store.load().shortcuts.is_empty());
    with(&device, &store, |ctx| {
        row.activate(Field::Modifier(0), ctx, &mut fx)
    });
    assert_eq!(row.line, None);
    let last = saved(&store).bindings.pop().unwrap();
    assert_eq!(last.trigger.label(Client::Desktop), "Ctrl+K");
}

/// A row names the buttons of the pad driving the legend; while keys drive, the first pad's.
#[test]
fn a_row_names_the_buttons_of_the_pad_in_hand() {
    use punktfunk_core::config::GamepadPref;
    let pad = |pref| pf_client_core::menu_nav::PadInfo {
        name: "Pad".into(),
        key: "pad".into(),
        pref,
        forwarded: true,
        ..Default::default()
    };
    let pads = [pad(GamepadPref::DualSense), pad(GamepadPref::SwitchPro)];
    for (glyphs, names) in [
        (GlyphStyle::Nintendo, Client::Switch),
        (GlyphStyle::Keyboard, Client::Ps5),
    ] {
        let ui = crate::theme::Frame {
            glyphs,
            ..Default::default()
        };
        let mut settings = Settings::default();
        let library = LibraryShared::default();
        let ctx = Ctx {
            pads: &pads,
            ui: &ui,
            ..Ctx::test(&mut settings, &library)
        };
        let row = ShortcutRowScreen::edit(&ctx, Scope::Global, Client::Desktop, 0);
        assert_eq!(row.names, names, "{glyphs:?}");
    }
}

/// The list, the Press field and an open row take the legend's names, not those of the first
/// pad's host kind, and follow another pad taking over.
#[test]
fn the_editor_follows_the_legend_over_the_first_pads_kind() {
    use punktfunk_core::config::GamepadPref;
    // An Xbox pad first; or an Xbox 360 host kind under Nintendo letters.
    let pads = [pf_client_core::menu_nav::PadInfo {
        name: "Pad".into(),
        key: "pad".into(),
        pref: GamepadPref::Xbox360,
        forwarded: true,
        ..Default::default()
    }];
    let (store, fonts) = (store(), crate::theme::build_fonts().unwrap());
    let mut surface = skia_safe::surfaces::raster_n32_premul((640, 400)).unwrap();
    let rect = Rect::from_xywh(0.0, 0.0, 640.0, 400.0);
    let mut open = None;
    for (glyphs, names) in [
        (GlyphStyle::Shapes, Client::Ps5),
        (GlyphStyle::Nintendo, Client::Switch),
        (GlyphStyle::Letters, Client::Desktop),
    ] {
        let ui = crate::theme::Frame {
            glyphs,
            ..Default::default()
        };
        let (mut settings, library) = (store.load(), LibraryShared::default());
        let mut ctx = Ctx {
            store: &store,
            pads: &pads,
            ui: &ui,
            ..Ctx::test(&mut settings, &library)
        };
        let page = ShortcutsScreen::new(&ctx, Scope::Global);
        let (i, shown) = (page.lines(&ctx).into_iter())
            .find_map(|(line, row)| match line {
                Line::Binding(i) if row.value.is_some() => {
                    let b = page_binding(&ctx, i);
                    (b.trigger.device() == Device::Pad).then_some((i, row.value))
                }
                _ => None,
            })
            .unwrap();
        let want = page_binding(&ctx, i).trigger.label(names);
        assert_eq!(shown, Some(want), "{glyphs:?}");

        let row = open.get_or_insert_with(|| {
            ShortcutRowScreen::edit(&ctx, Scope::Global, Client::Desktop, i)
        });
        let want = row.draft.trigger.chord(names);
        assert_eq!(row.spec(Field::Press, &ctx).value, Some(want), "{glyphs:?}");
        row.render(surface.canvas(), rect, 1.0, 1.0 / 30.0, &fonts, &mut ctx);
        assert_eq!(row.names, names, "{glyphs:?}");
    }
}

fn page_binding(ctx: &Ctx, i: usize) -> Binding {
    bindings(ctx.settings, Client::Desktop, ctx.device.platform).bindings[i].clone()
}

/// On a pale palette the recorder's prompt is light on its dark plate, as every sheet's is.
#[test]
fn the_recorder_prompt_reads_on_a_pale_palette() {
    let (store, device) = (store(), desktop());
    let fonts = crate::theme::build_fonts().unwrap();
    let paper = crate::palette::palette("paper");
    let ui = crate::theme::Frame::new(crate::theme::Ink::of(paper), false, false, 0.0);
    let (mut settings, library) = (store.load(), LibraryShared::default());
    let mut ctx = Ctx {
        store: &store,
        device: &device,
        ui: &ui,
        ..Ctx::test(&mut settings, &library)
    };
    let mut row = ShortcutRowScreen::edit(&ctx, Scope::Global, Client::Desktop, 1);
    row.start_recording();
    let mut surface = skia_safe::surfaces::raster_n32_premul((640, 400)).unwrap();
    let rect = Rect::from_xywh(0.0, 0.0, 640.0, 400.0);
    let (r, g, b) = paper.ground;
    surface
        .canvas()
        .clear(skia_safe::Color4f::new(r as f32, g as f32, b as f32, 1.0));
    row.render(surface.canvas(), rect, 1.0, 1.0 / 30.0, &fonts, &mut ctx);
    // The card is 170 tall, centred: its title band spans y 130..175, its plate shows at its foot.
    let px = surface.peek_pixels().unwrap();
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
    let shoot = |name: &str, view: &mut dyn ScreenView| {
        let mut surface = dump.surface();
        for _ in 0..30 {
            let canvas = surface.canvas();
            canvas.clear(skia_safe::Color::from_rgb(18, 20, 28));
            with(&device, &store, |ctx| {
                view.render(surface.canvas(), rect, dump.k(), 1.0 / 30.0, &fonts, ctx)
            });
        }
        dump.save(&mut surface, name);
    };
    let page = with(&device, &store, |ctx| {
        ShortcutsScreen::new(ctx, Scope::Global)
    });
    shoot("shortcuts", &mut Hosted::of(page));
    let mut row = with(&device, &store, |ctx| {
        ShortcutRowScreen::edit(ctx, Scope::Global, Client::Desktop, 1)
    });
    shoot("shortcut-row", &mut row);
    row.open_tray(Tray::Buttons);
    shoot("shortcut-buttons", &mut row);
    row.tray = None;
    row.start_recording();
    row.recorder.as_mut().unwrap().chord = bits(&["select", "a"]);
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
    keys.picker = None;
    keys.draft.trigger = Trigger::Key {
        modifiers: vec!["ctrl".into()],
        key: "k".into(),
    };
    keys.open_tray(Tray::Keys);
    shoot("shortcut-keys", &mut keys);
}
