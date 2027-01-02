//! What the ring does with an input, what it asks of its host, and what it draws.

use super::state::Item;
use super::view::{slot_icon, RADIUS, SLOT_D};
use super::*;
use crate::motionprobe::{Rules, DT};
use crate::render::Tree;
use crate::widgets::{Look, Pill, Size};
use pf_client_core::overlay_actions::{GroupId, RingPlatform, SlotId};
use pf_l10n::client as c;
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::{gamepad as wire, PadMouseMode};
use skia_safe::Color4f;

mod menu;

fn facts() -> RingFacts {
    RingFacts {
        mode: (1920, 1080, 60),
        native_mode: (1920, 1080, 60),
        mic_available: true,
        ..RingFacts::default()
    }
}

thread_local! {
    /// Reading the faces takes longer than a frame does.
    static FONTS: Fonts = crate::theme::build_fonts().unwrap();
}

/// Draws `n` frames of 60 a second in a window of `size` px, on the last picture.
fn draw(r: &mut Ring, size: (i32, i32), scale: f32, n: usize) -> skia_safe::Surface {
    draw_as(r, size, scale, n, &Frame::default())
}

fn draw_as(r: &mut Ring, size: (i32, i32), scale: f32, n: usize, ui: &Frame) -> skia_safe::Surface {
    let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
    let (w, h) = (size.0 as u32, size.1 as u32);
    for _ in 0..n {
        surface.canvas().clear(Color4f::new(0.0, 0.0, 0.0, 1.0));
        FONTS.with(|f| r.render(surface.canvas(), ui, w, h, scale, f, 1.0 / 60.0));
    }
    surface
}

/// Draws until nothing moves.
fn settle(r: &mut Ring) {
    draw(r, (1280, 800), 1.0, 1);
    while r.host.restless() {
        draw(r, (1280, 800), 1.0, 1);
    }
}

/// Whether the next frame of a ring that [`settle`] or [`draw`] drew has to be drawn.
fn redraws(r: &mut Ring) -> bool {
    FONTS.with(|f| r.needs_frame(&Frame::default(), f, (1280, 800), 1.0))
}

/// Where the last frame drew each disc, the centre last.
fn discs(r: &mut Ring) -> Vec<Rect> {
    (r.host.tree().parts().into_iter()).filter(round).collect()
}

/// A disc is as wide as it is high. The keys at the foot of the menu are parts too, and are not.
fn round(part: &Rect) -> bool {
    (part.width() - part.height()).abs() < 1.0
}

/// Every tile of the menu, tab after tab.
fn items(r: &Ring) -> Vec<Item> {
    let tabs = r.state.tabs().into_iter();
    tabs.flat_map(|(_, items)| items).collect()
}

/// The menu offers to stop a file send only while one runs. Picking the tile closes the ring
/// and asks the embedder to stop it.
#[test]
fn stopping_a_send_is_offered_only_while_one_runs() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    assert!(!items(&r).contains(&Item::StopSend));
    r.set_facts(&RingFacts {
        sending: true,
        ..facts()
    });
    assert!(items(&r).contains(&Item::StopSend));
    assert_eq!(r.state.tile(&Item::StopSend).label, "Stop sending files");
    r.tell(Msg::Pick(Item::StopSend));
    assert!(!r.open());
    assert_eq!(r.take_command(), Some(RingCommand::StopSend));
}

/// A stream started outside the console has no Split screen row. On a console's side the
/// row opens the map: the ring closes and the host hears it once.
#[test]
fn split_screen_is_offered_only_on_a_consoles_side() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    assert!(!items(&r).contains(&Item::Split), "no console");
    r.offer_split(true);
    assert!(items(&r).contains(&Item::Split));
    assert_eq!(r.state.tile(&Item::Split).label, "Split screen");
    r.tell(Msg::Pick(Item::Split));
    assert!(!r.open(), "the map takes the ring's place");
    assert_eq!(r.take_command(), None);
    assert!(r.take_map());
    assert!(!r.take_map(), "heard once");
}

#[test]
fn scroll_inversion_sheet_tracks_live_value_and_grants() {
    let mut r = Ring::new();
    let mut f = RingFacts {
        pointer_granted: true,
        ..facts()
    };
    r.set_facts(&f);
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    assert_eq!(
        r.state.tile(&Item::ScrollInvert).value.as_deref(),
        Some("Off")
    );
    r.tell(Msg::Pick(Item::ScrollInvert));
    assert_eq!(r.take_command(), Some(RingCommand::ToggleScrollInvert));
    f.invert_scroll = true;
    r.set_facts(&f);
    assert_eq!(
        r.state.tile(&Item::ScrollInvert).value.as_deref(),
        Some("On")
    );
    f.pointer_granted = false;
    r.set_facts(&f);
    assert!(r.state.tile(&Item::ScrollInvert).off);
    r.tell(Msg::Pick(Item::ScrollInvert));
    assert_eq!(r.take_command(), None);
}

#[test]
fn a_twist_opens_and_a_lift_short_of_commit_closes() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Turn {
        progress: 0.4,
        clockwise: true,
        x: 300.0,
        y: 300.0,
    });
    assert!(r.open());
    r.input(RingInput::Cancel);
    assert!(!r.open());
    r.input(RingInput::Turn {
        progress: 1.0,
        clockwise: true,
        x: 300.0,
        y: 300.0,
    });
    r.input(RingInput::Commit);
    r.input(RingInput::Cancel);
    assert!(!r.open());
}

