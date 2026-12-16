//! The board's marks outside the board: the title band's chip, the notice a controller gives
//! when it comes into use or runs low, a controller's tag in its menu's title, and Change
//! order.

use super::shell;
use crate::screens::change_order::ChangeOrderScreen;
use crate::screens::home::HomeScreen;
use crate::screens::Screen;
use crate::shell::Shell;
use crate::textprobe::Run;
use pf_client_core::menu_nav::{MenuEvent, PadBattery, PadInfo};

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

/// Change order at each size: the number it waits on, the prompt, then the row. Player 1's tag
/// and name sit under the prompt and above the hint bar, the open places carry no number, and
/// every word is inside the window.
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
        let bar = find(&runs, pf_l10n::console::console_change_order_keep());
        assert!(
            title.y1 < line.y0 && line.y1 < one.y0,
            "{size:?}: the row is under the copy"
        );
        assert!(
            one.y1 < name.y0 && name.y1 < bar.y0,
            "{size:?}: the name is under its tag"
        );
        assert!(one.x1 < w / 2.0, "{size:?}: Player 1 leads a centred row");
        assert!(
            !(runs.iter()).any(|r| r.y0 > line.y1 && (r.text == "2" || r.text == "3")),
            "{size:?}: an open place has no number"
        );
    }
}

/// The shell starts Change order when its screen comes on top. Back keeps the old order; OK
/// keeps the new one, and the old-order ask that follows it finds nothing to undo.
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
    for (leave, sent) in [
        (MenuEvent::Back, vec![ask("order_back")]),
        (
            MenuEvent::Confirm,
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
        s.handle_menu(leave);
        frames(&mut s, None, &pads);
        assert!(!matches!(s.stack.last(), Some(Screen::ChangeOrder(_))));
        assert_eq!(pad_actions(&s), sent);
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
