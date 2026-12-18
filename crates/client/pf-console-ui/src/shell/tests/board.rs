//! The board's marks outside the board: the title band's chip, the notice a controller gives
//! when it comes into use or runs low, a controller's tag in its menu's title, and Change
//! order.

use super::shell;
use crate::dump::Dump;
use crate::screens::change_order::ChangeOrderScreen;
use crate::screens::home::HomeScreen;
use crate::screens::Screen;
use crate::shell::{Shell, Tab};
use crate::textprobe::Run;
use pf_client_core::menu_nav::{MenuEvent, PadBattery, PadInfo, PadLink};
use punktfunk_core::config::GamepadPref;

fn player(name: &str, n: u8) -> PadInfo {
    PadInfo {
        name: name.into(),
        key: format!("045e:0b13:{name}"),
        id: format!("id-{name}"),
        number: Some(n),
        forwarded: true,
        ..Default::default()
    }
}

/// Three settled frames over Home at 1280 × 800 with `pads`, then the text of a fourth.
fn frames(s: &mut crate::shell::Shell, label: Option<&str>, pads: &[PadInfo]) -> Vec<Run> {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    for _ in 0..3 {
        s.render(surface.canvas(), 1280, 800, &fonts, label, None, pads);
    }
    crate::textprobe::begin();
    s.render(surface.canvas(), 1280, 800, &fonts, label, None, pads);
    crate::textprobe::end()
}

/// The chip's line on the title band, right of the middle.
fn chip(runs: &[Run]) -> Vec<String> {
    let band = |r: &&Run| r.y1 < 70.0 && r.x0 > 640.0;
    runs.iter().filter(band).map(|r| r.text.clone()).collect()
}

/// One controller in use: the chip names it, as it always has. Three: one tag each, by
/// number, and no name.
#[test]
fn the_chip_names_one_controller_and_tags_three() {
    let (mut s, _console, _library) = super::shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 0.5));
    let one = [player("Xbox Wireless Controller", 1)];
    let label = Some("Xbox Wireless Controller");
    assert_eq!(
        chip(&frames(&mut s, label, &one)),
        ["Xbox Wireless Controller"]
    );
    let mut three = [
        player("Xbox Wireless Controller", 1),
        player("DualSense", 3),
        player("Pro Controller", 2),
    ];
    three[2].battery = Some(PadBattery {
        percent: 12,
        charging: false,
    });
    assert_eq!(chip(&frames(&mut s, label, &three)), ["1", "2", "3"]);
    let tags = super::super::render::player_tags(&three);
    assert_eq!(
        tags.iter().map(|t| t.low).collect::<Vec<_>>(),
        [false, true, false]
    );
}

/// The first controller says nothing. A second to come into use raises a notice with its
/// number's tag; it is drawn, the tag beside it.
#[test]
fn a_second_controller_raises_a_notice_and_the_first_does_not() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 0.1));
    let one = [player("DualSense", 1)];
    frames(&mut s, Some("DualSense"), &[]);
    frames(&mut s, Some("DualSense"), &one);
    assert!(s.toast.is_none(), "one controller alone");
    let two = [player("DualSense", 1), player("Xbox", 2)];
    let runs = frames(&mut s, Some("DualSense"), &two);
    let toast = s.toast.as_ref().expect("a notice");
    assert_eq!(toast.tag, Some(2));
    let line = runs.iter().find(|r| r.text == "Xbox is Player 2");
    let line = line.unwrap_or_else(|| panic!("the notice is drawn: {runs:?}"));
    let tag = runs.iter().find(|r| r.text == "2" && r.y0 > 400.0);
    let tag = tag.unwrap_or_else(|| panic!("its tag is drawn: {runs:?}"));
    assert!(tag.x1 < line.x0, "the tag leads: {tag:?} {line:?}");
}

