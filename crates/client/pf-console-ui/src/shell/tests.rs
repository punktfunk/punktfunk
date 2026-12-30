use super::backdrop::{build_mesh_os, FIELD_STEP};
use super::*;
use crate::dump::Dump;
use crate::screens::ScreenView;
use crate::view::Hosted;

#[test]
fn the_os_field_compiles_for_both_modes() {
    for light in [false, true] {
        let t = crate::os_theme::OsTheme {
            light,
            background: if light {
                crate::os_theme::Rgb(0.99, 0.96, 0.89)
            } else {
                crate::os_theme::Rgb(0.02, 0.04, 0.12)
            },
            foreground: if light {
                crate::os_theme::Rgb(0.36, 0.42, 0.45)
            } else {
                crate::os_theme::Rgb(1.0, 0.81, 0.68)
            },
            accent: crate::os_theme::Rgb(0.49, 0.51, 0.85),
        };
        build_mesh_os(&t).unwrap();
    }
}
use crate::model::WakeStatus;
use crate::screens::home::HomeScreen;
use crate::screens::library::LibraryScreen;
use crate::screens::settings::rows::Section;
use punktfunk_core::config::GamepadPref;
use skia_safe::Rect;

/// The `#[ignore]` screenshot harnesses and their art.
mod shots;

mod board;
mod consoles;
mod corners;
mod dial_end;
mod dump_sides_board;
mod dump_sides_map;
mod dump_sides_window;
mod feel;
mod guards;
mod launch_hold;
mod legend;
mod moving;
mod plates;
mod profile_gate;
mod pseudo;
mod short_sides;
mod takeover;
mod unlock_gate;

/// The redesign's motion table against `motion_springs` in `console-vectors.json`: each
/// spring's response and damping, and the press, tab-slide and entrance numbers.
#[test]
fn the_motion_table_matches_the_shared_vectors() {
    use crate::anim::springs;
    let raw = include_str!("../../../../../clients/shared/console-vectors.json");
    let file: serde_json::Value = serde_json::from_str(raw).unwrap();
    let m = &file["motion_springs"];
    let num = |a: &str, b: &str| m[a][b].as_f64().unwrap_or_else(|| panic!("{a}.{b}"));
    for (name, spec) in [
        ("focus", springs::FOCUS),
        ("press", springs::PRESS),
        ("nav", springs::NAV),
        ("modal", springs::MODAL),
    ] {
        assert_eq!(spec.response, num(name, "response"), "{name}");
        assert_eq!(spec.damping, num(name, "damping"), "{name}");
    }
    assert_eq!(crate::anim::PRESS_SCALE, num("press", "scale"));
    assert_eq!(TAB_SLIDE, num("tab", "slide_fraction"));
    let e = crate::anim::entrances::CARDS;
    assert_eq!(e.stagger, num("entrance", "stagger_s"));
    assert_eq!(crate::anim::ENTER_SCALE, num("entrance", "scale"));
    assert_eq!(crate::anim::ENTER_RISE, num("entrance", "rise_dp"));
}

/// Springs are integrator-dependent: two runtimes that honour `response`/`damping` agree
/// to the eye and disagree in the third decimal. Pin the parameters, not sampled positions.
#[test]
fn motion_matches_the_shared_vectors() {
    let raw = include_str!("../../../../../clients/shared/console-vectors.json");
    let file: serde_json::Value =
        serde_json::from_str(raw).expect("console-vectors.json must parse");
    assert!(
        file["version"].as_u64() >= Some(3),
        "the motion table arrived with version 3"
    );

    let m = &file["motion_springs"]["nav"];
    let num = |key: &str| m[key].as_f64().unwrap_or_else(|| panic!("{key} missing"));
    let close = |what: &str, got: f64, want: f64| {
        assert!(
            (got - want).abs() < 1e-9,
            "{what} is {got}, vectors say {want}"
        );
    };
    close(
        "response",
        crate::anim::springs::NAV.response,
        num("response"),
    );
    close("damping", crate::anim::springs::NAV.damping, num("damping"));
    close("push slide", NAV_SLIDE_DP, num("push_slide_dp"));
    close("enter scale", NAV_ENTER_SCALE, num("enter_scale"));
    close("exit scale", NAV_EXIT_SCALE, num("exit_scale"));
    close("reveal alpha", NAV_REVEAL_ALPHA, num("reveal_alpha"));
    assert_eq!(
        m["interruptible"].as_bool(),
        Some(true),
        "this client's transitions accept Back mid-flight; the block must say so"
    );
}

/// Pins `shell_tabs` (vectors v3): the strip's ids, names and order.
#[test]
fn tabs_match_the_shared_vectors() {
    let raw = include_str!("../../../../../clients/shared/console-vectors.json");
    let file: serde_json::Value = serde_json::from_str(raw).expect("vectors parse");
    let want: Vec<(&str, &str)> = file["shell_tabs"]
        .as_array()
        .expect("shell_tabs")
        .iter()
        .map(|t| (t["id"].as_str().unwrap(), t["name"].as_str().unwrap()))
        .collect();
    let have: Vec<(&str, &str)> = TABS.iter().map(|t| (t.id(), t.name())).collect();
    assert_eq!(have, want);
}

/// Shared throwaway config dir. One `OnceLock` for the binary: a second copy races the env
/// write.
use crate::screens::settings::tests::fake_home;

fn hosts() -> Vec<HostRow> {
    let base = HostRow {
        addr: "10.0.0.20".into(),
        paired: false,
        online: false,
        ..HostRow::fixture("", "")
    };
    vec![
        HostRow {
            key: "aa11".into(),
            id: None,
            name: "Living Room PC".into(),
            fp_hex: "aa11".into(),
            paired: true,
            online: true,
            last_used: Some(1),
            ..base.clone()
        },
        HostRow {
            key: "bb22".into(),
            id: None,
            name: "Office Tower".into(),
            addr: "10.0.0.21".into(),
            fp_hex: "bb22".into(),
            paired: true,
            can_wake: true,
            ..base.clone()
        },
        HostRow {
            key: "10.0.0.30:9777".into(),
            id: None,
            name: "steambox".into(),
            addr: "10.0.0.30".into(),
            saved: false,
            online: true,
            ..base
        },
    ]
}

/// `ConsoleOptions::desktop` leaves `store` unset, and the shell then resolves it to the file
/// store — the developer's real settings on the desktop, and a bail off it. Every test gets its
/// own in-memory store instead: same screens, and no shell racing another test's whole-file save.
/// No profile check: a connect dials at once unless a test turns [`ConsoleOptions::profiles`] on.
fn test_options() -> ConsoleOptions {
    let mut opts = ConsoleOptions::desktop("deck".into(), false);
    opts.store = Some(std::sync::Arc::new(crate::store::SnapshotStore::new(
        pf_client_core::trust::Settings::default(),
        Vec::new(),
    )));
    opts.profiles = false;
    opts
}

fn shell(stack: Vec<Screen>) -> (Shell, ConsoleShared, LibraryShared) {
    fake_home();
    let console = ConsoleShared::default();
    console.set_hosts(hosts());
    let library = LibraryShared::default();
    let bus = ConsoleBus::default();
    let shell = Shell::new(console.clone(), library.clone(), bus, test_options(), stack).unwrap();
    (shell, console, library)
}

/// A screen that is up reads of a keyboard that comes, and a mouse is none.
#[test]
fn a_screen_reads_whether_a_keyboard_is_attached() {
    let (mut shell, console, _) = shell(vec![Screen::Home(HomeScreen::new())]);
    for (kind, keyboard) in [("mouse", false), ("keyboard", true)] {
        console.set_other_devices(vec![crate::model::OtherDevice {
            name: "Desk".into(),
            kind: kind.into(),
            detail: String::new(),
        }]);
        assert_eq!(shell.ctx_and_top().0.keyboard, keyboard, "{kind}");
    }
}

/// A tab switch slides the content only: mid-flight the strip's pixels match the settled
/// frame's. Hosts and Players share the aurora, so the backdrop does not change under it.
#[test]
fn the_strip_holds_still_across_a_tab_switch() {
    let fonts = crate::theme::build_fonts().unwrap();
    let (w, h) = (1280, 800);
    let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    // The strip's line (k = 1 at 800 tall), left half: the tabs, not the chip.
    let (bw, bh) = (w / 2, 36);
    let mut band = |s: &mut Shell, frames: usize| {
        for _ in 0..frames {
            s.render(
                surface.canvas(),
                w as u32,
                h as u32,
                &fonts,
                None,
                None,
                &[],
            );
        }
        let info = skia_safe::ImageInfo::new_n32_premul((bw, bh), None);
        let mut px = vec![0u8; (bw * bh * 4) as usize];
        assert!(surface.read_pixels(&info, &mut px, (bw * 4) as usize, (0, 32)));
        px
    };
    band(&mut s, 30);
    assert!(s.switch_tab(Tab::Players));
    let mid = band(&mut s, 5);
    assert!(
        matches!(s.motion, Motion::Tab { .. }),
        "still mid-switch after five frames"
    );
    // Settle, then read the strip at the mid frame's field time: the field moves under it,
    // and only the strip is on trial.
    let clock = s.fake_clock;
    band(&mut s, 90);
    s.fake_clock = clock.map(|(t, step)| (t - step, step));
    let settled = band(&mut s, 1);
    let worst = mid
        .iter()
        .zip(&settled)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(
        worst <= 12,
        "the strip moved mid-switch (max channel diff {worst})"
    );
}

/// A remote's whole lap: Up from the host row lands on the strip, Left and Right walk the
/// tabs, Down returns to the screen, L1/R1 jump from content, and Back at a root leaves.
#[test]
fn navigation_lap() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    assert_eq!(
        s.handle_menu(MenuEvent::Move(MenuDir::Up))
            .map(|p| format!("{p:?}")),
        Some("Move".into())
    );
    assert!(s.strip_focus, "up from the host row lands on its tab");
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    assert_eq!(s.tab, Tab::Games);
    assert!(matches!(s.stack.as_slice(), [Screen::Library(_)]));
    finish_motion(&mut s);
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    assert_eq!(s.tab, Tab::Players);
    finish_motion(&mut s);
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    assert_eq!(s.tab, Tab::Settings);
    finish_motion(&mut s);
    assert!(matches!(
        s.handle_menu(MenuEvent::Move(MenuDir::Right)),
        Some(MenuPulse::Boundary)
    ));
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    assert!(!s.strip_focus, "down returns to the screen");
    assert!(
        matches!(s.stack.as_slice(), [Screen::Settings(st)] if st.strip_focus_for_test()),
        "on Settings, to its sections first"
    );
    for _ in 0..3 {
        s.handle_menu(MenuEvent::JumpBack);
        finish_motion(&mut s);
    }
    assert!(matches!(s.stack.as_slice(), [Screen::Home(_)]));
    s.handle_menu(MenuEvent::Back);
    assert!(s.strip_focus, "back from a root lands on its tab");
    s.handle_menu(MenuEvent::Back);
    assert!(s.take_action().is_none(), "the tab's back asks first");
    finish_motion(&mut s);
    s.handle_menu(MenuEvent::Confirm);
    assert!(matches!(s.take_action(), Some(OverlayAction::Quit)));
}

/// Back climbs one layer a press: Settings' rows, its sections, the tab, then the exit
/// question, whose Back stays. An Apple TV cannot exit, so its tab's Back does nothing; a Mac
/// asks and quits.
#[test]
fn back_climbs_from_settings_rows_to_the_exit_question() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    assert!(s.switch_tab(Tab::Settings));
    finish_motion(&mut s);
    let sections = |s: &Shell| matches!(s.stack.as_slice(), [Screen::Settings(st)] if st.strip_focus_for_test());
    assert!(!s.strip_focus && !sections(&s), "focus starts on the rows");
    s.handle_menu(MenuEvent::Back);
    assert!(!s.strip_focus && sections(&s), "rows → sections");
    s.handle_menu(MenuEvent::Back);
    assert!(s.strip_focus && s.at_root(), "sections → tab");
    s.handle_menu(MenuEvent::Back);
    assert!(
        matches!(s.stack.as_slice(), [_, Screen::Prompt(_)]),
        "tab → question"
    );
    finish_motion(&mut s);
    s.handle_menu(MenuEvent::Back);
    finish_motion(&mut s);
    assert!(
        s.take_action().is_none() && s.at_root(),
        "the question's back stays"
    );

    let apple = |tv| {
        let mut opts = test_options();
        opts.device.platform = Platform::Apple;
        opts.device.tv = tv;
        let (console, library) = (ConsoleShared::default(), LibraryShared::default());
        let home = vec![Screen::Home(HomeScreen::new())];
        let mut s = Shell::new(console, library, ConsoleBus::default(), opts, home).unwrap();
        s.sync();
        s
    };
    let mut tv = apple(true);
    for _ in 0..3 {
        tv.handle_menu(MenuEvent::Back);
    }
    assert!(tv.at_root() && tv.stack.len() == 1 && tv.take_action().is_none());

    let mut mac = apple(false);
    for _ in 0..2 {
        mac.handle_menu(MenuEvent::Back);
    }
    finish_motion(&mut mac);
    assert!(
        matches!(mac.stack.as_slice(), [_, Screen::Prompt(_)]),
        "a Mac asks"
    );
    mac.handle_menu(MenuEvent::Confirm);
    assert!(matches!(mac.take_action(), Some(OverlayAction::Quit)));
}

/// The tab's Back opens the device's power menu where the device has any action, and Exit there
/// leaves without another question. Where it has none, the exit question comes.
#[test]
fn back_at_the_root_opens_the_power_menu_where_the_device_has_one() {
    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    let to_menu = |s: &mut Shell| {
        while s.stack.len() == 1 {
            s.handle_menu(MenuEvent::Back);
        }
        finish_motion(s);
    };
    to_menu(&mut s);
    assert!(matches!(s.top(), Some(Screen::Prompt(_))));
    s.handle_menu(MenuEvent::Back);
    finish_motion(&mut s);

    console.set_device_actions(crate::screens::power::actions_for_test());
    to_menu(&mut s);
    assert!(matches!(s.top(), Some(Screen::Power(_))));
    s.handle_menu(MenuEvent::Back);
    finish_motion(&mut s);
    assert!(s.take_action().is_none() && s.at_root(), "its Back stays");

    to_menu(&mut s);
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    let exit = pf_l10n::console::console_power_exit();
    press_until(&mut s, MenuEvent::Move(MenuDir::Down), exit, |s| {
        s.focus_announcement().as_deref() == Some(exit)
    });
    s.handle_menu(MenuEvent::Confirm);
    assert!(matches!(s.take_action(), Some(OverlayAction::Quit)));
}

/// A tab root that places nothing to focus parks focus on its tab, where Down stays;
/// once the root places targets, the parked focus goes back in by itself.
#[test]
fn a_root_with_nothing_to_focus_parks_focus_on_the_strip() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    frame(&mut s);
    s.root_targets = Some(0);
    s.sync();
    assert!(s.strip_focus, "focus parks on the tab");
    assert!(matches!(
        s.handle_menu(MenuEvent::Move(MenuDir::Down)),
        Some(MenuPulse::Boundary)
    ));
    assert!(s.strip_focus, "nothing below takes it");

    s.strip_parked = true;
    s.root_targets = Some(3);
    s.sync();
    assert!(!s.strip_focus, "the root's targets take it back");
}

/// Controller rumble off keeps the console's own pulses off the pad; the move still lands.
#[test]
fn rumble_off_silences_menu_pulses() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.settings.pad_rumble = false;
    s.note_input_source(crate::console::InputSource::Pad);
    let up = MenuEvent::Move(MenuDir::Up);
    let pulse = s.handle_menu(up).expect("a step");
    assert!(s.feel(pulse, Some(up)).is_none());
    assert!(s.strip_focus, "up from the host row still lands on its tab");
}

/// What a host was handed to play.
type Played = Arc<std::sync::Mutex<Vec<Sound>>>;

/// A shell whose host plays the menu's sounds in `font`.
fn heard(font: &str) -> (Shell, Played) {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.settings.menu_sounds = font.into();
    let played = Played::default();
    let to = played.clone();
    s.play_sounds_on(Arc::new(move |sound| to.lock().unwrap().push(sound)));
    (s, played)
}

/// Every way to act is heard once, in hand or not, with Controller rumble off too. The pad's
/// speaker is silent beside a sound font.
#[test]
fn a_cue_is_heard_once_whatever_raised_it() {
    use crate::input::Key;
    let (mut s, played) = heard("tape");
    let took = || std::mem::take(&mut *played.lock().unwrap()).len();
    s.settings.pad_rumble = false;
    s.key(Key::Up, false, false);
    assert_eq!(took(), 1, "the keyboard");
    s.cue(MenuPulse::Success);
    assert_eq!(took(), 1, "a result");
    s.settings.pad_rumble = true;
    s.note_input_source(crate::console::InputSource::Pad);
    let feel = s.feel(MenuPulse::Move, None).expect("a pad feels it");
    assert_eq!((took(), feel.ticks), (1, false));
    s.tap(MenuEvent::Move(MenuDir::Down));
    assert_eq!(took(), 1, "a tapped hint");
}

/// Original is the pad's speaker alone, and a font this build lacks is Original.
#[test]
fn original_plays_nothing_on_the_main_output() {
    for font in ["original", "a font from next year"] {
        let (mut s, played) = heard(font);
        s.note_input_source(crate::console::InputSource::Pad);
        assert!(s.feel(MenuPulse::Move, None).expect("felt").ticks);
        assert!(played.lock().unwrap().is_empty());
    }
}

