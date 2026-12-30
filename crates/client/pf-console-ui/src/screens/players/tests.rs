use super::*;
use crate::model::{BluetoothView, BtStep, FoundPad};
use crate::pointer::PointerKind;
use crate::screens::map::Split;
use crate::screens::{Nav, ScreenView};
use crate::testbed::Testbed;
use crate::textprobe::Run;
use crate::theme::{CardState, Frame};
use crate::widgets::Tag;
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use pf_client_core::sides::{Sides, Who};
use skia_safe::Rect;

mod actions;
mod order;
mod rules;

type Bed = Testbed<Hosted<PlayersScreen>>;

const OK: MenuEvent = MenuEvent::Confirm;
const RIGHT: MenuEvent = MenuEvent::Move(MenuDir::Right);
const LEFT: MenuEvent = MenuEvent::Move(MenuDir::Left);
const UP: MenuEvent = MenuEvent::Move(MenuDir::Up);
const DOWN: MenuEvent = MenuEvent::Move(MenuDir::Down);

fn pad(name: &str, rumble: bool) -> PadInfo {
    PadInfo {
        name: name.into(),
        key: format!("054c:0ce6:{name}"),
        pref: GamepadPref::DualSense,
        detail: "054C:0CE6 · gamepad".into(),
        forwarded: true,
        rumble,
        ..Default::default()
    }
}

/// A numbered controller on a link, `n` its player number.
fn player(name: &str, n: Option<u8>, link: PadLink) -> PadInfo {
    PadInfo {
        id: format!("id-{name}"),
        number: n,
        link,
        ..pad(name, true)
    }
}

/// The page on `platform` between the shell's bars at 1280 × 800, with `pads` connected.
fn bed(platform: Platform, pads: &[PadInfo]) -> Bed {
    let mut bed = Testbed::new(Hosted::of(PlayersScreen::default()), &[]);
    bed.device.platform = platform;
    bed.pads = pads.to_vec();
    bed.rect = Rect::from_xywh(0.0, 104.0, 1280.0, 604.0);
    bed.frames(1);
    bed
}

/// The page of a device that pairs as `pairs` says.
fn pairing(platform: Platform, pairs: Pairs, pads: &[PadInfo]) -> Bed {
    let mut bed = bed(platform, pads);
    bed.device.pairs = pairs;
    bed
}

/// Where the column `name` stands, of what a frame drew: the largest thing in it is its ground.
fn ground(stands: &[(u64, String, Rect, f32)], name: &str) -> Rect {
    let of = stands.iter().filter(|(_, id, ..)| id == name).map(|s| s.2);
    of.max_by(|a, b| a.height().total_cmp(&b.height()))
        .unwrap_or_else(|| panic!("no {name}"))
}

impl Bed {
    /// What each of `evs` had the page ask for, and its pulse.
    fn drive(&mut self, evs: &[MenuEvent]) -> Vec<(Outbox, Option<MenuPulse>)> {
        self.frames(1);
        let mut did = |ev: &MenuEvent| {
            let pulse = self.pad(*ev);
            (std::mem::take(&mut self.fx), pulse)
        };
        evs.iter().map(&mut did).collect()
    }

    /// What the columns are called in the tree, in order.
    fn names(&mut self) -> Vec<String> {
        self.with(|_, ctx, _| {
            let none = ctx.pads.is_empty().then(|| "column no-pads".to_owned());
            let pads = in_order(ctx)
                .into_iter()
                .map(|i| format!("column {}", ident(ctx.pads, i)));
            (none.into_iter().chain(pads))
                .chain(["column add".to_owned()])
                .collect()
        })
    }

    /// Where the columns stand, in order.
    fn columns(&mut self) -> Vec<Rect> {
        let names = self.names();
        let stands = self.screen.tree().stand();
        names.iter().map(|name| ground(&stands, name)).collect()
    }

    /// The text a frame draws, once the page rests, and where the columns stand then.
    fn read(&mut self) -> (Vec<Run>, Vec<Rect>) {
        // A spinner never rests.
        self.frames(120);
        crate::textprobe::begin();
        self.frames(1);
        (crate::textprobe::end(), self.columns())
    }

    /// What has focus.
    fn on(&mut self) -> Target {
        self.with(|s, ctx, _| s.focused(ctx))
    }

    /// The small print of the column that adds one.
    fn notes(&mut self) -> String {
        self.with(|s, ctx, _| s.notes(ctx)).join("\n")
    }

    fn scans(&self) -> bool {
        let adapter = self.console.bluetooth().adapter;
        self.screen.scan_wanted(adapter, self.t)
    }

    fn adapter(&mut self, adapter: BtAdapter) {
        self.reports(|b| b.adapter = adapter);
    }

    /// The host reports a change of the adapter or the search.
    fn reports(&mut self, change: impl FnOnce(&mut BluetoothView)) {
        let mut bluetooth = self.console.bluetooth();
        change(&mut bluetooth);
        self.console.set_bluetooth(bluetooth);
    }
}

/// Focus moves at once. The columns glide after it, and the one it is in stands whole.
#[test]
fn the_columns_glide_to_keep_the_one_in_focus_whole() {
    let pads: Vec<PadInfo> = (0..6).map(|i| pad(&format!("Pad {i}"), true)).collect();
    let mut b = bed(Platform::Apple, &pads);
    b.settle();
    let first = b.columns()[0].left;
    let offset = |b: &mut Bed| first - b.columns()[0].left;
    b.drive(&[RIGHT; 6]);
    assert_eq!(offset(&mut b), 0.0, "not before a frame");
    b.frames(2);
    let early = offset(&mut b);
    assert!(early > 0.0, "two frames in it has moved: {early}");
    assert!(b.screen.moves());
    b.settle();
    let landed = offset(&mut b);
    assert!(landed > early, "and keeps going: {early} → {landed}");
    assert_eq!(b.columns()[6].right, 1240.0, "with the last on the margin");
    for i in (0..6).rev() {
        b.drive(&[LEFT]);
        b.settle();
        let on = b.columns()[i];
        assert!(on.left >= 40.0 && on.right <= 1240.0, "{i}: {on:?}");
    }
    assert_eq!(offset(&mut b), 0.0, "back at the start");
}