/// While the window is split, a controller's low battery is told only on the side it plays on.
#[test]
fn a_low_battery_is_told_on_its_own_side() {
    use pf_client_core::sides::{Sides, Who};
    let mut sides = Sides::new(4);
    let left = sides.keyboard();
    let right = sides.open(Who::Pad(2)).unwrap();
    let pads = |percent| {
        [
            PadInfo {
                side: Some(left),
                battery: Some(PadBattery {
                    percent,
                    charging: false,
                }),
                ..player("DualSense", 1)
            },
            PadInfo {
                side: Some(right),
                ..player("Xbox", 2)
            },
        ]
    };
    let toast = |this| {
        let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
        s.fake_clock = Some((100.0, 0.1));
        s.set_sides(&sides, this, |_| None);
        frames(&mut s, Some("DualSense"), &pads(80));
        frames(&mut s, Some("DualSense"), &pads(15));
        s.toast.as_ref().map(|t| t.text.clone())
    };
    assert_eq!(
        toast(left).as_deref(),
        Some("DualSense's battery is low"),
        "its own side"
    );
    assert_eq!(toast(right), None, "the other side");
}

/// The five sizes the console is judged at: a window in pixels and its pixels per dp.
const SIZES: [(u32, u32, Option<f64>); 5] = [
    (1280, 800, None),
    (710, 800, None),
    (960, 540, Some(0.9)),
    (780, 1688, Some(2.0)),
    (2130, 2400, Some(3.0)),
];

/// Settled frames of `s` at `size` with `pads`, then the text of one more.
fn runs_at(s: &mut Shell, (w, h, scale): (u32, u32, Option<f64>), pads: &[PadInfo]) -> Vec<Run> {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((w as i32, h as i32)).unwrap();
    let viewport = crate::console::Viewport {
        scale,
        ..crate::console::Viewport::plain(w, h)
    };
    for _ in 0..3 {
        s.render_in(surface.canvas(), &viewport, &fonts, None, None, pads);
        super::finish_motion(s);
    }
    crate::textprobe::begin();
    s.render_in(surface.canvas(), &viewport, &fonts, None, None, pads);
    crate::textprobe::end()
}

fn find<'a>(runs: &'a [Run], text: &str) -> &'a Run {
    let run = runs.iter().find(|r| r.text == text);
    run.unwrap_or_else(|| panic!("{text:?} is drawn: {runs:?}"))
}

/// Change order at each size: the number it waits on, the prompt, the row, then the buttons.
/// Player 1's tag and name sit under the prompt, Done and Keep the old order side by side under
/// the name, the open places carry no number, and every word is inside the window.
#[test]
fn change_order_lays_out_at_every_size() {
    let waits = |p: PadInfo| PadInfo {
        waits_on: Some(2),
        ..p
    };
    let pads = [
        waits(player("Xbox", 1)),
        waits(player("DualSense", 2)),
        waits(player("Pro Controller", 3)),
    ];
    let prompt = pf_l10n::console::console_change_order_prompt();
    for size in SIZES {
        let (mut s, _console, _library) = shell(vec![
            Screen::Home(HomeScreen::new()),
            Screen::ChangeOrder(ChangeOrderScreen::new()),
        ]);
        let runs = runs_at(&mut s, size, &pads);
        let (w, h) = (size.0 as f32, size.1 as f32);
        for r in &runs {
            let inside = r.x0 >= 0.0 && r.x1 <= w && r.y0 >= 0.0 && r.y1 <= h;
            assert!(inside, "{size:?}: {r:?} leaves the window");
        }
        let (title, line) = (find(&runs, "Player 2"), find(&runs, prompt));
        let (one, name) = (find(&runs, "1"), find(&runs, "Xbox"));
        let (done, keep) = buttons(&runs);
        assert!(
            title.y1 < line.y0 && line.y1 < one.y0,
            "{size:?}: the row is under the copy"
        );
        assert!(one.y1 < name.y0, "{size:?}: the name is under its tag");
        assert!(
            name.y1 < done.y0 && done.y0 == keep.y0 && done.x1 < keep.x0,
            "{size:?}: the buttons sit side by side under the row: {done:?} {keep:?}"
        );
        let Some(Screen::ChangeOrder(order)) = s.stack.last() else {
            panic!("{size:?}: Change order is on top");
        };
        let k = size.2.unwrap_or_else(|| crate::theme::scale_for(h.into()));
        let air = crate::widgets::notice::BUTTON_AIR * k;
        for button in [false, true].map(|keep| order.button(keep).expect("a button")) {
            let under = f64::from(button.top - name.y1);
            assert!(under >= air - 0.5, "{size:?}: {under} px over the buttons");
            assert!(button.bottom <= h, "{size:?}: the buttons are on screen");
        }
        assert!(one.x1 < w / 2.0, "{size:?}: Player 1 leads a centred row");
        assert!(
            !(runs.iter()).any(|r| r.y0 > line.y1 && (r.text == "2" || r.text == "3")),
            "{size:?}: an open place has no number"
        );
    }
}