/// A keyboard has no stick to release, so every stop has to be reachable from the keys,
/// and the dial opens on the centre, where Enter already goes.
#[test]
fn a_keyboard_reaches_every_stop_on_the_dial() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    assert_eq!(r.state.highlight, Some(6), "the dial opens on the centre");

    // Tab tours the six discs and comes back through the centre.
    for k in 0..6 {
        r.key(Key::Tab, false);
        assert_eq!(r.state.highlight, Some(k));
    }
    r.key(Key::Tab, false);
    assert_eq!(
        r.state.highlight,
        Some(6),
        "after the last disc, the centre"
    );

    // Up is 12 o'clock, and from 12 o'clock it is the centre. Down the same at 6.
    r.key(Key::Up, false);
    assert_eq!(r.state.highlight, Some(0));
    r.key(Key::Up, false);
    assert_eq!(r.state.highlight, Some(6));
    r.key(Key::Down, false);
    assert_eq!(r.state.highlight, Some(3));
    r.key(Key::Down, false);
    assert_eq!(r.state.highlight, Some(6));

    // The arrows still step the ring itself, and never onto the centre.
    r.key(Key::Right, false);
    assert_eq!(r.state.highlight, Some(0));
    r.key(Key::Left, false);
    assert_eq!(r.state.highlight, Some(5));
}

/// A held Enter opens the sheet and goes no further: its repeats are not presses.
#[test]
fn a_held_enter_never_ends_the_stream() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    r.key(Key::Return, false);
    for _ in 0..20 {
        r.key(Key::Return, true);
    }
    assert_eq!(r.take_command(), None);
}

/// The sheet is the whole catalogue, so an action the ring can actually fire must be on
/// it.
#[test]
fn the_sheet_offers_every_action_this_platform_can_fire() {
    let desktop = RingFacts {
        windowed: true,
        pointer_capture: true,
        ..facts()
    };
    for f in [facts(), desktop] {
        sheet_offers_every_fireable_action(&f);
    }
}

fn sheet_offers_every_fireable_action(f: &RingFacts) {
    let mut r = Ring::new();
    r.set_facts(f);
    let on_sheet: Vec<String> = items(&r)
        .iter()
        .filter_map(|item| match item {
            Item::Slot(s) => Some(s.id()),
            _ => None,
        })
        .collect();
    for group in
        pf_client_core::overlay_actions::catalogue(&r.state.slots.cfg, RingPlatform::Desktop)
    {
        // Host actions and shortcuts are appended from what this host offers, and the
        // empty slot is the editor's eraser — none of the three is a fixed row.
        if matches!(
            group.id,
            GroupId::Host | GroupId::Shortcuts | GroupId::Empty
        ) {
            continue;
        }
        for entry in group.entries {
            let Some(slot) = SlotId::parse(&entry.id) else {
                continue;
            };
            // A platform that cannot serve it says so in the editor; the sheet may skip it.
            if !r.state.slots.spec(&slot).enabled {
                continue;
            }
            assert!(
                on_sheet.contains(&entry.id),
                "{} is fireable here and the sheet never lists it",
                entry.id
            );
        }
    }
}

/// Release input and Mouse mode need a captured pointer, Fullscreen and Minimize a window;
/// each closes the ring and asks once. Clipboard sharing stays dimmed.
#[test]
fn the_window_and_capture_slots_follow_their_facts() {
    let slots = [
        (SlotId::ReleaseInput, RingCommand::ToggleCapture),
        (SlotId::MouseMode, RingCommand::ToggleMouseMode),
        (SlotId::Fullscreen, RingCommand::ToggleFullscreen),
        (SlotId::Minimize, RingCommand::Minimize),
    ];
    let mut r = Ring::new();
    r.set_facts(&facts());
    for (slot, _) in &slots {
        r.state.fire(slot);
        assert_eq!(r.take_command(), None, "{slot:?} is dimmed on a TV");
    }
    assert_eq!(r.state.hint.as_deref(), Some("This device has no window"));
    r.set_facts(&RingFacts {
        windowed: true,
        pointer_capture: true,
        ..facts()
    });
    for (slot, cmd) in slots {
        r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
        r.state.fire(&slot);
        assert_eq!(r.take_command(), Some(cmd));
        assert!(!r.open(), "{slot:?} closes the ring");
    }
    r.state.fire(&SlotId::Clipboard);
    assert_eq!(r.take_command(), None);
    assert_eq!(r.state.hint.as_deref(), Some("Not on this device yet"));
}

/// A key combination may be a modifier alone: the Windows key opens the Start menu.
#[test]
fn a_modifier_alone_is_a_key_combination_the_ring_sends() {
    let mut r = Ring::new();
    r.set_facts(&RingFacts {
        overlay_actions:
            r#"{"v":2,"ring":["shortcut:s1"],"shortcuts":[{"id":"s1","keys":["win"]}]}"#.into(),
        ..facts()
    });
    let slot = SlotId::Shortcut("s1".into());
    let s = r.state.slots.spec(&slot);
    assert!(s.enabled);
    assert_eq!((s.label.as_str(), s.short.as_str()), ("Win", "Win"));
    r.state.fire(&slot);
    assert_eq!(
        r.take_command(),
        Some(RingCommand::Shortcut(vec!["win".into()]))
    );
}

