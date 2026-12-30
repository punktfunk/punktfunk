//! The board's marks outside the board: the title band's chip, the notice a controller gives
//! when it comes into use or runs low, a controller's tag in its test's title, and Change
//! order.

use super::shell;
use crate::screens::change_order::ChangeOrderScreen;
use crate::screens::home::HomeScreen;
use crate::screens::Screen;
use crate::shell::{Shell, Tab};
use crate::textprobe::Run;
use crate::view::Hosted;
use pf_client_core::menu_nav::{MenuEvent, PadBattery, PadInfo, PadLink};
use punktfunk_core::config::GamepadPref;

pub(super) fn player(name: &str, n: u8) -> PadInfo {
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

/// What the controllers' chip says.
fn chip(s: &crate::shell::Shell, runs: &[Run]) -> Vec<String> {
    let at = s.chip_rect().expect("a chip");
    let on = |r: &&Run| r.y1 < 70.0 && r.x0 > at.left && r.x1 < at.right;
    runs.iter().filter(on).map(|r| r.text.clone()).collect()
}

/// One controller in use: the chip names it, as it always has. Three: one tag each, by
/// number, and no name.
#[test]
fn the_chip_names_one_controller_and_tags_three() {
    let (mut s, _console, _library) = super::shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((100.0, 0.5));
    let one = [player("Xbox Wireless Controller", 1)];
    let label = Some("Xbox Wireless Controller");
    let runs = frames(&mut s, label, &one);
    assert_eq!(chip(&s, &runs), ["Xbox Wireless Controller"]);
    let mut three = [
        player("Xbox Wireless Controller", 1),
        player("DualSense", 3),
        player("Pro Controller", 2),
    ];
    three[2].battery = Some(PadBattery {
        percent: 12,
        charging: false,
    });
    let runs = frames(&mut s, label, &three);
    assert_eq!(chip(&s, &runs), ["1", "2", "3"]);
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

/// Change order at each size: the place of the player it waits on stands whole in the window, its number
/// over the prompt, and the place still to come after it. A place that is taken has its tag over the
/// controller's name. Done and Keep the old order stand in the legend under the places.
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
            Screen::ChangeOrder(Hosted::of(ChangeOrderScreen)),
        ]);
        let runs = runs_at(&mut s, size, &pads);
        let (w, h) = (size.0 as f32, size.1 as f32);
        let (title, line) = (find(&runs, "Player 2"), find(&runs, prompt));
        let (done, keep) = buttons(&runs);
        for r in [title, line, done, keep] {
            let inside = r.x0 >= 0.0 && r.x1 <= w && r.y0 >= 0.0 && r.y1 <= h;
            assert!(inside, "{size:?}: {r:?} leaves the window");
        }
        assert!(
            title.y1 < line.y0,
            "{size:?}: the prompt is under the number"
        );
        let later = find(&runs, "Player 3");
        assert!(
            title.x1 < later.x0,
            "{size:?}: the places stand in number order"
        );
        let taken = find(&runs, "Xbox");
        let tag = runs
            .iter()
            .find(|r| r.text == "1" && r.x0 < title.x0 && r.y1 < taken.y0);
        assert!(tag.is_some(), "{size:?}: the name is under its tag");
        assert!(
            line.y1 < done.y0 && done.y0 == keep.y0 && done.x1 < keep.x0,
            "{size:?}: the legend sits under the places: {done:?} {keep:?}"
        );
    }
}

/// Done's label and Keep the old order's, as the legend draws them.
fn buttons(runs: &[Run]) -> (&Run, &Run) {
    let done = find(runs, pf_l10n::common::common_done());
    let keep = find(runs, pf_l10n::console::console_change_order_keep());
    (done, keep)
}