/// OK going down on a remote dips the plate under the focused row before the release
/// opens it, as on every other screen.
#[test]
fn ok_down_dips_the_focused_row() {
    let mut b = bed(Platform::Apple, &[pad("DualSense", true)]);
    b.settle();
    let plate = |b: &mut Bed| b.screen.tree().plate_rect().expect("a plate");
    let (rest, _) = plate(&mut b);
    b.screen.press();
    let (dipped, _) = plate(&mut b);
    assert!(dipped.width() < rest.width(), "{rest:?} → {dipped:?}");
}

fn other(name: &str, kind: &str) -> OtherDevice {
    OtherDevice {
        name: name.into(),
        kind: kind.into(),
        detail: String::new(),
    }
}

fn keyboard_and_mouse() -> Vec<OtherDevice> {
    vec![other("Keyboard", "keyboard"), other("Mouse", "mouse")]
}

/// Two pads of one model share a key, and each is a column of its own. One that nothing can be done
/// with has its name in focus, and OK thuds there.
#[test]
fn two_pads_of_one_key_are_two_columns() {
    let speaker = PadInfo {
        audio: true,
        ..pad("DualSense", false)
    };
    let pads = [pad("DualSense", false), speaker];
    assert_eq!(pads[0].key, pads[1].key);
    assert_ne!(ident(&pads, 0), ident(&pads, 1), "two names");
    let mut b = bed(Platform::Web, &pads);
    b.settings.pad_speaker = "pad".into();
    let first = b.drive(&[OK]);
    assert_eq!(b.on(), Target::Pad(0, None));
    assert!(matches!(first[0].1, Some(MenuPulse::Boundary)));
    b.drive(&[RIGHT]);
    assert_eq!(b.on(), Target::Pad(1, Some(Row::SpeakerVolume)));
}

/// Up and Down go along the rows of a controller and end there, where Up leads to the bar. A step to
/// the side goes to the row as high in the next column. "Add a controller" stands beside the first row,
/// and L2 and R2 go to the first column and the last.
#[test]
fn a_step_goes_along_the_rows_or_to_the_next_column() {
    use Row::{Forget, Identify, Rumble, Test};
    let deaf = pad("Adapter", false);
    let mut b = bed(Platform::Android, &[pad("DualSense", true), deaf]);
    let on = |b: &mut Bed, ev| {
        let pulse = b.pad(ev);
        (b.on(), pulse == Some(MenuPulse::Boundary))
    };
    let at = |i, row| Target::Pad(i, Some(row));
    let grants = Target::Missing(Missing::Grants);
    for (ev, to) in [
        (UP, (at(0, Identify), true)),
        (DOWN, (at(0, Test), false)),
        (DOWN, (at(0, Rumble), false)),
        (DOWN, (at(0, Forget), false)),
        (DOWN, (at(0, Forget), true)),
        (LEFT, (at(0, Forget), true)),
        (UP, (at(0, Rumble), false)),
        (RIGHT, (at(1, Test), false)),
        (LEFT, (at(0, Rumble), false)),
        (UP, (at(0, Test), false)),
        (RIGHT, (at(1, Identify), false)),
        (RIGHT, (Target::Add, false)),
        (RIGHT, (Target::Add, true)),
        (LEFT, (at(1, Identify), false)),
        (MenuEvent::JumpBack, (at(0, Test), false)),
        (MenuEvent::JumpForward, (Target::Add, false)),
        (DOWN, (grants, false)),
        (LEFT, (at(1, Forget), false)),
        (RIGHT, (grants, false)),
        (UP, (Target::Add, false)),
    ] {
        assert_eq!(on(&mut b, ev), to, "{ev:?}");
    }
}

/// The keyboards, mice and other devices are named in one line and take no focus. On Android the
/// "Not showing?" row opens the grants list, and a Mac has none.
#[test]
fn the_last_column_names_the_others_and_leads_to_the_grants() {
    let pads = [pad("DualSense", true)];
    let mut b = bed(Platform::Android, &pads);
    b.console.set_other_devices(keyboard_and_mouse());
    assert!(b
        .notes()
        .ends_with("2 other devices \u{b7} Keyboard \u{b7} Mouse"));
    let out = b.drive(&[RIGHT, DOWN, OK]);
    assert!(out[2].0.cmds.is_empty());
    assert!(matches!(out[2].0.nav, Some(Nav::Push(ref b))
        if matches!(**b, Screen::Grants(_))));
    let mut b = bed(Platform::Apple, &pads);
    let out = b.drive(&[RIGHT, DOWN]);
    assert!(
        matches!(out[1].1, Some(MenuPulse::Boundary)),
        "no row on a Mac"
    );
}

/// While this app may not use Bluetooth, an iPad has the "Not showing?" row: the words over it say what
/// a Steam Controller needs, and OK opens the Settings app. On a TV the words alone say it. With access,
/// and on a Mac, there is no row.
#[test]
fn a_refused_bluetooth_has_a_row() {
    let mut b = bed(Platform::Apple, &[]);
    b.device.screen = Some(crate::shell::DeviceScreen {
        full: (2732, 2048),
        safe: (2732, 2048),
    });
    let row = |b: &mut Bed| b.with(|_, ctx, _| missing(ctx));
    let refused = pf_l10n::client::pad_sc2_bluetooth_off();
    assert_eq!(row(&mut b), None);
    assert!(!b.notes().contains(refused));
    b.bluetooth_off = true;
    assert_eq!(row(&mut b), Some(Missing::Bluetooth));
    let out = b.drive(&[DOWN, OK]);
    assert!(b.notes().contains(refused));
    assert!(matches!(out[1].1, Some(MenuPulse::Confirm)));
    assert_eq!(out[1].0.cmds, [PadAction::AppSettings.command("")]);

    (b.device.screen, b.device.tv) = (None, true);
    let out = b.drive(&[OK]);
    assert!(matches!(out[0].1, Some(MenuPulse::Boundary)));
    assert!(out[0].0.cmds.is_empty());
    assert_eq!(b.spoken().as_deref(), Some(refused));

    b.device.tv = false; // a Mac
    assert_eq!(row(&mut b), None);
}