/// The keyboard row shows each action as the ring has it: its icon, or its name where that has none,
/// and whether it can run. What `key_vk` does not know is no button, and a row nobody edited has none.
#[test]
fn the_keyboard_row_has_the_looks_of_the_ring() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    assert!(r.row().is_empty());
    let on = |muted: bool| RingFacts {
        overlay_actions: r#"{"v":2,
            "row":["shortcut:s1","shortcut:s2","mic","end_game","host:rgb","key:Esc","key:hyper"],
            "shortcuts":[{"id":"s1","label":"Lock","keys":["win","l"]},
                         {"id":"s2","keys":["alt","tab"]}]}"#
            .into(),
        mic_muted: muted,
        ..facts()
    };
    r.set_facts(&on(false));
    r.state.slots.offered = vec![menu::action("rgb", "Lights", true)];
    let row = r.row();
    let names: Vec<_> = row.iter().map(|b| (&*b.name, b.sign.is_some())).collect();
    let mic = c::ring_mic();
    let end = c::ring_end_game();
    let want = [
        ("Lock", false),
        ("Alt+Tab", false),
        (mic, true),
        (end, true),
        ("Lights", false),
        ("Esc", false),
    ];
    assert_eq!(names, want);
    assert!(row.iter().all(|b| b.off == (b.name == end)));
    r.set_facts(&on(true));
    assert_ne!(r.row()[2].sign, row[2].sign, "a muted mic is struck out");

    let rgb = SlotId::Host("rgb".into());
    r.fire(&rgb, std::iter::empty());
    assert!(r.row()[4].armed && r.take_cmds().is_empty() && r.says().is_some());
    r.fire(&rgb, std::iter::empty());
    assert!(!r.row()[4].armed && r.take_cmds().len() == 1 && !r.open());
}

/// The ring calls each action what the editors call it, a host's too where this one does not offer it.
#[test]
fn a_slot_is_called_as_the_editors_call_it() {
    use pf_client_core::overlay_actions::{catalogue, describe};
    let slots = Slots::new();
    let groups = catalogue(&slots.cfg, RingPlatform::Desktop).into_iter();
    for entry in groups.flat_map(|group| group.entries) {
        let Some(slot) = SlotId::parse(&entry.id) else {
            continue;
        };
        let (name, _) = describe(&slots.cfg, RingPlatform::Desktop, &slot);
        assert_eq!(slots.spec(&slot).label, name, "{}", entry.id);
    }
}

/// A modifier that a key combination has itself goes down once.
#[test]
fn a_key_combination_goes_out_with_the_modifiers_that_wait() {
    let mut r = Ring::new();
    r.set_facts(&RingFacts {
        overlay_actions: r#"{"v":2,"shortcuts":[{"id":"s1","keys":["control","escape"]}]}"#.into(),
        ..facts()
    });
    let slot = SlotId::Shortcut("s1".into());
    for (with, keys) in [
        (&[][..], &["control", "escape"][..]),
        (
            &["ctrl", "alt", "shift"],
            &["alt", "shift", "control", "escape"],
        ),
    ] {
        r.fire(&slot, with.iter().copied());
        let keys = keys.iter().map(|key| key.to_string()).collect();
        assert_eq!(r.take_command(), Some(RingCommand::Shortcut(keys)));
    }
}

/// The sheet lists End game only while a game this device launched is on the stream;
/// firing it arms first, then asks for exactly that title.
#[test]
fn end_game_follows_the_streamed_game_and_arms_first() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    let listed = |r: &Ring| items(r).contains(&Item::Slot(SlotId::EndGame));
    assert!(!listed(&r), "a desktop stream has no game to end");
    r.state.fire(&SlotId::EndGame);
    assert_eq!(r.take_command(), None, "nothing to end: it says why");
    r.set_facts(&RingFacts {
        streamed_game: Some(("steam:570".into(), "Dota 2".into())),
        ..facts()
    });
    assert!(listed(&r));
    r.state.fire(&SlotId::EndGame);
    assert_eq!(r.take_command(), None, "the first press only arms");
    r.state.fire(&SlotId::EndGame);
    assert_eq!(
        r.take_command(),
        Some(RingCommand::EndGame {
            app_id: "steam:570".into(),
            title: "Dota 2".into(),
        })
    );
}

#[test]
fn end_stream_needs_two_presses_and_a_toggle_keeps_the_ring_open() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.state.fire(&SlotId::EndStream);
    assert_eq!(r.take_command(), None, "the first press only arms");
    assert_eq!(r.state.armed.as_deref(), Some("end_stream"));
    assert_eq!(r.state.hint.as_deref(), Some("End stream — press again"));
    r.state.fire(&SlotId::EndStream);
    assert_eq!(r.take_command(), Some(RingCommand::EndStream));
    assert!(!r.open());

    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    r.state.fire(&SlotId::Stats);
    assert_eq!(r.take_command(), Some(RingCommand::CycleStats));
    assert!(r.open(), "a toggle leaves the ring open (D6)");
    r.state.fire(&SlotId::Keyboard);
    assert_eq!(r.take_command(), Some(RingCommand::Keyboard));
    assert!(!r.open(), "a command closes it");
}

