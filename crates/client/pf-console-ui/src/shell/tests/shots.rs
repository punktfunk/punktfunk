use super::*;
use crate::screens::home::tests::gallery;
use crate::screens::library::{Filter, Msg};
use crate::screens::settings::rows::{RowId, Section};
use pf_client_core::library::{ArtKind, Artwork, GameStats};

/// Ignored eyeball dump of every console screen, as `scripts/console-dump.sh` runs it.
/// `PF_CONSOLE_DUMP=<dir>` is the output folder, `PF_DUMP_SIZE=<W>x<H>` the surface in pixels
/// (1280x800 when unset) and `PF_DUMP_SCALE=<k>` the scale (the shell's rule on the height when
/// unset). CPU raster: SkSL aurora, layers, and text run without a GPU.
#[test]
#[ignore]
fn dump_console_screens() {
    let d = Dump::from_env((1280, 800));
    let fonts = crate::theme::build_fonts().unwrap();
    let pads: Vec<PadInfo> = Vec::new();
    let mut dump = |shell: &mut Shell, frames: usize, sleep_ms: u64, name: &str, pad: bool| {
        // Fixed step = sleep + ~4 ms raster, so two dumps compare independent of load.
        let step = sleep_ms as f64 / 1000.0 + 0.004;
        shell.fake_clock = Some((shell.fake_clock.map_or(0.0, |(t, _)| t), step));
        let mut surface = d.surface();
        for _ in 0..frames {
            shell.render_in(
                surface.canvas(),
                &d.viewport(),
                &fonts,
                pad.then_some("Xbox Wireless Controller"),
                pad.then_some(GamepadPref::Xbox360),
                &pads,
            );
            std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
        }
        d.save(&mut surface, name);
    };
    // A window three fifths as high, so the rows overflow into both bands.
    let mut short = |shell: &mut Shell, name: &str| {
        let viewport = crate::console::Viewport {
            height: d.h as u32 * 3 / 5,
            ..d.viewport()
        };
        let mut surface = skia_safe::surfaces::raster_n32_premul((d.w, d.h * 3 / 5)).unwrap();
        for _ in 0..60 {
            shell.render_in(surface.canvas(), &viewport, &fonts, None, None, &pads);
        }
        d.save(&mut surface, name);
    };
    dump_walk(&mut dump, &mut short);
}

/// The dump's walk at one frame a step, nothing saved: a tab or row that moves fails here, at
/// the step that lost its target. The sink seats each transition the dump's frames would
/// settle, and skips the backdrop, whose CPU shader is most of a frame's time.
#[test]
fn the_dump_walk_reaches_every_screen() {
    let fonts = crate::theme::build_fonts().unwrap();
    let frame = |shell: &mut Shell, h: i32, pad: bool| {
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, h)).unwrap();
        let name = pad.then_some("Xbox Wireless Controller");
        let pref = pad.then_some(GamepadPref::Xbox360);
        shell.render(surface.canvas(), 1280, h as u32, &fonts, name, pref, &[]);
        finish_motion(shell);
    };
    let mut dump = |shell: &mut Shell, _: usize, sleep_ms: u64, _: &str, pad: bool| {
        let step = sleep_ms as f64 / 1000.0 + 0.004;
        shell.fake_clock = Some((shell.fake_clock.map_or(0.0, |(t, _)| t), step));
        frame(shell, 800, pad);
    };
    crate::textprobe::set_bare(true);
    dump_walk(&mut dump, &mut |shell, _| frame(shell, 480, false));
    crate::textprobe::set_bare(false);
}

