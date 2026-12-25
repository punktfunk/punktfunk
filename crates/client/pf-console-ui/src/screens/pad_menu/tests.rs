use super::*;
use crate::pointer::PointerKind;
use crate::screens::Nav;
use crate::testbed::Testbed;
use crate::view::Hosted;
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use pf_client_core::trust::Settings;
use skia_safe::{Point, Rect};

fn pad() -> PadInfo {
    PadInfo {
        name: "DualSense".into(),
        key: "054c:0ce6:DualSense".into(),
        pref: GamepadPref::DualSense,
        forwarded: true,
        rumble: true,
        ..Default::default()
    }
}

/// One state of the rows test: its name, the device, whether a stream runs, the pad list and
/// the rows wanted.
type Case<'a> = (
    &'a str,
    crate::platform::Platform,
    bool,
    &'a [PadInfo],
    &'a [Row],
);

/// A numbered controller of one model: twins share the key and differ by id.
fn player(id: &str, number: u8) -> PadInfo {
    PadInfo {
        id: id.into(),
        number: Some(number),
        ..pad()
    }
}

type Bed = Testbed<Hosted<PadMenuScreen>>;

/// The menu of `pad` with `rows`, among the controllers `pads`.
fn menu(pad: &PadInfo, rows: &[Row], pads: &[PadInfo]) -> Bed {
    let mut bed = Testbed::new(Hosted::of(PadMenuScreen::new(pad, rows.to_vec())), &[]);
    bed.pads = pads.to_vec();
    bed.settle();
    bed
}

/// What the screen asked for since the last time.
fn asked(bed: &mut Bed) -> Outbox {
    std::mem::take(&mut bed.fx)
}

/// The command `action` on the controller `pad`.
fn on_pad(action: &str, pad: &str, to: Option<u8>) -> ConsoleCmd {
    ConsoleCmd::PadAction {
        action: action.into(),
        pad_key: "054c:0ce6:DualSense".into(),
        pad: pad.into(),
        to,
    }
}

fn desktop() -> crate::screens::Device {
    crate::screens::Device::test()
}

/// Test replaces the menu with the input test; Rumble asks the host for a pulse and
/// stays; Back leaves.
#[test]
fn the_rows_open_the_test_or_pulse_the_pad() {
    // The test is of this menu's controller, whichever controller pressed.
    let this = PadInfo {
        id: "7".into(),
        ..pad()
    };
    let mut bed = menu(&this, &[Row::Test, Row::Rumble], &[]);
    bed.pad(MenuEvent::Confirm);
    let of = match asked(&mut bed).nav {
        Some(Nav::Replace(b)) => match *b {
            Screen::InputTest(test) => Some((test.pad.clone(), test.kind)),
            _ => None,
        },
        _ => None,
    };
    assert_eq!(of, Some(("7".into(), this.pref)));
    bed.go(MenuDir::Down);
    bed.pad(MenuEvent::Confirm);
    let fx = asked(&mut bed);
    assert_eq!(fx.cmds, [on_pad("rumble", "7", None)]);
    assert!(fx.nav.is_none(), "rumble keeps the menu up");
    assert_eq!(bed.spoken().as_deref(), Some("Rumble, Test"));
    bed.pad(MenuEvent::Back);
    assert!(matches!(asked(&mut bed).nav, Some(Nav::Pop)));
}