#[test]
fn the_system_buttons_tap_the_host_pad_and_close_the_ring() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    r.state.fire(&SlotId::Guide);
    assert_eq!(
        r.take_command(),
        Some(RingCommand::TapButton(wire::BTN_GUIDE))
    );
    assert!(!r.open(), "the host's overlay is taking the screen");
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    r.state.fire(&SlotId::Qam);
    assert_eq!(
        r.take_command(),
        Some(RingCommand::TapButton(wire::BTN_MISC1))
    );
}

/// The player's own toggle and the operator's mute are separate facts: firing the slot
/// always asks for the local flip, and the slot never says "On" while the host is muting.
#[test]
fn the_mute_slot_names_whose_mute_it_is() {
    use punktfunk_core::audio::{AUDIO_MUTE_HOST, AUDIO_MUTE_LOCAL};

    let mut r = Ring::new();
    r.set_facts(&RingFacts { ..facts() });
    assert_eq!(r.state.slots.spec(&SlotId::StreamMute).state, "Off");

    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    r.state.fire(&SlotId::StreamMute);
    assert_eq!(r.take_command(), Some(RingCommand::ToggleStreamMute));
    assert!(r.open(), "a toggle leaves the ring open");

    r.set_facts(&RingFacts {
        audio_mute: AUDIO_MUTE_LOCAL,
        ..facts()
    });
    assert_eq!(
        r.state.slots.spec(&SlotId::StreamMute).state,
        "Muted on this device"
    );
    assert_eq!(r.state.slots.spec(&SlotId::StreamMute).short, "Mute ✕");

    r.set_facts(&RingFacts {
        audio_mute: AUDIO_MUTE_HOST,
        ..facts()
    });
    assert_eq!(
        r.state.slots.spec(&SlotId::StreamMute).state,
        "Muted by the host"
    );
    assert_eq!(
        r.state.slots.spec(&SlotId::StreamMute).short,
        "Mute",
        "the face follows the player's own toggle; the badge carries the host's"
    );

    r.set_facts(&RingFacts {
        audio_mute: AUDIO_MUTE_HOST | AUDIO_MUTE_LOCAL,
        ..facts()
    });
    assert_eq!(
        r.state.slots.spec(&SlotId::StreamMute).state,
        "Muted by the host and on this device"
    );
}

#[test]
fn controller_mouse_cycles_in_place_and_needs_a_pad_and_the_pointer_grant() {
    let mut r = Ring::new();
    r.set_facts(&RingFacts {
        pad_mouse_target: 0b1,
        pointer_granted: true,
        ..facts()
    });
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    r.state.fire(&SlotId::PadMouse);
    assert_eq!(r.take_command(), Some(RingCommand::CyclePadMouse));
    assert!(r.open(), "a toggle leaves the ring open");
    for (mode, state) in [
        (PadMouseMode::Off, "Off"),
        (PadMouseMode::Touchpad, "Touchpad"),
        (PadMouseMode::Full, "Full"),
    ] {
        r.set_facts(&RingFacts {
            pad_mouse_target: 0b1,
            pointer_granted: true,
            pad_mouse: mode,
            ..facts()
        });
        assert_eq!(r.state.slots.spec(&SlotId::PadMouse).state, state);
    }

    let mut r = Ring::new();
    r.set_facts(&RingFacts {
        pad_mouse_target: 0b1,
        ..facts()
    });
    r.state.fire(&SlotId::PadMouse);
    assert_eq!(r.take_command(), None);
    assert!(r
        .state
        .hint
        .as_deref()
        .is_some_and(|h| h.contains("controller input")));

    let mut r = Ring::new();
    r.set_facts(&RingFacts {
        pointer_granted: true,
        ..facts()
    });
    r.state.fire(&SlotId::PadMouse);
    assert_eq!(r.take_command(), None);
    assert!(r
        .state
        .hint
        .as_deref()
        .is_some_and(|h| h.contains("No controller")));
}

#[test]
fn controller_type_cycles_in_place_and_needs_a_pad() {
    let mut r = Ring::new();
    r.set_facts(&RingFacts {
        pad_mouse_target: 0b1,
        pad_type: GamepadPref::DualSense,
        ..facts()
    });
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    assert_eq!(r.state.slots.spec(&SlotId::PadType).state, "DualSense");
    assert!(
        r.state.slots.spec(&SlotId::PadType).glyph.is_some(),
        "a picked type shows its mark"
    );
    r.state.fire(&SlotId::PadType);
    assert_eq!(r.take_command(), Some(RingCommand::CyclePadType));
    assert!(r.open(), "a toggle leaves the ring open");

    let mut r = Ring::new();
    r.set_facts(&facts());
    assert!(
        r.state.slots.spec(&SlotId::PadType).glyph.is_none(),
        "Automatic keeps the gamepad icon"
    );
    r.state.fire(&SlotId::PadType);
    assert_eq!(r.take_command(), None);
    assert!(r
        .state
        .hint
        .as_deref()
        .is_some_and(|h| h.contains("No controller")));
}

