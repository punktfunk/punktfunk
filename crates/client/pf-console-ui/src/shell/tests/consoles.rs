//! Two consoles in one process, one per side of a split screen: each takes its own answers
//! and shares the hosts.
//! One test per row of the one-console-per-process table (`pf-console-ui-components.md` §4.6 in
//! the planning repo).

use super::*;
use crate::console::ConsoleHandles;
use crate::screens::pair::{Offer, PairScreen};

fn console(handles: &ConsoleHandles, stack: Vec<Screen>) -> Shell {
    fake_home();
    let (console, library) = (handles.console.clone(), handles.library.clone());
    let bus = handles.bus.clone();
    let mut s = Shell::new(console, library, bus, test_options(), stack).unwrap();
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    s
}

/// The handles of two consoles in one process, with the test's hosts listed once.
fn two() -> (ConsoleHandles, ConsoleHandles) {
    let a = ConsoleHandles::new();
    let b = a.another();
    a.console.set_hosts(hosts());
    (a, b)
}

/// The plan's bar: two consoles open two hosts, one pairs and the other wakes, and neither
/// sees the other's answer, its toast or its command.
#[test]
fn two_consoles_pair_one_host_wake_another_and_keep_their_answers() {
    let (ha, hb) = two();
    let rows = hosts();
    let attic = HostRow {
        key: "cc33".into(),
        name: "Attic".into(),
        fp_hex: "cc33".into(),
        addr: "10.0.0.22".into(),
        ..rows[1].clone()
    };
    let pair = Screen::Pair(PairScreen::new(&attic, "deck", Offer::Any));
    let mut a = console(&ha, vec![Screen::Home(HomeScreen::new()), pair]);
    let mut b = console(&hb, vec![Screen::Home(HomeScreen::new())]);
    a.sync();
    b.sync();
    assert_eq!(
        b.hosts.len(),
        rows.len(),
        "the hosts are listed once for both"
    );

    // A asks the attic's host for access; B wakes Office Tower, the second tile.
    a.handle_menu(MenuEvent::Confirm);
    b.handle_menu(MenuEvent::Move(MenuDir::Right));
    b.handle_menu(MenuEvent::Confirm);
    let (sent_a, sent_b) = (ha.bus.drain(), hb.bus.drain());
    let asked = (sent_a.iter())
        .find_map(|c| match c {
            ConsoleCmd::RequestAccess { req, .. } => Some(req.clone()),
            _ => None,
        })
        .expect("A asked for access");
    let woke = (sent_b.iter())
        .find_map(|c| match c {
            ConsoleCmd::Wake { req, .. } => Some(req.clone()),
            _ => None,
        })
        .expect("B asked for a wake");
    assert!(!sent_a.iter().any(|c| matches!(c, ConsoleCmd::Wake { .. })));
    assert!(!(sent_b.iter()).any(|c| matches!(c, ConsoleCmd::RequestAccess { .. })));

    // The service answers each console on its own handles.
    ha.console.set_pair(PairStatus {
        req: asked,
        phase: PairPhase::Paired {
            key: attic.key.clone(),
        },
    });
    hb.console.set_wake(Some(WakeStatus {
        req: woke,
        key: rows[1].key.clone(),
        name: rows[1].name.clone(),
        seconds: 4,
        timed_out: false,
        online: true,
        then_connect: true,
    }));
    a.sync();
    b.sync();

    assert!(
        !matches!(a.stack.last(), Some(Screen::Pair(_))),
        "A's pairing closed A's screen"
    );
    assert!(a.toast.is_some(), "A says it paired");
    assert!(b.toast.is_none(), "B shows no word of A's pairing");
    assert!(
        a.wake.is_none() && a.take_action().is_none(),
        "A never woke"
    );
    let launches = std::iter::from_fn(|| b.take_action())
        .filter(|act| matches!(act, OverlayAction::Launch { .. }))
        .count();
    assert_eq!(launches, 1, "B's woken host connects, on B");
    assert!(matches!(b.stack.as_slice(), [Screen::Home(_)]));
}

