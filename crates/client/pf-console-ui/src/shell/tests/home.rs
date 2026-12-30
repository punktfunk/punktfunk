//! Home as a person sees it: under the bar and over the legend.

use super::bar::{console, draw, home};
use super::draw as draw_once;
use super::*;
use crate::screens::home::tests::gallery::{self, Pictures};
use pf_client_core::display_targets::{DisplayTarget, Target, Targets};
use pf_client_core::library::RunningGame;

/// Settled frames of `s`, whose titles have their pictures.
pub(super) fn settle(s: &mut Shell, d: &Dump, pictures: &mut Pictures) -> skia_safe::Surface {
    let mut surface = d.surface();
    let library = s.library.clone();
    for _ in 0..60 {
        pictures.serve(&library);
        draw(s, d, &mut surface, 2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    surface
}

/// A console on Home over [`gallery`]'s titles.
pub(super) fn with_titles(d: &Dump, bare: &[usize]) -> (Shell, ConsoleShared) {
    let (mut s, console) = console(home(), 4);
    d.ground(&mut s.settings);
    s.sync();
    s.library.set_games(&s.library.req(), gallery::games(bare));
    gallery::covers(&s.library);
    (s, console)
}

/// Titles that come while a person is on the bar leave them there, and Down goes to the one played
/// last.
#[test]
fn titles_that_come_leave_the_bar_its_focus() {
    let (mut s, _console) = console(home(), 1);
    let d = Dump::blind((1280, 800), None);
    let frames = |s: &mut Shell| draw(s, &d, &mut d.surface(), 40);
    frames(&mut s);
    s.handle_menu(MenuEvent::Move(MenuDir::Up));
    frames(&mut s);
    assert!(s.on_bar());
    s.library.set_games(&s.library.req(), gallery::games(&[]));
    frames(&mut s);
    assert!(s.on_bar());
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    frames(&mut s);
    let Some(Screen::Home(home)) = s.stack.last() else {
        panic!("Home is up");
    };
    let on = home.peek().focused().map(|on| on.0);
    assert_eq!(on, Some(format!("continue {}", gallery::id(0))));
}

/// The layout that a person picks in Settings is the one Home has, and it holds after a restart.
#[test]
fn the_layout_of_home_is_stored() {
    use crate::screens::home::layout::Layout;
    let store = std::sync::Arc::new(crate::store::SnapshotStore::new(
        pf_client_core::trust::Settings::default(),
        Vec::new(),
    ));
    let start = || {
        let mut options = test_options();
        options.store = Some(store.clone());
        let home = vec![Screen::Home(HomeScreen::new())];
        Shell::new(
            ConsoleShared::default(),
            LibraryShared::default(),
            ConsoleBus::default(),
            options,
            home,
        )
        .unwrap()
    };
    let mut s = start();
    assert_eq!(Layout::of(&s.settings), Layout::Rows);
    s.switch_tab(Tab::Settings);
    finish_motion(&mut s);
    draw_once(&mut s);
    press_until(&mut s, MenuEvent::Move(MenuDir::Down), "Home layout", |s| {
        let said = s.focus_announcement().unwrap_or_default();
        said.starts_with("Home layout, Rows")
    });
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    assert_eq!(Layout::of(&s.settings), Layout::Picture);
    assert_eq!(
        s.focus_announcement().as_deref(),
        Some("Home layout, Picture")
    );
    assert_eq!(Layout::of(&start().settings), Layout::Picture);
}

/// Over the gallery's titles in the picture layout.
pub(super) fn with_picture(d: &Dump, bare: &[usize]) -> (Shell, ConsoleShared) {
    let (mut s, console) = with_titles(d, bare);
    let extra = &mut s.settings.extra;
    extra.insert("home_layout".into(), "picture".into());
    (s, console)
}

/// The trays stand on the title's picture where the page does, and on the background elsewhere.
#[test]
fn only_a_picture_page_has_its_trays_on_the_picture() {
    let d = Dump::blind((1280, 800), None);
    for (on, (mut s, _console)) in [(1.0, with_picture(&d, &[])), (0.0, with_titles(&d, &[]))] {
        settle(&mut s, &d, &mut Pictures::default());
        assert!((s.blur.get().picture - on).abs() < 0.02, "{on}");
    }
}

/// The row with focus stands between the trays with its heading, in both layouts, from the first row on.
#[test]
fn a_row_with_focus_is_clear_of_the_trays() {
    let mut under = Vec::new();
    for (size, k) in [
        ((1280, 800), 1.0),
        ((710, 800), 1.0),
        ((960, 540), 0.9),
        ((780, 1688), 2.0),
    ] {
        let d = Dump::blind(size, Some(k));
        for (layout, (mut s, _console)) in [
            ("rows", with_titles(&d, &[])),
            ("picture", with_picture(&d, &[])),
        ] {
            let mut pictures = Pictures::default();
            settle(&mut s, &d, &mut pictures);
            for heading in [None, Some("Not played yet"), Some("Play again")] {
                if heading.is_some() {
                    s.handle_menu(MenuEvent::Move(MenuDir::Down));
                }
                let mut surface = settle(&mut s, &d, &mut pictures);
                crate::textprobe::begin();
                draw(&mut s, &d, &mut surface, 1);
                let said = crate::textprobe::end();
                let Some(Screen::Home(home)) = s.stack.last() else {
                    panic!("Home is up");
                };
                let at = home.peek().focused().expect("a title has focus").1;
                let named = said.iter().find(|r| Some(r.text.as_str()) == heading);
                assert_eq!(named.is_some(), heading.is_some(), "{heading:?}");
                let (top, foot) = s.reach.get();
                // All of it is on whole pixels.
                let from = (TOP_BAND * k) as f32 + top - 1.0;
                let to = size.1 as f32 - (BOTTOM_BAND * k) as f32 - foot + 1.0;
                let first = named.map_or(at.top, |r| r.y0);
                if first < from || at.bottom > to {
                    under.push(format!(
                        "{layout} {size:?} {heading:?}: {first} to {}, room {from} to {to}",
                        at.bottom
                    ));
                }
            }
        }
    }
    assert!(under.is_empty(), "{}", under.join("\n"));
}

type Start = fn(&Dump) -> (Shell, ConsoleShared);

/// Each kind of page that the bar stands over, with the bar's chips all there.
const PAGES: [(&str, Start); 3] = [
    ("rows", |d| with_sides(with_titles(d, &[]))),
    ("picture", |d| with_sides(with_picture(d, &[]))),
    ("pushed", |d| {
        let mut console = with_sides(with_titles(d, &[]));
        let rows = Screen::Customize(crate::view::Hosted::of(Default::default()));
        console.0.push_screen(rows);
        console
    }),
];

/// The run loop splits the window, so the controllers' chip opens the map.
fn with_sides(mut console: (Shell, ConsoleShared)) -> (Shell, ConsoleShared) {
    let sides = pf_client_core::sides::Sides::new(4);
    console.0.set_sides(&sides, sides.keyboard(), |_| None);
    console
}

/// A settled frame of `page` with focus on the bar's `chip`, or in the page, and the shell.
fn on_chip(d: &Dump, page: usize, chip: Option<&str>) -> (Shell, skia_safe::Surface) {
    let (mut s, _console) = PAGES[page].1(d);
    let blind = Dump::blind((1280, 800), None);
    settle(&mut s, &blind, &mut Pictures::default());
    if let Some(chip) = chip {
        s.note_input_source(crate::console::InputSource::Pad);
        assert!(s.enter_bar() && s.picture.go_to(chip), "{chip}");
    }
    settle(&mut s, &blind, &mut Pictures::default());
    let mut surface = d.surface();
    draw(&mut s, d, &mut surface, 1);
    (s, surface)
}

/// The px round `at`, as far as the focus plate stands past it.
fn ring(at: skia_safe::Rect, out: f64) -> Vec<(i32, i32)> {
    let own = at.round();
    let all = at.with_outset((out as f32, out as f32)).round();
    let inside = |x, y| (own.left..own.right).contains(&x) && (own.top..own.bottom).contains(&y);
    let row = |y| (all.left..all.right).map(move |x| (x, y));
    let px = (all.top..all.bottom).flat_map(row);
    px.filter(|(x, y)| !inside(*x, *y)).collect()
}

/// Focus on a chip in the bar is seen: round the chip the picture is not what it is without.
#[test]
fn focus_in_the_bar_is_seen() {
    let d = Dump::probe((1280, 800), None);
    let mut hidden = Vec::new();
    for (page, (name, _)) in PAGES.iter().enumerate() {
        let (_, mut without) = on_chip(&d, page, None);
        let without = without.image_snapshot();
        for chip in ["pads", "host", "person"] {
            let (s, mut with) = on_chip(&d, page, Some(chip));
            let with = with.image_snapshot();
            let at = s.picture.place(chip).expect("the chip stands");
            let ring = ring(at, crate::theme::space::CHIP_OUTSET * s.last_k);
            let red = |of: &skia_safe::Image, px| of.peek_pixels().unwrap().get_color(px).r();
            let differs = |px: &&(i32, i32)| red(&with, **px).abs_diff(red(&without, **px)) > 6;
            let seen = ring.iter().filter(differs).count();
            if seen * 2 < ring.len() {
                hidden.push(format!("{name} {chip}: {seen} of {} px", ring.len()));
            }
        }
    }
    assert!(hidden.is_empty(), "{hidden:#?}");
}

/// Focus on each of the bar's chips, for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_bar_focus() {
    let d = Dump::from_env((1280, 800));
    for (page, chip) in [(0, "pads"), (1, "host"), (2, "person")] {
        let (_, mut surface) = on_chip(&d, page, Some(chip));
        d.save(&mut surface, &format!("focus-{chip}"));
    }
}

pub(super) fn save(s: &mut Shell, d: &Dump, name: &str) {
    let mut surface = settle(s, d, &mut Pictures::default());
    d.save(&mut surface, name);
}

/// Home's two layouts for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_home() {
    let d = Dump::from_env((1280, 800));
    save(&mut with_titles(&d, &[]).0, &d, "home-rows");
    save(&mut with_picture(&d, &[]).0, &d, "home-picture");
}