/// Several other devices are named by their count; one keeps its name.
#[test]
fn other_devices_fold_into_one_line() {
    let mut others = keyboard_and_mouse();
    assert_eq!(
        others_line(&others),
        "2 other devices \u{b7} Keyboard \u{b7} Mouse"
    );
    others.remove(0);
    others[0].name = "MX Master".into();
    assert_eq!(others_line(&others), "MX Master \u{b7} Mouse");
    others[0].kind = "other".into();
    assert_eq!(
        others_line(&others),
        "MX Master",
        "an unknown kind says nothing"
    );
}

/// Without a controller its column says to connect one, and focus is on the one that adds one.
#[test]
fn without_a_controller_focus_is_where_one_is_added() {
    use pf_l10n::console as c;
    let mut b = pairing(Platform::Desktop, Pairs::Here, &[]);
    let (runs, rects) = b.read();
    assert_eq!(rects.len(), 2);
    in_column(&runs, c::console_pad_none_title(), rects[0]);
    in_column(&runs, c::console_pad_none_line(), rects[0]);
    assert_eq!(b.on(), Target::Add);
    let said = b.spoken().unwrap();
    assert!(
        said.starts_with("No controller is connected, Add a controller"),
        "{said}"
    );
    b.drive(&[OK]);
    assert!(b.scans());
}

/// `text` is drawn whole, inside the column `r`.
fn in_column(runs: &[Run], text: &str, r: Rect) {
    let run = (runs.iter().find(|run| run.text == text))
        .unwrap_or_else(|| panic!("{text:?} is not drawn: {runs:?}"));
    assert!(
        run.x0 >= r.left && run.x1 <= r.right && run.y0 >= r.top && run.y1 <= r.bottom,
        "{run:?} leaves its column {r:?}"
    );
}

/// A controller in use: its number's tag, its name, and on the line under it how it is connected and
/// what it streams as.
#[test]
fn a_live_column_shows_its_number_and_link() {
    let pads = [player("DualSense", Some(1), PadLink::Bluetooth)];
    let (runs, rects) = bed(Platform::Desktop, &pads).read();
    in_column(&runs, "1", rects[0]);
    in_column(&runs, "DualSense", rects[0]);
    in_column(&runs, "Bluetooth", rects[0]);
    in_column(&runs, "Streams as DualSense", rects[0]);
    assert_eq!(view::pad_state(&pads[0], Face::Live, 2), CardState::Live);
}

/// Controllers with five, six and seven rows beside each other, one of them with more to say than its
/// line has room for: in columns of each width, under the headings of a split screen, and on a screen
/// too low for them. Drawings, names, lines and first rows each have one height, and the longest column
/// is whole.
#[test]
fn the_columns_line_up() {
    let low = pf_client_core::menu_nav::PadBattery {
        percent: 12,
        charging: false,
    };
    let pads = [
        player("Xbox", Some(1), PadLink::Usb),
        PadInfo {
            battery: Some(low),
            ..player("Pro Controller", Some(2), PadLink::Bluetooth)
        },
        PadInfo {
            audio: true,
            ..player("DualSense", Some(3), PadLink::Bluetooth)
        },
    ];
    let id = |(i, pad): (usize, PadInfo)| PadInfo {
        id: (i + 1).to_string(),
        ..pad
    };
    let pads: Vec<_> = pads.into_iter().enumerate().map(id).collect();
    for (w, h, sides) in [
        (1920.0, 604.0, false),
        (1280.0, 604.0, false),
        (1280.0, 604.0, true),
        (390.0, 604.0, true),
        (960.0, 400.0, false),
    ] {
        let mut b = pairing(Platform::Android, Pairs::Here, &pads);
        b.settings.pad_speaker = "pad".into();
        b.split = sides.then(|| on_sides(3, 2));
        b.rect = Rect::from_xywh(0.0, 104.0, w, h);
        let counts = b.with(|_, ctx, _| [0, 1, 2].map(|i| rows_for(&ctx.pads[i], ctx).len()));
        assert_eq!(counts, [5, 6, 7]);
        b.frames(120);
        let stands = b.screen.tree().stand();
        let mut seen = Vec::new();
        for (pad, column) in pads.iter().zip(b.columns()) {
            let wide = |r: &Rect| {
                let (air, less) = (r.left - column.left, column.width() - r.width());
                (air - 8.0).abs() < 1.0 && (less - 16.0).abs() < 1.0
            };
            // From the top: the drawing, the name with its line, the rows.
            let mut inside: Vec<Rect> = stands.iter().map(|s| s.2).filter(wide).collect();
            inside.sort_by(|a, b| a.top.total_cmp(&b.top));
            let (drawing, rows) = (inside[0], &inside[1..]);
            let least = (drawing.width() * 2.0 / 3.0).min(240.0) * 0.77;
            assert!(
                drawing.height() >= least - 1.0,
                "{w} {h} {}: {drawing:?}",
                pad.name
            );
            let foot = rows.last().unwrap().bottom;
            assert!(
                foot <= column.bottom - 8.0,
                "{w} {h} {}: {foot} {column:?}",
                pad.name
            );
            seen.push((
                drawing.top,
                drawing.bottom,
                rows[0].top,
                rows[1].top,
                column.bottom,
            ));
        }
        assert!(
            seen.windows(2).all(|two| two[0] == two[1]),
            "{w} {h}: {seen:?}"
        );
    }
}