#[test]
fn a_dimmed_slot_says_why_and_sends_nothing() {
    let mut r = Ring::new();
    r.set_facts(&RingFacts {
        mic_available: false,
        ..facts()
    });
    r.state.fire(&SlotId::Mic);
    assert_eq!(r.take_command(), None);
    assert!(r
        .state
        .hint
        .as_deref()
        .is_some_and(|h| h.contains("microphone")));
}

/// What the open tile offers, and which of it is marked.
fn offers(r: &Ring) -> Vec<(String, bool)> {
    let all = r.state.choices().into_iter();
    all.map(|c| (c.label, c.on)).collect()
}

/// Resolution and Refresh rate offer the screen's own first and none twice, whatever that is. A pick
/// asks for it and closes the choices, and a pick of what the stream has asks for nothing.
#[test]
fn the_choices_name_each_mode_once() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    r.menu(MenuEvent::Confirm);
    let own = |label: &str, on| (label.to_owned(), on);
    r.tell(Msg::Pick(Item::Resolution));
    assert_eq!(
        offers(&r),
        [
            own("Native (1920×1080)", true),
            own("1440p", false),
            own("720p", false)
        ]
    );
    r.tell(Msg::Choose((1280, 720, 60)));
    assert_eq!(r.state.opened, None);
    assert_eq!(
        r.take_command(),
        Some(RingCommand::RequestMode {
            width: 1280,
            height: 720,
            refresh_hz: 60
        })
    );
    r.tell(Msg::Pick(Item::Refresh));
    assert_eq!(offers(&r), [own("60 Hz", true), own("120 Hz", false)]);
    r.tell(Msg::Choose((1920, 1080, 60)));
    assert_eq!(r.take_command(), None, "the stream has it");
    r.set_facts(&RingFacts {
        native_mode: (3840, 2160, 144),
        ..facts()
    });
    r.tell(Msg::Pick(Item::Refresh));
    assert_eq!(
        offers(&r),
        [
            own("144 Hz", false),
            own("120 Hz", false),
            own("60 Hz", true)
        ]
    );
}

#[test]
fn the_pad_steps_the_highlight_and_confirms_it() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    assert_eq!(r.state.highlight, Some(6), "the centre, lit, until moved");
    r.menu(MenuEvent::Move(MenuDir::Right));
    assert_eq!(
        r.state.highlight,
        Some(0),
        "from the centre, Right lands on 12 o'clock"
    );
    r.menu(MenuEvent::Move(MenuDir::Left));
    assert_eq!(r.state.highlight, Some(5), "anticlockwise wraps");
    r.menu(MenuEvent::Move(MenuDir::Down));
    assert_eq!(r.state.highlight, Some(3));
    r.menu(MenuEvent::Secondary);
    assert_eq!(r.state.highlight, Some(6));
    r.menu(MenuEvent::Confirm);
    assert!(r.state.sheet, "A on the centre opens the sheet");
    r.menu(MenuEvent::Back);
    assert!(
        !r.state.sheet && r.open(),
        "B leaves the sheet, keeps the ring"
    );
    r.menu(MenuEvent::Move(MenuDir::Up));
    r.menu(MenuEvent::Confirm); // desktop default slot 0 is End stream: arms
    assert_eq!(r.state.armed.as_deref(), Some("end_stream"));
    r.menu(MenuEvent::Back);
    assert!(!r.open(), "B closes the ring");
}

/// The ring is drawn again while it moves and for each input, and not once it has settled.
#[test]
fn the_ring_asks_for_frames_until_it_has_settled() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 300.0, y: 300.0 });
    draw(&mut r, (1280, 800), 1.0, 1);
    assert!(redraws(&mut r), "the arrival is on the move");
    settle(&mut r);
    assert!(!redraws(&mut r), "settled");
    r.menu(MenuEvent::Move(MenuDir::Right));
    assert!(redraws(&mut r), "the highlight moved");
    draw(&mut r, (1280, 800), 1.0, 1);
    assert!(redraws(&mut r), "the highlight's glow is on the move");
    r.input(RingInput::Toggle { x: 0.0, y: 0.0 });
    assert!(!r.open(), "closed for input at once");
    draw(&mut r, (1280, 800), 1.0, 1);
    assert!(r.visible() && redraws(&mut r), "still drawn as it winds in");
    settle(&mut r);
    assert!(!r.visible() && !redraws(&mut r), "and then gone");
}

/// A settled sheet redraws when the game it can end shows up.
#[test]
fn a_settled_ring_redraws_when_end_game_becomes_available() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 300.0, y: 300.0 });
    r.menu(MenuEvent::Confirm);
    settle(&mut r);
    assert!(!redraws(&mut r));
    r.set_facts(&RingFacts {
        streamed_game: Some(("steam:570".into(), "Dota 2".into())),
        ..facts()
    });
    assert!(redraws(&mut r));
}

/// The Controller type slot draws the picked pad's silhouette.
#[test]
fn a_settled_ring_redraws_when_the_controller_type_changes() {
    let mut r = Ring::new();
    let with = |pad_type| RingFacts {
        overlay_actions: r#"{"v":2,"ring":["pad_type"]}"#.into(),
        pad_type,
        ..facts()
    };
    r.set_facts(&with(GamepadPref::Xbox360));
    r.input(RingInput::Toggle { x: 300.0, y: 300.0 });
    settle(&mut r);
    assert!(!redraws(&mut r));
    r.set_facts(&with(GamepadPref::DualSense));
    assert!(redraws(&mut r));
}

