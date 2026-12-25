//! The cues the shell names itself: what a press led to, what a finger did, and results that
//! arrive later. A row's own cue is tested with its screen.

use super::*;
use crate::model::{PairPhase, PairStatus, SpeedPhase, SpeedStatus};
use pf_client_core::console::{PointerButton, PointerInput};

/// The Hosts tab, a pad in hand and the clock standing still.
fn home() -> (Shell, ConsoleShared, LibraryShared) {
    let (mut s, console, library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 0.0));
    s.hands = Some(Hands::Pad);
    s.sync();
    (s, console, library)
}

/// Every cue waiting in the queue.
fn queued(s: &mut Shell) -> Vec<MenuPulse> {
    std::iter::from_fn(|| s.take_feel())
        .map(|f| f.cue)
        .collect()
}

fn press(s: &mut Shell, x: f32, y: f32, touch: bool) {
    let button = PointerButton::Primary;
    s.pointer_input(PointerInput::Down {
        x,
        y,
        button,
        touch,
    });
}

fn lift(s: &mut Shell, x: f32, y: f32) {
    let button = PointerButton::Primary;
    s.pointer_input(PointerInput::Up { x, y, button });
}

fn wake(seconds: u32, timed_out: bool, online: bool) -> WakeStatus {
    WakeStatus {
        req: Default::default(),
        key: "bb22".into(),
        name: "Office Tower".into(),
        seconds,
        timed_out,
        online,
        then_connect: false,
    }
}

#[test]
fn a_press_plays_what_it_led_to() {
    let (mut s, _console, _library) = home();
    assert_eq!(s.handle_menu(MenuEvent::Secondary), Some(MenuPulse::Open));
    finish_motion(&mut s);
    assert_eq!(s.handle_menu(MenuEvent::Back), Some(MenuPulse::Back));
    finish_motion(&mut s);
    assert_eq!(s.handle_menu(MenuEvent::Tertiary), Some(MenuPulse::Tab));
    let (mut s, _console, _library) = home();
    assert_eq!(s.handle_menu(MenuEvent::Confirm), Some(MenuPulse::Launch));
    assert_eq!(s.handle_menu(MenuEvent::Back), Some(MenuPulse::Back));
    // The second host sleeps: OK wakes it, and the wake card opens.
    let (mut s, _console, _library) = home();
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    assert_eq!(s.handle_menu(MenuEvent::Confirm), Some(MenuPulse::Open));
}

#[test]
fn the_tab_strip_plays_a_tab() {
    let (mut s, _console, _library) = home();
    s.handle_menu(MenuEvent::Move(MenuDir::Up));
    let right = MenuEvent::Move(MenuDir::Right);
    assert_eq!(s.handle_menu(right), Some(MenuPulse::Tab));
}

/// A tap plays what the pad's OK plays on the same row. A mouse plays nothing.
#[test]
fn a_tap_plays_the_pads_cue_and_a_mouse_none() {
    let (mut s, row) = rendered_settings();
    let (x, y) = (row.center_x(), row.center_y());
    press(&mut s, x, y, true);
    assert_eq!(queued(&mut s), [], "not before the lift");
    lift(&mut s, x, y);
    let tapped = queued(&mut s);
    assert!(matches!(tapped[..], [MenuPulse::Adjust(_)]), "{tapped:?}");
    press(&mut s, x, y, false);
    lift(&mut s, x, y);
    assert_eq!(queued(&mut s), []);
}

/// Held on Bitrate, the finger opens its field: it feels the hold, and the lift nothing.
#[test]
fn a_long_press_plays_a_hold() {
    let (mut s, _) = rendered_settings();
    let bitrate = match s.stack.last() {
        Some(Screen::Settings(scr)) => scr.row_rect_for_test(5).expect("Bitrate drew"),
        _ => panic!("settings is not on top"),
    };
    let (x, y) = (bitrate.center_x(), bitrate.center_y());
    s.fake_clock = Some((10.0, 0.0));
    press(&mut s, x, y, true);
    s.fake_clock = Some((10.6, 0.0));
    s.tick_touch();
    assert!(s.editing());
    lift(&mut s, x, y);
    assert_eq!(queued(&mut s), [MenuPulse::Hold]);
}

/// A finger that steps the hosts past the first plays the end once, until it pulls again.
#[test]
fn the_end_plays_once_a_pull() {
    let (mut s, _console, _library) = home();
    for _ in 0..2 {
        press(&mut s, 200.0, 400.0, true);
        for i in 1..=8 {
            let x = 200.0 + i as f32 * DRAG_TICK_DP as f32;
            s.pointer_input(PointerInput::Move { x, y: 400.0 });
        }
        lift(&mut s, 200.0 + 8.0 * DRAG_TICK_DP as f32, 400.0);
        assert_eq!(queued(&mut s), [MenuPulse::Boundary]);
    }
}