/// What else Home shows, and the list of its rows.
#[test]
#[ignore]
fn dump_home_more() {
    let d = Dump::from_env((1280, 800));
    let go = |s: &mut Shell, to: MenuDir| _ = s.handle_menu(MenuEvent::Move(to));
    let (mut s, _console) = with_titles(&d, &[]);
    settle(&mut s, &d, &mut Pictures::default());
    go(&mut s, MenuDir::Down);
    go(&mut s, MenuDir::Down);
    save(&mut s, &d, "home-rows-down");
    go(&mut s, MenuDir::Down);
    save(&mut s, &d, "home-rows-collections");
    go(&mut s, MenuDir::Left);
    go(&mut s, MenuDir::Down);
    save(&mut s, &d, "home-rows-launchers");

    let (mut s, _console) = with_picture(&d, &[]);
    settle(&mut s, &d, &mut Pictures::default());
    go(&mut s, MenuDir::Down);
    save(&mut s, &d, "home-picture-down");
    let (mut s, _console) = with_picture(&d, &[0]);
    save(&mut s, &d, "home-picture-cover");
    go(&mut s, MenuDir::Left);
    save(&mut s, &d, "home-picture-desktop");

    let (mut s, console) = console(home(), 1);
    d.ground(&mut s.settings);
    let found = |mut h: HostRow| {
        (h.saved, h.paired, h.online, h.last_used) = (false, false, true, None);
        h
    };
    console.set_hosts([2, 0].map(|i| found(hosts()[i].clone())).into());
    save(&mut s, &d, "home-first");
    let mut asleep = hosts()[1].clone();
    asleep.last_used = Some(1);
    console.set_hosts(vec![asleep]);
    save(&mut s, &d, "home-asleep");

    let (mut s, _console) = with_titles(&d, &[]);
    for i in [2, 5, 7, 9, 11] {
        crate::library::toggle_favorite(&mut s.settings, "aa11", &gallery::id(i));
    }
    let rows = Screen::Customize(crate::view::Hosted::of(Default::default()));
    s.push_screen(rows);
    settle(&mut s, &d, &mut Pictures::default());
    go(&mut s, MenuDir::Down);
    save(&mut s, &d, "home-editor");
}

