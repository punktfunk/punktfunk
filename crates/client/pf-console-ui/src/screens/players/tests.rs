use super::*;
use crate::model::{BluetoothView, BtStep};
use crate::pointer::PointerKind;
use crate::screens::map::Split;
use crate::screens::{Nav, ScreenView};
use crate::testbed::Testbed;
use crate::textprobe::Run;
use crate::theme::CardState;
use crate::widgets::Tag;
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use pf_client_core::sides::{Sides, Who};
use skia_safe::Rect;

pub(super) type Bed = Testbed<Hosted<PlayersScreen>>;

const OK: MenuEvent = MenuEvent::Confirm;
pub(super) const RIGHT: MenuEvent = MenuEvent::Move(MenuDir::Right);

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
pub(super) fn bed(platform: Platform, pads: &[PadInfo]) -> Bed {
    let mut bed = Testbed::new(Hosted::of(PlayersScreen::default()), &[]);
    bed.device.platform = platform;
    bed.pads = pads.to_vec();
    bed.rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
    bed.frames(1);
    bed
}

/// The page of a device that pairs as `pairs` says.
fn pairing(platform: Platform, pairs: Pairs, pads: &[PadInfo]) -> Bed {
    let mut bed = bed(platform, pads);
    bed.device.pairs = pairs;
    bed
}

impl Bed {
    /// What each of `evs` had the page ask for, and its pulse.
    pub(super) fn drive(&mut self, evs: &[MenuEvent]) -> Vec<(Outbox, Option<MenuPulse>)> {
        self.frames(1);
        let mut did = |ev: &MenuEvent| {
            let pulse = self.pad(*ev);
            (std::mem::take(&mut self.fx), pulse)
        };
        evs.iter().map(&mut did).collect()
    }

    /// Where the cards stand, in row order.
    pub(super) fn cards(&mut self) -> Vec<Rect> {
        let tree = self.screen.tree();
        (0..).map_while(|i| tree.target_rect(i)).collect()
    }

    /// The text a frame draws, once the row rests, and where the cards stand then.
    pub(super) fn read(&mut self) -> (Vec<Run>, Vec<Rect>) {
        self.settle();
        crate::textprobe::begin();
        self.frames(1);
        (crate::textprobe::end(), self.cards())
    }