/// What a search finds scrolls in its own column, and makes none of them higher.
#[test]
fn a_long_search_keeps_the_columns() {
    let one = [player("Xbox", Some(1), PadLink::Usb)];
    let mut b = pairing(Platform::Desktop, Pairs::Here, &one);
    b.screen.state_mut().adding = Some(Adding::open(BtAdapter::On, b.t));
    b.reports(|b| {
        b.adapter = BtAdapter::Searching;
        let some = (0..20).map(|i| found(&i.to_string(), &format!("Pad {i}")));
        b.found = some.collect();
    });
    b.frames(120);
    let heights = b.columns().iter().map(Rect::height).collect::<Vec<_>>();
    assert_eq!(heights, [604.0, 604.0]);
}

/// The controller that acted last glows in its number's colour; the others stay live.
#[test]
fn the_acting_column_glows_in_its_colour() {
    use view::pad_state;
    let mut two = [
        player("DualSense", Some(1), PadLink::Usb),
        player("Xbox", Some(2), PadLink::Usb),
    ];
    two[1].acting = true;
    let blue = Tag::player(2).colour;
    assert_eq!(pad_state(&two[1], Face::Live, 2), CardState::Acting(blue));
    assert_eq!(pad_state(&two[0], Face::Live, 2), CardState::Live);
    assert_eq!(
        pad_state(&two[1], Face::Live, 1),
        CardState::Live,
        "one player alone does not glow"
    );
    let (runs, rects) = bed(Platform::Desktop, &two).read();
    in_column(&runs, "2", rects[1]);
}

/// A resting controller has no number, its drawing dimmed, and says how to use it again. It
/// follows every numbered one, whatever the list order.
#[test]
fn a_resting_controller_follows_and_says_press_a_button() {
    let pads = [
        player("Steam Controller", None, PadLink::Usb),
        player("Xbox", Some(2), PadLink::Usb),
        player("DualSense", Some(1), PadLink::Usb),
    ];
    let mut b = bed(Platform::Desktop, &pads);
    assert_eq!(b.with(|_, ctx, _| in_order(ctx)), [2, 1, 0]);
    assert_eq!(face(&pads[0], false), Face::Resting);
    let state = view::pad_state(&pads[0], Face::Resting, 2);
    assert_eq!(state, CardState::Resting);
    let (runs, rects) = b.read();
    in_column(&runs, "Press a button to use it", rects[2]);
    in_column(&runs, "Steam Controller", rects[2]);
}

/// A held controller keeps its number and says how long the place waits, dimmed.
#[test]
fn a_held_controller_counts_down_its_place() {
    let pads = [
        player("DualSense", Some(1), PadLink::Usb),
        PadInfo {
            held: Some(272),
            ..player("Xbox", Some(2), PadLink::Bluetooth)
        },
    ];
    assert_eq!(face(&pads[1], false), Face::Held(272));
    let state = view::pad_state(&pads[1], Face::Held(272), 2);
    assert_eq!(state, CardState::Held);
    let (runs, rects) = bed(Platform::Desktop, &pads).read();
    in_column(&runs, "2", rects[1]);
    in_column(&runs, "Reconnecting \u{b7} place held 4:32", rects[1]);
}

/// A controller in use past the last wire pad says it is not in the game, with no tag. On
/// the console the rules leave the mark off, and it rests.
#[test]
fn a_controller_past_the_last_wire_pad_says_it_is_not_in_the_game() {
    let mut pads = [
        player("DualSense", Some(16), PadLink::Usb),
        PadInfo {
            left_out: true,
            ..player("Xbox", None, PadLink::Bluetooth)
        },
    ];
    assert_eq!(face(&pads[1], false), Face::LeftOut);
    let (runs, rects) = bed(Platform::Desktop, &pads).read();
    in_column(&runs, "Not in this game", rects[1]);
    pads[1].left_out = false;
    assert_eq!(face(&pads[1], false), Face::Resting);
    let (runs, _) = bed(Platform::Desktop, &pads).read();
    assert!(!runs.iter().any(|r| r.text == "Not in this game"));
}

/// With every controller Steam's virtual one, each column keeps its number and says Steam
/// sets the order.
#[test]
fn under_steam_every_column_says_steam_sets_the_order() {
    let steam = |name, n| PadInfo {
        steam_virtual: true,
        ..player(name, Some(n), PadLink::Unknown)
    };
    let pads = [steam("Steam Virtual Gamepad", 1), steam("Steam Pad 2", 2)];
    assert!(steam_in_front(&pads));
    assert!(!steam_in_front(&[]));
    let (runs, rects) = bed(Platform::Desktop, &pads).read();
    for (i, r) in rects.iter().take(2).enumerate() {
        let number = (i + 1).to_string();
        in_column(&runs, &number, *r);
    }
    let said = runs.iter().filter(|r| r.text == "Steam sets the order");
    assert_eq!(said.count(), 2);
}

/// A low battery is a red part of the line, before what it streams as: the type the settings force, else
/// its own.
#[test]
fn a_line_says_a_low_battery_and_what_it_streams_as() {
    let mut p = player("Pro Controller", Some(3), PadLink::Bluetooth);
    p.pref = GamepadPref::SwitchPro;
    p.battery = Some(pf_client_core::menu_nav::PadBattery {
        percent: 12,
        charging: false,
    });
    let line = pad_line(&p, Face::Live, p.pref);
    assert_eq!(
        line,
        [
            ("Bluetooth".to_string(), false),
            ("Battery low".to_string(), true),
            ("Streams as Switch Pro".to_string(), false)
        ]
    );
    let forced = pad_line(&p, Face::Live, told_by(&p, Some(GamepadPref::DualSense)));
    assert_eq!(forced[2], ("Streams as DualSense".to_string(), false));
    p.battery = p.battery.map(|b| pf_client_core::menu_nav::PadBattery {
        charging: true,
        ..b
    });
    assert!(!battery_low(&p), "a charging controller is not low");
    p.link = PadLink::Unknown;
    let quiet = pad_line(&p, Face::Live, p.pref);
    assert_eq!(quiet, [("Streams as Switch Pro".to_string(), false)]);
}