/// Row: the take-once slots. Each answer waits for the console it was written to; the hosts
/// are the process's.
#[test]
fn each_console_takes_only_its_own_answers() {
    use crate::model::{PadTestState, SpeedStatus};
    use punktfunk_core::quic::v2::msg::ProfileUnlock;
    let (ha, hb) = two();
    let (a, b) = (&ha.console, &hb.console);
    a.set_notice("a".into());
    a.set_device_code("1234".into());
    a.set_pad_test(PadTestState::default());
    a.set_launch_refused("no".into());
    a.set_speed(Some(SpeedStatus::new(
        "aa11".into(),
        "Living Room PC".into(),
    )));
    a.put_unlock(Some(ProfileUnlock {
        kind: punktfunk_core::quic::v2::msg::UNLOCK_PASSWORD,
        secret: Vec::from(*b"pw").into(),
        stay_signed_in: false,
        enroll_alg: 0,
        enroll_key: Vec::new(),
    }));
    a.put_wake(Some(WakeStatus {
        req: Default::default(),
        key: "bb22".into(),
        name: "Office Tower".into(),
        seconds: 0,
        timed_out: false,
        online: false,
        then_connect: false,
    }));
    a.set_pair(PairStatus {
        req: Default::default(),
        phase: PairPhase::Busy,
    });
    assert_eq!(b.take_notice(), None);
    assert_eq!(b.take_device_code(), None);
    assert_eq!(b.take_pad_test(), None);
    assert_eq!(b.take_launch_refused(), None);
    assert_eq!(b.speed(), None);
    assert!(b.take_unlock().is_none());
    assert_eq!(b.wake(), None);
    assert_eq!(b.pair().phase, PairPhase::Idle);
    assert_eq!(a.take_notice().as_deref(), Some("a"));
    assert_eq!(a.take_device_code().as_deref(), Some("1234"));
    assert!(a.take_pad_test().is_some() && a.take_launch_refused().is_some());
    assert!(a.speed().is_some() && a.take_unlock().is_some() && a.wake().is_some());
    assert_eq!(a.pair().phase, PairPhase::Busy);
    assert_eq!(b.hosts_snapshot().0, hosts(), "one host list for both");
}

/// Row: the bus. A command carries the console that sent it: each drains its own, in order,
/// and a wait on one handle wakes for the other's.
#[test]
fn each_console_drains_only_its_own_commands() {
    let (ha, hb) = two();
    ha.bus.send(ConsoleCmd::PadTest { on: true });
    hb.bus.send(ConsoleCmd::CancelWake);
    ha.bus.send(ConsoleCmd::Probe);
    let a = ha.bus.wait(std::time::Duration::from_secs(30));
    assert_eq!(a, [ConsoleCmd::PadTest { on: true }, ConsoleCmd::Probe]);
    assert_eq!(hb.bus.drain(), [ConsoleCmd::CancelWake]);
    hb.bus.send(ConsoleCmd::Probe);
    assert!(ha.bus.wait(std::time::Duration::from_secs(30)).is_empty());
    assert_eq!(hb.bus.drain(), [ConsoleCmd::Probe]);
}

/// Row: the catalogue. Each console's list and art scale are its own.
#[test]
fn each_console_has_its_own_catalogue() {
    let (ha, hb) = two();
    let game = crate::library::LibraryGame {
        id: "steam:570".into(),
        title: "Dota 2".into(),
        store: "steam".into(),
        ..Default::default()
    };
    ha.library.set_games(&ha.library.req(), vec![game]);
    ha.library.set_art_scale(2.0);
    assert!(!ha.library.snapshot().games.is_empty());
    assert!(hb.library.snapshot().games.is_empty());
    assert_eq!(hb.library.art_scale(), None);
}

/// Row: a stream puts only its own console's list to sleep.
#[test]
fn a_stream_marks_only_its_own_console() {
    let (ha, hb) = two();
    let mut a = console(&ha, vec![Screen::Home(HomeScreen::new())]);
    a.session_phase(pf_client_core::console::SessionPhase::Streaming);
    assert!(ha.console.streaming() && !hb.console.streaming());
}
