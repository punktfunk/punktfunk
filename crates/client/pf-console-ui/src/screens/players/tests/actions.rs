//! What can be done with a controller: which rows its column has, and what each does.

use super::super::actions::{rows_for, Row};
use super::*;
use pf_client_core::trust::Settings;

fn pad() -> PadInfo {
    super::pad("DualSense", true)
}

/// One state of the rows test: its name, the device, whether a stream runs, the pad list and
/// the rows wanted.
type Case<'a> = (&'a str, Platform, bool, &'a [PadInfo], &'a [Row]);

/// A numbered controller of one model: twins share the key and differ by id.
fn player(id: &str, number: u8) -> PadInfo {
    PadInfo {
        id: id.into(),
        number: Some(number),
        ..pad()
    }
}

/// The command `action` on the controller `pad`.
fn on_pad(action: &str, pad: &str) -> ConsoleCmd {
    ConsoleCmd::PadAction {
        action: action.into(),
        pad_key: "054c:0ce6:DualSense".into(),
        pad: pad.into(),
        to: None,
    }
}

/// The page of a device on which `pads` have every row, with focus on the `row` of the one called `id`.
fn at(pads: &[PadInfo], id: &str, row: Row) -> Bed {
    let mut b = bed(Platform::Apple, pads);
    b.device.pairs = Pairs::Here;
    b.settings.pad_speaker = "pad".into();
    let to = row_id(id, row);
    b.with(|_, _, fx| fx.focus = Some(Focus::On(to.clone())));
    b.frames(1);
    b.with(|s, ctx, fx| s.follow(ctx, fx));
    b.settle();
    assert_eq!(b.focus(), Some(to));
    b
}

/// What the page asked for with OK.
fn ok(b: &mut Bed) -> Outbox {
    b.drive(&[OK]).remove(0).0
}

/// Test opens the input test of this column's controller, whichever controller pressed. Rumble asks the
/// host for a pulse and stays.
#[test]
fn the_rows_open_the_test_or_pulse_the_pad() {
    let pads = [player("5", 1), player("7", 2)];
    let mut b = at(&pads, "7", Row::Test);
    let of = match ok(&mut b).nav {
        Some(Nav::Push(b)) => match *b {
            Screen::InputTest(test) => Some((test.pad.clone(), test.kind)),
            _ => None,
        },
        _ => None,
    };
    assert_eq!(of, Some(("7".into(), pads[1].pref)));
    b.drive(&[DOWN]);
    let fx = ok(&mut b);
    assert_eq!(fx.cmds, [on_pad("rumble", "7")]);
    assert!(fx.nav.is_none(), "rumble keeps the page up");
    let said = b.spoken().unwrap();
    assert!(
        said.starts_with("Rumble, Test, Player 2, DualSense"),
        "{said}"
    );
}

/// Change order opens the order, and a search that ran ends with it.
#[test]
fn change_order_opens_the_order() {
    let mut b = at(&[player("5", 1), player("7", 2)], "7", Row::ChangeOrder);
    b.screen.state_mut().adding = Some(Adding::open(BtAdapter::Searching, b.t));
    let nav = ok(&mut b).nav;
    assert!(matches!(nav, Some(Nav::Push(b)) if matches!(*b, Screen::ChangeOrder(_))));
    assert!(!b.scans());
}