/// Where the host keeps no numbers, forwarded controllers are numbered in list order; a
/// number the host sent stays, and one not forwarded gets none.
#[test]
fn without_rules_numbers_follow_the_list() {
    let mut pads = [
        pad("A", true),
        PadInfo {
            forwarded: false,
            ..pad("Joystick", true)
        },
        pad("B", true),
    ];
    number_in_list_order(&mut pads);
    let numbers: Vec<_> = pads.iter().map(|p| p.number).collect();
    assert_eq!(numbers, [Some(1), None, Some(2)]);
    let mut slots = [
        PadInfo {
            number: Some(2),
            ..pad("Slot 2", true)
        },
        pad("New", true),
    ];
    number_in_list_order(&mut slots);
    assert_eq!(slots.map(|p| p.number), [Some(2), Some(1)]);
    let rules = [Platform::Desktop, Platform::Android, Platform::Apple];
    for p in Platform::ALL {
        assert_eq!(p.facts().player_rules, rules.contains(&p), "{p:?}");
    }
}
/// The first controller alone says nothing; the second to come into use is named with its
/// number, once. A battery that falls to the line says so once, and again only after it
/// climbed back over it.
#[test]
fn a_notice_names_the_second_controller_and_a_low_battery() {
    let mut w = Watch::default();
    let one = [player("DualSense", Some(1), PadLink::Usb)];
    assert_eq!(w.step(&[], |_| true), None);
    assert_eq!(w.step(&one, |_| true), None, "one controller alone");
    let two = [one[0].clone(), player("Xbox", Some(2), PadLink::Usb)];
    let said = w.step(&two, |_| true);
    assert_eq!(said, Some(("Xbox is Player 2".to_string(), Some(2))));
    assert_eq!(w.step(&two, |_| true), None, "once");
    let mut low = two.clone();
    low[0].battery = Some(pf_client_core::menu_nav::PadBattery {
        percent: 20,
        charging: false,
    });
    let said = w.step(&low, |_| true);
    assert_eq!(
        said,
        Some(("DualSense's battery is low".to_string(), Some(1)))
    );
    assert_eq!(w.step(&low, |_| true), None, "once per fall");
    assert_eq!(w.step(&two, |_| true), None);
    assert!(
        w.step(&low, |_| true).is_some(),
        "a second fall says it again"
    );
    let mut primed = Watch::default();
    assert_eq!(
        primed.step(&two, |_| true),
        None,
        "already in use when the console opened"
    );
}
fn found(id: &str, name: &str) -> FoundPad {
    FoundPad {
        id: id.into(),
        name: name.into(),
        pref: GamepadPref::SwitchPro,
    }
}

/// Every platform draws "Add a controller" in the last column with one line, wherever the device
/// pairs. OK on it says where, on a device that pairs in its system settings.
#[test]
fn every_platform_lays_out_its_add_column() {
    use pf_l10n::console as c;
    for platform in Platform::ALL {
        for pairs in [Pairs::Here, Pairs::Elsewhere, Pairs::Steam] {
            let (runs, rects) = pairing(platform, pairs, &[]).read();
            in_column(&runs, c::console_pad_add_title(), rects[1]);
            in_column(&runs, c::console_pad_add_line(), rects[1]);
        }
    }
}

/// Four controllers, each on a side of its own, seen from the last one's.
fn four_sides() -> (Vec<PadInfo>, Split) {
    let mut sides = Sides::new(4);
    for pad in 1..=4 {
        sides.came_into_use(pad);
    }
    let ids: Vec<_> = std::iter::once(sides.keyboard())
        .chain([2, 3, 4].map(|p| sides.open(Who::Pad(p)).unwrap()))
        .collect();
    let plays = |host: &str, who: &str| crate::screens::map::Plays {
        host: host.into(),
        profile: Some(who.into()),
        ..Default::default()
    };
    let pads = (1..=4)
        .map(|n| PadInfo {
            id: n.to_string(),
            number: Some(n as u8),
            ..pad(&format!("Pad {n}"), true)
        })
        .collect();
    let split = Split::of(&sides, ids[3], |s| {
        (s == ids[0])
            .then(|| plays("Battlestation", "Anna"))
            .or_else(|| (s == ids[1]).then(|| plays("Living Room", "Ben")))
    });
    (pads, split)
}

/// Before OK, the last column says a search can slow the other game while another side plays,
/// inside itself. A side that shows the console says nothing, nor does one side alone.
#[test]
fn the_add_column_warns_while_another_side_plays() {
    use crate::screens::map::Plays;
    let warn = pf_l10n::console::console_pad_add_slows_others();
    let mut sides = Sides::new(4);
    let left = sides.keyboard();
    let right = sides.open(Who::Pad(2)).unwrap();
    let alone = Sides::new(4);
    let drawn = |sides: &Sides, this, plays: bool| {
        let mut b = pairing(Platform::Desktop, Pairs::Here, &[]);
        let split = Split::of(sides, this, |s| (plays && s != this).then(Plays::default));
        b.split = Some(split);
        let (runs, _) = b.read();
        (runs, *b.columns().last().unwrap())
    };
    let (runs, add) = drawn(&sides, right, true);
    let first = runs.iter().find(|r| warn.starts_with(&r.text));
    in_column(&runs, &first.expect("a warning").text.clone(), add);
    for (sides, this, plays) in [(&sides, right, false), (&alone, left, true)] {
        let (runs, _) = drawn(sides, this, plays);
        assert!(
            !runs.iter().any(|r| warn.starts_with(&r.text)),
            "{this:?} {plays}"
        );
    }
}