/// Click is the same tick on the main output, so the pad's speaker is silent.
#[test]
fn click_ticks_on_the_main_output() {
    let (mut s, played) = heard("click");
    s.note_input_source(crate::console::InputSource::Pad);
    assert!(!s.feel(MenuPulse::Move, None).expect("felt").ticks);
    let tick = Sound::Tick {
        cue: MenuPulse::Move,
        gain: 1.0,
    };
    assert_eq!(*played.lock().unwrap(), [tick]);
}

/// A stream has the output to itself: the menu fades as it starts and is silent until it ends.
#[test]
fn a_stream_hushes_the_menu() {
    let (mut s, played) = heard("bowls");
    s.cue(MenuPulse::Launch);
    s.session_phase(pf_client_core::console::SessionPhase::Streaming);
    s.cue(MenuPulse::Success);
    let played = std::mem::take(&mut *played.lock().unwrap());
    assert!(matches!(played[..], [Sound::Play { .. }, Sound::Hush]));
}

/// Up that a root screen bumps reaches its tab.
#[test]
fn a_bumped_up_at_a_root_reaches_the_strip() {
    let (mut s, _console, _library) = shell(vec![Screen::Players(Hosted::of(
        crate::screens::players::PlayersScreen::default(),
    ))]);
    frame(&mut s);
    s.sync();
    assert!(!s.strip_focus);
    assert!(matches!(
        s.handle_menu(MenuEvent::Move(MenuDir::Up)),
        Some(MenuPulse::Move)
    ));
    assert!(s.strip_focus);
}

/// OK on a remote acts on release; held, it is the card's menu and the release does
/// nothing more.
#[test]
fn a_held_ok_opens_the_card_menu() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.fake_clock = Some((10.0, 0.0));
    s.ok(true);
    s.fake_clock = Some((10.2, 0.0));
    s.ok(false);
    assert!(
        matches!(s.take_action(), Some(OverlayAction::Launch { .. })),
        "a click connects"
    );
    s.set_connecting(None);
    s.ok(true);
    s.fake_clock = Some((10.8, 0.0));
    s.sync();
    assert!(matches!(s.stack.last(), Some(Screen::CardMenu(_))));
    s.ok(false);
    assert!(
        s.take_action().is_none(),
        "the release after a hold does nothing"
    );
}

/// A warm-up tours the tabs and leaves the shell exactly where it was: same tab and stack,
/// nothing parked, the real library, and nothing asked of the host.
#[test]
fn a_warm_up_tours_the_tabs_and_changes_nothing() {
    let (mut s, _console, library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    s.bus.drain();
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((480, 300)).unwrap();
    let viewport = crate::console::Viewport::plain(480, 300);
    let mut frames = 0;
    s.warm_up(surface.canvas(), &viewport, &fonts, &mut |_| frames += 1);
    assert_eq!(
        frames,
        3 + 4 * 12,
        "the caller gets every tour frame to flush"
    );
    assert_eq!(s.tab, Tab::Hosts);
    assert!(matches!(s.stack.as_slice(), [Screen::Home(_)]));
    assert!(s.parked.iter().all(Option::is_none), "nothing parked");
    assert!(matches!(s.motion, Motion::None));
    assert!(
        library.snapshot().games.is_empty(),
        "the stand-in never reached the model"
    );
    assert!(
        s.library.snapshot().games.is_empty(),
        "the real library is back"
    );
    assert!(s.bus.drain().is_empty(), "nothing asked of the host");
}

#[test]
fn connect_flow_raises_launch_and_cancel() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.handle_menu(MenuEvent::Confirm); // paired+online host focused first
    assert!(matches!(
        s.take_action(),
        Some(OverlayAction::Launch { launch: None, .. })
    ));
    assert!(s.connect.card().is_some());
    // Cancel drops the takeover immediately. Waiting for a session phase burns the
    // connect budget; an embedder that drops a canceled dial sends no phase at all.
    s.handle_menu(MenuEvent::Back);
    assert!(matches!(
        s.take_action(),
        Some(OverlayAction::CancelConnect)
    ));
    assert!(
        s.connect.card().is_none(),
        "cancel drops the takeover itself"
    );
    s.session_ended(pf_client_core::connect::ConnectOutcome::Ended(None));
    assert!(s.connect.card().is_none());
}

/// An embedder that reports pictures keeps the connect card from the host's answer to the
/// first picture, with what the host waits on as its line. Another drops it at the answer.
#[test]
fn the_connect_card_waits_for_the_first_picture_with_the_start_line() {
    use pf_client_core::console::SessionPhase;
    use punktfunk_core::quic::{StartStage, StartStatus};
    let body = |s: &Shell| s.card().map(|(_, c)| c.body);
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.pictures = true;
    s.sync();
    s.handle_menu(MenuEvent::Confirm);
    assert!(matches!(
        s.take_action(),
        Some(OverlayAction::Launch { .. })
    ));
    s.session_phase(SessionPhase::Streaming);
    assert!(s.connect.card().is_some() && !s.in_stream);
    assert!(s.holds_stream(), "the card takes the pad off the stream");
    s.start_status(StartStatus {
        stage: StartStage::UpdatingSteam,
        percent: Some(40),
    });
    assert_eq!(
        body(&s),
        Some(pf_l10n::client::dial_start_steam_updating_percent(40))
    );
    s.first_picture();
    assert!(s.connect.card().is_none() && s.in_stream);
    assert!(!s.holds_stream());

    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.handle_menu(MenuEvent::Confirm);
    s.take_action();
    s.session_phase(SessionPhase::Streaming);
    assert!(s.connect.card().is_none() && s.in_stream);
}

fn finish_motion(s: &mut Shell) {
    // Seat the spring and run the real settle. Skipping it drops the bookkeeping
    // that pops a reversed push off the stack.
    if let Motion::Nav { spring, target, .. } = &mut s.motion {
        spring.pos = *target;
        spring.vel = 0.0;
    }
    s.finish_nav();
}

/// What a screen asks the host for in a frame that it leaves in is sent, and what it says is shown.
/// Where it then wants to go is no matter any more: the player has gone elsewhere.
#[test]
fn a_leaving_screen_loses_no_command() {
    let cmd = crate::screens::players::PadAction::OrderDone.command("");
    for replaced in [false, true] {
        let home = Screen::Home(HomeScreen::new());
        let (mut s, _console, _library) = shell(vec![home, searching()]);
        frame(&mut s);
        s.apply_nav(match replaced {
            true => Nav::Replace(Box::new(searching())),
            false => Nav::Pop,
        });
        frame(&mut s);
        s.bus.drain();
        let Motion::Nav { leaving, .. } = &mut s.motion else {
            panic!("no transition");
        };
        let left = leaving.as_mut().expect("a screen that leaves").view_mut();
        let asked = left.asked();
        asked.cmds.push(cmd.clone());
        (asked.toast, asked.tab) = (Some("Saved".into()), Some(Tab::Players));
        frame(&mut s);
        assert!(s.bus.drain().contains(&cmd), "{replaced}: no command");
        assert!(s.toast.is_some(), "{replaced}: no toast");
        assert_eq!(s.tab, Tab::Hosts, "{replaced}: it takes nobody along");
    }
}

/// The search on the first host, its field open.
fn searching() -> Screen {
    use crate::screens::search::Search;
    let device = crate::screens::Device::test();
    let search = Search::new(&hosts()[0], &Default::default(), &device);
    Screen::Search(crate::view::Hosted::of(search))
}

/// One frame. A component knows its open field, its rows and its keys from its first one on.
fn draw(s: &mut Shell) {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
}

/// Step at a fixed `dt` until settle. Bound so a spring that never settles fails
/// instead of hanging.
fn run_motion(s: &mut Shell) -> Vec<f64> {
    let mut path = Vec::new();
    for _ in 0..600 {
        match s.advance_nav(1.0 / 120.0) {
            Some(p) => path.push(p),
            None => return path,
        }
    }
    panic!("transition never settled");
}

/// The combined home: the games of the host the row rests on sit under it. Down past the
/// card's verbs lands on them without the desktop tile (the card above is the desk), OK
/// launches from there, and Up from their top row returns to the verbs.
#[test]
fn down_from_a_card_lands_on_its_games_and_launches_there() {
    fake_home();
    let console = ConsoleShared::default();
    console.set_hosts(hosts());
    let library = LibraryShared::default();
    let bus = ConsoleBus::default();
    let home = vec![Screen::Home(HomeScreen::new())];
    let mut s = Shell::new(console, library.clone(), bus.clone(), test_options(), home).unwrap();
    let fetched = |bus: &ConsoleBus| -> Vec<String> {
        (bus.drain().into_iter())
            .filter_map(|c| match c {
                ConsoleCmd::FetchLibrary { fp_hex, .. } => Some(fp_hex),
                _ => None,
            })
            .collect()
    };
    s.sync();
    assert_eq!(fetched(&bus), vec![hosts()[0].fp_hex.clone()]);
    s.sync();
    assert!(fetched(&bus).is_empty(), "asked once");

    library.set_games(
        &library.req(),
        vec![crate::library::LibraryGame {
            id: "steam:570".into(),
            title: "Dota 2".into(),
            store: "steam".into(),
            ..Default::default()
        }],
    );
    frame(&mut s);
    let below = |s: &Shell| matches!(s.stack.last(), Some(Screen::Home(h)) if h.shelf().is_some());
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    assert!(!below(&s), "the first Down lands on the card's verbs");
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    assert!(below(&s), "the second lands on the games");
    s.handle_menu(MenuEvent::Move(MenuDir::Up));
    assert!(!below(&s), "Up from the top row returns to the verbs");
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Confirm);
    match s.take_action() {
        Some(OverlayAction::Launch { launch, .. }) => {
            assert_eq!(launch.as_deref(), Some("steam:570"));
        }
        _ => panic!("OK on the games launches the title"),
    }
}

/// A shelf pushed with its fetch never adopts the list the model still holds: until the
/// platform answers, that list is the previous host's.
#[test]
fn a_fetch_clears_the_previous_hosts_list() {
    let (mut s, _console, library) = shell(vec![Screen::Home(HomeScreen::new())]);
    library.set_games(
        &library.req(),
        vec![crate::library::LibraryGame {
            id: "steam:570".into(),
            title: "Dota 2".into(),
            store: "steam".into(),
            ..Default::default()
        }],
    );
    s.sync();
    let snap = library.snapshot();
    assert!(matches!(snap.phase, crate::library::LibraryPhase::Loading));
    assert!(snap.games.is_empty());
}

/// The Games root opens its fetch on the model as it sends it: an answer that comes straight
/// back lands, and nothing later in the press moves the model off that fetch.
#[test]
fn a_games_root_fetch_is_open_before_it_goes_out() {
    let players = Hosted::of(crate::screens::players::PlayersScreen::default());
    let (mut s, _console, library) = shell(vec![Screen::Players(players)]);
    s.handle_menu(MenuEvent::JumpBack);
    let req = (s.bus.drain().into_iter())
        .find_map(|c| match c {
            ConsoleCmd::FetchLibrary { req, .. } => Some(req),
            _ => None,
        })
        .expect("the Games root fetches its host's games");
    assert_eq!(
        library.req(),
        req,
        "the model is on the fetch that went out"
    );
    library.set_games(&req, Vec::new());
    finish_motion(&mut s);
    frame(&mut s);
    assert!(matches!(
        library.snapshot().phase,
        crate::library::LibraryPhase::Empty
    ));
}

/// A woken host connects once, though the service clears its status only at its next
/// bus drain.
#[test]
fn a_woken_host_connects_once() {
    let host = hosts().remove(0);
    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    console.set_wake(Some(crate::model::WakeStatus {
        req: Default::default(),
        key: host.key.clone(),
        name: host.name.clone(),
        seconds: 12,
        timed_out: false,
        online: true,
        then_connect: true,
    }));
    for _ in 0..5 {
        s.sync();
    }
    let launches = std::iter::from_fn(|| s.take_action())
        .filter(|a| matches!(a, OverlayAction::Launch { .. }))
        .count();
    assert_eq!(launches, 1);
}

/// A pairing result belongs to the Pair screen that sent its request: another host's Pair
/// screen on top neither shows it nor closes on it. A failure leaves its own screen up, and the
/// screen can ask again.
#[test]
fn a_pairing_result_stays_with_its_own_host() {
    let rows = hosts();
    let (a, b) = (rows[0].clone(), rows[1].clone());
    let (mut s, console, _library) = shell(vec![
        Screen::Home(HomeScreen::new()),
        Screen::Pair(crate::view::Hosted::of(crate::screens::pair::Pair::new(
            &b,
            "deck",
            crate::screens::pair::Offer::Any,
        ))),
    ]);
    let paired = |req, key: &str| PairStatus {
        req,
        phase: PairPhase::Paired { key: key.into() },
    };
    let to_a = crate::model::RequestKey::new(&format!("{}:{}", a.addr, a.port));
    console.set_pair(paired(to_a, &a.key));
    s.sync();
    assert!(
        matches!(s.stack.last(), Some(Screen::Pair(_))),
        "B's screen stays"
    );
    // Request access is B's first row. It sends nothing while it waits for an answer.
    let ask = |s: &mut Shell| {
        s.handle_menu(MenuEvent::Confirm);
        let sent = s.bus.drain().into_iter().find_map(|c| match c {
            ConsoleCmd::RequestAccess { req, .. } => Some(req),
            _ => None,
        });
        sent.expect("B's screen sent its request")
    };
    let failed = PairStatus {
        req: ask(&mut s),
        phase: PairPhase::Failed("No.".into()),
    };
    console.set_pair(failed);
    s.sync();
    let asked = ask(&mut s);
    console.set_pair(paired(asked, &b.key));
    s.sync();
    assert!(
        !matches!(s.stack.last(), Some(Screen::Pair(_))),
        "its own result closes it"
    );
}

/// A list that the host refused until this device pairs again is asked for once that pairing is
/// done, and not after another host's.
#[test]
fn a_pairing_fetches_the_list_that_waited_for_it() {
    let refused = || crate::library::LibraryPhase::Error {
        title: String::new(),
        body: String::new(),
        can_retry: false,
        pair: true,
    };
    let rows = hosts();
    for (paired, fetched) in [(&rows[0], true), (&rows[1], false)] {
        let games = crate::screens::library::LibraryScreen::new(&rows[0]);
        let (mut s, console, library) = shell(vec![Screen::Library(games)]);
        s.sync();
        s.send_cmd(ConsoleCmd::fetch_library(&rows[0]));
        library.set_phase(&library.req(), refused());
        s.sync();
        s.bus.drain();
        console.set_pair(PairStatus {
            req: crate::model::RequestKey::new("any"),
            phase: PairPhase::Paired {
                key: paired.key.clone(),
            },
        });
        s.sync();
        let sent = s.bus.drain();
        let asks = |c: &ConsoleCmd| matches!(c, ConsoleCmd::FetchLibrary { .. });
        assert_eq!(sent.iter().any(asks), fetched, "{}", paired.name);
    }
}

/// A shell whose Pair screen, over the root `under`, has sent the request that the console then
/// answers with a pairing. Nothing has read the answer yet.
fn paired_over(under: Screen, root_targets: Option<usize>) -> Shell {
    let rows = hosts();
    let pair = crate::screens::pair::Pair::new(&rows[1], "deck", crate::screens::pair::Offer::Any);
    let stack = vec![under, Screen::Pair(crate::view::Hosted::of(pair))];
    let (mut s, console, _library) = shell(stack);
    s.sync();
    s.handle_menu(MenuEvent::Confirm);
    let mut sent = s.bus.drain().into_iter();
    let req = sent.find_map(|c| match c {
        ConsoleCmd::RequestAccess { req, .. } => Some(req),
        _ => None,
    });
    s.root_targets = root_targets;
    console.set_pair(PairStatus {
        req: req.expect("the screen sent its request"),
        phase: PairPhase::Paired {
            key: rows[1].key.clone(),
        },
    });
    s
}

/// The pairing that closes its screen has Home ask for its games before the next frame.
#[test]
fn home_asks_for_its_games_in_the_call_that_closes_the_pair_screen() {
    let mut s = paired_over(Screen::Home(HomeScreen::new()), None);
    s.sync();
    assert!(matches!(s.stack.as_slice(), [Screen::Home(_)]));
    let sent = s.bus.drain();
    let games = |c: &&ConsoleCmd| matches!(c, ConsoleCmd::FetchLibrary { .. });
    assert_eq!(sent.iter().filter(games).count(), 1);
}

/// A root that shows again has its focus settled before the next frame: on the strip with nothing
/// to focus, and back in the root with something.
#[test]
fn focus_settles_in_the_call_that_brings_the_root_back() {
    let players = || Screen::Players(Hosted::of(crate::screens::players::PlayersScreen::default()));
    let mut s = paired_over(players(), Some(0));
    s.sync();
    assert!(matches!(s.stack.as_slice(), [Screen::Players(_)]));
    assert!(s.strip_focus, "nothing to focus");
    let mut s = paired_over(players(), Some(3));
    (s.strip_focus, s.strip_parked) = (true, true);
    s.sync();
    assert!(matches!(s.stack.as_slice(), [Screen::Players(_)]));
    assert!(!s.strip_focus, "three targets take it back");
}