/// The rows each state of a controller and a device offers, in order. A platform with no
/// player rules, such as webOS, offers none of Identify, Change order and Forget.
/// Change order needs two controllers in use and no stream.
#[test]
fn the_rows_follow_the_controller_and_the_device() {
    use crate::platform::Platform;
    let live = [player("7", 1), player("9", 2)];
    let resting = PadInfo {
        number: None,
        ..player("9", 2)
    };
    let held = PadInfo {
        held: Some(120),
        ..player("9", 2)
    };
    let unnumbered = PadInfo {
        forwarded: false,
        number: None,
        ..player("9", 2)
    };
    let speaker = PadInfo {
        audio: true,
        ..player("7", 1)
    };
    let steam = [PadInfo {
        steam_virtual: true,
        ..player("7", 1)
    }];
    let alone = [player("7", 1)];
    let resting_beside_two = [player("7", 1), player("9", 2), resting.clone()];
    use Row::{ChangeOrder, Forget, Identify, SpeakerVolume, Test};
    let cases: [Case; 13] = [
        (
            "live",
            Platform::Desktop,
            false,
            &live,
            &[Identify, Test, ChangeOrder, Forget],
        ),
        (
            "one controller in use",
            Platform::Desktop,
            false,
            &alone,
            &[Identify, Test, Forget],
        ),
        (
            "resting beside two in use",
            Platform::Desktop,
            false,
            &resting_beside_two,
            &[Identify, Test, ChangeOrder, Forget],
        ),
        (
            "a stream runs",
            Platform::Desktop,
            true,
            &live,
            &[Identify, Test, Forget],
        ),
        (
            "resting",
            Platform::Desktop,
            false,
            &[resting],
            &[Identify, Test, Forget],
        ),
        (
            "held",
            Platform::Desktop,
            false,
            &[held],
            &[Identify, Test, Forget],
        ),
        (
            "not forwarded",
            Platform::Desktop,
            false,
            &[unnumbered],
            &[Identify, Test, Forget],
        ),
        (
            "Steam in front",
            Platform::Desktop,
            false,
            &steam,
            &[Identify, Test, Forget],
        ),
        (
            "this client plays its speaker",
            Platform::Desktop,
            false,
            &[speaker],
            &[Identify, Test, SpeakerVolume, Forget],
        ),
        (
            "Android keeps the rules",
            Platform::Android,
            false,
            &live,
            &[Identify, Test, Row::Rumble, ChangeOrder, Forget],
        ),
        ("nothing to offer", Platform::Web, false, &live, &[]),
        (
            "Apple keeps the rules",
            Platform::Apple,
            false,
            &live,
            &[Identify, Test, Row::Rumble, ChangeOrder, Forget],
        ),
        ("no player rules", Platform::WebOS, false, &live, &[Test]),
    ];
    for (name, platform, streaming, pads, want) in cases {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let device = crate::screens::Device {
            platform,
            ..crate::screens::Device::test()
        };
        let ctx = Ctx {
            pads,
            device: &device,
            streaming,
            ..Ctx::test(&mut settings, &library)
        };
        let pad = pads.last().unwrap();
        let pad = if name == "this client plays its speaker" {
            &pads[0]
        } else {
            pad
        };
        assert_eq!(rows_for(pad, &ctx), want, "{name}");
    }
}

/// A console that does not stream, beside a side that plays, offers no Change
/// order: a game on any side holds the numbers.
#[test]
fn a_side_that_plays_holds_the_numbers() {
    use crate::screens::map::{Plays, Split};
    use pf_client_core::sides::{Sides, Who};
    let mut sides = Sides::new(4);
    let left = sides.keyboard();
    let right = sides.open(Who::Pad(2)).unwrap();
    let split = Split::of(&sides, right, |s| (s == left).then(Plays::default));
    let mut settings = Settings::default();
    let library = crate::library::LibraryShared::default();
    let pads = [player("7", 1), player("9", 2)];
    let ctx = Ctx {
        pads: &pads,
        split: Some(&split),
        ..Ctx::test(&mut settings, &library)
    };
    use Row::{Forget, Identify, Test};
    assert_eq!(rows_for(&pads[1], &ctx), [Identify, Test, Forget]);
}

/// Turn off is offered for a Bluetooth controller on a device whose session pairs, and nowhere
/// else; Forget says it unpairs in the same place. OK on it names the controller by id.
#[test]
fn turn_off_is_for_a_bluetooth_controller_where_the_console_pairs() {
    use pf_l10n::console as c;
    let cases = [
        (Pairs::Here, PadLink::Bluetooth, true),
        (Pairs::Here, PadLink::Usb, false),
        (Pairs::Elsewhere, PadLink::Bluetooth, false),
        (Pairs::Steam, PadLink::Bluetooth, false),
    ];
    for (pairs, link, want) in cases {
        let pads = [PadInfo {
            link,
            ..player("9", 2)
        }];
        let mut b = at(&pads, "9", Row::Forget);
        b.device.pairs = pairs;
        let rows = b.with(|_, ctx, _| rows_for(&ctx.pads[0], ctx));
        assert_eq!(rows.contains(&Row::TurnOff), want, "{pairs:?} {link:?}");
        let forget = match want {
            true => c::console_pad_forget_paired_detail(),
            false => c::console_pad_forget_detail(),
        };
        assert_eq!(
            ok(&mut b).toast.as_deref(),
            Some(forget),
            "{pairs:?} {link:?}"
        );
        if want {
            b.drive(&[UP]);
            let fx = ok(&mut b);
            assert_eq!(fx.cmds, [on_pad("turn_off", "9")]);
            assert_eq!(fx.toast.as_deref(), Some(c::console_pad_turn_off_detail()));
        }
    }
}