/// OK on the column where the console does not pair says where, in the platform's words, and
/// on Android opens the system's Bluetooth settings too; where the console pairs, the column
/// opens and Back closes it before it leaves.
#[test]
fn ok_on_add_says_where_or_opens_the_search() {
    use pf_l10n::console as c;
    let said = |platform, pairs| {
        let mut b = pairing(platform, pairs, &[]);
        let out = b.drive(&[RIGHT, OK]);
        assert!(!b.scans());
        let cmds: Vec<String> = (out[1].0.cmds.iter())
            .map(|c| match c {
                ConsoleCmd::PadAction { action, .. } => action.clone(),
                other => format!("{other:?}"),
            })
            .collect();
        (out[1].0.toast.clone(), cmds)
    };
    let (settings, controllers) = (
        c::console_pad_add_where_settings(),
        c::console_pad_add_where_controllers(),
    );
    let consoles = [Platform::Ps5, Platform::Switch];
    for platform in Platform::ALL {
        let want = if consoles.contains(&platform) {
            controllers
        } else {
            settings
        };
        let opens = (platform == Platform::Android).then(|| "bluetooth_settings".to_owned());
        assert_eq!(
            said(platform, Pairs::Elsewhere),
            (Some(want.into()), opens.into_iter().collect())
        );
    }
    let steam = said(Platform::Desktop, Pairs::Steam);
    assert_eq!(steam.0.as_deref(), Some(c::console_pad_add_where_steam()));

    let mut b = pairing(Platform::Desktop, Pairs::Here, &[]);
    let out = b.drive(&[RIGHT, OK]);
    assert!(out[1].0.toast.is_none() && out[1].0.cmds.is_empty());
    assert!(b.scans(), "the column opened and searches");
    let back = b.drive(&[MenuEvent::Back]);
    assert!(
        back[0].0.nav.is_none() && !b.scans(),
        "Back closes the search first"
    );
    let back = b.drive(&[MenuEvent::Back]);
    assert!(matches!(back[0].0.nav, Some(Nav::Pop)));
}

/// The open column with nothing found, one found and several: it lists how to pair each family, and
/// each controller it found is a row at its foot with its name, over the number it will take.
#[test]
fn the_add_column_lists_what_the_search_finds() {
    use pf_l10n::console as c;
    let pads = [player("DualSense", Some(1), PadLink::Usb)];
    for names in [
        &[][..],
        &["Pro Controller"],
        &["Pro Controller", "Xbox Wireless", "8BitDo"],
    ] {
        let mut b = pairing(Platform::Desktop, Pairs::Here, &pads);
        b.reports(|b| {
            b.adapter = BtAdapter::Searching;
            b.found = (names.iter().enumerate())
                .map(|(i, n)| found(&format!("{i:016x}"), n))
                .collect();
        });
        b.drive(&[RIGHT, OK]);
        let (runs, rects) = b.read();
        assert_eq!(rects.len(), 2, "what it finds is no column");
        for name in names {
            in_column(&runs, name, rects[1]);
        }
        let shows = |text: &str| runs.iter().any(|r| r.text == text);
        assert_eq!(shows(c::console_pad_add_found_line()), !names.is_empty());
        assert_eq!(shows(&c::console_pad_add_next(2)), !names.is_empty());
        in_column(&runs, c::console_pad_add_searching(), rects[1]);
        in_column(&runs, c::console_pad_add_searching_line(), rects[1]);
        for line in add::howto() {
            in_column(&runs, &line, rects[1]);
        }
    }
}

/// The first controller that the search finds has focus where the search had it. One that comes while
/// focus is elsewhere takes nothing, and the last one gone hands focus back.
#[test]
fn a_found_controller_takes_focus_from_the_search() {
    let pads = [player("DualSense", Some(1), PadLink::Usb)];
    let mut b = pairing(Platform::Desktop, Pairs::Here, &pads);
    let finds = |b: &mut Bed, ids: &[&str]| {
        let all = ids.iter().map(|id| found(id, "Pro Controller")).collect();
        b.reports(|b| b.found = all);
        b.frames(1);
    };
    b.adapter(BtAdapter::Searching);
    b.drive(&[RIGHT, OK]);
    finds(&mut b, &["aa"]);
    assert_eq!(b.focus().as_deref(), Some("aa"));
    finds(&mut b, &["aa", "bb"]);
    assert_eq!(
        b.focus().as_deref(),
        Some("aa"),
        "a second one leaves it there"
    );
    b.drive(&[UP]);
    assert_eq!(b.on(), Target::Add);
    finds(&mut b, &["aa", "bb", "cc"]);
    assert_eq!(b.on(), Target::Add, "nor does a third");
    b.drive(&[DOWN]);
    finds(&mut b, &[]);
    assert_eq!(b.on(), Target::Add);
    b.drive(&[LEFT]);
    let on = b.focus();
    finds(&mut b, &["dd"]);
    assert_eq!(b.focus(), on);
}

/// OK on a found controller asks the session to pair it by its token, shows how far the pair
/// got, takes no second pair while one runs and lets a failed one be asked again. The number it
/// will take stands under it.
#[test]
fn pairing_a_found_controller_follows_its_steps() {
    use pf_l10n::console as c;
    let pads = [player("DualSense", Some(1), PadLink::Usb)];
    let mut b = pairing(Platform::Desktop, Pairs::Here, &pads);
    b.reports(|b| {
        b.adapter = BtAdapter::Searching;
        b.found = vec![found("00000000000000aa", "Pro Controller")];
    });
    b.drive(&[RIGHT, OK]);
    assert_eq!(b.on(), Target::Found(0));
    assert_eq!(b.notes(), c::console_pad_add_next(2));
    let ask = b.drive(&[OK]);
    assert_eq!(
        ask[0].0.cmds,
        vec![PadAction::Pair.command("00000000000000aa")]
    );
    let mut then = |step| {
        b.reports(|b| b.pair = Some(("00000000000000aa".into(), step)));
        // It waits with a spinner, so the page does not rest.
        b.frames(60);
        crate::textprobe::begin();
        b.frames(1);
        let runs = crate::textprobe::end();
        let row = b.place("00000000000000aa");
        (runs, row, b.drive(&[OK]).remove(0).0.cmds)
    };
    for (step, said) in [
        (BtStep::Pairing, c::console_pad_add_pairing()),
        (BtStep::Connecting, c::console_pad_add_connecting()),
        (BtStep::Done, c::console_pad_add_paired()),
    ] {
        let (runs, row, cmds) = then(step);
        in_column(&runs, said, row);
        let busy = matches!(step, BtStep::Pairing | BtStep::Connecting);
        assert_eq!(cmds.is_empty(), busy, "{step:?}");
    }
    let (runs, row, cmds) = then(BtStep::Failed);
    in_column(&runs, c::console_pad_add_found_line(), row);
    assert_eq!(cmds.len(), 1, "a failed pair can be asked again");
}