/// Y on a pinned card must carry that preset into the library. Falling back to the
/// host default would ignore the pin, which is why the card exists.
#[test]
fn a_pinned_cards_library_launches_with_its_preset() {
    let mut rows = hosts();
    let card = HostRow {
        key: "aa11\u{0}hdr".into(),
        pin: Some(crate::model::PresetChip {
            id: "hdr".into(),
            name: "HDR".into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        }),
        ..rows[0].clone()
    };
    rows.insert(1, card);
    let (mut s, console, library) = shell(vec![Screen::Home(HomeScreen::new())]);
    console.set_hosts(rows);
    s.sync();

    // Pinned card sits immediately after its host's primary tile.
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    s.handle_menu(MenuEvent::JumpForward);
    finish_motion(&mut s);
    match s.stack.last() {
        Some(Screen::Library(l)) => assert_eq!(
            l.title(),
            "Living Room PC \u{b7} HDR",
            "the shelf names the preset it will launch with"
        ),
        _ => panic!("Games on a pinned card opens its shelf"),
    }

    library.set_games(
        &library.req(),
        vec![crate::library::LibraryGame {
            id: "steam:570".into(),
            title: "Dota 2".into(),
            store: "steam".into(),
            ..Default::default()
        }],
    );
    // Down past the Desktops band, which arrives focused and launches nothing.
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Confirm);
    match s.take_action() {
        Some(OverlayAction::Launch { launch, preset, .. }) => {
            assert_eq!(launch.as_deref(), Some("steam:570"));
            assert_eq!(
                preset.as_deref(),
                Some("hdr"),
                "the launch carries the pinned card's preset"
            );
        }
        _ => panic!("A on a title raises a launch"),
    }
}

/// Primary tile: no one-off preset. The resolver sees `None` and uses the host binding.
#[test]
fn a_primary_tiles_library_leaves_the_preset_to_the_binding() {
    let (mut s, _console, library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.handle_menu(MenuEvent::JumpForward); // Games, on the focused host's shelf
    finish_motion(&mut s);
    library.set_games(
        &library.req(),
        vec![crate::library::LibraryGame {
            id: "steam:570".into(),
            title: "Dota 2".into(),
            store: "steam".into(),
            ..Default::default()
        }],
    );
    s.handle_menu(MenuEvent::Confirm);
    assert!(matches!(
        s.take_action(),
        Some(OverlayAction::Launch { preset: None, .. })
    ));
}

#[test]
fn wake_gates_input_in_the_same_press() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    // Office Tower is the second tile: offline and wakeable.
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    s.handle_menu(MenuEvent::Confirm);
    let w = s
        .wake
        .card()
        .expect("Waking card raised in the SAME call as the A press");
    assert_eq!(w.name, "Office Tower");
    assert!(!w.online);
    // Gate the next input. `sync` (first in `menu_event`) must not clear the
    // placeholder before the service thread reports a real status.
    assert!(s.handle_menu(MenuEvent::Move(MenuDir::Right)).is_none());
    assert!(
        s.wake.card().is_some(),
        "optimistic card survived a sync with no service status"
    );
    s.handle_menu(MenuEvent::Back);
    assert!(s.wake.card().is_none());
    assert!(s.handle_menu(MenuEvent::Move(MenuDir::Left)).is_some());
}

/// A game started off a sleeping host's shelf waits for the wake, through a Retry too, and is
/// what connects once the host answers. Back on the card drops it.
#[test]
fn a_sleeping_hosts_game_wakes_it_and_then_starts() {
    use crate::screens::ConnectIntent;
    let host = hosts().remove(1);
    let play = |s: &mut Shell| {
        s.sync();
        s.apply(Outbox {
            connect: Some(ConnectIntent::to_host(&host, Some(("steam:570", "Dota 2")))),
            ..Outbox::default()
        });
    };
    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let answer = |timed_out, online| {
        let card = console.wake().expect("a wake card is up");
        console.set_wake(Some(WakeStatus {
            timed_out,
            online,
            ..card
        }));
    };
    play(&mut s);
    assert_eq!(s.takeover(), Some(Takeover::Wake));
    assert!(s.take_action().is_none(), "nothing dials a sleeping host");
    answer(true, false);
    s.sync();
    s.handle_menu(MenuEvent::Confirm);
    answer(false, true);
    s.sync();
    s.sync();
    let launched: Vec<_> = std::iter::from_fn(|| s.take_action())
        .filter_map(|a| match a {
            OverlayAction::Launch { launch, .. } => Some(launch),
            _ => None,
        })
        .collect();
    assert_eq!(launched, [Some("steam:570".to_string())]);

    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    play(&mut s);
    s.handle_menu(MenuEvent::Back);
    s.sync();
    assert!(s.wake.card().is_none() && console.wake().is_none());
}

/// The library's Desktop tile wakes a sleeping host as the host's own card does.
#[test]
fn the_desktop_tile_wakes_a_sleeping_host() {
    let host = hosts().remove(1);
    let (mut s, _console, library) = shell(vec![Screen::Library(LibraryScreen::new(&host))]);
    library.set_games(&library.req(), Vec::new());
    s.sync();
    s.handle_menu(MenuEvent::Confirm);
    assert_eq!(s.takeover(), Some(Takeover::Wake));
    assert!(s.take_action().is_none());
}

/// With Auto-wake off, OK on a sleeping host dials at once: no wake card is raised and the
/// service is asked for no wake.
#[test]
fn ok_on_a_sleeping_host_dials_with_auto_wake_off() {
    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let mut rows = hosts();
    rows[1].auto_wake_off = true;
    console.set_hosts(rows);
    s.sync();
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    s.handle_menu(MenuEvent::Confirm);
    assert!(s.wake.card().is_none(), "no wake card");
    assert!(matches!(
        s.take_action(),
        Some(OverlayAction::Launch { launch: None, .. })
    ));
    let asked = s.bus.drain();
    assert!(
        !asked.iter().any(|c| matches!(c, ConsoleCmd::Wake { .. })),
        "no wake asked of the service"
    );
}

/// A on the wake card's Retry acts on the card: the tab hidden under it does not dip.
#[test]
fn a_on_a_takeover_leaves_the_screen_under_it_still() {
    let host = hosts().remove(0);
    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.strip_focus = true;
    console.set_wake(Some(WakeStatus {
        req: Default::default(),
        key: host.key.clone(),
        name: host.name.clone(),
        seconds: 30,
        timed_out: true,
        online: false,
        then_connect: false,
    }));
    s.sync();
    assert_eq!(s.takeover(), Some(Takeover::Wake));
    assert!(matches!(
        s.handle_menu(MenuEvent::Confirm),
        Some(MenuPulse::Confirm)
    ));
    assert!(!s.tab_plate_busy(), "the tab under the card stays still");
    console.set_wake(None);
    s.sync();
    assert_eq!(s.takeover(), None);
    s.handle_menu(MenuEvent::Confirm);
    assert!(s.tab_plate_busy(), "with the card gone, A dips the tab");
}

/// Tab / Shift+Tab walk the console's tabs, the keyboard's L1/R1.
#[test]
fn tab_and_shift_tab_change_tabs() {
    use crate::input::Key as Scancode;
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    assert!(s.key(Scancode::Tab, false, false), "Tab is consumed");
    assert_eq!(s.tab, Tab::Games, "Tab goes forward");
    s.motion = Motion::None;
    s.key(Scancode::Tab, false, false);
    assert_eq!(s.tab, Tab::Players);
    s.motion = Motion::None;
    assert!(s.key(Scancode::Tab, true, false));
    assert_eq!(s.tab, Tab::Games, "Shift+Tab goes back");
    s.motion = Motion::None;
    s.key(Scancode::Tab, false, true);
    assert_eq!(s.tab, Tab::Games, "held Tab doesn't skip tabs");
}

/// A right-click is Back on every screen, so a pointer always has a way out.
#[test]
fn a_secondary_press_goes_back() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.handle_menu(MenuEvent::Secondary); // Y → the host's menu
    s.motion = Motion::None;
    assert_eq!(s.stack.len(), 2);
    assert!(s.pointer(crate::pointer::Pointer {
        x: 10.0,
        y: 10.0,
        kind: crate::pointer::PointerKind::Back,
    }));
    // Same transition a B press uses.
    assert!(matches!(
        s.motion,
        Motion::Nav {
            kind: NavKind::Pop,
            ..
        }
    ));
}

/// Replace recedes the swapped-out screen, not its parent. A push paints the
/// screen beneath as the leaving layer; replace already popped, so without carrying
/// the predecessor the renderer recedes the parent. Asserted on the carried screen:
/// a frame diff would pin the look of a transition, not which screen it holds.
#[test]
fn a_replace_carries_the_screen_it_replaced() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.handle_menu(MenuEvent::Secondary);
    assert!(matches!(s.stack.last(), Some(Screen::CardMenu(_))));
    finish_motion(&mut s);

    // The first host's menu is [Connect with…, Browse games, Copy link, Host details…] —
    // three Downs. Pressed exactly so a reorder fails here, not on something destructive.
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Confirm);
    assert!(
        matches!(s.stack.last(), Some(Screen::CardMenu(m)) if m.title().ends_with("Details")),
        "Host details… opens the details"
    );
    assert_eq!(s.stack.len(), 2, "the menu was swapped out, not stacked on");
    match &s.motion {
        Motion::Nav {
            kind: NavKind::Push,
            leaving: Some(carried),
            ..
        } => assert!(
            matches!(carried.as_ref(), Screen::CardMenu(_)),
            "the receding layer must be the MENU; carrying nothing leaves the renderer to \
             recede the menu's parent, which is the reported flash"
        ),
        _ => panic!("a replace must be a push CARRYING its predecessor"),
    }

    s.handle_menu(MenuEvent::Back);
    finish_motion(&mut s);
    assert!(
        matches!(s.stack.last(), Some(Screen::CardMenu(_))),
        "a reversed replace lands where the user actually was"
    );
}

#[test]
fn y_opens_a_menu_on_every_host_card_and_none_on_the_action_tiles() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.handle_menu(MenuEvent::Secondary);
    assert!(matches!(s.stack.last(), Some(Screen::CardMenu(_))));
    s.motion = Motion::None;
    s.handle_menu(MenuEvent::Back);
    s.motion = Motion::None;
    // The third fixture host is discovered-only (`saved: false`): Pair… and Add host.
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    s.handle_menu(MenuEvent::Secondary);
    assert!(matches!(s.stack.last(), Some(Screen::CardMenu(_))));
    s.motion = Motion::None;
    s.handle_menu(MenuEvent::Back);
    s.motion = Motion::None;
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    s.handle_menu(MenuEvent::Secondary);
    assert!(
        matches!(s.stack.last(), Some(Screen::Home(_))),
        "Add Host is a tile, not a host"
    );
}

/// Presses `ev` until `reached` holds, and panics naming `target` when it never does.
/// 64 presses cross the longest list a test walks: General's rows in Settings.
fn press_until(
    s: &mut Shell,
    ev: MenuEvent,
    target: &str,
    mut reached: impl FnMut(&mut Shell) -> bool,
) {
    for _ in 0..64 {
        if reached(s) {
            return;
        }
        s.handle_menu(ev);
    }
    assert!(reached(s), "{ev:?} never reached {target}");
}

/// The next Settings section the remote's way: up onto the section strip, right, down.
fn next_section(s: &mut Shell) {
    let up = MenuEvent::Move(MenuDir::Up);
    press_until(
        s,
        up,
        "the Settings section strip",
        |s| matches!(s.stack.last(), Some(Screen::Settings(st)) if st.strip_focus_for_test()),
    );
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
}

/// The licences take a host's full notices once they arrive, draw them, and page with
/// Right; Back leaves.
#[test]
fn the_licences_page_through_a_hosts_notices() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let mut fx = crate::screens::Outbox::default();
    let licenses = Hosted::of(crate::screens::licenses::LicensesScreen::new(&mut fx));
    let (mut s, console, _library) = shell(vec![
        Screen::Home(HomeScreen::new()),
        Screen::Licenses(licenses),
    ]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    let notices: String = (0..12_000)
        .map(|i| format!("crate-{i} 1.0.0 — MIT OR Apache-2.0 — https://example.com/{i}\n"))
        .collect();
    console.set_licenses(vec![crate::model::LicenseSection {
        heading: "Third-party software".into(),
        text: notices,
    }]);
    let mut frame = |s: &mut Shell| s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    frame(&mut s);
    let Some(Screen::Licenses(l)) = s.stack.last() else {
        panic!("the licences are on top");
    };
    assert!(!l.waiting(), "the host's sections reached the screen");
    for _ in 0..3 {
        s.handle_menu(MenuEvent::Move(MenuDir::Right));
    }
    (0..60).for_each(|_| frame(&mut s));
    let Some(Screen::Licenses(l)) = s.stack.last_mut() else {
        panic!("paging stays on the licences");
    };
    let top = l.tree().stand()[0].2.top;
    assert!(top < -1000.0, "three pages down: {top}");
    s.handle_menu(MenuEvent::Back);
    finish_motion(&mut s);
    assert!(matches!(s.stack.last(), Some(Screen::Home(_))));
}

/// The shortcuts page draws without a host, and a pad leaves it with B.
#[test]
fn the_shortcuts_page_draws_and_a_pad_leaves_it() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let mut settings = pf_client_core::trust::Settings::default();
    let lib = crate::library::LibraryShared::default();
    let ctx = crate::screens::Ctx::test(&mut settings, &lib);
    let page = crate::screens::shortcuts::ShortcutsScreen::new(&ctx, Default::default());
    let (mut s, _console, _library) = shell(vec![
        Screen::Home(HomeScreen::new()),
        Screen::Shortcuts(Hosted::of(page)),
    ]);
    s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    let Some(Screen::Shortcuts(p)) = s.stack.last() else {
        panic!("the page is on top");
    };
    assert_eq!(p.title(), "Shortcuts");
    s.handle_menu(MenuEvent::Back);
    finish_motion(&mut s);
    assert!(matches!(s.stack.last(), Some(Screen::Home(_))));
}

/// A recording shortcut takes the host's test mode as the input test does; the chord held
/// when the first button lifts is saved, and the test mode ends with the recording.
#[test]
fn a_recording_shortcut_takes_the_pad_and_saves_its_chord() {
    use crate::model::{ConsoleCmd, PadTestState};
    use pf_client_core::shortcuts::{button_bit, Shortcuts, Trigger};
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let mut settings = pf_client_core::trust::Settings::default();
    let lib = crate::library::LibraryShared::default();
    let ctx = crate::screens::Ctx::test(&mut settings, &lib);
    let client = crate::screens::shortcuts::client(ctx.device.platform);
    let mut row =
        crate::screens::shortcuts::ShortcutRowScreen::edit(&ctx, Default::default(), client, 0);
    row.start_recording();
    let (mut s, console, _library) = shell(vec![
        Screen::Home(HomeScreen::new()),
        Screen::ShortcutRow(Hosted::of(row)),
    ]);
    let mut frame = |s: &mut Shell| s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    frame(&mut s);
    assert!(s.bus.drain().contains(&ConsoleCmd::PadTest {
        on: true,
        pad: None,
    }));
    for held in [&[][..], &["Y"], &["Y", "B"], &["B"]] {
        console.set_pad_test(PadTestState {
            held: held.iter().map(|h| h.to_string()).collect(),
            axes: Vec::new(),
            ..PadTestState::default()
        });
        frame(&mut s);
    }
    let saved = Shortcuts::parse(&s.settings.shortcuts);
    let yb = ["y", "b"].map(|n| button_bit(n).unwrap()).to_vec();
    assert_eq!(
        saved.bindings[0].trigger,
        Trigger::Pad {
            buttons: yb,
            hold: false
        }
    );
    frame(&mut s);
    assert!(s.bus.drain().contains(&ConsoleCmd::PadTest {
        on: false,
        pad: None,
    }));
}

