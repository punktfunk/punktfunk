use super::*;
use crate::model::HostAction;
use crate::testbed::Testbed;
use crate::view::Hosted;
use pf_client_core::menu_nav::{MenuDir, MenuEvent};

/// A device that sleeps and shuts down, and whose system refuses a restart.
pub(crate) fn actions_for_test() -> Vec<DeviceAction> {
    let refused = pf_l10n::console::console_power_refused();
    [
        (DeviceVerb::Sleep, None),
        (DeviceVerb::Restart, Some(refused.into())),
        (DeviceVerb::ShutDown, None),
    ]
    .map(|(verb, refused)| DeviceAction { verb, refused })
    .into()
}

/// The only paired host, so the one in use, which grants its sleep.
fn host() -> HostRow {
    HostRow {
        actions: vec![HostAction {
            id: HOST_SLEEP.into(),
            label: "Sleep host".into(),
            danger: false,
            available: true,
            unavailable_reason: String::new(),
        }],
        ..HostRow::fixture("aa11", "Living Room PC")
    }
}

fn menu(host: HostRow) -> PowerMenu {
    PowerMenu::new(actions_for_test(), &[host], &Settings::default(), None)
}

fn labels(menu: &PowerMenu) -> Vec<String> {
    menu.rows.iter().map(|r| menu.row(r).label).collect()
}

/// What is asked for once `events` are pressed on the menu.
fn press(events: &[MenuEvent]) -> Outbox {
    let mut bed = Testbed::new(Hosted::of(menu(host())), &[]);
    // The page has its rows once it knows its room.
    bed.frames(1);
    for ev in events {
        bed.pad(*ev);
    }
    bed.fx
}

const DOWN: MenuEvent = MenuEvent::Move(MenuDir::Down);

#[test]
fn the_rows_stand_in_order_and_exit_is_last() {
    let want = [
        "Sleep",
        "Sleep this device and Living Room PC",
        "Restart",
        "Shut down",
        "Exit to desktop",
    ];
    assert_eq!(labels(&menu(host())), want);
}

/// The row for both needs a host in use that is up, is not this machine and grants its sleep,
/// and a device that may sleep itself.
#[test]
fn the_row_for_both_needs_a_host_that_can_sleep() {
    let has = |m: &PowerMenu| m.rows.iter().any(|r| matches!(r, Row::SleepBoth(_)));
    assert!(has(&menu(host())));
    let mut refused = host();
    refused.actions[0].available = false;
    let without = [
        HostRow {
            online: false,
            ..host()
        },
        HostRow {
            local: true,
            ..host()
        },
        HostRow {
            actions: Vec::new(),
            ..host()
        },
        refused,
    ];
    for h in without {
        assert!(!has(&menu(h.clone())), "{h:?}");
    }
    let other = HostRow {
        id: Some("other".into()),
        ..HostRow::fixture("bb22", "Mara's PC")
    };
    let stored = |id: Option<&str>| Settings {
        default_host: id.map(Into::into),
        ..Settings::default()
    };
    let two = [host(), other];
    let on = |settings| PowerMenu::new(actions_for_test(), &two, &settings, None);
    assert!(has(&on(stored(None))), "the first paired one is in use");
    assert!(!has(&on(stored(Some("other")))), "that one can't sleep");
    let awake = vec![DeviceAction {
        verb: DeviceVerb::Sleep,
        refused: Some("no".into()),
    }];
    assert!(!has(&PowerMenu::new(
        awake,
        &[host()],
        &Settings::default(),
        None
    )));
}

#[test]
fn sleep_acts_on_one_press_and_closes_the_menu() {
    let alone = press(&[MenuEvent::Confirm]);
    let sleep = |also_host| ConsoleCmd::DevicePower {
        verb: DeviceVerb::Sleep,
        also_host,
    };
    assert_eq!(alone.cmds, [sleep(None)]);
    assert!(alone.nav.is_some());
    let both = press(&[DOWN, MenuEvent::Confirm]);
    assert_eq!(both.cmds, [sleep(Some(Box::new(host())))]);
}

/// The first press arms, the second acts, and leaving the row disarms it.
#[test]
fn shut_down_takes_two_presses_on_its_row() {
    let to_it = [DOWN, DOWN, DOWN, MenuEvent::Confirm];
    let once = press(&to_it);
    assert!(once.cmds.is_empty() && once.nav.is_none());
    let twice = press(&[&to_it[..], &[MenuEvent::Confirm]].concat());
    let shut = ConsoleCmd::DevicePower {
        verb: DeviceVerb::ShutDown,
        also_host: None,
    };
    assert_eq!(twice.cmds, [shut]);
    let up = MenuEvent::Move(MenuDir::Up);
    let left = press(&[&to_it[..], &[up, DOWN, MenuEvent::Confirm]].concat());
    assert!(left.cmds.is_empty(), "coming back starts over");
}

#[test]
fn a_refused_row_says_why_and_does_nothing() {
    let fx = press(&[DOWN, DOWN, MenuEvent::Confirm, MenuEvent::Confirm]);
    assert!(fx.cmds.is_empty() && fx.nav.is_none());
    assert_eq!(
        fx.toast.as_deref(),
        Some(pf_l10n::console::console_power_refused())
    );
    let m = menu(host());
    let row = m.row(&m.rows[2]);
    assert!(!row.enabled && row.note == fx.toast);
}