    /// The line under the row.
    fn under(&mut self) -> Option<String> {
        let props = self.with(|s, ctx, _| (s.focused(ctx), s.facts(s.focused(ctx), ctx)));
        props.1.map(Into::into)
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

/// Focus moves at once; the row glides after it rather than jumping, and lands.
#[test]
fn the_row_glides_to_keep_the_focused_card_in_view() {
    let pads: Vec<PadInfo> = (0..6).map(|i| pad(&format!("Pad {i}"), true)).collect();
    let mut b = bed(Platform::Apple, &pads);
    let first = b.cards()[0].left;
    let offset = |b: &mut Bed| first - b.cards()[0].left;
    b.drive(&[RIGHT; 5]);
    assert_eq!(offset(&mut b), 0.0, "not before a frame");
    b.frames(2);
    let early = offset(&mut b);
    assert!(early > 0.0, "two frames in it has moved: {early}");
    assert!(b.screen.moves());
    b.settle();
    let landed = offset(&mut b);
    assert!(landed > early, "and keeps going: {early} → {landed}");
    let last = b.cards()[6];
    assert_eq!(last.right, 1240.0, "with the row's end on the margin");
    b.drive(&[MenuEvent::Move(MenuDir::Left); 4]);
    b.settle();
    let on = b.cards()[1];
    assert_eq!(on.left, 344.0 + 40.0 - 20.0, "back at its start");
}

/// OK going down on a remote dips the plate under the focused card before the release
/// opens it, as on every other screen.
#[test]
fn ok_down_dips_the_focused_card() {
    let mut b = bed(Platform::Apple, &[pad("DualSense", true)]);
    b.settle();
    let plate = |b: &mut Bed| {
        b.screen
            .tree()
            .plate_rect()
            .expect("a plate under the card")
    };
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

fn opens(fx: &Outbox, menu: bool) -> bool {
    matches!(fx.nav, Some(Nav::Push(ref b))
        if matches!(**b, Screen::PadMenu(_)) == menu)
}

/// Two pads of one model share a key, and each is a card of its own: Right reaches the
/// second, and OK opens the second's menu where the first has none.
#[test]
fn two_pads_of_one_key_are_two_cards() {
    let speaker = PadInfo {
        audio: true,
        ..pad("DualSense", false)
    };
    let pads = [pad("DualSense", false), speaker];
    assert_eq!(pads[0].key, pads[1].key);
    let ids = [Target::Pad(0), Target::Pad(1)].map(|t| id_of(t, &pads, &[]));
    assert_ne!(ids[0], ids[1], "two ids");
    let mut b = bed(Platform::Web, &pads);
    b.settings.pad_speaker = "pad".into();
    let first = b.drive(&[OK]);
    assert!(
        matches!(first[0].1, Some(MenuPulse::Boundary)),
        "the first has no menu here"
    );
    b.drive(&[RIGHT]);
    let on = b.with(|s, ctx, _| s.focused(ctx));
    assert_eq!(on, Target::Pad(1), "Right reaches the second");
    let second = b.drive(&[OK]);
    assert!(opens(&second[0].0, true), "its speaker's menu");
}

/// OK, or a hold, on a pad the host can test or pulse opens its menu; Right reaches the
/// next pad. The browser has neither, so OK thuds there.
#[test]
fn ok_or_a_hold_on_a_pad_opens_its_menu() {
    let pads = [pad("DualSense", true), pad("Edge", true)];
    let out = bed(Platform::Apple, &pads).drive(&[OK, RIGHT, MenuEvent::Secondary]);
    assert!(opens(&out[0].0, true));
    assert!(opens(&out[2].0, true), "right reaches the next card");
    let out = bed(Platform::Android, &[pad("Adapter", false)]).drive(&[OK]);
    assert!(
        opens(&out[0].0, true),
        "Android tests a pad it cannot pulse"
    );
    let out = bed(Platform::Web, &[pad("DualSense", true)]).drive(&[OK]);
    assert!(out[0].0.nav.is_none() && out[0].0.cmds.is_empty());
    assert!(matches!(out[0].1, Some(MenuPulse::Boundary)));
}

/// Y offers Options on a card with a menu, and nothing where OK thuds.
#[test]
fn y_offers_options_where_a_card_has_a_menu() {
    let hints = |platform| {
        let mut b = bed(platform, &[pad("DualSense", true)]);
        let all = b.with(|s, ctx, _| s.hints(ctx));
        all.into_iter()
            .map(|h| (h.key, h.label))
            .collect::<Vec<_>>()
    };
    let options = pf_l10n::console::console_hint_options().to_string();
    assert_eq!(hints(Platform::Apple), [(HintKey::Secondary, options)]);
    assert!(hints(Platform::Web).is_empty());
}

/// A pad this client plays audio on opens its menu on a desktop too, for the volume.
#[test]
fn a_pad_with_audio_opens_its_menu_on_a_desktop() {
    let mut dualsense = pad("DualSense", false);
    dualsense.audio = true;
    let out = bed(Platform::Desktop, &[dualsense]).drive(&[OK]);
    assert!(opens(&out[0].0, true));
    assert!(matches!(out[0].1, Some(MenuPulse::Confirm)));
}

/// Right past the last pad lands on "Add a controller", then on the one card for every
/// other device, which OK leaves alone; on Android the "Not showing?" card follows and opens
/// the grants list. On a Mac, the others' card ends the row.
#[test]
fn right_from_the_cards_reaches_the_others_then_the_grants_card() {
    let pads = [pad("DualSense", true)];
    let mut b = bed(Platform::Android, &pads);
    b.console.set_other_devices(keyboard_and_mouse());
    let up = MenuEvent::Move(MenuDir::Up);
    let out = b.drive(&[up, RIGHT, RIGHT, OK, RIGHT, OK]);
    assert!(matches!(out[0].1, Some(MenuPulse::Boundary)));
    assert!(matches!(out[1].1, Some(MenuPulse::Move)), "onto Add");
    assert!(matches!(out[3].1, Some(MenuPulse::Boundary)), "others thud");
    assert!(out[5].0.cmds.is_empty());
    assert!(matches!(out[5].0.nav, Some(Nav::Push(ref b))
        if matches!(**b, Screen::Grants(_))));
    let mut b = bed(Platform::Apple, &pads);
    b.console.set_other_devices(keyboard_and_mouse());
    let out = b.drive(&[RIGHT, RIGHT, RIGHT]);
    assert!(matches!(out[1].1, Some(MenuPulse::Move)), "onto the others");
    assert!(
        matches!(out[2].1, Some(MenuPulse::Boundary)),
        "no card on a Mac"
    );
}

/// While this app may not use Bluetooth, an iPad's row ends in "Not showing?": its foot says what
/// a Steam Controller needs, and OK opens the Settings app. A TV's card only says it. With access,
/// and on a Mac, there is no card.
#[test]
fn a_refused_bluetooth_ends_the_row_in_a_card() {
    let mut b = bed(Platform::Apple, &[]);
    b.device.screen = Some(crate::shell::DeviceScreen {
        full: (2732, 2048),
        safe: (2732, 2048),
    });
    let card = Target::Missing(Missing::Bluetooth);
    let row = |b: &mut Testbed<_>| b.with(|_, ctx, _| targets(ctx, &[], &[]));
    assert_eq!(row(&mut b), [Target::NoPads, Target::Add]);
    b.bluetooth_off = true;
    assert_eq!(row(&mut b), [Target::NoPads, Target::Add, card]);
    let out = b.drive(&[RIGHT, RIGHT, OK]);
    assert_eq!(b.under().unwrap(), pf_l10n::client::pad_sc2_bluetooth_off());
    assert!(matches!(out[2].1, Some(MenuPulse::Confirm)));
    assert_eq!(out[2].0.cmds, [PadAction::AppSettings.command("")]);

    (b.device.screen, b.device.tv) = (None, true);
    let out = b.drive(&[OK]);
    assert!(matches!(out[0].1, Some(MenuPulse::Boundary)));
    assert!(out[0].0.cmds.is_empty());

    b.device.tv = false; // a Mac
    assert_eq!(row(&mut b), [Target::NoPads, Target::Add]);
}

/// Several other devices fold into one card named by count; one keeps its name.
#[test]
fn other_devices_fold_into_one_card() {
    let mut b = bed(Platform::Desktop, &[]);
    let mut others = keyboard_and_mouse();
    b.console.set_other_devices(others.clone());
    let all = b.with(|_, ctx, _| targets(ctx, &others, &[]));
    assert_eq!(all, [Target::NoPads, Target::Add, Target::Others]);
    assert_eq!(b.spoken().as_deref(), Some("No controller is connected"));
    assert!(
        b.under().is_some(),
        "the no-pads card explains itself under the row"
    );
    assert_eq!(
        others_lines(&others),
        (
            "2 other devices".to_string(),
            "Keyboard \u{b7} Mouse".to_string()
        )
    );
    b.drive(&[RIGHT, RIGHT]);
    assert_eq!(b.spoken().as_deref(), Some("2 other devices"));
    others.pop();
    assert_eq!(
        others_lines(&others),
        ("Keyboard".to_string(), "Keyboard".to_string())
    );
    others[0].kind = "other".into();
    assert_eq!(others_lines(&others).1, "", "an unknown kind says nothing");
}

#[test]
fn with_no_pads_an_inert_card_stands_in() {
    let out = bed(Platform::Android, &[]).drive(&[OK]);
    assert!(out[0].0.cmds.is_empty(), "the empty card does nothing");
    assert!(matches!(out[0].1, Some(MenuPulse::Boundary)));
}

/// `text` is drawn whole, inside the card `r`.
fn on_card(runs: &[Run], text: &str, r: Rect) {
    let run = (runs.iter().find(|run| run.text == text))
        .unwrap_or_else(|| panic!("{text:?} is not drawn: {runs:?}"));
    assert!(
        run.x0 >= r.left && run.x1 <= r.right && run.y0 >= r.top && run.y1 <= r.bottom,
        "{run:?} leaves its card {r:?}"
    );
}

/// A live card: its number's tag, its name, and its link on the line under it. The host is
/// told its own type, so the line does not say what it streams as.
#[test]
fn a_live_card_shows_its_number_and_link() {
    let pads = [player("DualSense", Some(1), PadLink::Bluetooth)];
    let (runs, rects) = bed(Platform::Desktop, &pads).read();
    on_card(&runs, "1", rects[0]);
    on_card(&runs, "DualSense", rects[0]);
    on_card(&runs, "Bluetooth", rects[0]);
    assert!(!runs.iter().any(|r| r.text.starts_with("Streams as")));
    assert_eq!(view::card_state(&pads[0], Face::Live, 2), CardState::Live);
}

/// The card that acted last glows in its number's colour; the others stay live.
#[test]
fn the_acting_card_glows_in_its_colour() {
    use view::card_state;
    let mut two = [
        player("DualSense", Some(1), PadLink::Usb),
        player("Xbox", Some(2), PadLink::Usb),
    ];
    two[1].acting = true;
    let blue = Tag::player(2).colour;
    assert_eq!(card_state(&two[1], Face::Live, 2), CardState::Acting(blue));
    assert_eq!(card_state(&two[0], Face::Live, 2), CardState::Live);
    assert_eq!(
        card_state(&two[1], Face::Live, 1),
        CardState::Live,
        "one player alone does not glow"
    );
    let (runs, rects) = bed(Platform::Desktop, &two).read();
    on_card(&runs, "2", rects[1]);
}

/// A resting card has no number, its drawing dimmed, and says how to use it again. It
/// follows every numbered card, whatever the list order.
#[test]
fn a_resting_card_follows_and_says_press_a_button() {
    let pads = [
        player("Steam Controller", None, PadLink::Usb),
        player("Xbox", Some(2), PadLink::Usb),
        player("DualSense", Some(1), PadLink::Usb),
    ];
    let mut b = bed(Platform::Desktop, &pads);
    let order = b.with(|_, ctx, _| targets(ctx, &[], &[]));
    assert_eq!(
        order,
        [Target::Pad(2), Target::Pad(1), Target::Pad(0), Target::Add]
    );
    assert_eq!(face(&pads[0], false), Face::Resting);
    let state = view::card_state(&pads[0], Face::Resting, 2);
    assert_eq!(state, CardState::Resting);
    let (runs, rects) = b.read();
    on_card(&runs, "Press a button to use it", rects[2]);
    on_card(&runs, "Steam Controller", rects[2]);
}

/// A held card keeps its number and says how long the place waits, dimmed.
#[test]
fn a_held_card_counts_down_its_place() {
    let pads = [
        player("DualSense", Some(1), PadLink::Usb),
        PadInfo {
            held: Some(272),
            ..player("Xbox", Some(2), PadLink::Bluetooth)
        },
    ];
    assert_eq!(face(&pads[1], false), Face::Held(272));
    let state = view::card_state(&pads[1], Face::Held(272), 2);
    assert_eq!(state, CardState::Held);
    let (runs, rects) = bed(Platform::Desktop, &pads).read();
    on_card(&runs, "2", rects[1]);
    on_card(&runs, "Reconnecting \u{b7} place held 4:32", rects[1]);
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
    on_card(&runs, "Not in this game", rects[1]);
    pads[1].left_out = false;
    assert_eq!(face(&pads[1], false), Face::Resting);
    let (runs, _) = bed(Platform::Desktop, &pads).read();
    assert!(!runs.iter().any(|r| r.text == "Not in this game"));
}

/// With every controller Steam's virtual one, each card keeps its number and says Steam
/// sets the order.
#[test]
fn under_steam_every_card_says_steam_sets_the_order() {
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
        on_card(&runs, &number, *r);
    }
    let said = runs.iter().filter(|r| r.text == "Steam sets the order");
    assert_eq!(said.count(), 2);
}

/// A low battery is a red part of the line; a type the settings force is said there too.
#[test]
fn a_card_line_says_a_low_battery_and_a_forced_type() {
    let mut p = player("Pro Controller", Some(3), PadLink::Bluetooth);
    p.pref = GamepadPref::SwitchPro;
    p.battery = Some(pf_client_core::menu_nav::PadBattery {
        percent: 12,
        charging: false,
    });
    let line = card_line(&p, Face::Live, p.pref);
    assert_eq!(
        line,
        [
            ("Bluetooth".to_string(), false),
            ("Battery low".to_string(), true)
        ]
    );
    let forced = card_line(&p, Face::Live, told_by(&p, Some(GamepadPref::DualSense)));
    assert_eq!(forced[1], ("Streams as DualSense".to_string(), false));
    p.battery = p.battery.map(|b| pf_client_core::menu_nav::PadBattery {
        charging: true,
        ..b
    });
    assert!(!battery_low(&p), "a charging controller is not low");
    p.link = PadLink::Unknown;
    let quiet = card_line(&p, Face::Live, p.pref);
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

/// Every platform draws the Add card at the row's end with one line, wherever the device
/// pairs. Pressing the card says where, on a device that pairs in its system settings.
#[test]
fn every_platform_lays_out_its_add_card() {
    use pf_l10n::console as c;
    for platform in Platform::ALL {
        for pairs in [Pairs::Here, Pairs::Elsewhere, Pairs::Steam] {
            let (runs, rects) = pairing(platform, pairs, &[]).read();
            on_card(&runs, c::console_pad_add_title(), rects[1]);
            on_card(&runs, c::console_pad_add_line(), rects[1]);
        }
    }
}

/// Four controllers, each on a side of its own, seen from the last one's.
pub(super) fn four_sides() -> (Vec<PadInfo>, Split) {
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

/// In a short side the cards give way to the line under the row, and every board on one
/// device keeps one height: the line the device's "Not showing?" card would show is room
/// the row keeps whether that card stands, and whatever is focused.
#[test]
fn a_short_board_keeps_one_row_height() {
    let height = |platform, pads: &[PadInfo], right: usize| {
        let mut b = bed(platform, pads);
        b.rect = Rect::from_xywh(0.0, 88.0, 711.0, 270.0);
        b.drive(&vec![RIGHT; right]);
        b.frames(1);
        b.place("add").height()
    };
    let two = [pad("DualSense", true), pad("Edge", true)];
    let first = height(Platform::Desktop, &two, 0);
    assert!(first < 300.0, "the card gives way: {first}");
    assert_eq!(height(Platform::Desktop, &two, 2), first, "focus on Add");
    assert_eq!(
        height(Platform::Android, &two, 3),
        first,
        "the grants card focused"
    );
    assert_eq!(height(Platform::Desktop, &[], 0), first, "no controller");
}

/// Before OK, the Add card says a search can slow the other game while another side plays,
/// inside the card. A side that shows the console says nothing, nor does one side alone.
#[test]
fn the_add_card_warns_while_another_side_plays() {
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
        (runs, b.place("add"))
    };
    let (runs, add) = drawn(&sides, right, true);
    on_card(&runs, warn, add);
    for (sides, this, plays) in [(&sides, right, false), (&alone, left, true)] {
        let (runs, _) = drawn(sides, this, plays);
        assert!(!runs.iter().any(|r| r.text == warn), "{this:?} {plays}");
    }
}

/// OK on the card where the console does not pair says where, in the platform's words, and
/// on Android opens the system's Bluetooth settings too; where the console pairs, the card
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
    assert!(b.scans(), "the card opened and searches");
    let back = b.drive(&[MenuEvent::Back]);
    assert!(
        back[0].0.nav.is_none() && !b.scans(),
        "Back closes the card first"
    );
    let back = b.drive(&[MenuEvent::Back]);
    assert!(matches!(back[0].0.nav, Some(Nav::Pop)));
}

/// The open card with nothing found, one found and several: the searching card lists how to
/// pair each family, and each found controller is a card of its own with its name.
#[test]
fn the_add_card_lists_what_the_search_finds() {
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
        assert_eq!(rects.len(), 1 + names.len() + 1, "pads, found, Add");
        for (i, name) in names.iter().enumerate() {
            on_card(&runs, name, rects[1 + i]);
            on_card(&runs, c::console_pad_add_found_line(), rects[1]);
        }
        let add = rects[1 + names.len()];
        on_card(&runs, c::console_pad_add_searching(), add);
        on_card(&runs, c::console_pad_add_searching_line(), add);
        for line in add::howto() {
            assert!(runs
                .iter()
                .any(|r| line.starts_with(&r.text) || r.text == line));
        }
    }
}

/// OK on a found controller asks the session to pair it by its token, shows how far the pair
/// got, takes no second pair while one runs and lets a failed one be asked again. The
/// foot says the number it will take.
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
    // Left of Add is the found card.
    let out = b.drive(&[MenuEvent::Move(MenuDir::Left)]);
    assert!(matches!(out[0].1, Some(MenuPulse::Move)));
    assert_eq!(
        b.under().as_deref(),
        Some(c::console_pad_add_next(2).as_str())
    );
    let ask = b.drive(&[OK]);
    assert_eq!(
        ask[0].0.cmds,
        vec![PadAction::Pair.command("00000000000000aa")]
    );
    let mut then = |step| {
        b.reports(|b| b.pair = Some(("00000000000000aa".into(), step)));
        let (runs, rects) = b.read();
        (runs, rects[1], b.drive(&[OK]).remove(0).0.cmds)
    };
    for (step, said) in [
        (BtStep::Pairing, c::console_pad_add_pairing()),
        (BtStep::Connecting, c::console_pad_add_connecting()),
        (BtStep::Done, c::console_pad_add_paired()),
    ] {
        let (runs, card, cmds) = then(step);
        on_card(&runs, said, card);
        let busy = matches!(step, BtStep::Pairing | BtStep::Connecting);
        assert_eq!(cmds.is_empty(), busy, "{step:?}");
    }
    let (runs, card, cmds) = then(BtStep::Failed);
    on_card(&runs, c::console_pad_add_found_line(), card);
    assert_eq!(cmds.len(), 1, "a failed pair can be asked again");
}