/// Over a dozen titles, one of which runs on the host without play numbers. `pins` are presets that are
/// pinned to the host, which then streams its TV to this device.
fn with_running(d: &Dump, pins: &[&str]) -> (Shell, ConsoleShared) {
    let (mut s, console) = with_titles(d, &[]);
    let mut games = gallery::games(&[]);
    games.truncate(13);
    for i in [4, 9, 11] {
        games[i].stats = None;
    }
    s.library.set_games(&s.library.req(), games);
    s.library.set_running(&[RunningGame {
        app_id: Some(gallery::id(3)),
        state: "running".into(),
        endable: true,
        ..serde_json::from_str("{}").unwrap()
    }]);
    let mut hosts = s.hosts.clone();
    hosts[0].running = "Tin Astronaut".into();
    hosts[0].screens = (!pins.is_empty()).then(|| Targets {
        yours: Some(DisplayTarget::Monitor("HDMI-A-1".into())),
        targets: vec![Target {
            id: "HDMI-A-1".into(),
            label: "Living Room TV".into(),
            ..Target::default()
        }],
        ..Targets::default()
    });
    let desk = hosts[0].clone();
    hosts.extend(pins.iter().enumerate().map(|(i, name)| HostRow {
        key: format!("aa11\0p{i}"),
        pin: Some(crate::model::PresetChip {
            id: format!("p{i}"),
            name: (*name).into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        }),
        ..desk.clone()
    }));
    console.set_hosts(hosts);
    s.sync();
    (s, console)
}