/// A list a finger drags past its last row plays the end once, however long it leans there.
#[test]
fn a_dragged_list_plays_its_end_once() {
    let (mut s, _) = rendered_settings();
    for _ in 0..6 {
        next_section(&mut s);
    }
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 400)).unwrap();
    let mut frame = |s: &mut Shell| s.render(surface.canvas(), 1280, 400, &fonts, None, None, &[]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    frame(&mut s);
    frame(&mut s);
    let (x, y) = match s.stack.last() {
        Some(Screen::Settings(scr)) => {
            let r = scr.row_rect_for_test(2).expect("row 2 drew");
            (r.center_x(), r.center_y())
        }
        _ => unreachable!(),
    };
    press(&mut s, x, y, true);
    s.pointer_input(PointerInput::Move { x, y: y - 20.0 });
    s.pointer_input(PointerInput::Move { x, y: y - 60.0 });
    frame(&mut s);
    assert_eq!(queued(&mut s), [], "mid-list the drag is silent");
    for i in 1..=20 {
        s.pointer_input(PointerInput::Move {
            x,
            y: y - 60.0 - 100.0 * i as f32,
        });
        frame(&mut s);
    }
    lift(&mut s, x, y - 2060.0);
    for _ in 0..60 {
        frame(&mut s);
    }
    assert_eq!(queued(&mut s), [MenuPulse::Boundary]);
}

/// A wake that worked or ran out plays once as it lands, and not on the frames after.
#[test]
fn a_wake_plays_its_result_once() {
    for (seconds, timed_out, online, cue) in [
        (90, true, false, MenuPulse::Fail),
        (12, false, true, MenuPulse::Success),
    ] {
        let (mut s, console, _library) = home();
        console.set_wake(Some(wake(3, false, false)));
        s.sync();
        assert_eq!(queued(&mut s), [], "nothing while it works");
        console.set_wake(Some(wake(seconds, timed_out, online)));
        s.sync();
        s.sync();
        assert_eq!(queued(&mut s), [cue]);
    }
}

#[test]
fn a_speed_test_plays_its_result_once() {
    let (mut s, console, _library) = home();
    let mut test = SpeedStatus::new("aa11".into(), "Living Room PC".into());
    console.set_speed(Some(test.clone()));
    s.sync();
    assert_eq!(queued(&mut s), []);
    test.phase = SpeedPhase::Failed("no answer".into());
    console.set_speed(Some(test));
    s.sync();
    s.sync();
    assert_eq!(queued(&mut s), [MenuPulse::Fail]);
}

/// A refused pairing plays on the Pair screen that asked.
#[test]
fn a_refused_pairing_plays_a_failure() {
    let (mut s, console, _library) = home();
    let pair = crate::screens::pair::PairScreen::new(
        &hosts()[1],
        "deck",
        crate::screens::pair::Offer::Any,
    );
    s.apply_nav(Nav::Push(Box::new(Screen::Pair(pair))));
    finish_motion(&mut s);
    // Request access is the screen's first row.
    s.handle_menu(MenuEvent::Confirm);
    let req = (s.bus.drain().into_iter())
        .find_map(|c| match c {
            ConsoleCmd::RequestAccess { req, .. } => Some(req),
            _ => None,
        })
        .expect("the screen sent its request");
    console.set_pair(PairStatus {
        req,
        phase: PairPhase::Failed("wrong PIN".into()),
    });
    s.sync();
    s.sync();
    assert_eq!(queued(&mut s), [MenuPulse::Fail]);
}

/// A host's answer plays with its line; a plain notice says nothing about how it went.
#[test]
fn a_host_actions_answer_plays_and_a_notice_does_not() {
    let (mut s, console, _library) = home();
    console.set_answer("Sleep sent".into(), true);
    s.sync();
    console.set_answer("Sleep did not work".into(), false);
    s.sync();
    console.set_notice("Logs sent".into());
    s.sync();
    assert_eq!(queued(&mut s), [MenuPulse::Success, MenuPulse::Fail]);
}

/// The dial a press started fails later: the pad that pressed plays it. With Controller
/// rumble off nothing is queued.
#[test]
fn a_failed_connect_plays_unless_rumble_is_off() {
    use pf_client_core::connect::ConnectOutcome;
    for (rumble, want) in [(true, &[MenuPulse::Fail][..]), (false, &[][..])] {
        let (mut s, _console, _library) = home();
        s.settings.pad_rumble = rumble;
        s.handle_menu(MenuEvent::Confirm);
        let failed = ConnectOutcome::ConnectFailed("timed out".into());
        s.session_phase(pf_client_core::console::SessionPhase::Ended(failed));
        assert_eq!(queued(&mut s), want);
    }
}

/// A launch the host refused plays once, as the hold says why.
#[test]
fn a_refused_launch_plays_once() {
    use pf_client_core::console::SessionPhase;
    let mut s = super::launch_hold::on_shelf().0;
    s.hands = Some(Hands::Pad);
    s.start_connect(super::launch_hold::intent("steam:570"));
    s.session_phase(SessionPhase::Streaming);
    s.session_phase(SessionPhase::LaunchRefused("no such title"));
    s.sync();
    s.sync();
    assert_eq!(queued(&mut s), [MenuPulse::Fail]);
}

#[test]
fn the_map_opens_and_closes_with_a_cue() {
    let (mut s, _console, _library) = home();
    s.device.platform = crate::platform::Platform::Android;
    s.hands = Some(Hands::Body);
    s.one_stream_map(true);
    assert!(s.map_open().is_some());
    assert_eq!(queued(&mut s), [MenuPulse::Open]);
    assert_eq!(s.handle_menu(MenuEvent::Back), Some(MenuPulse::Back));
}