/// The shell starts Change order when its screen comes on top. Back keeps the old order, a
/// direction first or not; OK is Done and keeps the new one, and the old-order ask that follows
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
        (&[right, MenuEvent::Back], vec![ask("order_back")]),
        (
            &[MenuEvent::Confirm],
            vec![ask("order_done"), ask("order_back")],
        ),
    ] {
        let (mut s, _console, _library) = shell(vec![
            Screen::Home(HomeScreen::new()),
            Screen::ChangeOrder(Hosted::of(ChangeOrderScreen)),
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

/// Controllers at 1280 × 800 on a console whose window can be split, with three controllers in use and
/// focus on Change order. The bar has all its parts.
fn on_change_order() -> (Shell, crate::model::ConsoleShared) {
    use pf_client_core::sides::Sides;
    let (mut s, console) = super::bar::console(super::bar::home(), 2);
    let sides = Sides::new(4);
    s.set_sides(&sides, sides.keyboard(), |_| None);
    s.switch_tab(Tab::Players);
    bar(&mut s, None);
    let row = pf_l10n::console::console_pad_row_change_order();
    let down = MenuEvent::Move(pf_client_core::menu_nav::MenuDir::Down);
    super::press_until(&mut s, down, row, |s| {
        s.focus_announcement()
            .is_some_and(|said| said.contains(row))
    });
    (s, console)
}

/// The pixels of the bar once `s` stands, with the order at the controller that `waits_on` names. Each
/// is read at one time of the background, which moves under the bar.
fn bar(s: &mut Shell, waits_on: Option<u8>) -> Vec<u8> {
    let pads = [("Xbox", 1), ("DualSense", 2), ("Pro Controller", 3)].map(|(name, n)| PadInfo {
        waits_on,
        ..player(name, n)
    });
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    for (step, frames) in [(1.0 / 30.0, 30), (0.0, 1)] {
        s.fake_clock = Some((100.0, step));
        for _ in 0..frames {
            s.render(surface.canvas(), 1280, 800, &fonts, None, None, &pads);
        }
    }
    // The rim of a column reaches one pixel up into it.
    let size = (1280, crate::theme::size::BAR_BAND as i32 - 1);
    super::consoles::pixels(&mut surface, (0, 0), size)
}

/// While the order is set the bar stays as Controllers had it, and no key goes into it or past it to
/// another tab. Back keeps the old order, and Change order has focus again.
#[test]
fn the_order_keeps_the_bar() {
    use crate::model::ConsoleCmd;
    use pf_client_core::menu_nav::MenuDir;
    let (mut s, _console) = on_change_order();
    let (tab, focus) = (bar(&mut s, None), s.focus_announcement());
    s.handle_menu(MenuEvent::Confirm);
    assert!(tab == bar(&mut s, Some(1)), "the bar is another one");
    let around = [MenuDir::Up, MenuDir::Left, MenuDir::Right, MenuDir::Down].map(MenuEvent::Move);
    let aside = [
        MenuEvent::JumpBack,
        MenuEvent::JumpForward,
        MenuEvent::Secondary,
    ];
    for ev in around.into_iter().chain(aside).chain(around) {
        s.handle_menu(ev);
        assert!(tab == bar(&mut s, Some(1)), "{ev:?} changes the bar");
        let order = matches!(s.stack[..], [Screen::Players(_), Screen::ChangeOrder(_)]);
        assert!(order && s.tab == Tab::Players, "{ev:?} leaves the order");
        assert!(!s.on_bar(), "{ev:?} goes into the bar");
    }
    s.bus.drain();
    s.handle_menu(MenuEvent::Back);
    assert!(tab == bar(&mut s, None), "the bar is another one after it");
    let back = |c: &ConsoleCmd| matches!(c, ConsoleCmd::PadAction { action, .. } if action == "order_back");
    assert!(s.bus.drain().iter().any(back), "the old order stays");
    assert!(s.stack.len() == 1 && !s.on_bar());
    assert_eq!(s.focus_announcement(), focus);
}

/// A press on any part of the bar does nothing while the order is set.
#[test]
fn a_held_bar_answers_no_press() {
    use crate::pointer::{Pointer, PointerKind};
    let (mut s, _console) = on_change_order();
    s.handle_menu(MenuEvent::Confirm);
    bar(&mut s, Some(1));
    let chips = ["pads", "host", "person"];
    let chips = chips.map(|id| s.picture.place(id).unwrap_or_else(|| panic!("no {id}")));
    let waits = [("Xbox", 1), ("DualSense", 2)].map(|(name, n)| PadInfo {
        waits_on: Some(1),
        ..player(name, n)
    });
    let runs = frames(&mut s, None, &waits);
    let tabs = crate::shell::TABS.map(|tab| {
        let r = find(&runs, tab.name());
        skia_safe::Rect::from_ltrb(r.x0, r.y0, r.x1, r.y1)
    });
    for part in chips.into_iter().chain(tabs) {
        for kind in [PointerKind::Move, PointerKind::Press, PointerKind::Release] {
            let (x, y) = (part.center_x().into(), part.center_y().into());
            s.pointer(Pointer { x, y, kind });
        }
        let order = matches!(s.stack[..], [Screen::Players(_), Screen::ChangeOrder(_)]);
        assert!(order && s.tab == Tab::Players, "{part:?} leaves the order");
        assert!(!s.on_bar() && s.sheet.is_none(), "{part:?} takes focus");
        assert_eq!(s.map_asked(), None, "{part:?} asks for the map");
    }
}

/// L1 and R1 step the tab from any other page that was pushed.
#[test]
fn another_page_leaves_the_bar_free() {
    for (ev, tab) in [
        (MenuEvent::JumpBack, Tab::Games),
        (MenuEvent::JumpForward, Tab::Settings),
    ] {
        let (mut s, _console) = on_change_order();
        let details = crate::screens::card_menu::CardMenu::host_details(&s.hosts[0]);
        s.push_screen(Screen::CardMenu(Hosted::of(details)));
        bar(&mut s, None);
        s.handle_menu(ev);
        assert!(s.tab == tab && s.stack.len() == 1, "{ev:?}");
    }
}

/// A press on the legend's Done keeps the new order; a press on its Keep the old order keeps
/// the old one.
#[test]
fn a_press_on_a_change_order_button_presses_it() {
    use crate::model::ConsoleCmd;
    use crate::pointer::{Pointer, PointerKind};
    let pads = [player("Xbox", 1), player("DualSense", 2)];
    for (keep, sent) in [(false, "order_done"), (true, "order_back")] {
        let (mut s, _console, _library) = shell(vec![
            Screen::Home(HomeScreen::new()),
            Screen::ChangeOrder(Hosted::of(ChangeOrderScreen)),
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
        Screen::ChangeOrder(Hosted::of(ChangeOrderScreen)),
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

/// A controller's test leads its title with the player's tag, its middle on the title's own. A
/// resting controller's test has none.
#[test]
fn a_controllers_test_leads_its_title_with_the_tag() {
    use crate::screens::input_test::InputTestScreen;
    let pads = [player("Xbox", 1), player("Xbox Wireless Controller", 2)];
    let resting = PadInfo {
        number: None,
        ..pads[1].clone()
    };
    for (pad, tagged) in [(&pads[1], true), (&resting, false)] {
        let test = Hosted::of(InputTestScreen::new(&pad.id, pad.pref));
        let (mut s, _console, _library) = shell(vec![
            Screen::Home(HomeScreen::new()),
            Screen::InputTest(test),
        ]);
        s.fake_clock = Some((100.0, 0.5));
        let list = [pads[0].clone(), pad.clone()];
        let runs = frames(&mut s, None, &list);
        let band = |r: &&Run| r.y1 < 70.0 && r.x0 < 640.0;
        let title = find(&runs, pf_l10n::console::console_pad_test_title());
        let tag = runs.iter().filter(band).find(|r| r.text == "2");
        assert_eq!(tag.is_some(), tagged, "{tagged}: {runs:?}");
        if let Some(tag) = tag {
            assert!(tag.x1 < title.x0, "the tag leads: {tag:?} {title:?}");
            let mid = |r: &Run| (r.y0 + r.y1) / 2.0;
            // The title's block has a line of state under the name; the tag's middle is that block's.
            let foot = (runs
                .iter()
                .filter(|r| r.x0 == title.x0 && r.y0 > title.y0 && r.y1 < 104.0))
            .map(|r| r.y1)
            .fold(title.y1, f32::max);
            let block = (title.y0 + foot) / 2.0;
            assert!((mid(tag) - block).abs() < 4.0, "{tag:?} {title:?} {foot}");
        }
    }
}

/// Three controllers numbered 1 to 3, as the worker lists a board in use.
pub(super) fn trio() -> [PadInfo; 3] {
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

/// Controllers as the platform hands them out, their ids the handles `Sides` knows them by.
pub(super) fn handled() -> [PadInfo; 3] {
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
        (s.hint_rects().iter())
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
    assert_eq!(s.map_asked(), Some(pf_client_core::sides::Who::Keyboard));
    assert_eq!(s.map_asked(), None, "asked once");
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

/// The column that adds a controller is whole beside three controllers at 1280, on Controllers and while
/// their order changes.
#[test]
fn three_controllers_leave_room_to_add_one() {
    for orders in [false, true] {
        let mut stack = vec![Screen::Home(HomeScreen::new())];
        stack.extend(orders.then(|| Screen::ChangeOrder(Hosted::of(ChangeOrderScreen))));
        let (mut s, _c, _l) = shell(stack);
        assert!(orders || s.switch_tab(Tab::Players));
        let runs = runs_at(&mut s, (1280, 800, None), &trio());
        let add = runs.iter().find(|r| r.text == "Add a controller");
        let add = add.unwrap_or_else(|| panic!("orders: {orders}"));
        let (at, last) = ((add.x0 + add.x1) / 2.0, 1280.0 - 40.0 - 288.0 / 2.0);
        assert!((at - last).abs() < 1.0, "orders: {orders}, {at}");
        let cut = runs.iter().find(|r| r.cut);
        assert!(cut.is_none(), "orders: {orders}, {cut:?}");
    }
}

/// Change order's places, read from their tags' numbers: the lowest run of each, under the
/// chip's. They hold still from the first wait to everyone in where they fit, and share one row where
/// they do not.
#[test]
fn the_places_hold_still_and_share_a_row() {
    let tags = |size, waits: u8| {
        let pads = trio().map(|p| PadInfo {
            waits_on: Some(waits),
            ..p
        });
        let (mut s, _c, _l) = shell(vec![
            Screen::Home(HomeScreen::new()),
            Screen::ChangeOrder(Hosted::of(ChangeOrderScreen)),
        ]);
        let runs = runs_at(&mut s, size, &pads);
        ["1", "2", "3"].map(|n| {
            let lowest = (runs.iter().filter(|r| r.text == n))
                .max_by(|a, b| a.y0.total_cmp(&b.y0))
                .unwrap_or_else(|| panic!("{n} is drawn at {size:?}"));
            (lowest.x0, lowest.y0, lowest.x1, lowest.y1)
        })
    };
    let size = (1280, 800, None);
    let first = tags(size, 1);
    for waits in 2..=4 {
        assert_eq!(tags(size, waits), first, "{size:?}: waits on {waits}");
    }
    let row = tags((640, 800, None), 2);
    assert!(
        row.iter().all(|t| t.1 == row[0].1),
        "three places share a row at 640 x 800: {row:?}"
    );
}