/// Each state the adapter can be in says so in the column, and OK does what that offers:
/// switch it on, search again after the search ran out, nothing otherwise.
#[test]
fn the_add_column_says_what_the_adapter_is_doing() {
    use pf_l10n::console as c;
    let cases = [
        (
            BtAdapter::Off,
            c::console_pad_add_off(),
            c::console_pad_add_off_line(),
        ),
        (
            BtAdapter::NoAdapter,
            c::console_pad_add_no_adapter(),
            c::console_pad_add_no_adapter_line(),
        ),
        (
            BtAdapter::Blocked,
            c::console_pad_add_blocked(),
            c::console_pad_add_blocked_line(),
        ),
    ];
    for (adapter, title, line) in cases {
        let mut b = pairing(Platform::Desktop, Pairs::Here, &[]);
        b.adapter(adapter);
        b.drive(&[RIGHT, OK]);
        let (runs, rects) = b.read();
        in_column(&runs, title, rects[1]);
        in_column(&runs, line, rects[1]);
        let cmds = b.drive(&[OK]).remove(0).0.cmds;
        match adapter {
            BtAdapter::Off => assert_eq!(cmds, vec![PadAction::PowerOn.command("")]),
            _ => assert!(cmds.is_empty(), "{adapter:?}"),
        }
    }
    // A search that ran and stopped: the column says so, and OK stops it and starts over.
    let mut b = pairing(Platform::Desktop, Pairs::Here, &[]);
    b.adapter(BtAdapter::Searching);
    b.drive(&[RIGHT, OK]);
    b.adapter(BtAdapter::On);
    let (runs, rects) = b.read();
    in_column(&runs, c::console_pad_add_ended(), rects[1]);
    in_column(&runs, c::console_pad_add_ended_line(), rects[1]);
    assert!(!b.scans(), "an ended search is not renewed");
    let out = b.drive(&[OK]);
    assert_eq!(out[0].0.cmds, vec![PadAction::ScanStop.command("")]);
    assert!(b.scans());
    b.adapter(BtAdapter::Blocked);
    assert_eq!(b.notes(), c::console_pad_add_blocked_detail());
}

/// The adapter that starts to search after the column opened, and stops, has run out its search. One
/// that never reports a search has after a wait.
#[test]
fn a_search_that_starts_after_the_column_opened_ends_too() {
    let mut b = pairing(Platform::Desktop, Pairs::Here, &[]);
    b.drive(&[RIGHT, OK]);
    for adapter in [BtAdapter::Searching, BtAdapter::On] {
        assert!(b.scans(), "before {adapter:?}");
        b.adapter(adapter);
        b.frames(1);
    }
    assert!(!b.scans(), "it ran out");
    b.drive(&[OK]);
    b.t += 4.9;
    assert!(b.scans(), "still waiting");
    b.t += 0.2;
    assert!(!b.scans(), "never reported");
}

/// The tab is left and come back to: the column is closed, and its search with it.
#[test]
fn the_add_column_closes_with_its_tab() {
    let mut b = pairing(Platform::Desktop, Pairs::Here, &[]);
    b.drive(&[RIGHT, OK]);
    assert!(b.scans());
    b.screen.state_mut().close_add();
    assert!(!b.scans());
}

/// The search and pair commands are pad actions, so they cross every bridge in the shape
/// the vectors already pin; each id is its own, and a pair names its controller by `pad`.
#[test]
fn the_search_commands_keep_the_pad_action_shape() {
    let all = [
        PadAction::Rumble,
        PadAction::Identify,
        PadAction::Forget,
        PadAction::TurnOff,
        PadAction::Scan,
        PadAction::ScanStop,
        PadAction::Pair,
        PadAction::PowerOn,
        PadAction::Sc2Bluetooth,
        PadAction::Sc2Usb,
        PadAction::DsUsb,
        PadAction::DsHaptics,
    ];
    let mut ids: Vec<&str> = all.iter().map(|a| a.id()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), all.len(), "one id each");
    let cmd = PadAction::Pair.command("00000000000000aa");
    let json = serde_json::to_string(&cmd).unwrap();
    assert_eq!(
        json,
        r#"{"PadAction":{"action":"pair","pad_key":"","pad":"00000000000000aa","to":null}}"#
    );
    assert_eq!(serde_json::from_str::<ConsoleCmd>(&json).unwrap(), cmd);
}
/// The first `pads` controllers on `n` sides, all but the first `n` with the first one, seen from
/// the second one's.
fn on_sides(pads: u32, n: u32) -> Split {
    let mut sides = Sides::new(4);
    (1..=pads).for_each(|p| sides.came_into_use(p));
    (2..=n).for_each(|p| _ = sides.open(Who::Pad(p)));
    Split::of(&sides, sides.side_of(2).unwrap(), |_| None)
}

/// A controller that goes to another side stands under another heading, and focus goes along with
/// its row. So it does as the split opens and closes.
#[test]
fn focus_goes_along_with_a_controller_to_another_side() {
    let ((pads, _), four, two) = (four_sides(), on_sides(4, 4), on_sides(4, 2));
    for id in ["1", "2", "3", "4"] {
        let mut b = bed(Platform::Desktop, &pads);
        let test = row_id(id, Row::Test);
        b.drive(&[DOWN]);
        while b.focus().as_ref() != Some(&test) {
            b.drive(&[RIGHT]);
        }
        for split in [Some(&four), Some(&two), None, Some(&two), Some(&four)] {
            b.split = split.cloned();
            b.frames(1);
            assert_eq!(b.focus().as_ref(), Some(&test), "{split:?}");
            let said = b.spoken().unwrap();
            assert!(said.contains(&format!("Pad {id}")), "{said}");
        }
    }
}