/// The rows each state of a controller and a device offers, in order. A platform with no
/// player rules, such as webOS, offers none of Player, Identify, Change order and Forget.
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
    use Row::{ChangeOrder, Forget, Identify, Player, SpeakerVolume, Test};
    let cases: [Case; 13] = [
        (
            "live",
            Platform::Desktop,
            false,
            &live,
            &[Player, Identify, Test, ChangeOrder, Forget],
        ),
        (
            "one controller in use",
            Platform::Desktop,
            false,
            &alone,
            &[Player, Identify, Test, Forget],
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
            &[Player, Identify, Test, SpeakerVolume, Forget],
        ),
        (
            "Android keeps the rules",
            Platform::Android,
            false,
            &live,
            &[Player, Identify, Test, Row::Rumble, ChangeOrder, Forget],
        ),
        ("nothing to offer", Platform::Web, false, &live, &[]),
        (
            "Apple keeps the rules",
            Platform::Apple,
            false,
            &live,
            &[Player, Identify, Test, Row::Rumble, ChangeOrder, Forget],
        ),
        ("no player rules", Platform::WebOS, false, &live, &[Test]),
    ];
    for (name, platform, streaming, pads, want) in cases {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let device = crate::screens::Device {
            platform,
            ..desktop()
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

/// A console that does not stream, beside a side that plays, offers neither Player nor
/// Change order: a game on any side holds the numbers.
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
    use crate::platform::Platform;
    use crate::screens::Pairs;
    let on = |link| PadInfo {
        link,
        ..player("9", 2)
    };
    let cases = [
        (
            "Bluetooth, pairs here",
            Platform::Desktop,
            Pairs::Here,
            PadLink::Bluetooth,
            true,
        ),
        (
            "USB, pairs here",
            Platform::Desktop,
            Pairs::Here,
            PadLink::Usb,
            false,
        ),
        (
            "Bluetooth, Windows today",
            Platform::Desktop,
            Pairs::Elsewhere,
            PadLink::Bluetooth,
            false,
        ),
        (
            "Bluetooth, Steam's",
            Platform::Desktop,
            Pairs::Steam,
            PadLink::Bluetooth,
            false,
        ),
    ];
    for (name, platform, pairs, link, want) in cases {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let device = crate::screens::Device {
            platform,
            pairs,
            ..desktop()
        };
        let pads = [on(link)];
        let mut bed = menu(&pads[0], &[Row::TurnOff, Row::Forget], &pads);
        bed.device = device.clone();
        let ctx = Ctx {
            pads: &pads,
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        assert_eq!(
            rows_for(&pads[0], &ctx).contains(&Row::TurnOff),
            want,
            "{name}"
        );
        let note = |bed: &mut Bed| bed.with(|s, ctx, _| s.note(ctx));
        assert_eq!(
            note(&mut bed),
            pf_l10n::console::console_pad_turn_off_detail()
        );
        bed.pad(MenuEvent::Confirm);
        let sent = asked(&mut bed).cmds;
        assert_eq!(sent, [on_pad("turn_off", "9", None)], "{name}");
        bed.go(MenuDir::Down);
        let forget = note(&mut bed);
        let paired = pf_l10n::console::console_pad_forget_paired_detail();
        assert_eq!(forget == paired, want, "{name}");
    }
}

/// Left and Right on Player ask for the number beside this controller, naming it by id: its
/// twin shares the key. The ends are boundaries, and the row shows the number of the next
/// pad list.
#[test]
fn player_steps_by_id_and_follows_the_pad_list() {
    let twins = [player("7", 1), player("9", 2), player("11", 3)];
    let mut bed = menu(&twins[1], &[Row::Player, Row::Identify], &twins);
    let step = |dir, bed: &mut Bed| {
        let pulse = bed.go(dir);
        (asked(bed).cmds, pulse)
    };
    let (cmds, pulse) = step(MenuDir::Left, &mut bed);
    assert_eq!(cmds, [on_pad("step", "9", Some(1))]);
    assert_eq!(pulse, Some(MenuPulse::Adjust(0)), "the first number");
    let (cmds, _) = step(MenuDir::Right, &mut bed);
    assert_eq!(cmds, [on_pad("step", "9", Some(3))]);
    assert_eq!(bed.spoken().as_deref(), Some("Player, 2"));

    // The worker swapped the two: the row reads the new number.
    let swapped = [player("7", 2), player("9", 1), player("11", 3)];
    bed.pads = swapped.to_vec();
    bed.frames(1);
    assert_eq!(bed.spoken().as_deref(), Some("Player, 1"));

    // At Player 1 Left is a boundary, and at the last number Right is.
    let (cmds, pulse) = step(MenuDir::Left, &mut bed);
    assert!(cmds.is_empty() && matches!(pulse, Some(MenuPulse::Boundary)));
    let mut last = menu(&twins[2], &[Row::Player], &swapped);
    let (cmds, pulse) = step(MenuDir::Right, &mut last);
    assert!(cmds.is_empty() && matches!(pulse, Some(MenuPulse::Boundary)));
    // OK does not step: a row runs or it does not.
    let ok = bed.pad(MenuEvent::Confirm);
    assert!(asked(&mut bed).cmds.is_empty() && matches!(ok, Some(MenuPulse::Boundary)));

    // Unplugged, it has no number to say.
    bed.pads.clear();
    bed.frames(1);
    assert_eq!(bed.spoken().as_deref(), Some("Player"));
}

/// Identify sends its command with the id and keeps the menu up.
#[test]
fn identify_names_its_controller_and_stays() {
    let mut bed = menu(&player("9", 2), &[Row::Identify], &[]);
    bed.pad(MenuEvent::Confirm);
    let fx = asked(&mut bed);
    assert_eq!(fx.cmds, [on_pad("identify", "9", None)]);
    assert!(fx.nav.is_none());
}

/// Forget arms on the first press and says so; moving to another row disarms it, and the
/// second press on the row sends the command with the id and leaves.
#[test]
fn forget_arms_on_the_first_press_and_fires_on_the_second() {
    let mut bed = menu(&player("9", 2), &[Row::Identify, Row::Forget], &[]);
    let spoken = |bed: &mut Bed| {
        bed.frames(1);
        bed.spoken()
    };
    bed.go(MenuDir::Down);
    let forget = pf_l10n::console::console_pad_row_forget();
    assert_eq!(spoken(&mut bed).as_deref(), Some(forget));
    bed.pad(MenuEvent::Confirm);
    let fx = asked(&mut bed);
    assert!(
        fx.cmds.is_empty() && fx.nav.is_none(),
        "the first press only arms"
    );
    let armed = pf_l10n::console::console_pad_forget_armed();
    assert_eq!(spoken(&mut bed).as_deref(), Some(armed));

    // Away and back: disarmed.
    bed.go(MenuDir::Up);
    bed.go(MenuDir::Down);
    bed.pad(MenuEvent::Confirm);
    assert!(
        asked(&mut bed).cmds.is_empty(),
        "the press after leaving the row arms again"
    );

    bed.pad(MenuEvent::Confirm);
    let fx = asked(&mut bed);
    assert_eq!(fx.cmds, [on_pad("forget", "9", None)]);
    assert!(matches!(fx.nav, Some(Nav::Pop)));
}

/// The row is the catalogue's `pad_speaker_volume`, labelled by its message. Right at
/// 100 % is a boundary, Left stores 90 % under the pad's key, OK does nothing.
#[test]
fn the_volume_row_steps_the_pads_stored_volume() {
    let raw = include_str!("../../../../../../clients/shared/settings-catalog.json");
    let file: serde_json::Value = serde_json::from_str(raw).expect("settings-catalog.json parses");
    let row = file["per_controller"]
        .as_array()
        .expect("per_controller")
        .iter()
        .find(|r| r["key"] == "pad_speaker_volume")
        .expect("the catalogue lists pad_speaker_volume");
    assert_eq!(row["category"], "controllers");
    assert_eq!(row["default"], "100");

    let mut bed = menu(&pad(), &[Row::SpeakerVolume], &[]);
    let label = pf_l10n::get("player_pad_speaker_volume").unwrap().text();
    assert_eq!(bed.screen.title(), "DualSense");

    let right = bed.go(MenuDir::Right);
    assert!(matches!(right, Some(MenuPulse::Boundary)));
    let ok = bed.pad(MenuEvent::Confirm);
    assert!(matches!(ok, Some(MenuPulse::Boundary)));
    assert!(bed.fx.nav.is_none() && bed.fx.cmds.is_empty());

    let left = bed.go(MenuDir::Left);
    assert_eq!(left, Some(MenuPulse::Adjust(90)));
    assert_eq!(bed.settings.pad_speaker_volume(&pad().key), 90);
    assert_eq!(bed.settings.pads[&pad().key].speaker_volume, Some(90));
    bed.frames(1);
    assert_eq!(bed.spoken().unwrap(), format!("{label}, {}", percent(90)));

    // Down to the floor, where Left is a boundary again.
    for _ in 0..9 {
        bed.go(MenuDir::Left);
    }
    assert_eq!(bed.settings.pad_speaker_volume(&pad().key), 0);
    let left = bed.go(MenuDir::Left);
    assert!(matches!(left, Some(MenuPulse::Boundary)));
}

/// A press on the drawn track seeks to the nearest step: the ends are 0 and 100 %, the
/// middle 50. Back at 100 % the pad's entry is gone.
#[test]
fn a_press_on_the_track_seeks_the_volume() {
    let mut bed = menu(&pad(), &[Row::SpeakerVolume], &[]);
    let row = bed.place("SpeakerVolume");
    let mut seek = |along: f32| {
        let at = Point::new(row.left + along * row.width(), row.center_y());
        assert!(bed.point(at, PointerKind::Press));
        let fx = asked(&mut bed);
        assert!(fx.nav.is_none() && fx.cmds.is_empty());
        bed.settings.pad_speaker_volume(&pad().key)
    };
    // From the track's middle outward, where a press still changes something.
    let all: Vec<u8> = (0..=100).map(|n| seek(n as f32 / 100.0)).collect();
    assert_eq!(all[0], 100, "beside the track nothing is sought");
    let track = &all[all.iter().position(|v| *v == 0).unwrap()..];
    let track = &track[..=track.iter().position(|v| *v == 100).unwrap()];
    assert!(track.is_sorted(), "{track:?}");
    assert_eq!(track[track.len() / 2], 50);
    assert!(!bed.settings.pads.contains_key(&pad().key));
}

/// The shell's content on a screen of `size`: under its 88 dp title band, over its 86 dp hint band.
fn on_screen(bed: &mut Bed, size: (i32, i32), k: f64) {
    let kf = k as f32;
    let (w, h) = (size.0 as f32, size.1 as f32);
    bed.surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
    (bed.rect, bed.k) = (Rect::from_ltrb(0.0, 88.0 * kf, w, h - 86.0 * kf), k);
    bed.settle();
}

/// The card is as high as its rows, or as what the longest note of any row leaves, and stays so
/// from row to row. The rows go by in it then, and the focused one is whole.
#[test]
fn the_card_leaves_room_for_the_longest_note() {
    let of = player("9", 2);
    for (size, k, high) in [
        ((1280, 800), 1.0, true),
        ((710, 800), 1.0, true),
        ((960, 540), 0.9, false),
    ] {
        let mut bed = menu(&of, &Row::ALL, std::slice::from_ref(&of));
        on_screen(&mut bed, size, k);
        let (first, foot) = (bed.place("Player"), bed.rect.bottom);
        assert_eq!(bed.place("Forget").bottom < foot, high, "{size:?}");
        for row in Row::ALL {
            assert_eq!(bed.focus(), Some(row.id()));
            let at = bed.place(&row.id());
            let under = 12.0 * k as f32;
            assert!(
                at.top >= first.top - 0.5 && at.bottom < foot - under,
                "{at:?}"
            );
            bed.go(MenuDir::Down);
            bed.settle();
        }
    }
}

/// The rows arrive, focus goes along them, one arms, and the numbers of two controllers swap.
#[test]
fn it_moves_by_the_rules() {
    let two = [player("7", 1), player("9", 2)];
    let steps: [fn(&mut Bed); 5] = [
        |bed| _ = bed.go(MenuDir::Down),
        |bed| {
            for _ in 0..7 {
                bed.go(MenuDir::Down);
            }
        },
        |bed| _ = bed.with(|s, ctx, fx| s.tell(Msg::Choose(7), ctx, fx)),
        |bed| _ = bed.go(MenuDir::Down),
        |bed| bed.pads = vec![player("7", 2), player("9", 1)],
    ];
    let make = || {
        let mut bed = Testbed::new(
            Hosted::of(PadMenuScreen::new(&two[1], Row::ALL.to_vec())),
            &[],
        );
        bed.pads = two.to_vec();
        bed.rect.bottom = 420.0;
        bed
    };
    Testbed::walk(make, 300, &steps);
}