/// Done's label and Keep the old order's, as the buttons draw them: under the hint bar's text
/// for Keep, which a keyboard's legend also shows.
fn buttons(runs: &[Run]) -> (&Run, &Run) {
    let done = find(runs, pf_l10n::common::common_done());
    let keep = (runs.iter())
        .filter(|r| r.text == pf_l10n::console::console_change_order_keep())
        .min_by(|a, b| a.y0.total_cmp(&b.y0));
    (done, keep.expect("Keep the old order is drawn"))
}

/// The shell starts Change order when its screen comes on top. Back, or OK on Keep the old
/// order, keeps the old order; OK on Done keeps the new one, and the old-order ask that follows
/// it finds nothing to undo.
#[test]
fn change_order_starts_on_top_and_ends_when_it_leaves() {
    use crate::model::ConsoleCmd;
    let ask = |action: &str| ConsoleCmd::PadAction {
        action: action.into(),
        pad_key: String::new(),
        pad: String::new(),
        to: None,
    };
    let pads = [player("Xbox", 1), player("DualSense", 2)];
    let right = MenuEvent::Move(pf_client_core::menu_nav::MenuDir::Right);
    for (leave, sent) in [
        (&[MenuEvent::Back][..], vec![ask("order_back")]),
        (&[right, MenuEvent::Confirm], vec![ask("order_back")]),
        (
            &[MenuEvent::Confirm],
            vec![ask("order_done"), ask("order_back")],
        ),
    ] {
        let (mut s, _console, _library) = shell(vec![
            Screen::Home(HomeScreen::new()),
            Screen::ChangeOrder(ChangeOrderScreen::new()),
        ]);
        let pad_actions = |s: &Shell| -> Vec<ConsoleCmd> {
            let cmds = s.bus.drain().into_iter();
            cmds.filter(|c| matches!(c, ConsoleCmd::PadAction { .. }))
                .collect()
        };
        frames(&mut s, None, &pads);
        assert_eq!(pad_actions(&s), [ask("order_start")]);
        for ev in leave {
            s.handle_menu(*ev);
        }
        frames(&mut s, None, &pads);
        assert!(!matches!(s.stack.last(), Some(Screen::ChangeOrder(_))));
        assert_eq!(pad_actions(&s), sent);
    }
}