#[test]
fn a_toggles_hint_names_the_state_the_facts_report_after_it() {
    let mut r = Ring::new();
    let mut f = facts();
    r.set_facts(&f);
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    r.state.fire(&SlotId::Mic);
    assert_eq!(r.take_command(), Some(RingCommand::ToggleMic));
    f.mic_muted = true;
    r.set_facts(&f);
    let muted = format!("{}: {}", c::ring_mic(), c::ring_mic_muted());
    assert_eq!(r.state.hint.as_deref(), Some(muted.as_str()));
    r.state.fire(&SlotId::Keyboard);
    f.mic_muted = false;
    r.set_facts(&f);
    assert_eq!(
        r.state.hint, None,
        "another command's hint is not the toggle's"
    );
}

#[test]
fn the_stick_points_at_a_slot_and_the_dpad_steps_only_when_it_lets_go() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    assert!(matches!(
        r.menu(MenuEvent::Sector(Some(4))),
        Some(MenuPulse::Move)
    ));
    assert_eq!(r.state.highlight, Some(4));
    assert!(
        r.menu(MenuEvent::Move(MenuDir::Right)).is_none(),
        "the stick's own move"
    );
    assert_eq!(r.state.highlight, Some(4));
    assert!(
        r.menu(MenuEvent::Sector(Some(4))).is_none(),
        "same sector: nothing to say"
    );
    r.menu(MenuEvent::Sector(None));
    assert_eq!(r.state.highlight, Some(6), "neutral is the centre");
    r.menu(MenuEvent::Move(MenuDir::Right));
    assert_eq!(r.state.highlight, Some(0), "the D-pad steps again");
    r.menu(MenuEvent::Back);
    assert!(!r.state.stick);
}

/// A ring opened at the window's foot rises until the label under it is in the window.
#[test]
fn the_label_stays_in_the_window_at_its_foot() {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 640.0, y: 800.0 });
    draw(&mut r, (1280, 800), 1.0, 1);
    let cy = discs(&mut r)[6].center_y();
    let label_foot = cy + RADIUS + SLOT_D + LABEL_H;
    assert!(label_foot <= 800.0, "the label ends at {label_foot}");
}

/// Opened where the run loop opens it, at a side's centre, the ring stands there at a
/// side's sizes, and its slots and its sheet lie inside the side.
#[test]
fn the_ring_stands_on_a_sides_centre() {
    for (w, h, scale) in [(710, 800, 1.0f32), (1066, 600, 1.0), (960, 540, 0.9)] {
        let mut r = Ring::new();
        r.set_facts(&facts());
        let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
        r.input(RingInput::Toggle { x: cx, y: cy });
        let part = Rect::from_wh(w as f32, h as f32);
        let inside = |q: Rect| {
            q.left >= part.left
                && q.top >= part.top
                && q.right <= part.right
                && q.bottom <= part.bottom
        };
        draw(&mut r, (w, h), scale, 120);
        let all = discs(&mut r);
        let at = (all[6].center_x(), all[6].center_y());
        assert!(
            (at.0 - cx).abs() < 0.5 && (at.1 - cy).abs() < 0.5,
            "{w}×{h}: {at:?}"
        );
        assert!(all.iter().all(|g| inside(*g)), "{w}×{h}: {all:?}");
        assert_eq!(r.host.tree().modal_rect(), None);
        r.menu(MenuEvent::Confirm);
        draw(&mut r, (w, h), scale, 120);
        assert!(discs(&mut r).is_empty(), "the sheet is in their place");
        let sheet = r.host.tree().modal_rect().expect("the sheet");
        assert!(inside(sheet), "{w}×{h}: {sheet:?}");
    }
}

/// The band the editor keeps for the label is the stream pill's height.
#[test]
fn the_label_band_is_the_pills_height() {
    let pill = Pill::new(Size::Chip, Look::Video, "");
    assert!((f64::from(LABEL_H) - pill.height(1.0)).abs() < 1e-5);
}

#[test]
fn every_built_in_slot_has_an_icon() {
    for id in [
        "end_stream",
        "disconnect_linger",
        "touch_mode",
        "keyboard",
        "stats",
        "mic",
        "pad",
        "send_text",
        "guide",
        "qam",
        "more",
        "host:power.sleep",
        "host:power.reboot",
        "host:power.shutdown",
    ] {
        assert!(slot_icon(id, false).is_some(), "{id} has no icon");
    }
    assert!(slot_icon("mic", true).is_some());
    assert!(slot_icon("host:custom.eject", false).is_none());
    assert!(slot_icon("shortcut:s1", false).is_none());
}

/// The menu open and drawn, so its tiles have real rects to press. End stream has focus.
fn rendered_sheet() -> (Ring, Rect) {
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 640.0, y: 300.0 });
    r.menu(MenuEvent::Confirm); // the lit centre opens the sheet
    draw(&mut r, (1280, 800), 1.0, 120);
    let (on, tile) = r.host.tree().focused().expect("a tile has focus");
    assert_eq!(on, "end_stream");
    (r, tile)
}