/// The host's test mode follows the test screen: on while it is on top with the controller the
/// test names, drawn as that controller from the host's readings, and off again once a held B
/// takes it away.
#[test]
fn the_input_test_turns_the_hosts_test_mode_on_and_off() {
    use crate::model::{ConsoleCmd, PadTestState};
    use punktfunk_core::config::GamepadPref;
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let test = crate::screens::input_test::InputTestScreen::new("7", GamepadPref::SteamDeck);
    let (mut s, console, _library) = shell(vec![
        Screen::Home(HomeScreen::new()),
        Screen::InputTest(Hosted::of(test)),
    ]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    // Another controller drives the console: the test still draws the one it names.
    let driving = Some(GamepadPref::DualSense);
    let mut frame =
        |s: &mut Shell| s.render(surface.canvas(), 1280, 800, &fonts, None, driving, &[]);
    frame(&mut s);
    assert!(s.bus.drain().contains(&ConsoleCmd::PadTest {
        on: true,
        pad: Some("7".into()),
    }));
    let drawn = match s.stack.last() {
        Some(Screen::InputTest(test)) => Some(test.drawn_as()),
        _ => None,
    };
    assert_eq!(drawn, Some(GamepadPref::SteamDeck));
    for _ in 0..80 {
        console.set_pad_test(PadTestState {
            held: vec!["B".into()],
            axes: vec![("LX".into(), 0.5)],
            ..PadTestState::default()
        });
        frame(&mut s);
    }
    finish_motion(&mut s);
    frame(&mut s);
    assert!(
        matches!(s.stack.last(), Some(Screen::Home(_))),
        "a held B finished"
    );
    assert!(s.bus.drain().contains(&ConsoleCmd::PadTest {
        on: false,
        pad: None,
    }));
}

/// The Add card's search is renewed every 2 s while the card is open and the tab is on top, and
/// ended once when it closes, the tab is left or a stream starts.
#[test]
fn the_add_card_renews_its_search_and_ends_it_with_the_tab() {
    use crate::model::{BluetoothView, BtAdapter};
    use crate::screens::players::PadAction;
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((640, 400)).unwrap();
    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.device.pairs = crate::screens::Pairs::Here;
    // A quarter second a frame: the beat is 2 s and the test is not about smoothness.
    s.fake_clock = Some((100.0, 0.25));
    let mut frames = |s: &mut Shell, n: usize| {
        for _ in 0..n {
            s.render(surface.canvas(), 640, 400, &fonts, None, None, &[]);
        }
    };
    let scans = |s: &mut Shell| {
        let cmds = s.bus.drain();
        let count = |a: PadAction| cmds.iter().filter(|c| **c == a.command("")).count();
        (count(PadAction::Scan), count(PadAction::ScanStop))
    };
    assert!(s.switch_tab(Tab::Players));
    frames(&mut s, 12);
    assert_eq!(scans(&mut s), (0, 0), "a closed card searches for nothing");
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    s.handle_menu(MenuEvent::Confirm);
    // The session reports the search running.
    console.set_bluetooth(BluetoothView {
        adapter: BtAdapter::Searching,
        ..BluetoothView::default()
    });
    frames(&mut s, 20);
    assert_eq!(scans(&mut s), (3, 0), "at 0 s, 2 s and 4 s");
    s.in_stream = true;
    frames(&mut s, 2);
    assert_eq!(scans(&mut s), (0, 1), "a stream ends it");
    s.in_stream = false;
    frames(&mut s, 2);
    assert_eq!(scans(&mut s), (1, 0), "and it resumes after");
    assert!(s.switch_tab(Tab::Hosts));
    frames(&mut s, 2);
    assert_eq!(scans(&mut s), (0, 1), "leaving the tab ends it");
    assert!(s.switch_tab(Tab::Players));
    frames(&mut s, 20);
    assert_eq!(
        scans(&mut s),
        (0, 0),
        "and the card is closed when the tab returns"
    );
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    s.handle_menu(MenuEvent::Confirm);
    frames(&mut s, 2);
    s.handle_menu(MenuEvent::Back);
    frames(&mut s, 2);
    assert_eq!(
        scans(&mut s),
        (1, 1),
        "Back closes the card and ends the search"
    );
}

/// A preset's editor draws every row it can hold, and a step saves the override; the global
/// settings stay as they were.
#[test]
fn a_preset_editor_rasters_and_saves_over_the_global() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let edit =
        crate::screens::preset::PresetEdit::new("p1".into(), "Couch".into(), Default::default());
    let (mut s, _console, _library) = shell(vec![
        Screen::Home(HomeScreen::new()),
        Screen::PresetEdit(Hosted::of(edit)),
    ]);
    let mut frame = |s: &mut Shell| s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    frame(&mut s);
    let global = s.settings.clone();
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    frame(&mut s);
    assert_eq!(s.settings, global, "the preset changes, not Settings");
}

/// A grouped row draws its band captions, and the shell re-arranges the hosts when the
/// setting moves, with no new host list to prompt it.
#[test]
fn a_grouped_host_row_rasters_in_its_new_order() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let mut frame = |s: &mut Shell| s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    frame(&mut s);
    let before: Vec<String> = s.hosts.iter().map(|h| h.name.clone()).collect();
    s.settings.extra.insert("host_sort".into(), "name".into());
    s.settings
        .extra
        .insert("host_grouping".into(), "status".into());
    for _ in 0..3 {
        frame(&mut s);
    }
    let after: Vec<String> = s.hosts.iter().map(|h| h.name.clone()).collect();
    assert_eq!(after.len(), before.len());
    assert!(
        s.hosts.windows(2).all(|w| w[0].online >= w[1].online),
        "online before offline: {after:?}"
    );
}

/// The search screen draws with its keyboard up, and a search that found nothing draws its
/// state line rather than an empty field.
#[test]
fn a_search_and_its_empty_result_raster() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let (mut s, _console, library) = shell(vec![Screen::Home(HomeScreen::new()), searching()]);
    library.set_games(&library.req(), Vec::new());
    library.set_phase(&library.req(), crate::library::LibraryPhase::Ready);
    let mut frame = |s: &mut Shell| s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    for _ in 0..3 {
        frame(&mut s);
    }
    s.text_input("zz");
    s.handle_menu(MenuEvent::Back);
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Confirm);
    finish_motion(&mut s);
    frame(&mut s);
    let Some(Screen::Library(shelf)) = s.stack.last() else {
        panic!("the results replace the search");
    };
    assert!(shelf.no_match());
}

/// A hardware Space types through TextInput alone. As Confirm it also typed the
/// keyboard's focused key.
#[test]
fn a_hardware_space_types_one_space() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new()), searching()]);
    draw(&mut s);
    s.text_input("hollow");
    s.key(crate::input::Key::Space, false, false);
    s.text_input(" ");
    s.text_input("knight");
    let typed = s.edit_field().map(|f| f.text);
    assert_eq!(typed.as_deref(), Some("hollow knight"));
}

/// An input method's text in progress reaches the field's frame but not its value. The commit
/// replaces it, an empty edit ends it, and the keys it takes meanwhile never edit the field.
#[test]
fn text_in_progress_stays_out_of_the_value() {
    use crate::input::Key;
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new()), searching()]);
    let typed = |s: &Shell| s.edit_field().map(|f| f.text).unwrap_or_default();
    s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    s.text_input("ff");
    s.preedit("にほん");
    assert_eq!(typed(&s), "ff");
    s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    assert_eq!(s.ui.preedit, "にほん", "the field draws it");
    assert!(s.ui.caret.get().is_some(), "and says where its caret is");
    for key in [Key::Backspace, Key::Left, Key::Return, Key::Escape] {
        assert!(s.key(key, false, false), "{key:?} is the input method's");
    }
    assert!(s.editing());
    assert_eq!(typed(&s), "ff");
    s.text_input("日本");
    assert_eq!(typed(&s), "ff日本");
    assert!(s.preedit.is_empty(), "the commit replaced it");
    s.preedit("ご");
    s.preedit("");
    s.key(Key::Backspace, false, false);
    assert_eq!(typed(&s), "ff日", "an empty edit ended it");
}

#[test]
fn every_settings_tab_rasters() {
    let fonts = crate::theme::build_fonts().unwrap();
    let (w, h) = (1280u32, 800u32);
    let pads: Vec<PadInfo> = Vec::new();
    let mut surface = skia_safe::surfaces::raster_n32_premul((w as i32, h as i32)).unwrap();
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.handle_menu(MenuEvent::Tertiary); // X → Settings
    finish_motion(&mut s);

    let mut frame = |s: &mut Shell| {
        s.render(
            surface.canvas(),
            w,
            h,
            &fonts,
            Some("Xbox Wireless Controller"),
            Some(GamepadPref::Xbox360),
            &pads,
        );
    };
    // One lap of the strip. Walk to the end first so both row paths run, then one
    // frame per tab — every tab's rows fit on 800-tall. CPU SkSL is ~1s/frame in
    // debug; this is a panic catch, not an eyeball pass.
    for _ in 0..crate::screens::settings::rows::TAB_COUNT {
        for _ in 0..12 {
            s.handle_menu(MenuEvent::Move(MenuDir::Down));
        }
        frame(&mut s);
        next_section(&mut s);
    }
    // 640×400: pills are measured text, so a too-small width must clamp, not overflow.
    s.render(surface.canvas(), 640, 400, &fonts, None, None, &pads);
}

/// Where row `i` of the section that Settings shows stands.
fn settings_row(s: &mut Shell, i: usize) -> skia_safe::Rect {
    let (ctx, top) = s.ctx_and_top();
    let Screen::Settings(st) = top else {
        panic!("settings is not on top");
    };
    let id = format!("{:?}", st.row_ids(&ctx)[i]);
    st.tree().rect(&id).expect("the list drew its rows")
}

/// One rendered frame so the rows have real rects to press.
/// Settings open on Display, whose first rows are Aspect ratio, Resolution, Refresh rate and
/// Bitrate.
fn rendered_settings() -> (Shell, skia_safe::Rect) {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.handle_menu(MenuEvent::Tertiary); // X → Settings
    finish_motion(&mut s);
    next_section(&mut s);
    finish_motion(&mut s);
    s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    let row = settings_row(&mut s, 0);
    (s, row)
}

/// On a wide screen the Settings rows are a centred column at their full width.
#[test]
fn settings_rows_sit_centred() {
    let (_s, row) = rendered_settings();
    assert!(
        (row.center_x() - 640.0).abs() < 1.0,
        "row centre {}",
        row.center_x()
    );
    assert!((row.width() - crate::widgets::ROW_MAX_W as f32).abs() < 1.0);
}

/// A finger swipe across the list is a scroll and must not flip the landed-on value.
/// The same contact lifted in place is the tap, delivered on lift at the anchor.
#[test]
fn a_touch_swipe_scrolls_settings_without_changing_a_value() {
    use pf_client_core::console::{PointerButton, PointerInput};
    let (mut s, row) = rendered_settings();
    let (cx, cy) = (row.center_x(), row.center_y());
    // Resolution's observable: Native → Match window flips the flag; size stays (0, 0).
    let state = |s: &Shell| (s.settings.match_window, s.settings.width, s.settings.height);
    let before = state(&s);

    s.pointer_input(PointerInput::Down {
        x: cx,
        y: cy,
        button: PointerButton::Primary,
        touch: true,
    });
    for i in 1..=6 {
        s.pointer_input(PointerInput::Move {
            x: cx,
            y: cy - (i as f32) * 40.0,
        });
    }
    s.pointer_input(PointerInput::Up {
        x: cx,
        y: cy - 240.0,
        button: PointerButton::Primary,
    });
    assert_eq!(
        state(&s),
        before,
        "a swipe across a row is a scroll, not a value change"
    );

    s.pointer_input(PointerInput::Down {
        x: cx,
        y: cy,
        button: PointerButton::Primary,
        touch: true,
    });
    assert_eq!(state(&s), before, "a touch press must not act on contact");
    s.pointer_input(PointerInput::Up {
        x: cx,
        y: cy,
        button: PointerButton::Primary,
    });
    assert_ne!(
        state(&s),
        before,
        "the tap lands on the lift, at the anchor"
    );
}

/// A finger drags the Settings rows one to one; a flick keeps them going after the lift,
/// and that lift is no tap.
#[test]
fn a_finger_pans_and_flings_the_settings_list() {
    use pf_client_core::console::{PointerButton, PointerInput};
    let (mut s, _) = rendered_settings();
    // Display → Audio → Input → Controllers → Presets → About → General.
    for _ in 0..6 {
        next_section(&mut s);
    }
    // A short window, so the nine rows overflow the list by a few rows.
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 400)).unwrap();
    let mut frame = |s: &mut Shell| s.render(surface.canvas(), 1280, 400, &fonts, None, None, &[]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    frame(&mut s);
    frame(&mut s);
    // Row 3 stays on screen across the whole scroll range.
    let top = |s: &mut Shell| settings_row(s, 3).top;
    let before = (top(&mut s), s.settings.clone());
    let general = |s: &Shell| matches!(s.stack.last(), Some(Screen::Settings(st)) if st.section_for_test() == Section::General);
    assert!(general(&s), "the longest tab");
    let r = settings_row(&mut s, 2);
    let (x, y) = (r.center_x(), r.center_y());
    s.pointer_input(PointerInput::Down {
        x,
        y,
        button: PointerButton::Primary,
        touch: true,
    });
    // 20 px up a frame: the first step leaves slop, the next three move the rows.
    for i in 1..=4 {
        s.pointer_input(PointerInput::Move {
            x,
            y: y - 20.0 * i as f32,
        });
        frame(&mut s);
    }
    let panned = top(&mut s);
    assert!(
        (before.0 - 60.0 - panned).abs() < 0.01,
        "{} → {panned}",
        before.0
    );
    // Lifted mid-flick at 1200 px/s: the rows keep going, then stop.
    s.pointer_input(PointerInput::Up {
        x,
        y: y - 80.0,
        button: PointerButton::Primary,
    });
    for _ in 0..180 {
        frame(&mut s);
    }
    let flung = top(&mut s);
    assert!(
        flung < panned - 30.0,
        "the fling carried on: {panned} → {flung}"
    );
    frame(&mut s);
    assert_eq!(top(&mut s), flung, "and came to rest");
    assert_eq!(s.settings, before.1, "a drag's lift changes nothing");
}

/// A finger held still on a row is the pad's Secondary on that row: on Bitrate that
/// opens the typed field. The lift is no tap, or it would commit and close the field.
#[test]
fn a_long_press_is_secondary_on_the_row_under_the_finger() {
    use pf_client_core::console::{PointerButton, PointerInput};
    let (mut s, _) = rendered_settings();
    let bitrate = settings_row(&mut s, 5);
    let (x, y) = (bitrate.center_x(), bitrate.center_y());
    s.fake_clock = Some((10.0, 0.0));
    s.pointer_input(PointerInput::Down {
        x,
        y,
        button: PointerButton::Primary,
        touch: true,
    });
    s.fake_clock = Some((10.4, 0.0));
    s.tick_touch();
    assert!(!s.editing(), "not held long enough yet");
    s.fake_clock = Some((10.6, 0.0));
    s.tick_touch();
    assert!(s.editing(), "held on Bitrate opens its typed field");
    s.pointer_input(PointerInput::Up {
        x,
        y,
        button: PointerButton::Primary,
    });
    assert!(s.editing(), "the lift after a long press does not tap");
}

/// A mouse press still acts on contact. Only touch defers to the lift.
#[test]
fn a_mouse_press_still_acts_on_contact() {
    use pf_client_core::console::{PointerButton, PointerInput};
    let (mut s, row) = rendered_settings();
    let state = |s: &Shell| (s.settings.match_window, s.settings.width, s.settings.height);
    let before = state(&s);
    s.pointer_input(PointerInput::Down {
        x: row.center_x(),
        y: row.center_y(),
        button: PointerButton::Primary,
        touch: false,
    });
    assert_ne!(state(&s), before, "a mouse click acts on the press");
}

/// One tick per `DRAG_TICK_DP` past slop; the lift after a drag presses nothing.
/// Ticks act on the cursor, not drawn rects, so no render.
#[test]
fn a_horizontal_drag_steps_the_home_carousel() {
    use pf_client_core::console::{PointerButton, PointerInput};
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.pointer_input(PointerInput::Down {
        x: 640.0,
        y: 400.0,
        button: PointerButton::Primary,
        touch: true,
    });
    // First move leaves slop (locks X); the second is one tick left — next tile.
    s.pointer_input(PointerInput::Move { x: 620.0, y: 400.0 });
    s.pointer_input(PointerInput::Move {
        x: 620.0 - DRAG_TICK_DP as f32,
        y: 400.0,
    });
    s.pointer_input(PointerInput::Up {
        x: 620.0 - DRAG_TICK_DP as f32,
        y: 400.0,
        button: PointerButton::Primary,
    });
    // Second host is offline with a stored MAC: Confirm raises wake. That proves
    // the drag moved the cursor and the lift itself pressed nothing.
    assert!(
        s.wake.card().is_none(),
        "the drag itself must not activate anything"
    );
    s.handle_menu(MenuEvent::Confirm);
    assert!(
        s.wake.card().is_some(),
        "Confirm after a one-tick drag lands on the second host's wake"
    );
}

/// A canceled touch is dropped whole: a stray lift after Cancel must not act.
#[test]
fn a_canceled_touch_never_acts() {
    use pf_client_core::console::{PointerButton, PointerInput};
    let (mut s, row) = rendered_settings();
    let state = |s: &Shell| (s.settings.match_window, s.settings.width, s.settings.height);
    let before = state(&s);
    s.pointer_input(PointerInput::Down {
        x: row.center_x(),
        y: row.center_y(),
        button: PointerButton::Primary,
        touch: true,
    });
    s.pointer_input(PointerInput::Cancel);
    s.pointer_input(PointerInput::Up {
        x: row.center_x(),
        y: row.center_y(),
        button: PointerButton::Primary,
    });
    assert_eq!(
        state(&s),
        before,
        "cancel dropped the gesture; the stray lift presses nothing"
    );
}

/// Back mid-push retargets the same spring rather than queuing a pop. Cancel-and-play
/// snaps because the two recipes disagree on position; carrying `pos` cannot.
/// Assert the first sample after retarget is within a frame of travel.
#[test]
fn back_mid_push_turns_the_screen_around() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.handle_menu(MenuEvent::Secondary); // Y → the host's menu
    assert_eq!(s.stack.len(), 2);

    let mut before = 0.0;
    for _ in 0..12 {
        before = s.advance_nav(1.0 / 120.0).expect("still in flight");
    }
    assert!(before > 0.05 && before < 0.95, "mid-flight, got {before}");
    assert!(s.nav_back(), "Back is answered by the transition itself");
    assert_eq!(
        s.stack.len(),
        2,
        "the screen is still on the stack while it flies back"
    );

    let path = run_motion(&mut s);
    assert!(!path.is_empty(), "the reversal actually animated");
    assert!(
        (path[0] - before).abs() < 0.05,
        "jumped from {before} to {}",
        path[0]
    );
    assert!(*path.last().expect("non-empty") < before);
    assert_eq!(
        s.stack.len(),
        1,
        "the reversed push took its screen back off"
    );
    assert!(matches!(s.motion, Motion::None));
}