/// A press on Done keeps the new order; a press on Keep the old order keeps the old one.
#[test]
fn a_press_on_a_change_order_button_presses_it() {
    use crate::model::ConsoleCmd;
    use crate::pointer::{Pointer, PointerKind};
    let pads = [player("Xbox", 1), player("DualSense", 2)];
    for (keep, sent) in [(false, "order_done"), (true, "order_back")] {
        let (mut s, _console, _library) = shell(vec![
            Screen::Home(HomeScreen::new()),
            Screen::ChangeOrder(ChangeOrderScreen::new()),
        ]);
        let runs = runs_at(&mut s, SIZES[0], &pads);
        let (done, keep_run) = buttons(&runs);
        let r = if keep { keep_run } else { done };
        let (x, y) = (f64::from(r.x0 + r.x1) / 2.0, f64::from(r.y0 + r.y1) / 2.0);
        s.bus.drain();
        assert!(s.pointer(Pointer {
            x,
            y,
            kind: PointerKind::Press,
        }));
        runs_at(&mut s, SIZES[0], &pads);
        assert!(!matches!(s.stack.last(), Some(Screen::ChangeOrder(_))));
        let actions: Vec<String> = (s.bus.drain().into_iter())
            .filter_map(|c| match c {
                ConsoleCmd::PadAction { action, .. } => Some(action),
                _ => None,
            })
            .collect();
        assert_eq!(actions.first().map(String::as_str), Some(sent), "{keep}");
    }
}

/// A stream that starts ends Change order in the worker: the wait goes, and the screen closes.
#[test]
fn the_workers_end_closes_change_order() {
    let (mut s, _console, _library) = shell(vec![
        Screen::Home(HomeScreen::new()),
        Screen::ChangeOrder(ChangeOrderScreen::new()),
    ]);
    let waiting = [PadInfo {
        waits_on: Some(1),
        ..player("Xbox", 1)
    }];
    frames(&mut s, None, &waiting);
    assert!(matches!(s.stack.last(), Some(Screen::ChangeOrder(_))));
    frames(&mut s, None, &[player("Xbox", 1)]);
    assert!(matches!(s.stack.last(), Some(Screen::Home(_))));
}

/// A controller's menu leads its title with the player's tag, its middle on the name's
/// capitals. A resting controller's menu has none.
#[test]
fn a_controllers_menu_leads_its_title_with_the_tag() {
    use crate::screens::pad_menu::{PadMenuScreen, Row};
    let pads = [player("Xbox", 1), player("Xbox Wireless Controller", 2)];
    let resting = PadInfo {
        number: None,
        ..pads[1].clone()
    };
    for (pad, tagged) in [(&pads[1], true), (&resting, false)] {
        let menu = PadMenuScreen::new(pad, vec![Row::Identify]);
        let (mut s, _console, _library) =
            shell(vec![Screen::Home(HomeScreen::new()), Screen::PadMenu(menu)]);
        s.fake_clock = Some((100.0, 0.5));
        let list = [pads[0].clone(), pad.clone()];
        let runs = frames(&mut s, None, &list);
        let band = |r: &&Run| r.y1 < 70.0 && r.x0 < 640.0;
        let title = find(&runs, "Xbox Wireless Controller");
        let tag = runs.iter().filter(band).find(|r| r.text == "2");
        assert_eq!(tag.is_some(), tagged, "{tagged}: {runs:?}");
        if let Some(tag) = tag {
            assert!(tag.x1 < title.x0, "the tag leads: {tag:?} {title:?}");
            let mid = |r: &Run| (r.y0 + r.y1) / 2.0;
            assert!((mid(tag) - mid(title)).abs() < 3.0, "{tag:?} {title:?}");
        }
    }
}

/// Three controllers numbered 1 to 3, as the worker lists a board in use.
fn trio() -> [PadInfo; 3] {
    let pad = |id: &str, name: &str, ids: &str, pref, link, number| PadInfo {
        name: name.into(),
        key: format!("{ids}:{name}"),
        id: id.into(),
        pref,
        detail: format!("{ids} \u{b7} gamepad \u{b7} dpad"),
        forwarded: true,
        rumble: true,
        link,
        number: Some(number),
        ..Default::default()
    };
    [
        pad(
            "1",
            "DualSense Wireless Controller",
            "054c:0ce6",
            GamepadPref::DualSense,
            PadLink::Usb,
            1,
        ),
        pad(
            "2",
            "Xbox Wireless Controller",
            "045e:0b13",
            GamepadPref::XboxOne,
            PadLink::Bluetooth,
            2,
        ),
        pad(
            "3",
            "Pro Controller",
            "057e:2009",
            GamepadPref::SwitchPro,
            PadLink::Bluetooth,
            3,
        ),
    ]
}