/// Identify sends its command with the id and keeps the page up.
#[test]
fn identify_names_its_controller_and_stays() {
    let mut b = at(&[player("9", 2)], "9", Row::Identify);
    let fx = ok(&mut b);
    assert_eq!(fx.cmds, [on_pad("identify", "9")]);
    assert!(fx.nav.is_none());
}

/// Forget arms on the first press, says so and what goes; moving to another row disarms it, also to
/// the one of another controller, and the second press on the row sends the command with the id.
#[test]
fn forget_arms_on_the_first_press_and_fires_on_the_second() {
    use pf_l10n::console as c;
    let mut b = at(&[player("9", 1), player("7", 2)], "9", Row::Forget);
    let says = |b: &mut Bed, label: &str| {
        b.frames(1);
        let said = b.spoken().unwrap();
        assert!(said.starts_with(&format!("{label}, Player")), "{said}");
    };
    says(&mut b, c::console_pad_row_forget());
    for (away, back) in [(UP, DOWN), (RIGHT, LEFT)] {
        let fx = ok(&mut b);
        assert!(
            fx.cmds.is_empty() && fx.nav.is_none(),
            "the press after leaving the row only arms"
        );
        assert_eq!(fx.toast.as_deref(), Some(c::console_pad_forget_detail()));
        says(&mut b, c::console_pad_forget_armed());
        let (runs, columns) = b.read();
        in_column(&runs, pf_l10n::client::ring_press_again(), columns[0]);
        b.drive(&[away, back]);
        says(&mut b, c::console_pad_row_forget());
    }
    ok(&mut b);
    let fx = ok(&mut b);
    assert_eq!(fx.cmds, [on_pad("forget", "9")]);
    assert!(fx.nav.is_none());
    says(&mut b, c::console_pad_row_forget());
}

/// The row is the catalogue's `pad_speaker_volume`, labelled by its message. Right at
/// 100 % is a boundary, Left stores 90 % under the pad's key, OK does nothing. A tap goes down a step,
/// and from 0 back to 100 %.
#[test]
fn the_volume_row_steps_the_pads_stored_volume() {
    use crate::pointer::PointerKind;
    let raw = include_str!("../../../../../../../clients/shared/settings-catalog.json");
    let file: serde_json::Value = serde_json::from_str(raw).expect("settings-catalog.json parses");
    let row = file["per_controller"]
        .as_array()
        .expect("per_controller")
        .iter()
        .find(|r| r["key"] == "pad_speaker_volume")
        .expect("the catalogue lists pad_speaker_volume");
    assert_eq!(row["category"], "controllers");
    assert_eq!(row["default"], "100");

    let speaker = PadInfo {
        audio: true,
        ..player("7", 1)
    };
    let mut b = at(std::slice::from_ref(&speaker), "7", Row::SpeakerVolume);
    let label = pf_l10n::get("player_pad_speaker_volume").unwrap().text();
    let volume = |b: &mut Bed| b.settings.pad_speaker_volume(&speaker.key);

    let right = b.go(MenuDir::Right);
    assert!(matches!(right, Some(MenuPulse::Boundary)));
    let pressed = b.pad(OK);
    assert!(matches!(pressed, Some(MenuPulse::Boundary)));
    assert!(b.fx.nav.is_none() && b.fx.cmds.is_empty());

    let left = b.go(MenuDir::Left);
    assert_eq!(left, Some(MenuPulse::Adjust(90)));
    assert_eq!(volume(&mut b), 90);
    assert_eq!(b.settings.pads[&speaker.key].speaker_volume, Some(90));
    b.frames(1);
    let said = b.spoken().unwrap();
    assert!(
        said.starts_with(&format!("{label}, 90\u{a0}%"))
            || said.starts_with(&format!("{label}, 90%")),
        "{said}"
    );

    // Down to the floor, where Left is a boundary again.
    for _ in 0..9 {
        b.go(MenuDir::Left);
    }
    assert_eq!(volume(&mut b), 0);
    let left = b.go(MenuDir::Left);
    assert!(matches!(left, Some(MenuPulse::Boundary)));

    let at = b.place(&row_id("7", Row::SpeakerVolume)).center();
    for after in [100, 90] {
        assert!(b.point(at, PointerKind::Press));
        b.point(at, PointerKind::Release);
        assert_eq!(volume(&mut b), after);
    }
}