/// Back at the root is not a reversal: there is no parent, and B there goes to the tab.
/// Decline it so the normal path can answer.
#[test]
fn back_mid_push_at_the_root_is_left_to_the_normal_path() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    // Replace at the root pushes without deepening the stack.
    s.apply_nav(crate::screens::Nav::Replace(Box::new(Screen::Home(
        HomeScreen::new(),
    ))));
    assert_eq!(s.stack.len(), 1);
    s.advance_nav(1.0 / 120.0);
    assert!(!s.nav_back(), "nothing to reverse into");
    finish_motion(&mut s);
    assert_eq!(s.stack.len(), 1, "and the root survived");
}

/// Mid-pop Confirm is a mis-tap and is refused. Mid-pop Back is a held B: start
/// the next pop at once rather than queuing it behind the current one.
#[test]
fn mid_pop_refuses_confirm_but_honours_another_back() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.handle_menu(MenuEvent::Secondary); // → the host's menu
    finish_motion(&mut s);
    s.handle_menu(MenuEvent::Move(MenuDir::Down)); // a row that would push if activated
    s.handle_menu(MenuEvent::Back); // start the pop
    assert!(matches!(s.motion, Motion::Nav { .. }));
    let mid = s.advance_nav(1.0 / 120.0).expect("in flight");
    assert!(mid < NAV_INPUT_OPENS, "the test needs an early sample");

    let depth = s.stack.len();
    assert!(
        s.handle_menu(MenuEvent::Confirm).is_none(),
        "A mid-pop does nothing"
    );
    assert_eq!(s.stack.len(), depth, "and pushes nothing");

    s.handle_menu(MenuEvent::Back);
    finish_motion(&mut s);
    assert!(s.strip_focus, "the root's pop lands on its tab");
    assert!(s.take_action().is_none(), "and quits nothing");
}

/// A completed pop frees the carried screen. Hint rects publish only at
/// `Motion::None` — mid-transition they are slid and scaled.
#[test]
fn a_completed_pop_frees_its_screen_and_republishes_hints() {
    let fonts = crate::theme::build_fonts().unwrap();
    let pads: Vec<PadInfo> = Vec::new();
    let (w, h) = (640u32, 400u32);
    let mut surface = skia_safe::surfaces::raster_n32_premul((w as i32, h as i32)).unwrap();
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.handle_menu(MenuEvent::Secondary);
    finish_motion(&mut s);
    s.handle_menu(MenuEvent::Back);

    assert!(
        matches!(
            &s.motion,
            Motion::Nav {
                leaving: Some(_),
                ..
            }
        ),
        "the popped screen is parked on the motion"
    );
    s.render(surface.canvas(), w, h, &fonts, None, None, &pads);
    assert!(
        s.hint_rects().is_empty(),
        "mid-transition the drawn rects are slid and scaled, so none are published"
    );

    run_motion(&mut s);
    assert!(matches!(s.motion, Motion::None));
    s.render(surface.canvas(), w, h, &fonts, None, None, &pads);
    assert!(
        !s.hint_rects().is_empty(),
        "settled, the legend is clickable again"
    );
}

/// One small frame. A freshly pushed screen adopts the shared model on its first
/// sync; asserting on content before that is asking before the answer exists.
/// What a test reads of the last frame.
impl Shell {
    /// The boxes of the legend that a press finds, px: none during a transition, and none while a
    /// toast has the bar's place.
    fn hint_rects(&self) -> Vec<(crate::glyphs::HintKey, Rect)> {
        let over = self.takeover().is_some();
        let bar = matches!(self.motion, Motion::None) && self.toast_on_bar(self.t()) < 0.999;
        let last = self.picture.legends().pop().filter(|_| over || bar);
        last.unwrap_or_default()
    }

    /// Where the chip was drawn, px.
    fn chip_rect(&self) -> Option<Rect> {
        let drawn = self.picture.around().heard("chip").pop();
        drawn.map(|(rect, _)| rect)
    }

    /// The plate on the tabs is on its way.
    fn tab_plate_busy(&self) -> bool {
        self.picture.around().plate_busy()
    }

    /// The surface as the painters under and over the screens share it.
    fn scene(&self) -> crate::view::shell::Scene {
        crate::view::shell::Scene {
            backdrop: self.backdrop.clone(),
            detail: self.field_detail(),
            insets: [0.0; 4],
            foot: BOTTOM_BAND,
            reach: self.reach.clone(),
        }
    }

    /// The time the field and a takeover's ground draw themselves by at `t`.
    fn field_clock(&self, t: f64) -> f64 {
        use crate::render::Painter;
        use crate::view::shell::{Field, Ground};
        let still = self.reduce_motion();
        let moves = Field(self.scene()).reads_clock(still);
        assert_eq!(moves, Ground(self.scene()).reads_clock(still));
        f64::from(u8::from(moves)) * t
    }

    /// The cards the last frame drew, the lowest first, each with its legend's boxes.
    fn drawn_cards(&self) -> takeover::Drawn {
        use crate::view::shell::Page;
        use takeover::Shape;
        let shown = self.picture.shown();
        let shown = shown.as_ref().expect("a frame was drawn");
        let card = shown.card.as_ref().map(|c| match c.page {
            Page::Words { spinner, .. } => (Shape::Plain { spinner }, !c.keys.is_empty()),
            Page::Speed(_) => (Shape::Chart, !c.keys.is_empty()),
        });
        let hold = (shown.hold.as_ref()).map(|c| (Shape::Hold, !c.keys.is_empty()));
        let mut legends = self.picture.legends().into_iter();
        let mut own = |keyed: bool| keyed.then(|| legends.next()).flatten();
        let all = card.into_iter().chain(hold);
        all.map(|(shape, keyed)| (shape, own(keyed).unwrap_or_default()))
            .collect()
    }
}

fn frame(s: &mut Shell) {
    let fonts = crate::theme::build_fonts().unwrap();
    let pads: Vec<PadInfo> = Vec::new();
    let mut surface = skia_safe::surfaces::raster_n32_premul((480, 300)).unwrap();
    s.render(surface.canvas(), 480, 300, &fonts, None, None, &pads);
}

/// A tab switch into Games, then Down onto the Desktops tile: the library tree's plate must
/// sit on that tile, not a shift off it. Through the shell, with its clock, its tab slide
/// and a TV's scale.
#[test]
fn the_plate_sits_on_the_desktops_tile_after_a_tab_switch() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1920, 1080)).unwrap();
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    let mut frame = |s: &mut Shell| s.render(surface.canvas(), 1920, 1080, &fonts, None, None, &[]);
    for _ in 0..45 {
        frame(&mut s);
    }
    s.handle_menu(MenuEvent::JumpForward);
    for _ in 0..45 {
        frame(&mut s);
    }
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    for _ in 0..240 {
        frame(&mut s);
    }
    let Some(Screen::Library(l)) = s.stack.last() else {
        panic!("the Games tab is on top");
    };
    let (plate, item) = l.plate_vs_focus().expect("the plate rests on a tile");
    let off = (
        plate.left - item.left,
        plate.top - item.top,
        plate.right - item.right,
        plate.bottom - item.bottom,
    );
    assert!(
        off.0.abs() < 1.0 && off.1.abs() < 1.0 && off.2.abs() < 1.0 && off.3.abs() < 1.0,
        "plate {plate:?} vs tile {item:?}: off by {off:?}"
    );
}

fn mixed_library(library: &LibraryShared) {
    let g = |id: &str, title: &str, store: &str, platform: Option<&str>, launcher: bool| {
        crate::library::LibraryGame {
            id: id.into(),
            title: title.into(),
            store: store.into(),
            launcher,
            platform: platform.map(str::to_string),
            ..Default::default()
        }
    };
    library.set_games(
        &library.req(),
        vec![
            g("l1", "Steam Big Picture", "steam", None, true),
            g("s1", "Dota 2", "steam", None, false),
            g("s2", "Half-Life", "steam", None, false),
            g("p1", "Demon's Souls", "custom", Some("PS3"), false),
            g("p2", "The Last of Us", "custom", Some("PS3"), false),
            g("n1", "Super Metroid", "custom", Some("SNES"), false),
        ],
    );
}

/// OK on a Collections tile opens that platform's shelf; Back returns to the tab.
#[test]
fn a_collection_tile_opens_one_platform_and_backs_out() {
    let (mut s, _console, library) = shell(vec![Screen::Home(HomeScreen::new())]);
    // The row above the field, so the tab seats on its first tile.
    s.settings.library_sections = "collections,games".into();
    s.sync();
    mixed_library(&library);
    s.handle_menu(MenuEvent::JumpForward); // R1 → Games, this host's shelf
    finish_motion(&mut s);
    assert!(matches!(s.stack.last(), Some(Screen::Library(_))));

    // Tiles sort A–Z with the launchers left out: PS3, SNES, Steam.
    s.handle_menu(MenuEvent::Confirm);
    finish_motion(&mut s);
    frame(&mut s); // the new shelf adopts the shared model on its first sync
    let Some(Screen::Library(shelf)) = s.stack.last() else {
        panic!("A on a collection tile opens a shelf");
    };
    assert_eq!(shelf.len_for_test(), 2, "PS3 has exactly its two titles");
    assert!(
        shelf.title().ends_with("PS3"),
        "the breadcrumb names the collection: {}",
        shelf.title()
    );

    s.handle_menu(MenuEvent::Back);
    finish_motion(&mut s);
    frame(&mut s);
    let Some(Screen::Library(shelf)) = s.stack.last() else {
        panic!("back to the Games tab");
    };
    assert_eq!(
        shelf.len_for_test(),
        5,
        "the whole library again; the desktop and the launcher sit in their bands"
    );
}

/// Rescan sits past Add Host and must never start a session: accidental A on the
/// end of the strip raises a scan, not a Launch.
#[test]
fn the_rescan_tile_probes_and_never_connects() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    // Hosts, then Add Host, then Rescan — walk to the end.
    for _ in 0..12 {
        s.handle_menu(MenuEvent::Move(MenuDir::Right));
    }
    assert!(
        s.stack
            .last()
            .is_some_and(|sc| matches!(sc, Screen::Home(_))),
        "still on the home carousel"
    );
    s.handle_menu(MenuEvent::Confirm);

    assert!(
        s.take_action().is_none(),
        "a scan must raise no Launch, and no Quit"
    );
    assert!(
        s.connect.card().is_none(),
        "and must not open the connect card"
    );
    assert_eq!(s.stack.len(), 1, "and must push no screen");
    assert!(s.toast.is_some(), "it says it is scanning");
    // One step back is Add Host, which does push — proof the walk reached the end.
    s.handle_menu(MenuEvent::Move(MenuDir::Left));
    s.handle_menu(MenuEvent::Confirm);
    assert!(
        matches!(s.stack.last(), Some(Screen::AddHost(_))),
        "the tile before Rescan is Add Host"
    );
}

/// Error tint is fixed, not palette-derived. `jade` accent is green; reporting
/// a failure in the colour the rest of the UI uses for "this is fine" is the bug.
#[test]
fn toast_kinds_are_visually_distinct() {
    use crate::shell::{ToastKind, ToastMark};
    let ui = &crate::theme::Frame::default();
    let (info_c, info_m) = ToastKind::Info.look(ui);
    let (ok_c, ok_m) = ToastKind::Success.look(ui);
    let (err_c, err_m) = ToastKind::Error.look(ui);
    assert_eq!(info_m, ToastMark::Dot);
    assert_eq!(ok_m, ToastMark::Check);
    assert_eq!(err_m, ToastMark::Bang);
    let rgb = |c: skia_safe::Color4f| (c.r, c.g, c.b);
    assert_ne!(rgb(info_c), rgb(ok_c));
    assert_ne!(rgb(ok_c), rgb(err_c));

    // Green-accented palette: Success follows it, Error must not.
    let jade = crate::theme::Ink::of(crate::palette::palette("jade"));
    let ui = &crate::theme::Frame::new(jade, false, false, 0.0);
    let (ok_jade, _) = ToastKind::Success.look(ui);
    let (err_jade, _) = ToastKind::Error.look(ui);
    assert_ne!(
        rgb(ok_jade),
        rgb(ok_c),
        "Success takes the palette's accent, so it moved"
    );
    assert_eq!(
        rgb(err_jade),
        rgb(err_c),
        "Error is fixed and must NOT follow the palette"
    );
}

/// Reduced motion freezes the field's clock and shortens the spring. Asserted on the clock, not
/// pixels: the field and the takeover's ground both read the time through it.
#[test]
fn reduce_motion_freezes_the_field_and_shortens_the_transition() {
    let fonts = crate::theme::build_fonts().unwrap();
    let pads: Vec<PadInfo> = Vec::new();
    let (w, h) = (1280u32, 800u32);
    let mut surface = skia_safe::surfaces::raster_n32_premul((w as i32, h as i32)).unwrap();
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let _slot = crate::os_theme::REDUCE_MOTION_TEST.lock().unwrap();

    assert!(!s.settings.reduce_motion, "off by default");
    assert_eq!(s.field_clock(12.5), 12.5);
    assert_eq!(s.nav_spec().damping, crate::anim::springs::NAV.damping);

    s.settings.reduce_motion = true;
    assert_eq!(s.field_clock(12.5), 0.0, "the field stops drifting");
    let spec = s.nav_spec();
    assert_eq!(
        spec.damping, 1.0,
        "critically damped: it arrives, never bounces"
    );
    assert!(
        spec.response < crate::anim::springs::NAV.response,
        "and quicker"
    );
    // Shader still draws at t = 0.
    s.render(surface.canvas(), w, h, &fonts, None, None, &pads);

    // Persist through the store so a restart keeps it.
    s.store.save(&s.settings);
    assert!(s.store.load().reduce_motion, "persisted");
    s.settings.reduce_motion = false;
    s.store.save(&s.settings);
    assert!(!s.store.load().reduce_motion, "and back off again");
}