/// Ignored eyeball dump of the player board on the desktop, whose rules number controllers:
/// the Controllers tab in four states, the notice a second controller raises, a controller's
/// menu and Change order. Size and scale as the other dumps (1280x800 when unset).
/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_player_board`.
#[test]
#[ignore]
fn dump_player_board() {
    use crate::screens::pad_menu::{PadMenuScreen, Row};
    let d = Dump::from_env((1280, 800));
    let fonts = crate::theme::build_fonts().unwrap();
    // `n` frames at a step of 1/60 s; the chip names the first controller.
    let draw = |s: &mut Shell, surface: &mut skia_safe::Surface, pads: &[PadInfo], n: usize| {
        let (name, pref) =
            (pads.first()).map_or((None, None), |p| (Some(p.name.as_str()), Some(p.pref)));
        for _ in 0..n {
            s.render_in(surface.canvas(), &d.viewport(), &fonts, name, pref, pads);
        }
    };
    let fresh = |stack: Vec<Screen>| {
        let (mut s, console, library) = shell(stack);
        s.fake_clock = Some((100.0, 1.0 / 60.0));
        (s, console, library)
    };

    let mut three = trio();
    three[1].acting = true;
    three[2].battery = Some(PadBattery {
        percent: 15,
        charging: false,
    });
    let mut resting = trio();
    resting[1].acting = true;
    resting[2].number = None;
    let mut held = trio();
    held[2].acting = true;
    held[1].held = Some(272);
    // Steam numbers its own pads, so the rules give them none.
    let steam = ["4", "5"].map(|id| PadInfo {
        name: "Steam Virtual Gamepad".into(),
        key: "28de:11ff:Steam Virtual Gamepad".into(),
        id: id.into(),
        pref: GamepadPref::Xbox360,
        steam_virtual: true,
        forwarded: true,
        detail: "28de:11ff \u{b7} gamepad \u{b7} dpad".into(),
        ..Default::default()
    });
    let boards: [(&str, &[PadInfo]); 4] = [
        ("pn-board-three", &three),
        ("pn-board-resting", &resting),
        ("pn-board-held", &held),
        ("pn-board-steam", &steam),
    ];
    for (name, pads) in boards {
        let (mut s, _console, _library) = fresh(vec![Screen::Home(HomeScreen::new())]);
        let mut surface = d.surface();
        draw(&mut s, &mut surface, pads, 30);
        // A low battery raises its own notice; this frame shows the board.
        s.toast = None;
        assert!(s.switch_tab(Tab::Players));
        draw(&mut s, &mut surface, pads, 60);
        d.save(&mut surface, name);
    }

    // A second controller comes into use: the board, then its notice.
    let [first, second, _] = trio();
    let alone = [first.clone()];
    let both = [
        first,
        PadInfo {
            acting: true,
            ..second
        },
    ];
    let (mut s, _console, _library) = fresh(vec![Screen::Home(HomeScreen::new())]);
    let mut surface = d.surface();
    draw(&mut s, &mut surface, &alone, 30);
    assert!(s.switch_tab(Tab::Players));
    draw(&mut s, &mut surface, &alone, 60);
    draw(&mut s, &mut surface, &both, 40);
    assert!(s.toast.is_some(), "the second controller raised a notice");
    d.save(&mut surface, "pn-toast-joined");

    let pads = trio();
    let rows = vec![Row::Player, Row::Identify, Row::ChangeOrder, Row::Forget];
    let menu = Screen::PadMenu(PadMenuScreen::new(&pads[1], rows));
    let (mut s, _console, _library) = fresh(vec![Screen::Home(HomeScreen::new()), menu]);
    let mut surface = d.surface();
    draw(&mut s, &mut surface, &pads, 60);
    d.save(&mut surface, "pn-menu-player");

    // Player 1 pressed; the worker waits on Player 2.
    let waiting = trio().map(|p| PadInfo {
        waits_on: Some(2),
        ..p
    });
    let order = Screen::ChangeOrder(ChangeOrderScreen::new());
    let (mut s, _console, _library) = fresh(vec![Screen::Home(HomeScreen::new()), order]);
    let mut surface = d.surface();
    draw(&mut s, &mut surface, &waiting, 60);
    d.save(&mut surface, "pn-change-order");
}

/// Controllers as the platform hands them out, their ids the handles `Sides` knows them by.
fn handled() -> [PadInfo; 3] {
    let [a, b, c] = [
        ("DualSense", 1),
        ("Pro Controller", 2),
        ("Xbox Controller", 3),
    ];
    [a, b, c].map(|(name, n)| PadInfo {
        id: n.to_string(),
        ..player(name, n)
    })
}

/// The board's text at 1280 × 800 after three settled frames.
fn board(s: &mut Shell, pads: &[PadInfo]) -> Vec<String> {
    frames(s, None, pads);
    let runs = frames(s, None, pads);
    runs.into_iter().map(|r| r.text).collect()
}

/// On a split screen the board groups the controllers by side, this side first, each side
/// saying whom it plays as. With one side it is the board it always was, the legend's ☰ after.
#[test]
fn the_board_groups_by_side() {
    use crate::screens::map::Plays;
    use pf_client_core::sides::{Sides, Who};
    let pads = handled();
    let fresh = || {
        let (mut s, console, library) = shell(vec![Screen::Home(HomeScreen::new())]);
        s.fake_clock = Some((100.0, 0.5));
        assert!(s.switch_tab(Tab::Players));
        (s, console, library)
    };
    let (mut plain, _c, _l) = fresh();
    let today = board(&mut plain, &pads);

    let mut sides = Sides::new(4);
    for pad in 1..=3 {
        sides.came_into_use(pad);
    }
    let (mut one, _c, _l) = fresh();
    one.set_sides(&sides, sides.keyboard(), |_| None);
    // The legend's way into the map is the one thing a side adds.
    let mut one_side = board(&mut one, &pads);
    let map = one_side.iter().position(|t| t == "Split screen");
    one_side.remove(map.expect("the legend's ☰"));
    assert_eq!(one_side, today, "one side: today's board");

    let left = sides.keyboard();
    let right = sides.open(Who::Pad(2)).unwrap();
    let plays = |s| {
        (s == left).then(|| Plays {
            host: "Battlestation".into(),
            game: Some("Aurora Drift".into()),
            profile: Some("Anna".into()),
            ..Plays::default()
        })
    };
    let (mut split, _c, _l) = fresh();
    split.set_sides(&sides, right, plays);
    let text = board(&mut split, &pads);
    let at = |t: &str| {
        text.iter()
            .position(|r| r == t)
            .unwrap_or_else(|| panic!("{t}: {text:?}"))
    };
    assert!(at("This side") < at("Left side"), "this side first");
    at("Plays as Anna on Battlestation");
    let names = ["Pro Controller", "DualSense", "Xbox Controller"].map(at);
    assert!(names.is_sorted(), "this side's controller first: {text:?}");
}

/// With no controller the legend's ☰ is the way into the map: it shows once the sides are told,
/// and a click on it asks the run loop for the map.
#[test]
fn a_click_on_the_legends_menu_asks_for_the_map() {
    use pf_client_core::sides::Sides;
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 0.5));
    let menu = |s: &Shell| {
        (s.hint_rects.iter())
            .find(|(key, _)| *key == crate::glyphs::HintKey::Menu)
            .map(|(_, rect)| *rect)
    };
    frames(&mut s, None, &[]);
    assert_eq!(menu(&s), None, "no sides told: no ☰");
    let sides = Sides::new(4);
    s.set_sides(&sides, sides.keyboard(), |_| None);
    let text: Vec<String> = (frames(&mut s, None, &[]).into_iter())
        .map(|r| r.text)
        .collect();
    assert!(text.iter().any(|t| t == "Split screen"), "{text:?}");
    let rect = menu(&s).expect("the keyboard's legend ends on ☰");
    assert!(s.pointer(crate::pointer::Pointer {
        x: f64::from(rect.center_x()),
        y: f64::from(rect.center_y()),
        kind: crate::pointer::PointerKind::Press,
    }));
    assert!(s.map_asked());
    assert!(!s.map_asked(), "asked once");
}

/// The map over a console takes its menu events until it answers: OK hops to the other side,
/// and the run loop hears it once. Before the host splits the screen nothing opens.
#[test]
fn the_map_takes_the_menu_until_it_answers() {
    use crate::screens::map::MapAction;
    use pf_client_core::sides::{Sides, Who};
    let pads = handled();
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 0.5));
    let mut sides = Sides::new(4);
    sides.came_into_use(1);
    s.open_map(&sides, Who::Pad(1));
    assert_eq!(s.map_open(), None, "no sides yet");
    let left = sides.keyboard();
    let right = sides.open(Who::Pad(2)).unwrap();
    s.set_sides(&sides, left, |_| None);
    s.open_map(&sides, Who::Pad(1));
    let text: Vec<String> = frames(&mut s, None, &pads)
        .into_iter()
        .map(|r| r.text)
        .collect();
    assert!(text.iter().any(|t| t == "Split screen"), "{text:?}");
    s.handle_menu(MenuEvent::Confirm);
    assert_eq!(
        s.take_map_action(),
        Some(MapAction::Move(Who::Pad(1), right))
    );
    assert_eq!(s.take_map_action(), None);
    assert_eq!(s.map_open(), None, "an answer closes the map");
}

/// A map closed for a controller that disconnected answers nothing.
#[test]
fn a_closed_map_answers_nothing() {
    use pf_client_core::sides::{Sides, Who};
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let sides = Sides::new(4);
    s.set_sides(&sides, sides.keyboard(), |_| None);
    s.open_map(&sides, Who::Pad(1));
    assert_eq!(s.map_open(), Some(Who::Pad(1)));
    s.close_map();
    assert_eq!(s.map_open(), None);
    assert_eq!(s.take_map_action(), None);
}

/// A console off screen draws its open map alone, on a clear canvas, and the compact map it is
/// handed before its own; with neither it draws nothing.
#[test]
fn the_map_draws_alone_over_a_clear_canvas() {
    use pf_client_core::sides::{Sides, Who};
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((960, 540)).unwrap();
    let mut draw = |s: &mut crate::shell::Shell, compact: Option<&mut crate::Map>| {
        surface.canvas().clear(skia_safe::Color::TRANSPARENT);
        crate::textprobe::begin();
        let drawn = s.draw_map_alone(surface.canvas(), compact, (960, 540), &fonts, &[]);
        let text: Vec<String> = crate::textprobe::end()
            .into_iter()
            .map(|r| r.text)
            .collect();
        (drawn, text)
    };
    assert_eq!(draw(&mut s, None), (false, vec![]), "no map");
    let mut sides = Sides::new(4);
    s.set_sides(&sides, sides.keyboard(), |_| None);
    s.open_map(&sides, Who::Keyboard);
    let (drawn, text) = draw(&mut s, None);
    assert!(
        drawn && text.iter().any(|t| t == "Split screen"),
        "{text:?}"
    );
    sides.open(Who::Keyboard);
    sides.came_into_use(7);
    let mut compact = crate::Map::compact(&sides, 7, |_| None);
    let (drawn, text) = draw(&mut s, Some(&mut compact));
    let pick = "Pick the side this controller plays on.";
    assert!(drawn && text.iter().any(|t| t == pick), "{text:?}");
}