/// Home while a title runs on the host, in both layouts, with focus on that and on the desktop.
#[test]
#[ignore]
fn dump_home_running() {
    let d = Dump::from_env((1280, 800));
    let left = |s: &mut Shell| _ = s.handle_menu(MenuEvent::Move(MenuDir::Left));
    for layout in ["rows", "picture"] {
        let (mut s, _console) = with_running(&d, &[]);
        let extra = &mut s.settings.extra;
        extra.insert("home_layout".into(), layout.into());
        save(&mut s, &d, &format!("{layout}-running"));
        left(&mut s);
        save(&mut s, &d, &format!("{layout}-desktop"));
    }
    let (mut s, _console) = with_running(&d, &[]);
    s.settings.ui_palette = "paper".into();
    save(&mut s, &d, "rows-paper");
    let (mut s, _console) = with_running(&d, &[LONG]);
    settle(&mut s, &d, &mut Pictures::default());
    left(&mut s);
    save(&mut s, &d, "rows-preset");
}

/// The name of a preset, of 40 letters.
const LONG: &str = "Bedroom projector at 4K with HDR and 5.1";

/// The picture layout with tiles that look alike, with focus on a title and on one of those, and the rows
/// of a person who shares the host with another one.
#[test]
#[ignore]
fn dump_home_own() {
    let d = Dump::from_env((1280, 800));
    let (mut s, _console) = with_running(&d, &["Handheld", LONG]);
    let extra = &mut s.settings.extra;
    extra.insert("home_layout".into(), "picture".into());
    save(&mut s, &d, "picture-presets-title");
    s.handle_menu(MenuEvent::Move(MenuDir::Left));
    save(&mut s, &d, "picture-presets-preset");
    let (mut s, _console) = with_titles(&d, &[]);
    let titles = gallery::shared_box(Some(gallery::MARA));
    s.library.set_games(&s.library.req(), titles);
    save(&mut s, &d, "rows-mara");
}