/// An OS that answers wins over the console's own row, which then leaves Settings; one that
/// stops answering hands both back.
#[test]
fn the_os_reduce_motion_wins_and_hides_the_row() {
    let (s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let _slot = crate::os_theme::REDUCE_MOTION_TEST.lock().unwrap();
    assert!(!s.reduce_motion());
    crate::os_theme::set_os_reduce_motion(Some(true));
    assert!(s.reduce_motion(), "the OS asked for less motion");
    assert_eq!(s.field_clock(12.5), 0.0);
    crate::os_theme::set_os_reduce_motion(None);
    assert!(!s.reduce_motion(), "no answer: the stored setting again");
}

/// The backdrop keeps its offscreen and re-renders only when an input moves: a frame
/// inside `FIELD_STEP` blits the cached field, a bigger clock move or a new size
/// re-renders, and the reduced flag only picks the buffer's size.
#[test]
fn the_backdrop_caches_its_field() {
    let fonts = crate::theme::build_fonts().unwrap();
    let pads: Vec<PadInfo> = Vec::new();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.settings
        .extra
        .insert("android.reduce_ui_resolution".into(), true.into());
    // A fixed clock, advanced by hand: cache hits and misses must not hinge on
    // how slow a debug raster is.
    s.fake_clock = Some((0.0, 0.0));

    let mut frame = |s: &mut Shell, t: f64| {
        s.fake_clock = Some((t, 0.0));
        s.render(surface.canvas(), 1280, 800, &fonts, None, None, &pads);
        s.backdrop
            .borrow()
            .field
            .borrow()
            .as_ref()
            .map(|c| (c.size, c.t))
    };

    assert_eq!(frame(&mut s, 0.0), Some(((192, 120), 0.0)));
    // Inside FIELD_STEP the cached field is blitted, not re-rendered.
    assert_eq!(frame(&mut s, FIELD_STEP / 2.0), Some(((192, 120), 0.0)));
    // Past it the field re-renders at the new clock.
    assert_eq!(
        frame(&mut s, FIELD_STEP + 0.01),
        Some(((192, 120), FIELD_STEP + 0.01))
    );

    // A new target size invalidates the offscreen; 480 wide still scales to the edge.
    let mut small = skia_safe::surfaces::raster_n32_premul((480, 300)).unwrap();
    s.fake_clock = Some((2.0, 0.0));
    s.render(small.canvas(), 480, 300, &fonts, None, None, &pads);
    assert_eq!(
        s.backdrop.borrow().field.borrow().as_ref().map(|c| c.size),
        Some((192, 120))
    );

    // Flag off: still the offscreen, now at the full edge — 1280 wide is 512.
    s.settings
        .extra
        .insert("android.reduce_ui_resolution".into(), false.into());
    s.fake_clock = Some((3.0, 0.0));
    s.render(surface.canvas(), 1280, 800, &fonts, None, None, &pads);
    assert_eq!(
        s.backdrop.borrow().field.borrow().as_ref().map(|c| c.size),
        Some((512, 320))
    );
}

/// Bounding box of lit pixels: `(left, right, bottom)`. White ink on black, any channel.
fn ink_bounds(surface: &mut skia_safe::Surface, w: i32, h: i32) -> (i32, i32, i32) {
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
    assert!(
        surface.read_pixels(&info, &mut pixels, (w * 4) as usize, (0, 0)),
        "raster surface read-back"
    );
    let (mut left, mut right, mut bottom) = (i32::MAX, i32::MIN, i32::MIN);
    for (i, px) in pixels.chunks_exact(4).enumerate() {
        if px[0] > 60 {
            let (x, y) = (i as i32 % w, i as i32 / w);
            left = left.min(x);
            right = right.max(x);
            bottom = bottom.max(y);
        }
    }
    assert!(left <= right, "nothing was drawn");
    (left, right, bottom)
}

/// Compared to an unclamped control of the same string so Geist defines the line
/// box: the clamped heading must occupy the same one line the unclamped one does.
#[test]
fn a_heading_starts_on_its_column_and_never_takes_a_second_line() {
    let fonts = crate::theme::build_fonts().unwrap();
    let (w, h) = (1200, 200);
    let (x, y, size) = (crate::theme::EDGE_INSET, 18.0, 30.0);
    let title = "Living Room PC · Performance · PlayStation 3";
    let render = |max_w: f64| {
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        surface
            .canvas()
            .clear(skia_safe::Color4f::new(0.0, 0.0, 0.0, 1.0));
        fonts.heading(
            surface.canvas(),
            title,
            crate::theme::W::Bold,
            size,
            skia_safe::Color4f::new(1.0, 1.0, 1.0, 1.0),
            x,
            y,
            max_w,
        );
        ink_bounds(&mut surface, w, h)
    };

    // One line; a cap's left sidebearing sits a pixel or two right of origin, never left.
    let (loose_left, loose_right, loose_bottom) = render(1100.0);
    assert!(
        (loose_left as f64) >= x - 1.0 && (loose_left as f64) < x + 0.1 * 1100.0,
        "heading ink starts at {loose_left}, which is not the {x} column"
    );
    assert!(
        loose_right < w,
        "the control render was clipped by the surface"
    );

    // Ellipsize inside the budget instead of wrapping: right edge at the budget, same bottom.
    let budget = 300.0;
    let (tight_left, tight_right, tight_bottom) = render(budget);
    assert_eq!(
        tight_left, loose_left,
        "clamping the width must not move the heading's left edge"
    );
    assert!(
        (tight_right as f64) <= x + budget + 1.0,
        "heading ran to {tight_right}, past its {} budget",
        x + budget
    );
    assert!(
        tight_bottom <= loose_bottom + 1,
        "heading wrapped to a second line: it reaches {tight_bottom} where one line ends at \
         {loose_bottom}"
    );
}

/// Skia defaults `SkPaint::fAntiAlias` to false, so `Paint::new(colour, None)` hard-steps.
/// Asserted on a lone circle: a full render hides a few dozen jagged pixels in 1.02 M,
/// and no threshold that catches them survives a palette tweak. With AA the boundary
/// is a ring of partial coverage; without it every pixel is one of two values.
#[test]
fn geometry_is_anti_aliased() {
    let (w, h) = (64, 64);
    let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
    surface
        .canvas()
        .clear(skia_safe::Color4f::new(0.0, 0.0, 0.0, 1.0));
    // Off the pixel grid: a half-pixel centre has an edge that cannot be exact, so AA matters.
    surface.canvas().draw_circle(
        skia_safe::Point::new(31.5, 31.5),
        20.3,
        &crate::theme::fill(skia_safe::Color4f::new(1.0, 1.0, 1.0, 1.0)),
    );

    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
    assert!(
        surface.read_pixels(&info, &mut pixels, (w * 4) as usize, (0, 0)),
        "raster surface read-back"
    );
    // White on black: all three channels agree, so red alone is enough.
    let partial = pixels
        .chunks_exact(4)
        .filter(|px| (8..248).contains(&px[0]))
        .count();
    assert!(
        partial > 40,
        "an anti-aliased circle of r≈20 has a boundary ring of partially covered pixels; found \
         {partial}, which is what `Paint::new`'s aliased default looks like"
    );
}

/// Skia modulates a shader by the paint's alpha. `Paint::default` is opaque black so
/// gradients never noticed; a transparent "shader supplies the colour" placeholder
/// draws nothing. `theme::shaded` is opaque by construction; this holds it to that.
#[test]
fn a_shaded_paint_is_opaque_enough_to_draw() {
    let (w, h) = (32, 32);
    let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
    surface
        .canvas()
        .clear(skia_safe::Color4f::new(0.0, 0.0, 0.0, 1.0));
    let mut p = crate::theme::shaded();
    let stops = [
        skia_safe::Color4f::new(1.0, 1.0, 1.0, 1.0),
        skia_safe::Color4f::new(1.0, 1.0, 1.0, 1.0),
    ];
    p.set_shader(skia_safe::gradient::shaders::linear_gradient(
        (
            skia_safe::Point::new(0.0, 0.0),
            skia_safe::Point::new(0.0, h as f32),
        ),
        &skia_safe::gradient::Gradient::new(
            skia_safe::gradient::Colors::new_evenly_spaced(
                &stops,
                skia_safe::TileMode::Clamp,
                None,
            ),
            skia_safe::gradient::Interpolation::default(),
        ),
        None,
    ));
    surface
        .canvas()
        .draw_rect(skia_safe::Rect::from_wh(w as f32, h as f32), &p);

    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
    assert!(
        surface.read_pixels(&info, &mut pixels, (w * 4) as usize, (0, 0)),
        "raster surface read-back"
    );
    let lit = pixels.chunks_exact(4).filter(|px| px[0] > 200).count();
    assert_eq!(
        lit,
        (w * h) as usize,
        "an opaque white gradient over the whole surface should light every pixel; a paint \
         whose own alpha is 0 scales the shader away and leaves the field black"
    );
}

/// Code lines in the crate's source, files whose path ends in an entry of `skip` aside, that
/// carry one of `needles`, each after its file's path in `src/`, with `/` on every OS. Comments
/// are not code.
fn source_offenders(needles: &[&str], skip: &[&str]) -> Vec<String> {
    let mut offenders = Vec::new();
    let src = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
    let mut stack = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("the crate's own src is readable") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            if skip.iter().any(|s| path.ends_with(s)) {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("source is UTF-8");
            for (n, line) in text.lines().enumerate() {
                let code = line.trim_start();
                if code.starts_with("//") || code.starts_with('*') {
                    continue;
                }
                if needles.iter().any(|needle| code.contains(needle)) {
                    let name = path.strip_prefix(src).expect("a file of src").display();
                    let name = name.to_string().replace('\\', "/");
                    offenders.push(format!("{name}:{}: {code}", n + 1));
                }
            }
        }
    }
    offenders
}

/// Every paint in the crate is built by `theme::fill`/`stroke`/`layer`. A pixel test
/// only witnesses the shapes it draws; this witnesses the class. `&Paint::new(c, None)`
/// is the natural inline spelling, so it reappears in whichever file is being written.
#[test]
fn paints_are_built_by_the_theme_constructors() {
    // Concat so the needles do not appear in this file — the scan reads its own source.
    let needles = [concat!("Paint", "::new("), concat!("Paint", "::default()")];
    // theme/paint.rs holds the sanctioned constructors; raw paints are allowed there only.
    let offenders = source_offenders(&needles, &["theme/paint.rs"]);
    assert!(
        offenders.is_empty(),
        "these build a Skia paint directly, which means anti-aliasing is OFF on whatever they \
         draw — use `theme::fill`, `theme::stroke`, or `theme::layer` for a `save_layer` \
         paint:\n  {}",
        offenders.join("\n  ")
    );
}

/// Every glyph strokes at `theme::GLYPH_STROKE`: `icons::draw_icon` and `glyphs::pad_mark`
/// hold the weight, so a caller naming its own puts an odd mark beside every other.
#[test]
fn glyphs_draw_through_the_one_weight() {
    let needles = [concat!("draw_icon_", "weight(")];
    let offenders = source_offenders(&needles, &["icons.rs", "glyphs.rs"]);
    assert!(
        offenders.is_empty(),
        "these pick their own stroke — draw through `icons::draw_icon` or \
         `glyphs::pad_mark`:\n  {}",
        offenders.join("\n  ")
    );
}

/// Every layer takes `theme::layer_flags`. A 10-bit surface has two bits of alpha, and a
/// layer that inherits that colour type fades in four steps.
#[test]
fn layers_take_the_themes_flags() {
    let per_file = |needle: &str| {
        let mut counts = std::collections::BTreeMap::<String, usize>::new();
        for hit in source_offenders(&[needle], &[]) {
            let name = hit.split(':').next().unwrap_or_default().to_string();
            *counts.entry(name).or_default() += 1;
        }
        counts
    };
    let raw = per_file(concat!(".save_", "layer("));
    let flagged = per_file(concat!("layer_", "flags("));
    let bare: Vec<_> = raw
        .iter()
        .filter(|(file, n)| flagged.get(*file).copied().unwrap_or(0) < **n)
        .map(|(file, n)| format!("{file}: {n} layers"))
        .collect();
    assert!(
        bare.is_empty(),
        "these open a layer without `theme::layer_flags` — use `theme::save_layer_alpha`, \
         or pass the flags:\n  {}",
        bare.join("\n  ")
    );
    let alpha = source_offenders(&[concat!("canvas.save_", "layer_alpha")], &[]);
    assert!(
        alpha.is_empty(),
        "Skia's own alpha layer takes no flags — use `theme::save_layer_alpha`:\n  {}",
        alpha.join("\n  ")
    );
}

/// No text is tracked: the console sets every label at the face's own spacing.
#[test]
fn no_text_is_letter_spaced() {
    let needles = [concat!("letter_", "spacing")];
    let offenders = source_offenders(&needles, &[]);
    assert!(
        offenders.is_empty(),
        "these space their letters — the console tracks no text:\n  {}",
        offenders.join("\n  ")
    );
}

/// `theme/text.rs` builds the one font collection, so every label is set in the same faces.
#[test]
fn fonts_are_built_by_the_theme() {
    let needles = [
        concat!("Font", "Mgr::"),
        concat!("Font", "Collection::"),
        concat!("Typeface", "FontProvider::"),
    ];
    let offenders = source_offenders(&needles, &["theme/text.rs"]);
    assert!(
        offenders.is_empty(),
        "these build fonts of their own — take `theme::Fonts`:\n  {}",
        offenders.join("\n  ")
    );
}

/// What a platform offers is one `PlatformFacts` literal in `platform.rs`, so a new platform
/// weighs every answer there. Elsewhere no code matches on a `Platform`: a pattern of one, an
/// arm or a `matches!`. A row's list in `RowId::facts` names platforms as data, and tests walk
/// them freely.
#[test]
fn platforms_are_matched_only_in_their_table() {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    // A `Platform::` path that is an alternative, an arm or a guarded arm, or any in a
    // `matches!` line. `RingPlatform::` is another enum; `||` is not a pattern.
    let matches_one = |hit: &String| {
        let code = hit.split_once(": ").map_or("", |(_, code)| code);
        let code = code.replace("crate::platform::Platform::", "Platform::");
        code.match_indices("Platform::").any(|(i, path)| {
            let before = code[..i].trim_end();
            let after = code[i + path.len()..]
                .trim_start_matches(ident)
                .trim_start();
            !code[..i].ends_with(ident)
                && (code.contains("matches!(")
                    || (before.ends_with('|') && !before.ends_with("||"))
                    || (after.starts_with('|') && !after.starts_with("||"))
                    || after.starts_with("=>")
                    || after.starts_with("if "))
        })
    };
    let offenders: Vec<String> = source_offenders(&["Platform::"], &["platform.rs", "tests.rs"])
        .into_iter()
        .filter(matches_one)
        .collect();
    assert!(
        offenders.is_empty(),
        "these decide by a platform — give `PlatformFacts` the field and read it:\n  {}",
        offenders.join("\n  ")
    );
}

/// The console writes the GLOBAL bitrate and has no preset editor, so a measurement is only
/// applicable when the tested host actually resolves bitrate from that layer. A preset that
/// PINS one makes the answer read-only; a preset that inherits does not.
#[test]
fn apply_is_offered_only_when_the_default_is_the_layer_that_wins() {
    let done = SpeedPhase::Done {
        throughput_kbps: 100_000,
        wall: true,
        clean: Some(crate::model::CleanRound {
            rate_kbps: 50000,
            loss_pct: 0.3,
            jitter_us: 300,
        }),
        recommended_kbps: 70_000,
        findings: vec![],
    };
    let chip = |bitrate_kbps| {
        Some(crate::model::PresetChip {
            id: "work".into(),
            name: "Work".into(),
            accent: None,
            bitrate_kbps,
            host_screen: None,
        })
    };
    for (bound, want) in [
        (None, Some(70_000)),
        // Inherits bitrate: the default is still what this host streams at.
        (chip(None), Some(70_000)),
        (chip(Some(20_000)), None),
    ] {
        let mut rows = hosts();
        rows[0].bound_preset = bound;
        let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
        console.set_hosts(rows);
        console.set_speed(Some(SpeedStatus::new(
            "aa11".into(),
            "Living Room PC".into(),
        )));
        console.advance_speed("aa11", done.clone());
        s.sync();
        assert_eq!(s.speed_recommendation(), want);
    }
}

/// Mid-burst reports build the graph's trace and keep the test measuring; one that lands
/// after the answer changes nothing.
#[test]
fn progress_reports_trace_the_burst() {
    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    console.set_speed(Some(SpeedStatus::new(
        "aa11".into(),
        "Living Room PC".into(),
    )));
    for kbps in [200_000, 600_000, 850_000] {
        console.advance_speed("aa11", SpeedPhase::Progress { kbps });
    }
    s.sync();
    let sp = s.speed.clone().expect("measuring");
    assert_eq!(sp.phase, SpeedPhase::Measuring);
    let kbps: Vec<u32> = sp.trace.iter().map(|p| p.1).collect();
    assert_eq!(kbps, [200_000, 600_000, 850_000]);
    assert!(
        sp.trace.windows(2).all(|w| w[0].0 <= w[1].0),
        "stamped in order"
    );

    let done = SpeedPhase::Done {
        throughput_kbps: 840_000,
        wall: true,
        clean: Some(crate::model::CleanRound {
            rate_kbps: 420000,
            loss_pct: 0.1,
            jitter_us: 300,
        }),
        recommended_kbps: 588_000,
        findings: vec![],
    };
    console.advance_speed("aa11", done.clone());
    console.advance_speed("aa11", SpeedPhase::Progress { kbps: 1 });
    s.sync();
    let sp = s.speed.clone().expect("done");
    assert_eq!((sp.phase, sp.trace.len()), (done, 3));
}

/// The burst outlives a dismiss: the host finishes it either way. Its report must not reopen
/// the takeover over whatever the player moved on to.
#[test]
fn a_dismissed_speed_test_drops_its_late_result() {
    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    console.set_speed(Some(SpeedStatus::new(
        "aa11".into(),
        "Living Room PC".into(),
    )));
    s.sync();
    assert!(s.speed.is_some());

    s.handle_menu(MenuEvent::Back);
    assert!(s.speed.is_none());

    console.advance_speed(
        "aa11",
        SpeedPhase::Done {
            throughput_kbps: 100_000,
            wall: true,
            clean: Some(crate::model::CleanRound {
                rate_kbps: 50000,
                loss_pct: 0.0,
                jitter_us: 300,
            }),
            recommended_kbps: 70_000,
            findings: vec![],
        },
    );
    s.sync();
    assert!(s.speed.is_none(), "a cleared slot must stay cleared");
}

/// Dismiss one test, start another, and the first burst still reports. Keyed, so it cannot
/// land under the second host's name — the number would be measured against the wrong box.
#[test]
fn a_superseded_speed_test_cannot_report_under_the_new_host() {
    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    console.set_speed(Some(SpeedStatus::new("bb22".into(), "Bedroom".into())));
    s.sync();

    console.advance_speed(
        "aa11",
        SpeedPhase::Done {
            throughput_kbps: 100_000,
            wall: true,
            clean: Some(crate::model::CleanRound {
                rate_kbps: 50000,
                loss_pct: 0.0,
                jitter_us: 300,
            }),
            recommended_kbps: 70_000,
            findings: vec![],
        },
    );
    s.sync();
    assert_eq!(
        s.speed.as_ref().map(|sp| sp.phase.clone()),
        Some(SpeedPhase::Connecting),
        "the abandoned host's report must not land here"
    );
}

/// A screen reader gets the focused tile, and a different string once focus moves — the whole
/// point of the seam: a constant would announce the same host forever.
#[test]
fn the_announcement_follows_the_home_carousel() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    let first = s.focus_announcement().expect("home names its focused tile");
    assert!(first.starts_with("Living Room PC"), "{first}");
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    let second = s
        .focus_announcement()
        .expect("…and the tile it stepped onto");
    assert!(second.starts_with("Office Tower"), "{second}");
    assert_ne!(first, second);
}

/// The trailing action tiles speak their own caption, not a host's.
#[test]
fn the_announcement_names_the_trailing_actions() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    for _ in 0..hosts().len() {
        s.handle_menu(MenuEvent::Move(MenuDir::Right));
    }
    assert_eq!(
        s.focus_announcement().as_deref(),
        Some("Add host, By address")
    );
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    assert_eq!(
        s.focus_announcement().as_deref(),
        Some("Scan again, Find hosts on this network")
    );
}