/// The largest colour channel in `r` of an opaque N32 surface, 0-255.
fn brightest(surface: &mut skia_safe::Surface, r: skia_safe::IRect) -> u8 {
    let (w, h) = (surface.width(), surface.height());
    let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
    let mut px = vec![0u8; (w * h * 4) as usize];
    assert!(surface.read_pixels(&info, &mut px, (w * 4) as usize, (0, 0)));
    let r = skia_safe::IRect::intersect(&r, &skia_safe::IRect::from_wh(w, h)).unwrap();
    let at = |x: i32, y: i32| ((y * w + x) * 4) as usize;
    (r.top..r.bottom)
        .flat_map(|y| (r.left..r.right).map(move |x| (x, y)))
        .flat_map(|(x, y)| px[at(x, y)..at(x, y) + 3].to_vec())
        .max()
        .unwrap_or(0)
}

/// On a pale palette the menu's tiles read light on its dark plate, as on a dark one.
#[test]
fn the_sheets_rows_read_light_on_a_pale_palette() {
    let paper = crate::palette::palette("paper");
    let ui = Frame::new(crate::theme::Ink::of(paper), false, false, 0.0);
    let mut r = Ring::new();
    r.set_facts(&facts());
    r.input(RingInput::Toggle { x: 640.0, y: 300.0 });
    r.menu(MenuEvent::Confirm);
    let mut surface = draw_as(&mut r, (1280, 800), 1.0, 120, &ui);
    // The label of a tile without focus: Disconnect, its half of the tile. The tab is the first stop.
    let row = r.host.row_rect(2).expect("the menu drew its tiles");
    let label = skia_safe::IRect::from_ltrb(
        row.left as i32,
        row.top as i32,
        row.center_x() as i32,
        row.bottom as i32,
    );
    let ink = brightest(&mut surface, label);
    assert!(ink > 160, "the label's brightest channel is {ink}");
}

/// A finger swipe on the menu fires no tile. The same contact
/// lifted in place is the tap, fired on the lift at the anchor.
#[test]
fn a_touch_swipe_fires_no_tile() {
    use crate::pointer::Touch;
    use pf_client_core::console::{PointerButton, PointerInput};
    let (mut r, row) = rendered_sheet();
    let (cx, cy) = (row.center_x(), row.center_y());
    let mut touch = Touch::default();
    let mut feed = |r: &mut Ring, input| touch.feed(input, 1.0, 0.0, |p| r.pointer(p));
    let down = PointerInput::Down {
        x: cx,
        y: cy,
        button: PointerButton::Primary,
        touch: true,
    };

    feed(&mut r, down);
    for i in 1..=6 {
        feed(
            &mut r,
            PointerInput::Move {
                x: cx,
                y: cy - (i as f32) * 40.0,
            },
        );
    }
    feed(
        &mut r,
        PointerInput::Up {
            x: cx,
            y: cy - 240.0,
            button: PointerButton::Primary,
        },
    );
    assert!(r.state.sheet, "the sheet stayed up");
    assert_eq!(r.state.armed, None, "a swipe across a row fires nothing");
    assert_eq!(r.take_command(), None);

    feed(&mut r, down);
    assert_eq!(r.state.armed, None, "a finger must not act on contact");
    feed(
        &mut r,
        PointerInput::Up {
            x: cx,
            y: cy,
            button: PointerButton::Primary,
        },
    );
    assert_eq!(
        r.state.armed.as_deref(),
        Some("end_stream"),
        "the tap lands on the lift, at the anchor"
    );
}

#[test]
fn a_closed_ring_draws_nothing_and_takes_no_pointer() {
    let mut r = Ring::new();
    assert!(!redraws(&mut r));
    assert!(!r.pointer(Pointer {
        x: 1.0,
        y: 1.0,
        kind: PointerKind::Press
    }));
    r.input(RingInput::Toggle { x: 1.0, y: 1.0 });
    assert!(redraws(&mut r));
    assert!(r.pointer(Pointer {
        x: 1.0,
        y: 1.0,
        kind: PointerKind::Move
    }));
}

/// The rules of motion for a tree with a [`Dial`] in it: they hold for each of its discs too, which
/// one painter draws.
pub(crate) struct Moves {
    all: Rules,
    discs: Rules,
    reduced: bool,
}

impl Moves {
    pub(crate) fn new(k: f64, reduced: bool) -> Moves {
        // The first disc is at its place, and stands still, while the last one is on its way.
        let discs = Rules::new(k, reduced, 1.2);
        let all = Rules::new(k, reduced, 0.5);
        Moves {
            all,
            discs,
            reduced,
        }
    }

    pub(crate) fn acted(&mut self) {
        self.all.acted();
    }

    /// Before a frame [`crate::render::frame_begins`], and after it this looks at what it drew.
    pub(crate) fn frame(&mut self, tree: &Tree) {
        let middle = |r: Rect| r.with_inset((r.width() / 2.0, 0.0));
        // The label is as wide as its words, at once and from its middle.
        let stands = tree.stand().into_iter().map(|(node, id, rect, opacity)| {
            let rect = if id == "label" { middle(rect) } else { rect };
            (format!("{id} {node}"), rect, opacity)
        });
        let mut broken = self.all.frame(stands);
        let on = tree.focused().filter(|_| tree.has_plate());
        broken.extend(self.all.plate(on, tree.plate_busy()));
        // Under Reduce Motion a lit disc has its size at once.
        let discs = tree.parts().into_iter().filter(round).enumerate();
        let discs = discs.filter(|(_, r)| !r.is_empty()).map(|(i, r)| {
            let r = if self.reduced { middle(r) } else { r };
            (format!("disc {i}"), r, 1.0)
        });
        broken.extend(self.discs.frame(discs));
        assert!(broken.is_empty(), "{broken:?}");
    }