/// Each state the adapter can be in says so on the card, and OK does what the card offers:
/// switch it on, search again after the search ran out, nothing otherwise.
#[test]
fn the_add_card_says_what_the_adapter_is_doing() {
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
        on_card(&runs, title, rects[1]);
        on_card(&runs, line, rects[1]);
        let cmds = b.drive(&[OK]).remove(0).0.cmds;
        match adapter {
            BtAdapter::Off => assert_eq!(cmds, vec![PadAction::PowerOn.command("")]),
            _ => assert!(cmds.is_empty(), "{adapter:?}"),
        }
    }
    // A search that ran and stopped: the card says so, and OK stops it and starts over.
    let mut b = pairing(Platform::Desktop, Pairs::Here, &[]);
    b.adapter(BtAdapter::Searching);
    b.drive(&[RIGHT, OK]);
    b.adapter(BtAdapter::On);
    let (runs, rects) = b.read();
    on_card(&runs, c::console_pad_add_ended(), rects[1]);
    on_card(&runs, c::console_pad_add_ended_line(), rects[1]);
    assert!(!b.scans(), "an ended search is not renewed");
    let out = b.drive(&[OK]);
    assert_eq!(out[0].0.cmds, vec![PadAction::ScanStop.command("")]);
    assert!(b.scans());
    b.adapter(BtAdapter::Blocked);
    assert_eq!(
        b.under().as_deref(),
        Some(c::console_pad_add_blocked_detail())
    );
}