/// A settings row is its label plus the value drawn beside it; the strip names the section.
#[test]
fn the_announcement_carries_a_settings_value() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.handle_menu(MenuEvent::Tertiary);
    finish_motion(&mut s);
    let row = s.focus_announcement().expect("a settings row names itself");
    assert!(row.starts_with("Start in, "), "{row}");
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    let below = s.focus_announcement().expect("…and so does the row below");
    assert!(below.starts_with("Auto-wake on connect, "), "{below}");
    assert_ne!(row, below);
    s.handle_menu(MenuEvent::Move(MenuDir::Up));
    s.handle_menu(MenuEvent::Move(MenuDir::Up));
    assert_eq!(s.focus_announcement().as_deref(), Some("General section"));
}

/// Silence, not the wrong row: a list not drawn yet, and a takeover that owns the input, both
/// say nothing. Drawn, Add host names its focused field and the value in it.
#[test]
fn the_announcement_stays_quiet_where_it_cannot_name_the_focus() {
    let (mut s, _console, _library) = shell(vec![Screen::AddHost(crate::view::Hosted::of(
        crate::screens::add_host::AddHost::new(),
    ))]);
    s.sync();
    assert!(s.focus_announcement().is_none());
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    let name = pf_l10n::client::hosts_field_name();
    let empty = pf_l10n::client::hosts_field_name_placeholder();
    assert_eq!(s.focus_announcement(), Some(format!("{name}, {empty}")));

    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    s.handle_menu(MenuEvent::Confirm);
    assert!(s.connect.card().is_some());
    assert!(
        s.focus_announcement().is_none(),
        "a takeover owns the input"
    );
}

/// A `Screen` variant's name. No arm is a wildcard, so a new variant fails to build until
/// [`every_screen_speaks_its_focus`] lists it.
fn variant(s: &Screen) -> &'static str {
    match s {
        Screen::Home(_) => "Home",
        Screen::Library(_) => "Library",
        Screen::Settings(_) => "Settings",
        Screen::AddHost(_) => "AddHost",
        Screen::Pair(_) => "Pair",
        Screen::PinHosts(_) => "PinHosts",
        Screen::BindPreset(_) => "BindPreset",
        Screen::Players(_) => "Players",
        Screen::RingEditor(_) => "RingEditor",
        Screen::KeyComboEditor(_) => "KeyComboEditor",
        Screen::CardMenu(_) => "CardMenu",
        Screen::Customize(_) => "Customize",
        Screen::AgeFilter(_) => "AgeFilter",
        Screen::Style(_) => "Style",
        Screen::Feel(_) => "Feel",
        Screen::Grants(_) => "Grants",
        Screen::PadMenu(_) => "PadMenu",
        Screen::Prompt(_) => "Prompt",
        Screen::Power(_) => "Power",
        Screen::Shortcuts(_) => "Shortcuts",
        Screen::ShortcutRow(_) => "ShortcutRow",
        Screen::Licenses(_) => "Licenses",
        Screen::Update(_) => "Update",
        Screen::Search(_) => "Search",
        Screen::PresetMenu(_) => "PresetMenu",
        Screen::PresetStarter(_) => "PresetStarter",
        Screen::PresetName(_) => "PresetName",
        Screen::PresetEdit(_) => "PresetEdit",
        Screen::InputTest(_) => "InputTest",
        Screen::ChangeOrder(_) => "ChangeOrder",
        Screen::Profiles(_) => "Profiles",
        Screen::Unlock(_) => "Unlock",
        Screen::Names(_) => "Names",
    }
}

/// Every screen, drawn once, speaks what it has focused to a screen reader, unless it is one
/// of the few with no row or card to name.
#[test]
fn every_screen_speaks_its_focus() {
    use crate::screens as sc;
    let quiet = [
        (
            "InputTest",
            "a live drawing of the pad in hand, with nothing to step through",
        ),
        (
            "Licenses",
            "one page of text that scrolls, with nothing to step through",
        ),
        (
            "Update",
            "one page of text that scrolls, with nothing to step through",
        ),
    ];
    let host = hosts()[0].clone();
    let mut settings = pf_client_core::trust::Settings::default();
    let library = LibraryShared::default();
    let ctx = sc::Ctx::test(&mut settings, &library);
    let mut fx = sc::Outbox::default();
    let pad = PadInfo {
        name: "Xbox Wireless Controller".into(),
        key: "045e:0b13:xbox".into(),
        pref: GamepadPref::XboxOne,
        forwarded: true,
        rumble: true,
        ..Default::default()
    };
    let game = crate::library::LibraryGame {
        id: "steam:570".into(),
        title: "Dota 2".into(),
        store: "steam".into(),
        ..Default::default()
    };
    let prompt = crate::Prompt {
        id: "q".into(),
        title: "Delete preset".into(),
        message: "This cannot be undone.".into(),
        choices: vec!["Remove it".into(), "Keep".into()],
    };
    let unlock = sc::ConnectIntent::to_host(&host, None);
    let screens = vec![
        Screen::Home(HomeScreen::new()),
        Screen::Library(LibraryScreen::new(&host)),
        Screen::Settings(Hosted::of(sc::settings::SettingsScreen::new(ctx.store))),
        Screen::AddHost(crate::view::Hosted::of(sc::add_host::AddHost::new())),
        Screen::Pair(crate::view::Hosted::of(sc::pair::Pair::new(
            &hosts()[2],
            "deck",
            sc::pair::Offer::Any,
        ))),
        Screen::PinHosts(crate::view::Hosted::of(sc::pin_hosts::PinHosts::new(
            "p1".into(),
            "Couch".into(),
        ))),
        Screen::BindPreset(crate::view::Hosted::of(sc::bind_preset::BindPreset::new(
            host.key.clone(),
            host.name.clone(),
            vec![crate::store::PresetEntry::named("p1", "Couch")],
        ))),
        Screen::Players(Hosted::of(sc::players::PlayersScreen::default())),
        Screen::RingEditor(Hosted::of(sc::ring_editor::RingEditorScreen::new(
            Default::default(),
        ))),
        Screen::KeyComboEditor(Hosted::of(sc::key_combo_editor::KeyComboEditorScreen::new(
            None,
            Default::default(),
        ))),
        Screen::CardMenu(Hosted::of(sc::card_menu::CardMenu::connect_with(&host))),
        Screen::Customize(crate::view::Hosted::of(sc::library::Customize::default())),
        Screen::AgeFilter(Hosted::of(sc::library::AgeFilter::new(
            &[],
            Default::default(),
        ))),
        Screen::Style(Hosted::of(sc::style::StyleScreen::at(
            sc::style::Part::Background,
        ))),
        Screen::Feel(Hosted::of(sc::feel::FeelScreen)),
        Screen::Grants(crate::view::Hosted::of(sc::grants::Grants::default())),
        Screen::PadMenu(Hosted::of(sc::pad_menu::PadMenuScreen::new(
            &pad,
            sc::pad_menu::Row::ALL.to_vec(),
        ))),
        Screen::Prompt(crate::view::Hosted::of(sc::prompt::Question::new(prompt))),
        Screen::Power(Hosted::of(sc::power::PowerMenu::new(
            sc::power::actions_for_test(),
            &hosts(),
            ctx.settings,
        ))),
        Screen::Shortcuts(Hosted::of(sc::shortcuts::ShortcutsScreen::new(
            &ctx,
            Default::default(),
        ))),
        Screen::ShortcutRow(Hosted::of(sc::shortcuts::ShortcutRowScreen::edit(
            &ctx,
            Default::default(),
            sc::shortcuts::client(ctx.device.platform),
            0,
        ))),
        Screen::Licenses(Hosted::of(sc::licenses::LicensesScreen::new(&mut fx))),
        Screen::Update(Hosted::of(sc::update::UpdateScreen::new("1.2.0"))),
        Screen::Search(crate::view::Hosted::of(sc::search::Search::new(
            &host,
            &Default::default(),
            ctx.device,
        ))),
        Screen::PresetMenu(Hosted::of(sc::preset::PresetMenu::new(
            "p1".into(),
            "Couch".into(),
        ))),
        Screen::PresetStarter(Hosted::of(sc::preset::PresetStarter)),
        Screen::PresetName(Hosted::of(sc::preset::PresetName::new(ctx.device))),
        Screen::PresetEdit(Hosted::of(sc::preset::PresetEdit::new(
            "p1".into(),
            "Couch".into(),
            Default::default(),
        ))),
        Screen::InputTest(Hosted::of(sc::input_test::InputTestScreen::new(
            &pad.id, pad.pref,
        ))),
        Screen::ChangeOrder(Hosted::of(sc::change_order::ChangeOrderScreen)),
        Screen::Profiles(Hosted::of(sc::profiles::ProfilesScreen::games(
            &host,
            &hosts(),
            &sc::profiles::NO_PROFILES,
        ))),
        Screen::Unlock(crate::view::Hosted::of(sc::unlock::Unlock::new(
            unlock,
            ("Ben".into(), host.name.clone()),
            false,
            None,
        ))),
    ];
    let names: std::collections::BTreeSet<_> = screens.iter().map(variant).collect();
    assert_eq!(names.len(), 32, "one of each variant");
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    for screen in screens {
        let name = variant(&screen);
        let (mut s, _console, shelf) = shell(vec![Screen::Home(HomeScreen::new()), screen]);
        // The grants are Android's.
        if name == "Grants" {
            s.device.platform = crate::platform::Platform::Android;
        }
        shelf.set_games(&shelf.req(), vec![game.clone()]);
        s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
        // A screen that opens on something other than its list is walked onto the list: the
        // ring editor's ring, Down to six o'clock and on down; a keyboard tray, put away.
        let down = MenuEvent::Move(MenuDir::Down);
        let onto_list: &[MenuEvent] = match name {
            "RingEditor" => &[down, down],
            "Search" | "PresetName" => &[MenuEvent::Back],
            _ => &[],
        };
        if !onto_list.is_empty() {
            for ev in onto_list {
                s.handle_menu(*ev);
            }
            s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
        }
        let said = s.focus_announcement();
        match quiet.iter().find(|(q, _)| *q == name) {
            Some((_, why)) => assert_eq!(said, None, "{name}: {why}"),
            None => assert!(said.is_some_and(|t| !t.is_empty()), "{name} says nothing"),
        }
    }
}

/// Mean red of each column over the top `rows`, where the takeover draws its field and
/// nothing else. Aurora plus vignette is a smooth gradient, so neighbouring columns differ
/// by a fraction of a level and a backdrop that stops somewhere shows up as one big step.
fn column_means(surface: &mut skia_safe::Surface, w: i32, h: i32, rows: i32) -> Vec<f64> {
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
    assert!(
        surface.read_pixels(&info, &mut pixels, (w * 4) as usize, (0, 0)),
        "raster surface read-back"
    );
    (0..w)
        .map(|x| {
            let sum: u32 = (0..rows)
                .map(|y| u32::from(pixels[((y * w + x) * 4) as usize]))
                .sum();
            f64::from(sum) / f64::from(rows)
        })
        .collect()
}

/// The takeover's backdrop covers the surface, not the safe rect. Painted at the inset size
/// under the layout translate, the cutout strip would keep the frame's first aurora with no
/// vignette over it and seam down the inset edge.
#[test]
fn the_takeover_field_reaches_past_a_side_cutout() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    s.set_connecting(Some("Living Room PC".into()));
    let fonts = crate::theme::build_fonts().unwrap();
    let (w, h, left) = (400_i32, 240_i32, 60_i32);
    let viewport = crate::console::Viewport {
        width: w as u32,
        height: h as u32,
        insets: crate::console::Insets {
            left: left as f32,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        },
        scale: None,
    };
    let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
    // Past the takeover's fade-in: a partly-arrived field is drawn through one alpha layer,
    // which scales down every step it makes along with it.
    for _ in 0..90 {
        s.render_in(surface.canvas(), &viewport, &fonts, None, None, &[]);
    }

    let mean = column_means(&mut surface, w, h, 24);
    let step = |x: usize| (mean[x] - mean[x - 1]).abs();
    let seam = step(left as usize);
    let elsewhere = (1..w as usize)
        .filter(|x| x.abs_diff(left as usize) > 1)
        .map(step)
        .fold(0.0_f64, f64::max);
    assert!(
        seam <= elsewhere,
        "column {left} is the cutout edge and steps {seam:.3} levels from its neighbour, more \
         than the biggest step anywhere else ({elsewhere:.3}) — the field is stopping at the \
         safe rect again"
    );
}

/// Ignored phone dump at an iPhone Pro Max's landscape geometry, for the mockup check. That
/// geometry is its subject: `PF_DUMP_SIZE` and `PF_DUMP_SCALE` do not apply.
/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --release -- --ignored phone`.
#[test]
#[ignore]
fn dump_phone_home() {
    let d = Dump::fixed((2868, 1320));
    let fonts = crate::theme::build_fonts().unwrap();
    let viewport = crate::console::Viewport {
        width: d.w as u32,
        height: d.h as u32,
        insets: crate::console::Insets {
            left: 186.0,
            top: 0.0,
            right: 186.0,
            bottom: 63.0,
        },
        scale: Some(2.25),
    };
    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((0.0, 1.0 / 60.0));
    s.device.platform = crate::platform::Platform::Apple;
    let dump = |s: &mut Shell, frames: usize, name: &str| {
        let mut surface = d.surface();
        for _ in 0..frames {
            s.render_in(surface.canvas(), &viewport, &fonts, None, None, &[]);
        }
        d.save(&mut surface, name);
    };
    console.set_hosts(Vec::new());
    dump(&mut s, 60, "p0-no-hosts");
    let (mut s, console, library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((0.0, 1.0 / 60.0));
    s.device.platform = crate::platform::Platform::Apple;
    dump(&mut s, 60, "p1-home-empty");
    let games = (0..8)
        .map(|i| crate::library::LibraryGame {
            id: format!("steam:{i}"),
            title: [
                "Doom",
                "Hades",
                "Celeste",
                "Portal 2",
                "Tunic",
                "Inside",
                "Limbo",
                "Hollow Knight",
            ][i]
                .into(),
            store: "steam".into(),
            ..Default::default()
        })
        .collect();
    library.set_games(&library.req(), games);
    dump(&mut s, 60, "p2-home-games");
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    dump(&mut s, 60, "p3-home-down");
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    dump(&mut s, 60, "p4-home-down2");
    let styles = |s: &mut Shell, name: &str| {
        use crate::blur::{set_style_override, Style};
        for (style, tag) in [
            (Style::Pixel, "pixel"),
            (Style::PixelFlat, "flat"),
            (Style::Off, "off"),
        ] {
            set_style_override(Some(style));
            dump(s, 2, &format!("{name}-{tag}"));
        }
        set_style_override(None);
    };
    styles(&mut s, "p4-home-down2");
    s.handle_menu(MenuEvent::Move(MenuDir::Up));
    s.handle_menu(MenuEvent::Move(MenuDir::Up));
    s.handle_menu(MenuEvent::Move(MenuDir::Up));
    dump(&mut s, 60, "p5-home-strip");
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    dump(&mut s, 60, "p6-home-offline");
    // The card's menu and details, from the first card's verbs.
    s.handle_menu(MenuEvent::Move(MenuDir::Left));
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    for _ in 0..3 {
        s.handle_menu(MenuEvent::Move(MenuDir::Right));
    }
    s.handle_menu(MenuEvent::Confirm);
    dump(&mut s, 60, "p7-card-menu");
    s.handle_menu(MenuEvent::Back);
    // Input waits for the pop to land.
    dump(&mut s, 30, "_popped");
    s.handle_menu(MenuEvent::Move(MenuDir::Left));
    s.handle_menu(MenuEvent::Confirm);
    dump(&mut s, 60, "p8-host-details");
    s.handle_menu(MenuEvent::Back);
    dump(&mut s, 30, "_back");
    // The speed test mid-burst, then measured.
    console.set_speed(Some(SpeedStatus::new(
        "aa11".into(),
        "Living Room PC".into(),
    )));
    console.advance_speed("aa11", SpeedPhase::Measuring);
    s.sync();
    for kbps in [120_000, 410_000, 690_000, 810_000, 780_000, 860_000] {
        console.advance_speed("aa11", SpeedPhase::Progress { kbps });
    }
    // The chart reads each sample's second and the burst's start off the wall clock, so two
    // dumps would not agree. The samples sit 0.25 s apart and the burst began a minute ago.
    let mut burst = console.speed().expect("the speed test is open");
    for (i, sample) in burst.trace.iter_mut().enumerate() {
        sample.0 = i as f32 * 0.25;
    }
    burst.trace_start = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(60));
    console.set_speed(Some(burst));
    dump(&mut s, 30, "pe-speed-measuring");
    console.advance_speed(
        "aa11",
        SpeedPhase::Done {
            throughput_kbps: 842_000,
            wall: true,
            clean: Some(crate::model::CleanRound {
                rate_kbps: 421000,
                loss_pct: 0.3,
                jitter_us: 300,
            }),
            recommended_kbps: 589_400,
            findings: vec![],
        },
    );
    dump(&mut s, 30, "pf-speed-done");
    s.handle_menu(MenuEvent::Back);
    dump(&mut s, 30, "_speed-closed");
    for (tab, name) in [
        (Tab::Games, "p9-games"),
        (Tab::Players, "pa-players"),
        (Tab::Settings, "pb-settings"),
    ] {
        s.switch_tab(tab);
        dump(&mut s, 60, name);
    }
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    dump(&mut s, 60, "pc-settings-rows");
    styles(&mut s, "pc-settings-rows");
    // The typed bitrate: the keyboard over the rows, nothing between.
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Secondary);
    dump(&mut s, 60, "pd-settings-keyboard");
}

/// Every device mark at the chip's 15 dp and the card's 44 dp, at k = 1 and 2, then the
/// Controllers tab with the chip naming each of three pads. The sheet of marks keeps its own
/// size, its subject; the Controllers frames take `PF_DUMP_SIZE` (1920x1080 when unset) and
/// `PF_DUMP_SCALE`.
/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui -- --ignored dump_device_marks`.
#[test]
#[ignore]
fn dump_device_marks() {
    use crate::theme::W;
    let d = Dump::from_env((1920, 1080));
    let fonts = crate::theme::build_fonts().unwrap();
    let marks = crate::icons::DEVICE_MARKS;
    // (box dp, k, row height px)
    let rows = [
        (15.0, 1.0, 34.0),
        (44.0, 1.0, 64.0),
        (15.0, 2.0, 50.0),
        (44.0, 2.0, 110.0),
    ];
    let col = 132.0;
    let height = 40.0 + rows.iter().map(|r| r.2).sum::<f64>();
    let mut sheet =
        skia_safe::surfaces::raster_n32_premul(((col * marks.len() as f64) as i32, height as i32))
            .unwrap();
    let c = sheet.canvas();
    c.clear(skia_safe::Color4f::new(0.07, 0.08, 0.1, 1.0));
    let ink = skia_safe::Color4f::new(0.92, 0.93, 0.95, 1.0);
    for (i, (name, icon)) in marks.iter().enumerate() {
        let cx = col * (i as f64 + 0.5);
        let tw = f64::from(fonts.measure(name, W::Medium, 12.0));
        fonts.draw(c, name, cx - tw / 2.0, 24.0, W::Medium, 12.0, ink);
        let mut top = 40.0;
        for (size, k, row_h) in rows {
            let w = size * k;
            crate::glyphs::pad_mark(c, *icon, cx - w / 2.0, top + row_h / 2.0, w, k, ink);
            top += row_h;
        }
    }
    d.save(&mut sheet, "device-marks");

    let pad = |name: &str, id: &str, pref: GamepadPref| PadInfo {
        name: name.into(),
        key: format!("{}:{name}", id.to_lowercase()),
        pref,
        detail: format!("{id} · gamepad · dpad"),
        forwarded: true,
        rumble: true,
        ..Default::default()
    };
    let pads = vec![
        pad(
            "DualSense Wireless Controller",
            "054C:0CE6",
            GamepadPref::DualSense,
        ),
        pad(
            "Xbox Wireless Controller",
            "045E:0B13",
            GamepadPref::XboxOne,
        ),
        pad("Pro Controller", "057E:2009", GamepadPref::SwitchPro),
    ];
    for (i, chip) in pads.iter().enumerate() {
        let (mut s, _console, _library) = shell(vec![Screen::Players(Hosted::of(
            crate::screens::players::PlayersScreen::default(),
        ))]);
        s.fake_clock = Some((0.0, 1.0 / 60.0));
        let mut surface = d.surface();
        for _ in 0..60 {
            s.render_in(
                surface.canvas(),
                &d.viewport(),
                &fonts,
                Some(&chip.name),
                Some(chip.pref),
                &pads,
            );
        }
        d.save(&mut surface, &format!("players-chip-{i}"));
    }
}