    /// Now that nothing moves, all of it stands on whole pixels but the round discs.
    pub(crate) fn rest(&self) {
        // The label stands on its middle, which is not measured.
        let broken = self
            .all
            .rest(|n| !n.starts_with("plate") && !n.starts_with("label"));
        assert!(broken.is_empty(), "{broken:?}");
    }
}

/// A ring over a stream, a millisecond after the other.
struct Walk {
    ring: Ring,
    moves: Moves,
    ui: Frame,
    k: f32,
    now: Instant,
    surface: skia_safe::Surface,
}

impl Walk {
    fn new(k: f32, reduced: bool) -> Walk {
        let mut ring = Ring::new();
        ring.set_facts(&facts());
        Walk {
            ring,
            moves: Moves::new(f64::from(k), reduced),
            ui: Frame::new(Frame::default().ink, reduced, false, 0.0),
            k,
            now: Instant::now(),
            surface: skia_safe::surfaces::raster_n32_premul((8, 8)).unwrap(),
        }
    }

    fn frame(&mut self) {
        crate::render::frame_begins();
        self.now += std::time::Duration::from_secs_f64(DT);
        self.ring.tick_at(self.now);
        let (ring, canvas) = (&mut self.ring, self.surface.canvas());
        FONTS.with(|f| ring.render(canvas, &self.ui, 1600, 1200, self.k, f, DT));
        self.ui = crate::theme::Frame::new(self.ui.ink, self.ui.reduce_motion, false, 0.0);
        self.moves.frame(&ring.host.tree());
    }

    fn act(&mut self, act: impl FnOnce(&mut Ring), ms: usize) {
        self.moves.acted();
        act(&mut self.ring);
        (0..ms).for_each(|_| self.frame());
    }

    fn rests(&mut self) {
        let since = self.now;
        while self.ring.host.restless() {
            self.frame();
            assert!(
                (self.now - since).as_secs() < 3,
                "it moves for three seconds"
            );
        }
        self.moves.rest();
    }
}

/// The ring opens and closes, a stick goes round it, its sheet comes and goes, and each of them turns
/// round on its way, by the rules of motion and under Reduce Motion too.
#[test]
fn the_ring_moves_by_the_rules() {
    const TOGGLE: RingInput = RingInput::Toggle { x: 800.0, y: 600.0 };
    let menu = |ev| {
        move |r: &mut Ring| {
            r.menu(ev);
        }
    };
    let go = |dir| menu(MenuEvent::Move(dir));
    let at = |s| menu(MenuEvent::Sector(s));
    crate::textprobe::set_bare(true);
    for (k, reduced) in [(1.35, false), (1.0, true)] {
        for ms in [50, 100, 200, 300] {
            let mut w = Walk::new(k, reduced);
            w.act(|r| r.input(TOGGLE), ms);
            for s in [0, 1, 2, 4, 5, 3] {
                w.act(at(Some(s)), ms);
            }
            w.act(at(None), ms);
            w.act(go(MenuDir::Right), ms);
            w.act(go(MenuDir::Right), ms);
            w.act(at(Some(3)), 0);
            w.act(at(None), ms);
            w.rests();
            // The sheet: up, a step on each row, and down again, also from half way.
            w.act(menu(MenuEvent::Confirm), ms);
            assert!(w.ring.state.sheet);
            for _ in 0..4 {
                w.act(go(MenuDir::Down), ms);
            }
            w.rests();
            w.act(menu(MenuEvent::Back), ms);
            w.act(menu(MenuEvent::Confirm), ms);
            w.act(menu(MenuEvent::Back), ms);
            w.rests();
            // Closed, and opened again on its way.
            w.act(|r| r.input(RingInput::Cancel), ms);
            w.act(|r| r.input(TOGGLE), ms);
            w.act(menu(MenuEvent::Confirm), ms);
            w.act(|r| r.input(RingInput::Cancel), ms);
            w.rests();
            assert!(!w.ring.visible());
        }
    }
    crate::textprobe::set_bare(false);
}

/// The discs follow the fingers of a twist. Past the angle that commits it they go on from there to
/// their places, and short of it they wind back.
#[test]
fn a_twist_moves_the_ring_by_the_rules() {
    crate::textprobe::set_bare(true);
    for (k, commits) in [(1.35, true), (1.35, false), (1.0, true)] {
        let mut w = Walk::new(k, k == 1.0);
        let mut far = 0.0;
        while far < 0.7 {
            far += 0.002;
            let (progress, clockwise) = (far, false);
            let (x, y) = (800.0, 600.0);
            let twist = RingInput::Turn {
                progress,
                clockwise,
                x,
                y,
            };
            w.act(|r| r.input(twist), 1);
        }
        let ends = if commits {
            RingInput::Commit
        } else {
            RingInput::Cancel
        };
        w.act(|r| r.input(ends), 1);
        w.rests();
        assert_eq!(w.ring.visible(), commits);
    }
    crate::textprobe::set_bare(false);
}