/// The adapter that starts to search after the card opened, and stops, has run out its search. One
/// that never reports a search has after a wait.
#[test]
fn a_search_that_starts_after_the_card_opened_ends_too() {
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

/// The tab is left and come back to: the card is closed, and its search with it.
#[test]
fn the_add_card_closes_with_its_tab() {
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
        PadAction::Step,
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
/// it. So it does as the split opens and closes.
#[test]
fn focus_goes_along_with_a_controller_to_another_side() {
    let ((pads, _), four, two) = (four_sides(), on_sides(4, 4), on_sides(4, 2));
    for id in ["1", "2", "3", "4"] {
        let mut b = bed(Platform::Desktop, &pads);
        while b.focus().as_deref() != Some(id) {
            b.drive(&[RIGHT]);
        }
        for split in [Some(&four), Some(&two), None, Some(&two), Some(&four)] {
            b.split = split.cloned();
            b.frames(1);
            assert_eq!(b.focus().as_deref(), Some(id), "{split:?}");
            let said = b.spoken().unwrap();
            assert!(said.contains(&format!("Pad {id}")), "{said}");
        }
    }
}

/// A wheel leaves focus on the card that it had, wherever the pointer is.
#[test]
fn a_wheel_moves_nothing() {
    let pads: Vec<PadInfo> = (0..6).map(|i| pad(&format!("Pad {i}"), true)).collect();
    let mut b = bed(Platform::Desktop, &pads);
    b.settle();
    let (first, on) = (b.cards()[0], b.focus());
    for y in [first.center_y(), 700.0] {
        let at = skia_safe::Point::new(first.center_x(), y);
        for up in [false, true, false] {
            b.point(at, PointerKind::Scroll { up });
            b.settle();
            assert_eq!((b.cards()[0], b.focus()), (first, on.clone()), "{y} {up}");
        }
    }
}

/// A finger drags the row along with it, and a drag up or down leaves it alone.
#[test]
fn a_finger_drags_the_row() {
    let pads: Vec<PadInfo> = (0..6).map(|i| pad(&format!("Pad {i}"), true)).collect();
    let mut b = bed(Platform::Desktop, &pads);
    b.settle();
    let (first, on) = (b.cards()[0], b.focus());
    let drag = |b: &mut Bed, horizontal, dx: f64, dy: f64| {
        let at = skia_safe::Point::new(600.0, 200.0);
        assert!(b.point(at, PointerKind::PanStart { horizontal }));
        b.point(at, PointerKind::Pan { dx, dy });
        b.frames(1);
        let left = b.cards()[0].left;
        b.point(at, PointerKind::Fling { vx: 0.0, vy: 0.0 });
        b.settle();
        left
    };
    assert_eq!(drag(&mut b, false, 0.0, -90.0), first.left);
    assert_eq!(drag(&mut b, true, -90.0, 0.0), first.left - 90.0);
    assert_eq!(b.focus(), on, "focus stays where it was");
}

/// Focus goes along the row and back, controllers and a side come and go under it, and the Add
/// card opens and finds one, each while the step before still moves.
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
    // A hold does what OK does, and the plate does not dip.
    let open: fn(&mut Bed) = |b| _ = b.pad(MenuEvent::Secondary);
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
    for ms in [50, 100, 200, 300] {
        Bed::walk(make, ms, &[right, comes, right, right, goes, left, left]);
        Bed::walk(make, ms, &[right, right, open, finds, left, right, right]);
        Bed::walk(
            split,
            ms,
            &[right, opens, right, right, closes, left, goes, left],
        );
    }
}