/// A wheel leaves focus on the row that it had, wherever the pointer is.
#[test]
fn a_wheel_moves_nothing() {
    let pads: Vec<PadInfo> = (0..6).map(|i| pad(&format!("Pad {i}"), true)).collect();
    let mut b = bed(Platform::Desktop, &pads);
    b.settle();
    let (first, on) = (b.columns()[0], b.focus());
    for y in [first.center_y(), first.bottom - 30.0] {
        let at = skia_safe::Point::new(first.center_x(), y);
        for up in [false, true, false] {
            b.point(at, PointerKind::Scroll { up });
            b.settle();
            assert_eq!((b.columns()[0], b.focus()), (first, on.clone()), "{y} {up}");
        }
    }
}

/// A finger drags the row along with it, and a drag up or down leaves it alone.
#[test]
fn a_finger_drags_the_row() {
    let pads: Vec<PadInfo> = (0..6).map(|i| pad(&format!("Pad {i}"), true)).collect();
    let mut b = bed(Platform::Desktop, &pads);
    b.settle();
    let (first, on) = (b.columns()[0], b.focus());
    let drag = |b: &mut Bed, horizontal, dx: f64, dy: f64| {
        let at = skia_safe::Point::new(600.0, 200.0);
        assert!(b.point(at, PointerKind::PanStart { horizontal }));
        b.point(at, PointerKind::Pan { dx, dy });
        b.frames(1);
        let left = b.columns()[0].left;
        b.point(at, PointerKind::Fling { vx: 0.0, vy: 0.0 });
        b.settle();
        left
    };
    assert_eq!(drag(&mut b, false, 0.0, -90.0), first.left);
    assert_eq!(drag(&mut b, true, -90.0, 0.0), first.left - 90.0);
    assert_eq!(b.focus(), on, "focus stays where it was");
}

/// [`Testbed::walk`] without the wait for the page to rest, as a search never does. `jolt` is the most a
/// side changes its speed by: 0.5 there, and 1.25 as a controller goes out of a row that moves. Each
/// column stands on whole pixels, so one can be a pixel off as the others close up.
fn walk(make: impl Fn() -> Bed, ms: usize, jolt: f32, acts: &[fn(&mut Bed)]) {
    use crate::motionprobe::{Rules, DT};
    for (k, reduced, jolt) in [(1.35, false, jolt), (1.0, true, f32::MAX)] {
        let mut bed = make();
        (bed.k, bed.dt) = (k, DT);
        bed.ui = Frame::new(bed.ui.ink, reduced, false, 0.0);
        // Nothing looks at the pixels.
        bed.surface = skia_safe::surfaces::null((1280, 800)).unwrap();
        let mut rules = Rules::new(k, reduced, jolt);
        crate::textprobe::set_bare(true);
        for act in std::iter::once::<fn(&mut Bed)>(|_| ()).chain(acts.iter().copied()) {
            rules.acted();
            act(&mut bed);
            (0..ms).for_each(|_| bed.frame_by(&mut rules));
        }
        crate::textprobe::set_bare(false);
    }
}

/// Focus goes along the columns and back, controllers and a side come and go under it, and the last
/// column opens and finds one, each while the step before still moves.
#[test]
fn it_moves_by_the_rules() {
    let make = || {
        let mut b = Testbed::new(Hosted::of(PlayersScreen::default()), &[]);
        b.device.pairs = Pairs::Here;
        b.pads = four_sides().0[..2].to_vec();
        b.jumps = true;
        b
    };
    // A person comes with a controller, and a side opens for that one. No other side changes its
    // name with it.
    fn seated(b: &mut Bed, n: u32) {
        b.pads = four_sides().0[..n as usize].to_vec();
        b.split = Some(on_sides(n, n));
    }
    let split = || {
        let mut b = make();
        seated(&mut b, 3);
        b
    };
    let right: fn(&mut Bed) = |b| _ = b.go(MenuDir::Right);
    let left: fn(&mut Bed) = |b| _ = b.go(MenuDir::Left);
    let down: fn(&mut Bed) = |b| _ = b.go(MenuDir::Down);
    // As OK does, but the plate does not dip.
    let searches: fn(&mut Bed) = |b| {
        let adding = Adding::open(BtAdapter::On, b.t);
        b.screen.state_mut().adding = Some(adding);
    };
    let comes: fn(&mut Bed) = |b| b.pads = four_sides().0;
    let goes: fn(&mut Bed) = |b| drop(b.pads.remove(0));
    let opens: fn(&mut Bed) = |b| seated(b, 4);
    let closes: fn(&mut Bed) = |b| seated(b, 3);
    let finds: fn(&mut Bed) = |b| {
        b.reports(|b| {
            b.adapter = BtAdapter::Searching;
            b.found = vec![found("aa", "Pro Controller")];
        });
    };
    // One with more rows moves the names and the rows of the others.
    let longer: fn(&mut Bed) = |b| {
        let link = PadLink::Bluetooth;
        b.pads.push(player("Pro Controller", Some(3), link));
    };
    let shorter: fn(&mut Bed) = |b| drop(b.pads.pop());
    for ms in [50, 100, 200, 300] {
        walk(make, ms, 1.25, &[longer, down, shorter, longer]);
        walk(
            make,
            ms,
            1.25,
            &[right, comes, down, right, goes, left, left],
        );
        walk(
            make,
            ms,
            0.5,
            &[right, right, searches, finds, left, right, right],
        );
        let sides = [right, opens, right, right, closes, left, goes, left];
        walk(split, ms, 1.25, &sides);
    }
}