/// Every console screen in turn. `dump` takes a shell, a frame count, a sleep per frame, a
/// name and whether a pad is in hand; `short` draws Settings on a short window. Each step
/// reaches its screen, row or card by what it is, never by a count of presses.
pub(super) fn dump_walk(
    dump: &mut dyn FnMut(&mut Shell, usize, u64, &str, bool),
    short: &mut dyn FnMut(&mut Shell, &str),
) {
    let (mut s, console, library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.sync();
    library.set_games(&library.req(), gallery::games(&[]));
    gallery::covers(&library);
    let (left, right) = (
        MenuEvent::Move(MenuDir::Left),
        MenuEvent::Move(MenuDir::Right),
    );
    dump(&mut s, 40, 8, "01-home", true);
    // The focus plate between two covers, then landed with the sweep on its rim.
    s.handle_menu(right);
    dump(&mut s, 6, 8, "01c-home-plate-travel", true);
    dump(&mut s, 44, 8, "01d-home-plate-sweep", true);
    press_until(&mut s, left, "the desktop", |s| {
        let Some(Screen::Home(h)) = s.stack.last() else {
            return false;
        };
        (h.peek().focused()).is_some_and(|on| on.0.contains("desktop"))
    });
    dump(&mut s, 40, 8, "_settle-plate", true);

    // Y on the desktop: the host's options.
    s.handle_menu(MenuEvent::Secondary);
    dump(&mut s, 40, 8, "01b-host-options", true);
    press_until(&mut s, MenuEvent::Move(MenuDir::Down), "Details", |s| {
        let Some(Screen::CardMenu(menu)) = s.stack.last_mut() else {
            return false;
        };
        menu.tree().focused().is_some_and(|on| on.0 == "Details")
    });
    s.handle_menu(MenuEvent::Confirm);
    dump(&mut s, 40, 8, "01f-host-details", true);
    s.handle_menu(MenuEvent::Back);
    dump(&mut s, 20, 8, "_settle0", true);
    // Up from the first row: the plate on the current tab.
    s.handle_menu(MenuEvent::Move(MenuDir::Up));
    assert!(s.strip_focus, "Up from the first row reaches the tabs");
    dump(&mut s, 40, 8, "01e-strip", true);
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    dump(&mut s, 20, 8, "_settle-strip", true);

    // A few fast frames land around p ≈ 0.4 — both layers visible.
    s.switch_tab(Tab::Settings);
    dump(&mut s, 3, 25, "02-transition", true);
    dump(&mut s, 40, 8, "03-settings", true);

    // Palettes are set by id, not Confirm counts, so reordering the table cannot shoot the
    // wrong one. Accent, ink and scrim move together: pale palettes need dark text on them.
    focus_row(&mut s, Section::General, RowId::Palette);
    // Confirm on Background: the cards. A pick recolours the field behind them.
    s.handle_menu(MenuEvent::Confirm);
    dump(&mut s, 40, 8, "03d-background", true);
    focus_palette(&mut s, MenuDir::Right, "the Void card", |p| p.id == "void");
    s.handle_menu(MenuEvent::Confirm);
    dump(&mut s, 40, 8, "03e-background-pick", true);
    // Down onto a pale card: ink and scrims flip live.
    focus_palette(&mut s, MenuDir::Down, "a pale card", |p| p.light);
    s.handle_menu(MenuEvent::Confirm);
    dump(&mut s, 40, 8, "03f-background-pale", true);
    s.handle_menu(MenuEvent::Back);
    dump(&mut s, 20, 8, "_settle-background", true);
    for id in [
        "violet", "oled", "crimson", "midnight", "paper", "coral", "sky",
    ] {
        s.settings.ui_palette = id.to_string();
        dump(&mut s, 40, 8, &format!("03-settings-{id}"), true);
    }
    // Deep in the longest section: the rows run on under the strips, blurring as they go.
    s.settings.ui_palette = "violet".to_string();
    focus_row(&mut s, Section::General, RowId::ResetSettings);
    short(&mut s, "03b-settings-blur");
    focus_row(&mut s, Section::General, RowId::ReduceMotion);
    short(&mut s, "03c-settings-blur-mid");
    // Home at full contrast under a few palettes: the backdrop's loudest form.
    s.switch_tab(Tab::Hosts);
    dump(&mut s, 20, 8, "_settle", true);
    for id in ["dusk", "coral", "paper"] {
        s.settings.ui_palette = id.to_string();
        dump(&mut s, 40, 8, &format!("01-home-{id}"), true);
    }
    s.settings.ui_palette = "violet".to_string();
    dump(&mut s, 20, 8, "_settle2", true);

    // The first start: a host that was found, and Add host with the keyboard tray. No pad there, so
    // the glyphs are the keyboard's.
    let (mut first, found, _) = shell(vec![Screen::Home(HomeScreen::new())]);
    found.set_hosts(hosts().split_off(2));
    dump(&mut first, 40, 8, "01i-home-first-start", true);
    first.handle_menu(MenuEvent::Secondary);
    dump(&mut first, 40, 8, "04-addhost", false);
    first.handle_menu(MenuEvent::Confirm); // open the Name keyboard
    for ev in [
        MenuEvent::Move(MenuDir::Down),
        MenuEvent::Confirm,
        MenuEvent::Confirm,
    ] {
        first.handle_menu(ev);
    }
    dump(&mut first, 40, 8, "05-addhost-keyboard", false);

    first.handle_menu(MenuEvent::Back); // close keyboard
    first.handle_menu(MenuEvent::Back); // leave add-host
    dump(&mut first, 40, 8, "_back2", true);
    first.handle_menu(MenuEvent::Confirm);
    dump(&mut first, 40, 8, "06-pair", true);

    library.set_games(
        &library.req(),
        [
            "Hades II",
            "Elden Ring",
            "Hollow Knight",
            "Baldur's Gate 3",
            "Celeste",
            "Deep Rock Galactic",
            "Portal 2",
        ]
        .iter()
        .enumerate()
        .map(|(i, t)| crate::library::LibraryGame {
            id: format!("steam:{i}"),
            title: (*t).to_string(),
            store: "steam".into(),
            ..Default::default()
        })
        .collect(),
    );
    // Two rows down.
    {
        let console7 = ConsoleShared::default();
        console7.set_hosts(hosts());
        let home = vec![Screen::Home(HomeScreen::new())];
        let bus7 = ConsoleBus::default();
        let titles = LibraryShared::default();
        let mut s7 = Shell::new(console7, titles.clone(), bus7, test_options(), home).unwrap();
        s7.sync();
        titles.set_games(&titles.req(), gallery::games(&[]));
        gallery::covers(&titles);
        dump(&mut s7, 80, 8, "_01g-settle", true);
        let down = MenuEvent::Move(MenuDir::Down);
        s7.handle_menu(down);
        dump(&mut s7, 40, 8, "01g-home-second-row", true);
        s7.handle_menu(down);
        dump(&mut s7, 40, 8, "01h-home-third-row", true);
    }

    // Fresh shell per scene: entrance and bar focus are per-shell and cannot be rewound.
    // The coverflow, which these scenes were drawn against; the Games tab has its own.
    let shelf_shell = || {
        let console2 = ConsoleShared::default();
        console2.set_hosts(hosts());
        let mut shell = Shell::new(
            console2,
            library.clone(),
            ConsoleBus::default(),
            test_options(),
            vec![
                Screen::Home(HomeScreen::new()),
                Screen::Library(LibraryScreen::new(&hosts()[0])),
            ],
        )
        .unwrap();
        shell.settings.library_view = "shelf".into();
        shell
    };
    let (up, down, right) = (
        MenuEvent::Move(MenuDir::Up),
        MenuEvent::Move(MenuDir::Down),
        MenuEvent::Move(MenuDir::Right),
    );
    let mut s2 = shelf_shell();
    dump(&mut s2, 80, 8, "_07-settle", true);
    on_shelf(&mut s2, right, "Hollow Knight", |on| on == "steam:2");
    dump(&mut s2, 40, 8, "07-library", true);

    // The launch hold, mid-flight and settled. Confirm on a settled shelf raises it, so
    // these two frames are the cover leaving its tile and the screen it lands on — the
    // one sequence a still cannot show by itself.
    {
        let mut s5 = shelf_shell();
        dump(&mut s5, 80, 8, "_07d-arrive", true);
        on_shelf(&mut s5, right, "Elden Ring", |on| on == "steam:1");
        dump(&mut s5, 80, 8, "_07d-settle", true);
        s5.handle_menu(MenuEvent::Confirm);
        assert!(
            s5.holds_stream(),
            "Confirm on Elden Ring raises the launch hold"
        );
        // ~90 ms in: the spring is a third of the way over and a third of the way round.
        dump(&mut s5, 3, 30, "07d-launch-hold-flight", true);
        dump(&mut s5, 40, 16, "07e-launch-hold", true);
        s5.session_streaming();
        dump(&mut s5, 20, 16, "07f-launch-hold-streaming", true);
    }

    // Focus on a pill over the titles, on both palette poles.
    for (name, palette) in [
        ("07c-library-bar", "violet"),
        ("07c-library-bar-sky", "sky"),
    ] {
        let mut s4 = shelf_shell();
        s4.settings.ui_palette = palette.to_string();
        dump(&mut s4, 80, 8, "_07c-settle", true);
        on_shelf(&mut s4, up, "the filters", |on| on.starts_with('\0'));
        dump(&mut s4, 20, 8, name, true);
    }

    // The Games tab's grid: two played titles, a favorite, a launcher. Then Home rows, a row picked up.
    {
        let games_lib = LibraryShared::default();
        let played = |ago: u64| {
            Some(pf_client_core::library::GameStats {
                last_played_unix_ms: *crate::screens::NOW_MS - ago,
                ..Default::default()
            })
        };
        let titles = [
            "Steam",
            "Hades II",
            "Elden Ring",
            "Hollow Knight",
            "Celeste",
            "Tunic",
        ];
        let mut list: Vec<crate::library::LibraryGame> = (titles.iter().enumerate())
            .map(|(i, t)| crate::library::LibraryGame {
                id: format!("steam:{i}"),
                title: (*t).to_string(),
                store: "steam".into(),
                launcher: i == 0,
                icon: if i == 0 {
                    "steam".into()
                } else {
                    String::new()
                },
                ..Default::default()
            })
            .collect();
        list[2].stats = played(2 * 3_600_000);
        list[3].stats = played(3 * 86_400_000);
        games_lib.set_games(&games_lib.req(), list);
        let console6 = ConsoleShared::default();
        console6.set_hosts(hosts());
        let mut s6 = Shell::new(
            console6,
            games_lib,
            ConsoleBus::default(),
            test_options(),
            vec![
                Screen::Home(HomeScreen::new()),
                Screen::Library(LibraryScreen::new(&hosts()[0])),
            ],
        )
        .unwrap();
        crate::library::toggle_favorite(&mut s6.settings, &hosts()[0].fp_hex, "steam:4");
        dump(&mut s6, 80, 8, "_07g-settle", true);
        dump(&mut s6, 40, 8, "07g-games-tab", true);
        let rows = crate::screens::library::Customize::default();
        s6.push_screen(Screen::Customize(Hosted::of(rows)));
        finish_motion(&mut s6);
        draw(&mut s6);
        press_until(&mut s6, down, "Favorites in Home rows", |s| {
            let Some(Screen::Customize(c)) = s.stack.last_mut() else {
                return false;
            };
            c.tree().focused().is_some_and(|(id, _)| id == "favorites")
        });
        s6.handle_menu(MenuEvent::Confirm); // pick it up
        dump(&mut s6, 40, 8, "07h-customize", true);
    }

    let collections = |s: &mut Shell| {
        let (mut ctx, top) = s.ctx_and_top();
        let Screen::Library(l) = top else {
            panic!("Games is on top");
        };
        let mut fx = crate::screens::Outbox::default();
        l.tell(Msg::Narrow(Filter::Collections), &mut ctx, &mut fx);
    };
    // Covers are shared across screens by host and title, so this scene runs before any scene
    // pushes art: the tiles as titles without a picture leave them.
    {
        let (mut s3, _c3, _l3) = collections_shell_no_art();
        s3.settings.ui_palette = "sky".to_string();
        dump(&mut s3, 12, 8, "_noart-settle", true);
        collections(&mut s3);
        dump(&mut s3, 40, 8, "07b-collections-noart", true);
    }
    // Art goes in before the list, as the fake-library hook does, and the settle frames
    // decode it: these scenes are about the collection tile, not the entrance.
    for (name, palette) in [
        ("07b-collections", "violet"),
        ("07b-collections-sky", "sky"),
    ] {
        let (mut s3, _c3, _l3) = collections_shell();
        s3.settings.ui_palette = palette.to_string();
        dump(&mut s3, 12, 8, &format!("_{name}-decode"), true);
        collections(&mut s3);
        dump(&mut s3, 40, 8, name, true);
    }

    console.set_wake(Some(WakeStatus {
        req: Default::default(),
        key: "bb22".into(),
        name: "Office Tower".into(),
        seconds: 12,
        timed_out: false,
        online: false,
        then_connect: true,
    }));
    dump(&mut s, 10, 8, "08-waking", true);
    console.set_wake(Some(WakeStatus {
        req: Default::default(),
        key: "bb22".into(),
        name: "Office Tower".into(),
        seconds: 90,
        timed_out: true,
        online: false,
        then_connect: true,
    }));
    dump(&mut s, 10, 8, "08b-wake-timed-out", true);
    console.set_wake(None);
    s.set_connecting(Some("Elden Ring".into()));
    dump(&mut s, 10, 8, "09-connecting", true);
    s.set_connecting(None);
    s.session_ended(pf_client_core::connect::ConnectOutcome::ConnectFailed(
        "Connection timed out".into(),
    ));
    dump(&mut s, 10, 8, "10-toast", true);

    // Android + keys: OK/↩ badges, section pointer, hidden Y/X, remote chip. Platform
    // flip is legends-only; the stack was built desktop.
    assert!(matches!(s.stack.as_slice(), [Screen::Home(_)]));
    s.device.platform = crate::platform::Platform::Android;
    s.note_input_source(crate::console::InputSource::Keys);
    dump(&mut s, 40, 8, "11-home-remote", false);
    s.switch_tab(Tab::Settings);
    dump(&mut s, 40, 8, "11b-settings-remote", false);
}

/// Walks Settings to row `id` of `section`, through the section strip when another shows.
pub(super) fn focus_row(s: &mut Shell, section: Section, id: RowId) {
    let showing = |s: &Shell| match s.stack.last() {
        Some(Screen::Settings(st)) => st.section_for_test() == section,
        _ => false,
    };
    for _ in 0..crate::screens::settings::rows::TAB_COUNT {
        if showing(s) {
            break;
        }
        next_section(s);
    }
    assert!(showing(s), "Settings never showed {section:?}");
    // Where that row is in the section, and where the one with focus is.
    let places = |s: &mut Shell| {
        let (ctx, top) = s.ctx_and_top();
        let Screen::Settings(st) = top else {
            unreachable!("Settings is on top")
        };
        let (ids, on) = (st.row_ids(&ctx), st.row(&ctx));
        [Some(id), on].map(|row| ids.iter().position(|r| Some(*r) == row))
    };
    let [row, on] = places(s);
    assert!(row.is_some(), "{section:?} shows no {id:?} row");
    let dir = if row > on { MenuDir::Down } else { MenuDir::Up };
    press_until(s, MenuEvent::Move(dir), &format!("the {id:?} row"), |s| {
        let [row, on] = places(s);
        row == on
    });
}

/// Focuses the first background card `want` accepts, at any column count. It presses `along`
/// until the card is focused or the focus stops, steps one card across, and goes back the way
/// it came.
fn focus_palette(
    s: &mut Shell,
    along: MenuDir,
    target: &str,
    want: impl Fn(&crate::palette::Palette) -> bool,
) {
    let focused = |s: &mut Shell| match s.stack.last_mut() {
        Some(Screen::Style(p)) => {
            let on = p.tree().focused().expect("a card has focus").0;
            let mut all = crate::palette::PALETTES.iter();
            all.find(|p| p.id == on).expect("a palette's card")
        }
        _ => panic!("the background cards are not on top"),
    };
    let press = |s: &mut Shell, dir: MenuDir| {
        let before = focused(s).id;
        s.handle_menu(MenuEvent::Move(dir));
        focused(s).id != before
    };
    let (across, mut dir) = match along {
        MenuDir::Left | MenuDir::Right => (MenuDir::Down, along),
        _ => (MenuDir::Right, along),
    };
    for _ in 0..crate::palette::PALETTES.len() {
        while !want(focused(s)) && press(s, dir) {}
        if want(focused(s)) {
            return;
        }
        assert!(press(s, across), "{target} is on no background card");
        dir = match dir {
            MenuDir::Left => MenuDir::Right,
            MenuDir::Right => MenuDir::Left,
            MenuDir::Up => MenuDir::Down,
            MenuDir::Down => MenuDir::Up,
        };
    }
    assert!(want(focused(s)), "{target} is on no background card");
}

/// Presses `ev` until what has focus on Games is called what `want` accepts.
fn on_shelf(s: &mut Shell, ev: MenuEvent, target: &str, want: impl Fn(&str) -> bool) {
    press_until(s, ev, target, |s| {
        let Some(Screen::Library(l)) = s.stack.last() else {
            return false;
        };
        l.peek().focused().is_some_and(|(id, _)| want(&id))
    });
}

/// The profile picker and the saved pick's face on the host card, at `PF_DUMP_SIZE` (1280x800
/// when unset) and `PF_DUMP_SCALE`. The small PIN frame keeps 800x600, where the console's scale
/// bottoms out.
/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui -- --ignored dump_profiles`.
#[test]
#[ignore]
fn dump_profiles() {
    let d = Dump::from_env((1280, 800));
    let fonts = crate::theme::build_fonts().unwrap();
    let library = LibraryShared::default();
    let dump_at = |shell: &mut Shell,
                   frames: usize,
                   name: &str,
                   viewport: &crate::console::Viewport| {
        shell.fake_clock = Some((shell.fake_clock.map_or(0.0, |(t, _)| t), 0.012));
        let mut surface =
            skia_safe::surfaces::raster_n32_premul((viewport.width as i32, viewport.height as i32))
                .unwrap();
        for _ in 0..frames {
            let pad = Some("Xbox Wireless Controller");
            let pref = Some(GamepadPref::Xbox360);
            shell.render_in(surface.canvas(), viewport, &fonts, pad, pref, &[]);
        }
        d.save(&mut surface, name);
    };
    let dump =
        |shell: &mut Shell, frames: usize, name: &str| dump_at(shell, frames, name, &d.viewport());
    // Down until the focus names Remember, the motion drawn between presses on a stopped clock.
    let to_remember = |shell: &mut Shell| {
        let clock = shell.fake_clock;
        let remember = pf_l10n::console::console_profile_remember_off_a11y().to_string();
        let viewport = d.viewport();
        let size = (viewport.width as i32, viewport.height as i32);
        let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
        for _ in 0..8 {
            if shell.focus_announcement().as_deref() == Some(remember.as_str()) {
                shell.fake_clock = clock;
                return;
            }
            shell.handle_menu(MenuEvent::Move(MenuDir::Down));
            for _ in 0..20 {
                shell.render_in(surface.canvas(), &viewport, &fonts, None, None, &[]);
            }
        }
        panic!("Down never reached Remember");
    };
    // Who plays: the saved pick's face on the card, then the picker its connect raises
    // because the box no longer lists it.
    {
        use crate::model::ProfilesAnswer;
        use pf_client_core::profiles::{ListedProfile, ProfilePick, Seat, SeatState};
        let console8 = ConsoleShared::default();
        let mut rows = hosts();
        rows[0].profile = Some(ProfilePick {
            id: "theo".into(),
            display_name: "Theo".into(),
            remember: true,
            ..Default::default()
        });
        console8.set_hosts(rows.clone());
        let mut opts = test_options();
        opts.profiles = true;
        let home = vec![Screen::Home(HomeScreen::new())];
        let mut s8 = Shell::new(
            console8.clone(),
            library.clone(),
            ConsoleBus::default(),
            opts,
            home,
        )
        .unwrap();
        dump(&mut s8, 40, "01i-home-profile");
        let seat = |state, detail: Option<&str>, occupant: Option<&str>, steam| {
            Some(Seat {
                state,
                detail: detail.map(Into::into),
                occupant: occupant.map(Into::into),
                steam_sign_in: steam,
                ..Default::default()
            })
        };
        let p = |id: &str, name: &str, accent: Option<&str>, seat| ListedProfile {
            id: id.into(),
            display_name: name.into(),
            accent: accent.map(Into::into),
            seat,
            ..Default::default()
        };
        let listed = vec![
            p("own", "Ben", Some("#4F7DF2"), None),
            p(
                "mia",
                "Mia Rossi",
                Some("#F2A65A"),
                seat(SeatState::Ready, None, None, Some(true)),
            ),
            p(
                "kid",
                "Kid",
                Some("#5AC18E"),
                seat(SeatState::Occupied, None, Some("Ben's Apple TV"), None),
            ),
            p(
                "guest",
                "Guest",
                None,
                seat(SeatState::Starting, None, None, None),
            ),
            p(
                "ana",
                "Ana",
                Some("#E9E2D0"),
                seat(
                    SeatState::Unavailable,
                    Some("Needs seats turned on"),
                    None,
                    None,
                ),
            ),
        ];
        let answer = ProfilesAnswer::Listed(listed.clone());
        s8.start_connect(crate::screens::ConnectIntent::to_host(&rows[0], None));
        console8.set_profiles("aa11", ProfilesAnswer::Listed(listed));
        dump(&mut s8, 40, "12-profiles");
        s8.handle_menu(MenuEvent::Move(MenuDir::Right));
        s8.handle_menu(MenuEvent::Move(MenuDir::Right));
        dump(&mut s8, 40, "12b-profiles-focus");
        to_remember(&mut s8);
        s8.handle_menu(MenuEvent::Confirm);
        dump(&mut s8, 40, "12c-profiles-remember");

        // The card's verb names who plays; it opens the switch, Ask every time last.
        s8.handle_menu(MenuEvent::Back);
        finish_motion(&mut s8);
        s8.profiles.learn("aa11", &answer);
        s8.handle_menu(MenuEvent::Move(MenuDir::Down));
        for _ in 0..2 {
            s8.handle_menu(MenuEvent::Move(MenuDir::Right));
        }
        dump(&mut s8, 40, "01j-home-profile-verb");
        s8.handle_menu(MenuEvent::Confirm);
        dump(&mut s8, 40, "12d-profiles-switch");

        // Who plays over the Games tab.
        let mut s9 = Shell::new(
            console8.clone(),
            library.clone(),
            ConsoleBus::default(),
            test_options(),
            vec![Screen::Library(LibraryScreen::new(&rows[0]))],
        )
        .unwrap();
        s9.profiles.learn("aa11", &answer);
        dump(&mut s9, 60, "_13-settle");
        let who = crate::screens::profiles::ProfilesScreen::switch(&rows[0], &s9.profiles);
        s9.push_screen(Screen::Profiles(Hosted::of(who.unwrap())));
        dump(&mut s9, 40, "13b-profiles-over-games");

        // A locked profile's PIN, two digits in, on its number pad; then at 800×600, where the
        // console's scale bottoms out.
        let mut opts = test_options();
        opts.profiles = true;
        opts.prompts_unlock = true;
        let home = vec![Screen::Home(HomeScreen::new())];
        let bus = ConsoleBus::default();
        let mut s10 = Shell::new(console8.clone(), library.clone(), bus, opts, home).unwrap();
        s10.start_connect(crate::screens::ConnectIntent::to_host(&rows[0], None));
        let kid = ListedProfile {
            unlock: pf_client_core::profiles::UnlockNeed::Pin,
            ..p("kid", "Kid", Some("#5AC18E"), None)
        };
        console8.set_profiles("aa11", ProfilesAnswer::Listed(vec![kid]));
        dump(&mut s10, 40, "_14-settle");
        s10.handle_menu(MenuEvent::Confirm);
        s10.text_input("24");
        dump(&mut s10, 40, "14-unlock-pin-keyboard");
        let small = crate::console::Viewport::plain(800, 600);
        dump_at(&mut s10, 40, "14b-unlock-pin-keyboard-small", &small);
    }
}

/// Hide for me on a locked profile's device: the game menu with its entry, the shelf once the
/// host took it, the hidden titles, one shown again, and the list empty, at `PF_DUMP_SIZE`
/// (1280x800 when unset) and `PF_DUMP_SCALE`.
/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_hide_for_me`.
#[test]
#[ignore]
fn dump_hide_for_me() {
    use crate::library::LibraryGame;
    use crate::model::{HiddenAnswer, HideAnswer, ProfilesAnswer, RequestKey};
    use pf_client_core::hide::Outcome;
    use pf_client_core::profiles::{ListedProfile, ProfilePick};
    let d = Dump::from_env((1280, 800));
    fake_home();
    let fonts = crate::theme::build_fonts().unwrap();
    let dump = |shell: &mut Shell, frames: usize, name: &str| {
        shell.fake_clock = Some((shell.fake_clock.map_or(0.0, |(t, _)| t), 1.0 / 60.0));
        let mut surface = d.surface();
        for _ in 0..frames {
            let pad = Some("Xbox Wireless Controller");
            let pref = Some(GamepadPref::Xbox360);
            shell.render_in(surface.canvas(), &d.viewport(), &fonts, pad, pref, &[]);
        }
        d.save(&mut surface, name);
    };
    let game = |i: usize, title: &str| LibraryGame {
        id: format!("steam:{i}"),
        title: title.into(),
        store: "steam".into(),
        ..Default::default()
    };
    let shelf = [
        "Hades II",
        "Celeste",
        "Hollow Knight",
        "Tunic",
        "Portal 2",
        "Outer Wilds",
        "Stardew Valley",
        "Inside",
    ];
    let mut rows = hosts();
    rows[0].profile = Some(ProfilePick {
        id: "kid".into(),
        display_name: "Kid".into(),
        remember: true,
        ..Default::default()
    });
    let console = ConsoleShared::default();
    console.set_hosts(rows.clone());
    let library = LibraryShared::default();
    let req = RequestKey::new("aa11");
    library.begin_for_test(&req);
    library.set_games(
        &req,
        (shelf.iter().enumerate())
            .map(|(i, t)| game(i, t))
            .collect(),
    );
    for i in 0..12 {
        library.push_art(format!("steam:{i}"), poster_png(i));
    }
    let mut opts = test_options();
    opts.store = Some(std::sync::Arc::new(crate::store::SnapshotStore::new(
        pf_client_core::trust::Settings {
            library_view: crate::library::LibraryView::Grid.id().to_string(),
            ..Default::default()
        },
        Vec::new(),
    )));
    let root = vec![Screen::Library(LibraryScreen::new(&rows[0]))];
    let mut s = Shell::new(
        console.clone(),
        library.clone(),
        ConsoleBus::default(),
        opts,
        root,
    )
    .unwrap();
    let person = |id: &str, name: &str, person| ListedProfile {
        id: id.into(),
        display_name: name.into(),
        owner: id == "own",
        person,
        ..Default::default()
    };
    let listed = vec![person("own", "Ben", false), person("kid", "Kid", true)];
    s.profiles.learn("aa11", &ProfilesAnswer::Listed(listed));
    let press = |s: &mut Shell, evs: &[MenuEvent]| {
        for ev in evs {
            s.handle_menu(*ev);
        }
    };
    let (down, up, right) = (
        MenuEvent::Move(MenuDir::Down),
        MenuEvent::Move(MenuDir::Up),
        MenuEvent::Move(MenuDir::Right),
    );
    dump(&mut s, 90, "_h-settle");
    press(&mut s, &[right, right, MenuEvent::Secondary]);
    dump(&mut s, 40, "_h-menu-settle");
    press(&mut s, &[down, down]);
    dump(&mut s, 40, "H1-game-menu-hide");

    press(&mut s, &[MenuEvent::Confirm]);
    dump(&mut s, 30, "_h-menu-gone");
    let answer = |app_id: &str, title: &str, hidden| HideAnswer {
        fp_hex: "aa11".into(),
        profile: "kid".into(),
        app_id: app_id.into(),
        hidden,
        done: true,
        notice: Outcome::Done.notice(hidden, title, "Kid"),
    };
    console.set_hide_answer(answer("steam:2", "Hollow Knight", true));
    dump(&mut s, 20, "H2-hidden-neighbour-focused");

    // Up lands on it or, where the page is not wide, on the options at the end of its line.
    press(&mut s, &[up]);
    let left = MenuEvent::Move(MenuDir::Left);
    on_shelf(&mut s, left, "what is hidden", |on| on == "\0hidden");
    dump(&mut s, 40, "H3-hidden-chip");
    press(&mut s, &[MenuEvent::Confirm]);
    let hidden = vec![
        game(2, "Hollow Knight"),
        game(8, "Dead Space"),
        game(9, "Doom Eternal"),
        game(10, "Resident Evil 4"),
    ];
    console.set_hidden_list("aa11", "kid", HiddenAnswer::Listed(hidden));
    dump(&mut s, 90, "H4-hidden-titles");
    press(&mut s, &[right, MenuEvent::Confirm]);
    console.set_hide_answer(answer("steam:8", "Dead Space", false));
    dump(&mut s, 20, "H5-hidden-shown-again");

    press(&mut s, &[MenuEvent::Back]);
    dump(&mut s, 40, "_h-back");
    press(&mut s, &[MenuEvent::Confirm]);
    console.set_hidden_list("aa11", "kid", HiddenAnswer::Listed(Vec::new()));
    dump(&mut s, 90, "H6-hidden-none");
}

/// The device's power menu over Home, at `PF_DUMP_SIZE` (1280x800 when unset) and
/// `PF_DUMP_SCALE`: with a host in use that sleeps too and a refused restart, then with Shut
/// down armed.
/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_power`.
#[test]
#[ignore]
fn dump_power() {
    let d = Dump::from_env((1280, 800));
    let fonts = crate::theme::build_fonts().unwrap();
    let (mut s, console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let mut host = hosts().remove(0);
    host.actions = vec![crate::model::HostAction {
        id: "power.sleep".into(),
        label: pf_l10n::host::host_power_sleep().into(),
        danger: false,
        available: true,
        unavailable_reason: String::new(),
    }];
    console.set_hosts(vec![host]);
    console.set_device_actions(crate::screens::power::actions_for_test());
    s.fake_clock = Some((0.0, 1.0 / 60.0));
    let mut surface = d.surface();
    let mut draw = |s: &mut Shell, name: &str| {
        for _ in 0..40 {
            let pad = Some("Xbox Wireless Controller");
            let pref = Some(GamepadPref::Xbox360);
            s.render_in(surface.canvas(), &d.viewport(), &fonts, pad, pref, &[]);
        }
        d.save(&mut surface, name);
    };
    draw(&mut s, "_home");
    s.handle_menu(MenuEvent::Back);
    s.handle_menu(MenuEvent::Back);
    draw(&mut s, "power-menu");
    press_until(&mut s, MenuEvent::Move(MenuDir::Down), "Shut down", |s| {
        let Some(Screen::Power(menu)) = s.stack.last_mut() else {
            return false;
        };
        menu.tree().focused().is_some_and(|on| on.0 == "ShutDown")
    });
    s.handle_menu(MenuEvent::Confirm);
    draw(&mut s, "power-shut-down-armed");
}

/// A 2:3 poster, PNG-encoded, colour from `seed`. Real bytes: `LibraryScreen` feeds
/// these to `Image::from_encoded`, and a decode miss looks like a tile with no cover.
fn poster_png(seed: usize) -> Vec<u8> {
    let mut surface = skia_safe::surfaces::raster_n32_premul((60, 90)).unwrap();
    let hue = [
        (0.85, 0.30, 0.35),
        (0.30, 0.55, 0.85),
        (0.35, 0.75, 0.45),
        (0.85, 0.65, 0.25),
    ][seed % 4];
    surface
        .canvas()
        .clear(skia_safe::Color4f::new(hue.0, hue.1, hue.2, 1.0));
    // Darker band on the lower third so a flipped or wrong-aspect cover is visible.
    surface.canvas().draw_rect(
        skia_safe::Rect::from_xywh(0.0, 62.0, 60.0, 28.0),
        &crate::theme::fill(skia_safe::Color4f::new(
            hue.0 * 0.45,
            hue.1 * 0.45,
            hue.2 * 0.45,
            1.0,
        )),
    );
    surface
        .image_snapshot()
        .encode(None, skia_safe::EncodedImageFormat::PNG, 100)
        .unwrap()
        .as_bytes()
        .to_vec()
}

fn platform_games() -> Vec<crate::library::LibraryGame> {
    [
        ("Gran Turismo 6", "PlayStation 3"),
        ("The Last of Us", "PlayStation 3"),
        ("Demon's Souls", "PlayStation 3"),
        ("Halo 3", "Xbox 360"),
        ("Fable II", "Xbox 360"),
        ("Super Metroid", "SNES"),
        ("Chrono Trigger", "SNES"),
        ("Sonic 2", "Mega Drive"),
    ]
    .iter()
    .enumerate()
    .map(|(i, (title, platform))| crate::library::LibraryGame {
        id: format!("rom:{i}"),
        title: (*title).to_string(),
        store: "rom-manager".into(),
        platform: Some((*platform).to_string()),
        ..Default::default()
    })
    .collect()
}

fn collections_shell_inner(
    with_art: bool,
) -> (Shell, ConsoleShared, crate::library::LibraryShared) {
    fake_home();
    let library = crate::library::LibraryShared::default();
    let games = platform_games();
    if with_art {
        for (i, g) in games.iter().enumerate() {
            library.push_art(g.id.clone(), poster_png(i));
        }
    }
    library.set_games(&library.req(), games);
    let console = ConsoleShared::default();
    console.set_hosts(hosts());
    let sh = Shell::new(
        console.clone(),
        library.clone(),
        ConsoleBus::default(),
        test_options(),
        vec![
            Screen::Home(HomeScreen::new()),
            Screen::Library(LibraryScreen::new(&hosts()[0])),
        ],
    )
    .unwrap();
    (sh, console, library)
}

fn collections_shell() -> (Shell, ConsoleShared, crate::library::LibraryShared) {
    collections_shell_inner(true)
}

fn collections_shell_no_art() -> (Shell, ConsoleShared, crate::library::LibraryShared) {
    collections_shell_inner(false)
}

/// What a store or website capture fixes: one viewport and platform, the store pads,
/// hosts and catalog, the violet palette and a 60 Hz fake clock.
struct Rig {
    dir: String,
    fonts: crate::theme::Fonts,
    pads: Vec<PadInfo>,
    viewport: crate::console::Viewport,
    platform: crate::platform::Platform,
    /// The pad the hints draw their glyphs for.
    pref: GamepadPref,
}

impl Rig {
    fn new(viewport: crate::console::Viewport, platform: crate::platform::Platform) -> Rig {
        Rig {
            dir: std::env::var("PF_CONSOLE_STORE").expect("set PF_CONSOLE_STORE to an output dir"),
            fonts: crate::theme::build_fonts().unwrap(),
            pads: store_pads(),
            viewport,
            platform,
            pref: GamepadPref::Xbox360,
        }
    }

    /// `n` frames into a fresh surface; the last is the shot.
    fn frames(&self, s: &mut Shell, n: usize) -> skia_safe::Surface {
        let size = (self.viewport.width as i32, self.viewport.height as i32);
        let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
        for _ in 0..n {
            s.render_in(
                surface.canvas(),
                &self.viewport,
                &self.fonts,
                Some(&self.pads[0].name),
                Some(self.pref),
                &self.pads,
            );
            for (id, kind) in s.library.take_picture_asks() {
                let i = id.strip_prefix("steam:").and_then(|i| i.parse().ok());
                let wide = i.filter(|_| kind == ArtKind::Wide);
                let bytes = wide.map(|i| store_art(i, 1600, None));
                s.library.push_picture(&id, kind, bytes);
            }
        }
        surface
    }

    /// Frames until every picture that a page waits for is decoded, which a worker does in its
    /// own time.
    fn settled(&self, s: &mut Shell) {
        for _ in 0..6 {
            self.frames(s, 12);
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    }

    fn save(&self, mut surface: skia_safe::Surface, name: &str) {
        let png = surface
            .image_snapshot()
            .encode(None, skia_safe::EncodedImageFormat::PNG, 100)
            .unwrap();
        std::fs::write(format!("{}/{name}.png", self.dir), png.as_bytes()).unwrap();
    }

    /// Fixed 60 Hz step: springs and the aurora land on the same frame every run.
    fn shell(&self, stack: Vec<Screen>, library: LibraryShared) -> Shell {
        fake_home();
        let console = ConsoleShared::default();
        console.set_hosts(store_hosts());
        let mut s = Shell::new(
            console,
            library,
            ConsoleBus::default(),
            test_options(),
            stack,
        )
        .unwrap();
        s.device.platform = self.platform;
        s.settings.ui_palette = "violet".into();
        s.settings.default_host = store_hosts()[2].id.clone();
        s.fake_clock = Some((0.0, 1.0 / 60.0));
        s
    }

    /// Answers the library's current fetch as a host would. Art before the list, so the
    /// shelf decodes it before the entrance arms.
    fn answer(&self, library: &LibraryShared) {
        for (i, (title, ..)) in STORE_TITLES.iter().enumerate() {
            library.push_art(format!("steam:{i}"), store_poster(i, title, &self.fonts));
        }
        library.set_games(&library.req(), store_games());
    }

    /// Home on Battlestation, the title that runs in focus and its cover open. On a wide screen
    /// Not played yet is its last row: the bottom edge cuts the heading of a third.
    fn home(&self) -> Shell {
        use pf_client_core::library_layout::{stored_home_rows, HomeRow};
        let stack = vec![Screen::Home(HomeScreen::new())];
        let mut s = self.shell(stack, LibraryShared::default());
        if self.viewport.width * 3 > self.viewport.height * 4 {
            let rows = HomeRow::ALL.map(|row| (row, row == HomeRow::NotPlayed));
            s.settings.library_sections = stored_home_rows("", &rows);
        }
        self.frames(&mut s, 2);
        assert_eq!(s.library.req().host, store_hosts()[2].fp_hex);
        self.answer(&s.library);
        self.settled(&mut s);
        s
    }

    /// The Games tab on Battlestation, past the launcher onto the first title.
    fn shelf(&self) -> Shell {
        let mut s = self.home();
        s.switch_tab(Tab::Games);
        self.settled(&mut s);
        on_shelf(
            &mut s,
            MenuEvent::Move(MenuDir::Right),
            "Aurora Drift",
            |on| on == "steam:0",
        );
        self.settled(&mut s);
        s
    }
}

/// Runs a capture set in `PF_CONSOLE_LANG` (a language tag such as `de`), English without it.
fn in_shot_language(shots: impl FnOnce()) {
    let lang = std::env::var("PF_CONSOLE_LANG").unwrap_or_else(|_| "en".into());
    pf_l10n::with_language(&lang, shots);
}

/// Play Store TV captures. `PF_CONSOLE_STORE=<dir> cargo test -p pf-console-ui -- --ignored store_shots`.
/// Android TV passes scale 0 (`SkiaConsoleShell.kt`), so a 1080p panel takes the couch
/// formula: k = 1080 / 800 = 1.35, the same `render` derives for a plain 1920×1080 viewport.
#[test]
#[ignore]
fn store_shots() {
    in_shot_language(store_shots_in_language);
}

fn store_shots_in_language() {
    let rig = Rig::new(
        crate::console::Viewport::plain(1920, 1080),
        crate::platform::Platform::Android,
    );
    let mut s = rig.home();
    rig.save(rig.frames(&mut s, 90), "tv-console-home");

    let mut s = rig.shelf();
    rig.save(rig.frames(&mut s, 90), "tv-library");

    let mut s = rig.shelf();
    rig.frames(&mut s, 90);
    s.handle_menu(MenuEvent::Confirm);
    rig.save(rig.frames(&mut s, 120), "tv-console-launch");

    let mut s = rig.shell(
        vec![
            Screen::Home(HomeScreen::new()),
            Screen::Players(Hosted::of(crate::screens::players::PlayersScreen::default())),
        ],
        LibraryShared::default(),
    );
    rig.save(rig.frames(&mut s, 60), "tv-console-controllers");

    // Settings opens on the Stream tab. Explicit values, the stream shot's mode, over Native.
    let mut s = rig.shell(
        vec![Screen::Home(HomeScreen::new())],
        LibraryShared::default(),
    );
    (s.settings.width, s.settings.height, s.settings.refresh_hz) = (1920, 1080, 60);
    s.settings.bitrate_kbps = 50_000;
    rig.frames(&mut s, 30);
    s.switch_tab(Tab::Settings);
    rig.save(rig.frames(&mut s, 90), "tv-console-settings");

    // Name filled, the address mid-entry on the keyboard tray.
    let mut s = rig.shell(
        vec![
            Screen::Home(HomeScreen::new()),
            Screen::AddHost(crate::view::Hosted::of(
                crate::screens::add_host::AddHost::new(),
            )),
        ],
        LibraryShared::default(),
    );
    rig.frames(&mut s, 30);
    s.handle_menu(MenuEvent::Confirm);
    s.text_input("Guest Room PC");
    s.handle_menu(MenuEvent::Back);
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Confirm);
    s.text_input("192.168.1.40");
    rig.save(rig.frames(&mut s, 60), "tv-console-addhost");

    // PIN typed, focus on Pair.
    let studio = store_hosts()[6].clone();
    let mut s = rig.shell(
        vec![
            Screen::Home(HomeScreen::new()),
            Screen::Pair(crate::view::Hosted::of(crate::screens::pair::Pair::new(
                &studio,
                "Living Room TV",
                crate::screens::pair::Offer::Any,
            ))),
        ],
        LibraryShared::default(),
    );
    rig.frames(&mut s, 30);
    s.handle_menu(MenuEvent::Confirm);
    s.text_input("4827");
    s.handle_menu(MenuEvent::Back);
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    rig.save(rig.frames(&mut s, 60), "tv-console-pair");
}

/// The PS5 client's README captures: the console's 1080p layer on the couch formula, a
/// `DualSense` in hand, and only what that title's own catalog carries: no launcher role,
/// no year, studio or genres, no running state.
/// `PF_CONSOLE_STORE=<dir> cargo test -p pf-console-ui -- --ignored ps5_shots`.
#[test]
#[ignore]
fn ps5_shots() {
    in_shot_language(|| {
        let mut rig = Rig::new(
            crate::console::Viewport::plain(1920, 1080),
            crate::platform::Platform::Ps5,
        );
        rig.pads = vec![store_pads().remove(1)];
        rig.pads[0].name = "DualSense".into();
        rig.pref = GamepadPref::DualSense;
        let answer = |library: &LibraryShared| {
            rig.answer(library);
            let games = (store_games().into_iter())
                .filter(|g| !g.launcher)
                .map(|g| crate::library::LibraryGame {
                    developer: None,
                    year: None,
                    genres: Vec::new(),
                    age_ratings: Vec::new(),
                    ..g
                })
                .collect();
            library.set_games(&library.req(), games);
        };
        let shell = |stack: Vec<Screen>| {
            let s = rig.shell(stack, LibraryShared::default());
            let mut hosts = store_hosts();
            hosts.iter_mut().for_each(|h| h.running.clear());
            s.console.set_hosts(hosts);
            answer(&s.library);
            s
        };

        let mut s = shell(vec![Screen::Home(HomeScreen::new())]);
        rig.frames(&mut s, 30);
        s.handle_menu(MenuEvent::Move(MenuDir::Right));
        s.handle_menu(MenuEvent::Move(MenuDir::Right));
        rig.frames(&mut s, 60);
        answer(&s.library);
        rig.save(rig.frames(&mut s, 90), "ps5-home");

        // Down past the Desktops band onto the first title.
        let shelf = || {
            let host = store_hosts()[2].clone();
            let mut s = shell(vec![
                Screen::Home(HomeScreen::new()),
                Screen::Library(LibraryScreen::new(&host)),
            ]);
            rig.frames(&mut s, 60);
            for _ in 0..2 {
                s.handle_menu(MenuEvent::Move(MenuDir::Down));
            }
            s
        };
        let mut s = shelf();
        rig.save(rig.frames(&mut s, 90), "ps5-library");

        let mut s = shelf();
        rig.frames(&mut s, 90);
        s.handle_menu(MenuEvent::Confirm);
        rig.save(rig.frames(&mut s, 120), "ps5-launch");
    });
}

/// Website captures, each device at its panel size and the scale its client passes.
/// `PF_CONSOLE_STORE=<dir> cargo test -p pf-console-ui -- --ignored website_shots`.
/// Apple scales are `ConsoleView.designScale`: iOS is screen scale × 0.75 on a phone and × 1
/// on an iPad; macOS is max(short side px / 800, backing × 0.75). webOS passes none, so a
/// panel takes the couch k = height / 800: 1.35 at 1080p, 2.7 at 4K. The Deck is twice its
/// 1280×800 panel: k = 2 draws its 1× layout sharp enough for a close render. The phone is a
/// Pixel 9 Pro XL at the density floor its client passes (`SkiaConsoleShell.kt`); a tablet's
/// floor is under the couch k. `mac` is 6 px short of its 3024: the next cover shows 4 px there.
/// `mac-1610` is a full screen below a MacBook's notch.
#[test]
#[ignore]
fn website_shots() {
    in_shot_language(website_shots_in_language);
}

fn website_shots_in_language() {
    use crate::platform::Platform::{Android, Apple, Desktop, WebOS};
    // `PF_CONSOLE_ONLY=phone` draws one device.
    let only = std::env::var("PF_CONSOLE_ONLY").ok();
    let mut rig = Rig::new(crate::console::Viewport::plain(1920, 1080), WebOS);
    for (device, width, height, scale, platform) in [
        ("iphone", 2868, 1320, Some(3.0 * 0.75), Apple),
        ("ipad", 2752, 2064, Some(2.0 * 1.0), Apple),
        ("mac", 3018, 1964, Some(1964.0 / 800.0), Apple),
        ("mac-1610", 3024, 1890, Some(1890.0 / 800.0), Apple),
        ("tv", 1920, 1080, None, WebOS),
        ("tv-4k", 3840, 2160, None, WebOS),
        ("deck", 2560, 1600, None, Desktop),
        ("phone", 2992, 1344, Some(3.0 * 0.75), Android),
        ("tablet", 2560, 1600, None, Android),
    ] {
        if only.as_deref().is_some_and(|o| o != device) {
            continue;
        }
        rig.viewport = crate::console::Viewport {
            width,
            height,
            insets: Default::default(),
            scale,
        };
        rig.platform = platform;
        if device == "deck" {
            rig.pads[0].name = "Steam Deck".into();
            rig.pads[0].pref = GamepadPref::SteamDeck;
        }
        // The safe area keeps a page clear of the Dynamic Island, 62 pt on each side.
        if device == "iphone" {
            (rig.viewport.insets.left, rig.viewport.insets.right) = (186.0, 186.0);
        }
        let mut s = rig.home();
        rig.save(rig.frames(&mut s, 90), &format!("{device}-console-home"));
        let mut s = rig.shelf();
        rig.save(rig.frames(&mut s, 90), &format!("{device}-console-library"));
    }
}

/// Meta Quest store captures. The Quest build opens a 1280×720 dp panel at density 2, so the
/// slot is 2560×1440 on the couch k, as on a TV.
/// `PF_CONSOLE_STORE=<dir> cargo test -p pf-console-ui -- --ignored quest_shots`.
#[test]
#[ignore]
fn quest_shots() {
    in_shot_language(|| {
        let rig = Rig::new(
            crate::console::Viewport::plain(2560, 1440),
            crate::platform::Platform::Android,
        );
        let mut s = rig.home();
        rig.save(rig.frames(&mut s, 90), "quest-console-home");

        let mut s = rig.shelf();
        rig.save(rig.frames(&mut s, 90), "quest-console-library");

        let mut s = rig.shelf();
        rig.frames(&mut s, 90);
        s.handle_menu(MenuEvent::Confirm);
        rig.save(rig.frames(&mut s, 120), "quest-console-launch");
    });
}

/// The store titles' pictures as files, for the captures of the apps that draw their own
/// library: `<dir>/art/<i>.png` is title `i`'s poster, `<i>-wide.png` its wide picture.
/// `PF_CONSOLE_STORE=<dir> cargo test -p pf-console-ui --lib -- --ignored store_art_files`.
#[test]
#[ignore]
fn store_art_files() {
    let dir = std::env::var("PF_CONSOLE_STORE").expect("set PF_CONSOLE_STORE to an output dir");
    let fonts = crate::theme::build_fonts().unwrap();
    std::fs::create_dir_all(format!("{dir}/art")).unwrap();
    for (i, (title, ..)) in STORE_TITLES.iter().enumerate() {
        let poster = store_poster(i, title, &fonts);
        std::fs::write(format!("{dir}/art/{i}.png"), poster).unwrap();
        std::fs::write(format!("{dir}/art/{i}-wide.png"), store_art(i, 1600, None)).unwrap();
    }
}

/// Battlestation sits third so the focused tile has neighbours on both sides.
fn store_hosts() -> Vec<HostRow> {
    let host = |name: &str, os: &str, octet: u8, paired: bool, online: bool| HostRow {
        key: if paired {
            format!("fp{octet}")
        } else {
            format!("192.168.1.{octet}:9777")
        },
        id: paired.then(|| format!("id{octet}")),
        addr: format!("192.168.1.{octet}"),
        fp_hex: if paired {
            format!("fp{octet}")
        } else {
            String::new()
        },
        paired,
        saved: paired,
        online,
        can_wake: paired && !online,
        os: os.into(),
        ..HostRow::fixture("", name)
    };
    let mut hosts = vec![
        host("Living Room PC", "linux/fedora/bazzite", 21, true, true),
        host("Office NUC", "linux/debian/ubuntu", 22, true, false),
        host("Battlestation", "windows", 20, true, true),
        host("Workshop", "linux/arch/cachyos", 23, true, true),
        host("Editing Rig", "windows", 24, true, false),
        host("Bedroom Mini", "linux/arch/steamos", 25, true, true),
        host("Studio PC", "windows", 30, false, true),
    ];
    hosts[2].running = "Aurora Drift".into();
    hosts
}

fn store_pads() -> Vec<PadInfo> {
    let pad = |name: &str, id: &str, pref: GamepadPref, percent: u8| PadInfo {
        name: name.into(),
        key: format!("{}:{name}", id.to_lowercase()),
        pref,
        battery: Some(pf_client_core::menu_nav::PadBattery {
            percent,
            charging: false,
        }),
        detail: format!("{id} · gamepad · dpad"),
        forwarded: true,
        rumble: true,
        ..Default::default()
    };
    vec![
        pad(
            "Xbox Wireless Controller",
            "045E:0B13",
            GamepadPref::Xbox360,
            80,
        ),
        pad(
            "DualSense Wireless Controller",
            "054C:0CE6",
            GamepadPref::DualSense,
            65,
        ),
    ]
}

/// Fictional titles and studios only: these ship in store listings.
const STORE_TITLES: [(&str, &str, u16, [&str; 2]); 15] = [
    ("Aurora Drift", "Lumen Forge", 2025, ["Racing", "Arcade"]),
    (
        "Starfall Vale",
        "Hollowpine",
        2024,
        ["Adventure", "Exploration"],
    ),
    ("Neon Circuit", "Relay Nine", 2025, ["Action", "Cyberpunk"]),
    ("Ember Keep", "Emberlight", 2023, ["Strategy", "Fantasy"]),
    (
        "Tidebound",
        "Tidewater Games",
        2024,
        ["Sailing", "Open world"],
    ),
    ("Glacier Run", "Northwind", 2022, ["Platformer", "Speedrun"]),
    ("Echo Station", "Signal Hill", 2025, ["Puzzle", "Sci-fi"]),
    ("Velvet Engine", "Relay Nine", 2024, ["Racing", "Sci-fi"]),
    (
        "The Lamplighter",
        "Hollowpine",
        2023,
        ["Adventure", "Mystery"],
    ),
    (
        "Night Ferry",
        "Tidewater Games",
        2025,
        ["Adventure", "Story"],
    ),
    ("Salt Road", "Emberlight", 2022, ["Strategy", "Trading"]),
    (
        "Tin Astronaut",
        "Signal Hill",
        2024,
        ["Platformer", "Sci-fi"],
    ),
    ("Glass Orchard", "Northwind", 2023, ["Puzzle", "Cozy"]),
    ("Moss & Iron", "Hollowpine", 2025, ["Action", "Fantasy"]),
    ("Quiet Rivers", "Lumen Forge", 2024, ["Exploration", "Cozy"]),
];

/// Hours since each of the first of [`STORE_TITLES`] was played, and hours played. Nobody has
/// started the rest.
const STORE_PLAYED: [(u64, u64); 7] = [
    (1, 41),
    (22, 18),
    (50, 27),
    (75, 63),
    (120, 9),
    (170, 14),
    (290, 6),
];

fn store_games() -> Vec<crate::library::LibraryGame> {
    let game = |id: String, title: &str, launcher: bool| crate::library::LibraryGame {
        id,
        title: title.into(),
        store: "steam".into(),
        launcher,
        icon: if launcher {
            "steam".into()
        } else {
            String::new()
        },
        ..Default::default()
    };
    let mut games = vec![game("steam:launcher".into(), "Steam", true)];
    games.extend(
        STORE_TITLES
            .iter()
            .enumerate()
            .map(
                |(i, (title, studio, year, genres))| crate::library::LibraryGame {
                    developer: Some((*studio).into()),
                    year: Some(*year),
                    genres: genres.iter().map(|g| (*g).into()).collect(),
                    age_ratings: Vec::new(),
                    art: Artwork {
                        portrait: Some(format!("/{i}")),
                        hero: Some(format!("/{i}")),
                        ..Default::default()
                    },
                    stats: STORE_PLAYED.get(i).map(|(ago, hours)| GameStats {
                        last_played_unix_ms: *crate::screens::NOW_MS - ago * 3_600_000,
                        play_time_ms: hours * 3_600_000,
                        launch_count: 3,
                        ..Default::default()
                    }),
                    ..game(format!("steam:{i}"), title, false)
                },
            ),
    );
    games
}

/// Answers the fetch `s` sends for its focused host with the store's titles and a poster each,
/// as a host would. A focus on another online host asks again, and needs this again. The
/// posters are drawn once per process. No title has a play time or a wide picture: the least
/// side has no room for the line on when one was last played.
pub(super) fn answered(s: &mut Shell, library: &LibraryShared) {
    static ART: std::sync::OnceLock<Vec<Vec<u8>>> = std::sync::OnceLock::new();
    let art = ART.get_or_init(|| {
        let fonts = crate::theme::build_fonts().unwrap();
        (STORE_TITLES.iter().enumerate())
            .map(|(i, (title, ..))| store_poster(i, title, &fonts))
            .collect()
    });
    s.sync();
    for (i, poster) in art.iter().enumerate() {
        library.push_art(format!("steam:{i}"), poster.clone());
    }
    let mut games = store_games();
    for game in &mut games {
        (game.art, game.stats) = Default::default();
    }
    library.set_games(&library.req(), games);
}

/// 600×900 poster in the Apple harness's style (`ShotPosterArt.swift`): dark sky, glowing
/// strokes, the title over a soft floor. Deterministic per `i`.
fn store_poster(i: usize, title: &str, fonts: &crate::theme::Fonts) -> Vec<u8> {
    store_art(i, 600, Some((title, fonts)))
}

/// Title `i`'s picture, `w` wide and 900 high: its poster at 600, its wide picture at 1600, which
/// carries no name because the page writes it.
fn store_art(i: usize, w: i32, name: Option<(&str, &crate::theme::Fonts)>) -> Vec<u8> {
    use crate::theme::W;
    use skia_safe::{gradient, BlendMode, Canvas, Color4f, MaskFilter, Path, PathBuilder, Point};
    use std::f32::consts::PI;
    let wf = w as f32;
    let wider = wf / 600.0;
    let many = |n: usize| (n as f32 * wider) as usize;

    fn rgb(hex: u32, a: f32) -> Color4f {
        let ch = |s: u32| ((hex >> s) & 0xff) as f32 / 255.0;
        Color4f::new(ch(16), ch(8), ch(0), a)
    }
    fn vertical(c: &Canvas, y0: f32, y1: f32, colors: &[Color4f]) {
        let mut p = crate::theme::fill(Color4f::new(0.0, 0.0, 0.0, 1.0));
        p.set_shader(gradient::shaders::linear_gradient(
            (Point::new(0.0, y0), Point::new(0.0, y1)),
            &gradient::Gradient::new(
                gradient::Colors::new_evenly_spaced(colors, skia_safe::TileMode::Clamp, None),
                gradient::Interpolation::default(),
            ),
            None,
        ));
        c.draw_rect(
            skia_safe::Rect::from_ltrb(0.0, y0, c.base_layer_size().width as f32, y1),
            &p,
        );
    }
    /// Wide-faint to thin-bright, screen-blended: the neon trick every poster leans on.
    fn glow(c: &Canvas, path: &Path, width: f32, color: Color4f) {
        for (mult, alpha, blur) in [(2.6, 0.2, true), (1.3, 0.4, true), (0.55, 0.95, false)] {
            let mut p = crate::theme::stroke(Color4f { a: alpha, ..color }, width * mult);
            p.set_blend_mode(BlendMode::Screen);
            p.set_stroke_cap(skia_safe::PaintCap::Round);
            p.set_stroke_join(skia_safe::PaintJoin::Round);
            if blur {
                p.set_mask_filter(MaskFilter::blur(
                    skia_safe::BlurStyle::Normal,
                    width * mult * 0.5,
                    None,
                ));
            }
            c.draw_path(path, &p);
        }
    }
    fn dot(c: &Canvas, x: f32, y: f32, r: f32, color: Color4f) {
        let mut p = crate::theme::fill(color);
        p.set_shader(gradient::shaders::radial_gradient(
            (Point::new(x, y), r),
            &gradient::Gradient::new(
                gradient::Colors::new_evenly_spaced(
                    &[color, Color4f { a: 0.0, ..color }],
                    skia_safe::TileMode::Clamp,
                    None,
                ),
                gradient::Interpolation::default(),
            ),
            None,
        ));
        c.draw_circle((x, y), r, &p);
    }
    fn ridge(c: &Canvas, rnd: &mut dyn FnMut(f32, f32) -> f32, base: f32, color: Color4f) {
        let steps = c.base_layer_size().width / 60 + 1;
        let mut p = PathBuilder::new();
        p.move_to((0.0, 900.0));
        for s in 0..=steps {
            p.line_to((s as f32 * 60.0, base + rnd(-36.0, 36.0)));
        }
        p.line_to((steps as f32 * 60.0, 900.0));
        p.close();
        c.draw_path(&p.detach(), &crate::theme::fill(color));
    }

    // (sky top, horizon, glow) per title.
    let (top, horizon, hue) = [
        (0x0B0830, 0x2B2475, 0x8F7BFF),
        (0x1D0818, 0xB8467E, 0xFFD3E6),
        (0x04161C, 0x0C3440, 0x35D0C5),
        (0x1A0703, 0x9A3E16, 0xFFB067),
        (0x03132A, 0x0E4A6E, 0x6FD8F5),
        (0x0A1530, 0x3A6FA0, 0xDDF4FF),
        (0x14052A, 0x6A1B7A, 0xFF6AD5),
    ][i % 7];
    let (glow_c, sky) = (rgb(hue, 1.0), rgb(top, 1.0));
    let shade = |f: f32| Color4f::new(sky.r * f, sky.g * f, sky.b * f, 1.0);
    let mut seed = 0x9E37_79B9_7F4A_7C15u64 ^ i as u64;
    let mut rnd = move |lo: f32, hi: f32| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        lo + (seed >> 40) as f32 / (1u64 << 24) as f32 * (hi - lo)
    };

    let mut surface = skia_safe::surfaces::raster_n32_premul((w, 900)).unwrap();
    let c = surface.canvas();
    vertical(c, 0.0, 900.0, &[sky, rgb(horizon, 1.0)]);
    for _ in 0..many(40) {
        let (x, y, r, a) = (rnd(0.0, wf), rnd(0.0, 520.0), rnd(1.5, 3.5), rnd(0.3, 0.9));
        dot(c, x, y, r, rgb(0xFFFFFF, a));
    }
    match i % 5 {
        // Ribbons.
        0 => {
            for (base, amp, freq, phase, w, col) in [
                (560.0, 55.0, 1.15, 0.4, 26.0, glow_c),
                (480.0, 70.0, 1.4, 2.2, 20.0, rgb(0x35D0C5, 1.0)),
                (400.0, 45.0, 0.95, 4.1, 14.0, rgb(0xFFFFFF, 1.0)),
            ] {
                let mut p = PathBuilder::new();
                for s in 0..=60 {
                    let t = s as f32 / 60.0;
                    let pt = (
                        t * wf,
                        base + amp * (t * PI * freq * wider.sqrt() + phase).sin() - 40.0 * t,
                    );
                    if s == 0 {
                        p.move_to(pt);
                    } else {
                        p.line_to(pt);
                    }
                }
                glow(c, &p.detach(), w, col);
            }
            ridge(c, &mut rnd, 700.0, shade(1.6));
            ridge(c, &mut rnd, 770.0, shade(0.7));
        }
        // Falling stars.
        1 => {
            for _ in 0..many(6) {
                let (x, y, len) = (rnd(80.0, wf - 40.0), rnd(140.0, 540.0), rnd(90.0, 170.0));
                let mut p = PathBuilder::new();
                p.move_to((x, y));
                p.line_to((x - 0.55 * len, y - 0.83 * len));
                glow(c, &p.detach(), 4.0, glow_c);
                dot(c, x, y, 12.0, rgb(0xFFFFFF, 0.9));
            }
            ridge(c, &mut rnd, 640.0, shade(2.2));
            ridge(c, &mut rnd, 730.0, shade(0.8));
        }
        // Circuit: a ring and right-angle traces on a 40 px grid.
        2 => {
            glow(
                c,
                &Path::circle((wf / 2.0, 380.0), 105.0, None),
                10.0,
                glow_c,
            );
            for t in 0..many(9) {
                let (mut x, mut y) = if t < 4 {
                    (
                        wf / 2.0 + [-105.0, 105.0, 0.0, 0.0][t],
                        380.0 + [0.0, 0.0, -105.0, 105.0][t],
                    )
                } else {
                    (
                        40.0 * rnd(1.0, wf / 40.0 - 1.0).round(),
                        40.0 * rnd(1.0, 21.0).round(),
                    )
                };
                let mut p = PathBuilder::new();
                p.move_to((x, y));
                let mut horizontal = rnd(0.0, 1.0) > 0.5;
                for _ in 0..rnd(3.0, 6.0) as usize {
                    let step =
                        40.0 * rnd(1.0, 4.0).round() * if rnd(0.0, 1.0) > 0.5 { 1.0 } else { -1.0 };
                    if horizontal {
                        x = (x + step).clamp(20.0, wf - 20.0);
                    } else {
                        y = (y + step).clamp(20.0, 880.0);
                    }
                    p.line_to((x, y));
                    horizontal = !horizontal;
                }
                glow(c, &p.detach(), 5.0, glow_c);
                dot(c, x, y, 12.0, Color4f { a: 0.9, ..glow_c });
            }
        }
        // Sun behind a keep.
        3 => {
            dot(c, wf / 2.0, 470.0, 190.0, Color4f { a: 0.85, ..glow_c });
            ridge(c, &mut rnd, 600.0, shade(3.0));
            let keep = crate::theme::fill(shade(1.8));
            for (x, y, w) in [
                (wf / 2.0 - 50.0, 520.0, 100.0),
                (wf / 2.0 - 95.0, 590.0, 45.0),
                (wf / 2.0 + 50.0, 590.0, 45.0),
            ] {
                c.draw_rect(skia_safe::Rect::from_xywh(x, y, w, 900.0 - y), &keep);
                for m in 0..(w / 20.0) as usize {
                    let mx = x + m as f32 * 20.0 + 3.0;
                    c.draw_rect(skia_safe::Rect::from_xywh(mx, y - 14.0, 12.0, 14.0), &keep);
                }
            }
            ridge(c, &mut rnd, 720.0, shade(1.2));
            for _ in 0..many(20) {
                let (x, y, r, a) = (
                    rnd(30.0, wf - 30.0),
                    rnd(300.0, 700.0),
                    rnd(2.5, 6.0),
                    rnd(0.35, 0.9),
                );
                dot(c, x, y, r, Color4f { a, ..glow_c });
            }
        }
        // Moon over rolling waves.
        _ => {
            dot(c, wf * 0.7, 230.0, 170.0, Color4f { a: 0.35, ..glow_c });
            dot(c, wf * 0.7, 230.0, 58.0, rgb(0xFFFFFF, 0.95));
            for w in 0..6 {
                let (base, amp) = (480.0 + w as f32 * 56.0, 22.0 - w as f32 * 2.0);
                let mut p = PathBuilder::new();
                for s in 0..=60 {
                    let t = s as f32 / 60.0;
                    let pt = (t * wf, base + amp * (t * PI * 3.0 * wider + w as f32).sin());
                    if s == 0 {
                        p.move_to(pt);
                    } else {
                        p.line_to(pt);
                    }
                }
                glow(c, &p.detach(), 6.0 - w as f32 * 0.5, glow_c);
            }
        }
    }
    let png = |mut surface: skia_safe::Surface| {
        let image = surface.image_snapshot();
        let data = image.encode(None, skia_safe::EncodedImageFormat::PNG, 100);
        data.unwrap().as_bytes().to_vec()
    };
    let Some((title, fonts)) = name else {
        return png(surface);
    };
    // Soft floor under the caption keeps it legible over any art.
    vertical(c, 620.0, 900.0, &[rgb(0x000000, 0.0), rgb(0x000000, 0.75)]);
    let caption = title.to_uppercase();
    let size = 46.0 * (540.0 / f64::from(fonts.measure(&caption, W::Bold, 46.0))).min(1.0);
    let width = f64::from(fonts.measure(&caption, W::Bold, size));
    fonts.draw(
        c,
        &caption,
        (600.0 - width) / 2.0,
        836.0,
        W::Bold,
        size,
        rgb(0xFFFFFF, 0.94),
    );
    png(surface)
}