/// Ignored eyeball dump: the plate leaving the tab strip, one PNG a frame, on each tab, at
/// `PF_DUMP_SIZE` (960x540 when unset) and `PF_DUMP_SCALE`.
/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --release -- --ignored dump_plate_flight`.
#[test]
#[ignore]
fn dump_plate_flight() {
    let d = Dump::from_env((960, 540));
    let fonts = crate::theme::build_fonts().unwrap();
    let pads: Vec<PadInfo> = Vec::new();
    let mut surface = d.surface();
    let mut run = |s: &mut Shell, frames: usize, name: Option<&str>| {
        for i in 0..frames {
            s.render_in(surface.canvas(), &d.viewport(), &fonts, None, None, &pads);
            if let Some(name) = name {
                d.save(&mut surface, &format!("{name}-{i:02}"));
            }
        }
    };
    for (tab, name) in [
        (Tab::Hosts, "hosts"),
        (Tab::Players, "players"),
        (Tab::Settings, "settings"),
    ] {
        let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
        s.fake_clock = Some((100.0, 1.0 / 60.0));
        run(&mut s, 30, None);
        s.switch_tab(tab);
        run(&mut s, 60, None);
        while !s.strip_focus {
            s.handle_menu(MenuEvent::Move(MenuDir::Up));
        }
        run(&mut s, 60, None);
        s.handle_menu(MenuEvent::Move(MenuDir::Down));
        run(&mut s, 24, Some(name));
        s.handle_menu(MenuEvent::Move(MenuDir::Right));
        run(&mut s, 16, Some(&format!("{name}-right")));
    }
}

/// Pinned chrome speaks device px like every layer. Under a TV's safe-area inset the section
/// strip's plate lands below the tab strip's, so a plate handed between them glides straight
/// down instead of starting an inset away and sliding along a bar.
#[test]
fn a_pinned_plate_lands_in_device_space_under_an_inset() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((640, 400)).unwrap();
    let viewport = crate::console::Viewport {
        width: 640,
        height: 400,
        insets: crate::console::Insets {
            left: 60.0,
            top: 100.0,
            right: 60.0,
            bottom: 40.0,
        },
        scale: None,
    };
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    let mut run = |s: &mut Shell, frames: usize| {
        for _ in 0..frames {
            s.render_in(surface.canvas(), &viewport, &fonts, None, None, &[]);
        }
        let drawn: Vec<skia_safe::Rect> = crate::render::drawn().iter().map(|d| d.rect).collect();
        assert_eq!(drawn.len(), 1, "one plate at rest: {drawn:?}");
        drawn[0]
    };
    assert!(s.switch_tab(Tab::Settings));
    finish_motion(&mut s);
    s.handle_menu(MenuEvent::Move(MenuDir::Up)); // rows → sections
    let sections = run(&mut s, 24);
    s.handle_menu(MenuEvent::Move(MenuDir::Up)); // sections → tabs
    let tabs = run(&mut s, 24);
    assert!(s.strip_focus);
    assert!(
        sections.top >= tabs.bottom,
        "the sections' plate sits above the tabs': {sections:?} vs {tabs:?}"
    );
}

/// A screen's explainer rides the shell's bottom tray: the tray reaches in by the band's
/// height while there is a line to show, and not at all once there is none.
#[test]
fn an_explainer_reaches_the_shells_tray_in() {
    let mut settings = pf_client_core::trust::Settings::default();
    let library = LibraryShared::default();
    let android = crate::screens::Device {
        platform: crate::platform::Platform::Android,
        ..crate::screens::Device::test()
    };
    let ctx = crate::screens::Ctx {
        device: &android,
        ..crate::screens::Ctx::test(&mut settings, &library)
    };
    let band = (0.0, crate::widgets::FOOT_DETAIL_H as f32);
    let pinned = |s: &Screen| (0.0, s.foot(&ctx).map_or(0.0, |f| f.high as f32));
    let grants = Screen::Grants(crate::view::Hosted::of(
        crate::screens::grants::Grants::default(),
    ));
    assert!(grants.view().foot(&ctx).is_some());
    assert_eq!(pinned(&grants), band);
    // No saved host to pin to: the screen says so mid-list and explains nothing below.
    let pin = Screen::PinHosts(crate::view::Hosted::of(
        crate::screens::pin_hosts::PinHosts::new("p1".into(), "Work".into()),
    ));
    assert_eq!(pin.view().foot(&ctx), None);
    assert_eq!(pinned(&pin), (0.0, 0.0));
}

/// The Customize screen's cards run on under its hint line. The tray starts a run-up over the
/// line, so the words stand where the blur is full.
#[test]
fn the_cards_blur_before_they_reach_the_hint_line() {
    let style = crate::screens::style::StyleScreen::at(crate::screens::style::Part::Background);
    let mut s = shell(vec![Screen::Style(crate::view::Hosted::of(style))]).0;
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let viewport = crate::console::Viewport {
        scale: Some(1.0),
        ..crate::console::Viewport::plain(1280, 800)
    };
    for t in [100.0, 101.0] {
        s.fake_clock = Some((t, 0.5));
        s.render_in(surface.canvas(), &viewport, &fonts, None, None, &[]);
    }
    let over = crate::widgets::FOOT_DETAIL_H + crate::widgets::TRAY_LEAD;
    assert_eq!(s.reach.get().1, over as f32);
}

/// On a phone the root tabs need the controller chip's room: the chip gives way to the pad's
/// mark, and no tab's label reaches under it.
#[test]
fn the_controller_chip_gives_way_to_the_tabs() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 0.5));
    let fonts = crate::theme::build_fonts().unwrap();
    let viewport = crate::console::Viewport {
        scale: Some(2.0),
        ..crate::console::Viewport::plain(780, 1688)
    };
    let mut surface = skia_safe::surfaces::raster_n32_premul((780, 1688)).unwrap();
    let pad = Some("Xbox Wireless Controller");
    s.render_in(surface.canvas(), &viewport, &fonts, pad, None, &[]);
    crate::textprobe::begin();
    s.render_in(surface.canvas(), &viewport, &fonts, pad, None, &[]);
    let runs = crate::textprobe::end();
    assert!(
        runs.iter().all(|r| r.text != "Xbox Wireless Controller"),
        "the chip still names the pad: {runs:?}"
    );
    let chip_h = crate::widgets::Size::Chip.h() * 2.0;
    let chip_left = (780.0 - s.ui.edge(2.0) - chip_h) as f32;
    for tab in super::TABS {
        let Some(r) = runs.iter().find(|r| r.text == tab.name()) else {
            continue;
        };
        let shown = r.clip.map_or(r.x1, |c| r.x1.min(c.right));
        assert!(
            shown <= chip_left,
            "{r:?} runs under the chip at {chip_left}"
        );
    }
}

/// A toast too long for a narrow window wraps inside the screen's margin, onto two lines at
/// most, and the second ends in an ellipsis.
#[test]
fn a_long_toast_wraps_inside_the_margin() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 0.4));
    let text = "Dota 2 is hidden for Kid, and for every other profile on this console, until \
                someone with the parent profile shows it on the shelf again";
    s.show_toast(text.into());
    let fonts = crate::theme::build_fonts().unwrap();
    let viewport = crate::console::Viewport {
        width: 390,
        height: 844,
        insets: crate::console::Insets::default(),
        scale: Some(1.0),
    };
    let mut surface = skia_safe::surfaces::raster_n32_premul((390, 844)).unwrap();
    for _ in 0..3 {
        s.render_in(surface.canvas(), &viewport, &fonts, None, None, &[]);
    }
    crate::textprobe::begin();
    s.render_in(surface.canvas(), &viewport, &fonts, None, None, &[]);
    let runs = crate::textprobe::end();
    let lines: Vec<_> = (runs.iter())
        .filter(|r| r.text.len() > 8 && text.contains(r.text.trim_end_matches('\u{2026}')))
        .collect();
    assert!(
        !lines.is_empty() && lines.len() <= 2,
        "one or two lines: {lines:?}"
    );
    let edge = s.ui.edge(1.0) as f32;
    for line in &lines {
        assert!(
            line.x0 >= edge && line.x1 <= 390.0 - edge,
            "{line:?} crosses the margin at {edge}"
        );
    }
    let last = lines.iter().max_by(|a, b| a.y0.total_cmp(&b.y0)).unwrap();
    assert!(
        last.text.ends_with('\u{2026}'),
        "{last:?} ends without an ellipsis"
    );
}

/// A toast over the Games tab takes the foot band under the focused title's band, never its
/// lines.
#[test]
fn a_toast_clears_the_focused_titles_band() {
    let (mut s, _console, library) = shell(vec![
        Screen::Home(HomeScreen::new()),
        Screen::Library(LibraryScreen::new(&hosts()[0])),
    ]);
    s.fake_clock = Some((100.0, 0.4));
    let game = crate::library::LibraryGame {
        id: "steam:570".into(),
        title: "Dota 2".into(),
        store: "steam".into(),
        platform: Some("PC".into()),
        ..Default::default()
    };
    library.set_games(&library.req(), vec![game]);
    s.show_toast("Dota 2 is hidden for Kid".into());
    let fonts = crate::theme::build_fonts().unwrap();
    let viewport = crate::console::Viewport {
        width: 1280,
        height: 800,
        insets: crate::console::Insets::default(),
        scale: Some(1.0),
    };
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    for _ in 0..3 {
        s.render_in(surface.canvas(), &viewport, &fonts, None, None, &[]);
    }
    crate::textprobe::begin();
    s.render_in(surface.canvas(), &viewport, &fonts, None, None, &[]);
    let runs = crate::textprobe::end();
    let band_top = (800.0 - BOTTOM_BAND - crate::widgets::FOOT_TITLE_H) as f32;
    let toast = runs
        .iter()
        .find(|r| r.text == "Dota 2 is hidden for Kid")
        .expect("the toast is drawn");
    assert!(
        runs.iter()
            .any(|r| r.text != toast.text && r.y0 >= band_top),
        "the focused title's band shows: {runs:?}"
    );
    let foot = (800.0 - BOTTOM_BAND) as f32;
    assert!(
        toast.y0 >= foot,
        "{toast:?} stands above the foot band at {foot}"
    );
    for r in runs
        .iter()
        .filter(|r| r.text != toast.text && r.y0 >= band_top)
    {
        assert!(r.y1 <= toast.y0, "{toast:?} lies on {:?}", r.text);
    }
}

/// ☰ on a device that plays one stream opens the map with no sides from its host: the one side,
/// the line that says so in place of "New side", no ☰ in the legend and no chip to click. Back
/// closes it and answers nobody, and the root is the root again. Over a stream ☰ is the game's,
/// and the desktop's ☰ waits for its run loop as before.
#[test]
fn menu_on_a_one_stream_device_opens_the_map_that_says_so() {
    let one = pf_l10n::console::console_map_one_stream();
    let pads = [PadInfo {
        name: "DualSense".into(),
        id: "7".into(),
        number: Some(1),
        forwarded: true,
        acting: true,
        ..Default::default()
    }];
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let mut texts = |s: &mut Shell| {
        crate::textprobe::begin();
        s.render(surface.canvas(), 1280, 800, &fonts, None, None, &pads);
        crate::textprobe::end()
            .into_iter()
            .map(|r| r.text)
            .collect::<Vec<_>>()
    };
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.device.platform = crate::platform::Platform::Android;
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    texts(&mut s);
    s.strip_focus = true;
    assert!(s.at_root());
    let before = texts(&mut s);
    assert!(!before
        .iter()
        .any(|t| t == pf_l10n::console::console_map_title()));
    s.one_stream_map(true);
    assert_eq!(s.map_open(), Some(pf_client_core::sides::Who::Pad(7)));
    assert!(!s.at_root(), "Back closes the map first");
    let shown = texts(&mut s);
    assert!(shown.iter().any(|t| t == one), "{shown:?}");
    assert!(!shown
        .iter()
        .any(|t| t == pf_l10n::console::console_map_new_side()));
    assert!(s
        .hint_rects()
        .iter()
        .all(|(k, _)| *k != crate::glyphs::HintKey::Menu));
    s.handle_menu(MenuEvent::Back);
    assert_eq!(s.map_open(), None);
    assert!(s.take_map_action().is_none(), "the map answers nobody");
    assert!(s.at_root());

    s.in_stream = true;
    s.one_stream_map(true);
    assert_eq!(s.map_open(), None, "in a stream ☰ is the game's");

    let (mut desk, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    desk.one_stream_map(true);
    assert_eq!(
        desk.map_open(),
        None,
        "the desktop opens its map from its run loop"
    );
}

/// A stream that a Wi-Fi scan stalled ends on the question, once: the answer is kept, so the
/// next stalled stream ends quietly. A device that can't lock is never asked.
#[test]
fn a_stalled_stream_asks_about_the_wifi_lock_once() {
    let (mut shell, _shared, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let over = |shell: &mut Shell| {
        shell.scan_stalled = true;
        shell.session_ended(pf_client_core::connect::ConnectOutcome::Ended(None));
        matches!(shell.stack.last(), Some(Screen::Prompt(_)))
    };
    assert!(!over(&mut shell), "this device can't lock its Wi-Fi");
    shell.device.wifi_lock = true;
    assert!(over(&mut shell));
    finish_motion(&mut shell);
    shell.handle_menu(MenuEvent::Confirm);
    assert!(shell.settings.wifi_lock, "the first row turns the lock on");
    shell.settings.wifi_lock = false;
    assert!(!over(&mut shell), "asked before");
}

/// A stream that Steam started has no console to ask in, so the next one asks as it opens,
/// from the session's note in the settings. A console that opens on a stream doesn't.
#[test]
fn a_console_asks_about_an_earlier_stalled_stream_as_it_opens() {
    let (mut shell, _shared, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    shell.device.wifi_lock = true;
    shell.offer_wifi_lock();
    assert!(matches!(shell.stack.last(), Some(Screen::Home(_))));
    shell.settings.note_wifi_scan_stall();
    shell.offer_wifi_lock();
    assert!(matches!(shell.stack.last(), Some(Screen::Prompt(_))));
}
