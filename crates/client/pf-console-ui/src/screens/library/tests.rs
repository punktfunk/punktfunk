use super::*;
use crate::art::{
    art_cache_size, art_to_evict, decode_poster, decode_poster_off_thread, ART_CACHE_H,
    ART_CACHE_W, DECODE_QUEUE,
};
use crate::coverflow::POSTER_W;
use crate::screens::Screen;
use crate::theme::fill;
use skia_safe::{Color4f, Point};

#[test]
fn a_cover_already_at_cache_size_decodes_here_with_mips() {
    let mut surface = skia_safe::surfaces::raster_n32_premul((60, 90)).unwrap();
    surface
        .canvas()
        .clear(skia_safe::Color::from_rgb(200, 40, 40));
    let png = surface
        .image_snapshot()
        .encode(None, skia_safe::EncodedImageFormat::PNG, 100)
        .unwrap();
    let img = decode_poster(png.as_bytes(), 1.0).expect("decodes");
    assert_eq!((img.width(), img.height()), (60, 90));
    assert!(!img.is_lazy_generated());
    assert!(img.has_mipmaps());
}

fn host() -> HostRow {
    HostRow {
        addr: "10.0.0.5".into(),
        mgmt_port: 9778,
        ..HostRow::fixture("aa", "Desk")
    }
}

/// The coverflow arrangement, which these tests were written against.
fn shelf_settings() -> pf_client_core::trust::Settings {
    pf_client_core::trust::Settings {
        library_view: LibraryView::Shelf.id().to_string(),
        ..Default::default()
    }
}

/// Live model + armed entrance, in the coverflow. `menu` re-syncs; a hand-built shelf
/// is wiped. Titles are not A–Z, so a sort actually changes display order.
fn live_shelf() -> (LibraryScreen, LibraryShared) {
    // Bar steps save settings; point the store at a throwaway HOME first.
    crate::screens::settings::tests::fake_home();
    let library = LibraryShared::default();
    library.set_games(
        &library.req(),
        ["Zeta", "Alpha", "Nimbus", "Bravo", "Kilo", "Delta"]
            .iter()
            .enumerate()
            .map(|(i, t)| LibraryGame {
                id: format!("g{i}"),
                title: (*t).to_string(),
                store: "steam".into(),
                ..Default::default()
            })
            .collect(),
    );
    let mut s = LibraryScreen::new(&host());
    s.view_mode = LibraryView::Shelf;
    s.sync(&library);
    s.entrance_armed = true;
    (s, library)
}

fn press(
    s: &mut LibraryScreen,
    library: &LibraryShared,
    settings: &mut pf_client_core::trust::Settings,
    ev: MenuEvent,
) -> (Option<MenuPulse>, Outbox) {
    let mut fx = Outbox::default();
    let pulse = s.menu(ev, &mut Ctx::test(settings, library), &mut fx);
    (pulse, fx)
}

fn hint_keys(
    s: &LibraryScreen,
    library: &LibraryShared,
    settings: &mut pf_client_core::trust::Settings,
) -> Vec<HintKey> {
    s.hints(&Ctx::test(settings, library))
        .iter()
        .map(|h| h.key)
        .collect()
}

/// A drilled shelf's coverflow: its pills, then its field.
fn plain_shelf() -> (LibraryScreen, LibraryShared) {
    let (mut s, library) = live_shelf();
    s.all_titles();
    (s, library)
}

/// A query keeps the titles containing it, any case; one that matches nothing says so
/// on the state line instead of an empty field.
#[test]
fn a_search_keeps_only_the_matching_titles() {
    let (mut s, _library) = live_shelf();
    s.set_query("A");
    let titles: Vec<&str> = (0..s.len())
        .filter_map(|i| s.game(i).map(|g| g.title.as_str()))
        .collect();
    assert_eq!(titles.len(), 4, "{titles:?}");
    assert!(titles.iter().all(|t| t.to_lowercase().contains('a')));
    assert!(!s.no_match());

    // A full-width query finds what its ASCII twin finds.
    let (mut s, _library) = live_shelf();
    s.set_query("Ａ");
    assert_eq!(s.len(), 4);

    let (mut s, _library) = live_shelf();
    s.set_query("xyz");
    assert!(s.no_match());
    assert!(s.lines(&[], 0).contains(&Line::State));
}

fn up() -> MenuEvent {
    MenuEvent::Move(MenuDir::Up)
}

fn down() -> MenuEvent {
    MenuEvent::Move(MenuDir::Down)
}

fn right() -> MenuEvent {
    MenuEvent::Move(MenuDir::Right)
}

/// Up from the field reaches the pills like any line. OK on a pill writes the setting
/// and never reaches `ready_action`; Up past the pills is the edge, Down returns.
#[test]
fn the_pills_are_a_line_above_the_field() {
    let (mut s, library) = plain_shelf();
    let mut settings = shelf_settings();
    press(&mut s, &library, &mut settings, right());
    let (pulse, _) = press(&mut s, &library, &mut settings, up());
    assert!(matches!(pulse, Some(MenuPulse::Move)));
    assert_eq!(s.zone, Zone::Bar(0), "up from the shelf reaches the pills");

    let (pulse, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    assert!(
        matches!(pulse, Some(MenuPulse::Boundary)),
        "Default is applied"
    );
    assert!(fx.connect.is_none() && fx.nav.is_none());
    press(&mut s, &library, &mut settings, right());
    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    assert!(fx.connect.is_none(), "OK on a pill launched a game");
    assert!(fx.nav.is_none(), "and pushed a screen");
    assert_eq!(settings.library_sort, crate::collate::SortKey::Title.id());
    assert_eq!(s.zone, Zone::Bar(1), "the pill keeps the pad");

    let (pulse, _) = press(&mut s, &library, &mut settings, up());
    assert!(
        matches!(pulse, Some(MenuPulse::Boundary)),
        "up past the pills is the edge the shell hands to the tabs"
    );
    press(&mut s, &library, &mut settings, down());
    assert_eq!(s.zone, Zone::Grid);
    s.adopt_settings(&Ctx::test(&mut settings, &library));
    assert_eq!(s.sort, crate::collate::SortKey::Title);
    assert_eq!(
        s.game(1).map(|g| g.title.as_str()),
        Some("Alpha"),
        "the display order follows the sort"
    );
}

/// Walk to the VIEW group: Grid is one press of OK. Search ends the row, and OK there
/// opens the search.
#[test]
fn the_view_pills_swap_the_arrangement() {
    let (mut s, library) = plain_shelf();
    let mut settings = shelf_settings();
    press(&mut s, &library, &mut settings, up());
    for _ in 0..8 {
        press(&mut s, &library, &mut settings, right());
    }
    assert_eq!(s.zone, Zone::Bar(8));
    let (pulse, _) = press(&mut s, &library, &mut settings, right());
    assert!(matches!(pulse, Some(MenuPulse::Boundary)), "the last pill");
    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    assert!(
        matches!(&fx.nav, Some(crate::screens::Nav::Push(b)) if matches!(**b, Screen::Search(_))),
        "Search opens its screen"
    );
    press(
        &mut s,
        &library,
        &mut settings,
        MenuEvent::Move(MenuDir::Left),
    );
    assert_eq!(s.zone, Zone::Bar(7));
    press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    assert_eq!(settings.library_view, LibraryView::Grid.id());
    s.adopt_settings(&Ctx::test(&mut settings, &library));
    assert_eq!(s.view_mode, LibraryView::Grid);
    assert!(s.snap_scroll, "a new arrangement seats rather than glides");
    assert_eq!(s.applied(), [0, 7]);
}

/// A screen reader hears the tile it stepped onto, then the pill and whether it is
/// the one applied.
#[test]
fn the_announcement_names_the_tile_then_the_pill() {
    let (mut s, library) = plain_shelf();
    let mut settings = shelf_settings();
    // The leading tile is the desktop, and it speaks the caption it draws.
    assert_eq!(
        s.announcement(&Ctx::test(&mut settings, &library))
            .as_deref(),
        Some("Desktop")
    );
    press(&mut s, &library, &mut settings, right());
    assert_eq!(
        s.announcement(&Ctx::test(&mut settings, &library))
            .as_deref(),
        Some("Zeta")
    );
    press(&mut s, &library, &mut settings, up());
    assert_eq!(
        s.announcement(&Ctx::test(&mut settings, &library))
            .as_deref(),
        Some("Sort Default, selected")
    );
    press(&mut s, &library, &mut settings, right());
    assert_eq!(
        s.announcement(&Ctx::test(&mut settings, &library))
            .as_deref(),
        Some("Sort A–Z")
    );
}

/// B on a pill leaves the screen, as it does from any other line.
#[test]
fn back_on_a_pill_leaves_like_any_line() {
    let (mut s, library) = plain_shelf();
    let mut settings = shelf_settings();
    press(&mut s, &library, &mut settings, up());
    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Back);
    assert!(matches!(fx.nav, Some(crate::screens::Nav::Pop)));
}

/// A pointer leaves the Hosts shelf from any row. Quiet, the shelf rests on its top
/// row in the same column, so it scrolls home instead of over the returning row.
#[test]
fn a_quiet_shelf_rests_on_its_top_row() {
    let (_, library) = live_shelf();
    let mut s = LibraryScreen::embedded(&host());
    s.sync(&library);
    s.grid_cols_last = Some(3);
    s.cursor = 4;
    s.seat_grid_col();
    s.set_quiet(false);
    assert!(!s.at_top());
    s.follow = false;
    s.set_quiet(true);
    assert!(s.at_top(), "cursor {}", s.cursor);
    assert_eq!(s.cursor, 1, "the column stays");
    assert!(s.follow, "the scroll chases it");
}

/// Under the Hosts row, a finger that pulls the games down past their top hands focus back
/// to the row at its lift. A pull the other way keeps it in the games. A trackpad's cursor
/// resting on the games leaves the row its focus until it moves off them.
#[test]
fn pulling_the_games_past_their_top_brings_the_hosts_row_back() {
    use crate::screens::home::HomeScreen;
    let (_, library) = live_shelf();
    let mut settings = pf_client_core::trust::Settings::default();
    let hosts = [host()];
    let mut ctx = Ctx {
        hosts: &hosts,
        ..Ctx::test(&mut settings, &library)
    };
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let rect = Rect::from_xywh(0.0, 0.0, 1280.0, 800.0);
    let mut frames = |home: &mut HomeScreen, ctx: &mut Ctx, n: usize| {
        for _ in 0..n {
            ctx.t += 1.0 / 60.0;
            home.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, ctx);
        }
    };
    let mut home = HomeScreen::new();
    let mut fx = Outbox::default();
    home.set_shelf(LibraryScreen::embedded(&host()), &mut ctx, &mut fx);
    frames(&mut home, &mut ctx, 60);
    home.menu(down(), &mut ctx, &mut fx);
    home.menu(down(), &mut ctx, &mut fx);
    assert!(home.shelf().is_some(), "focus went down into the games");
    frames(&mut home, &mut ctx, 60);

    let finger = |kind| Pointer {
        x: 640.0,
        y: 500.0,
        kind,
    };
    let pull = |home: &mut HomeScreen, ctx: &mut Ctx, dy: f64| {
        let mut takes = |kind| {
            let drag = crate::screens::Raw::Finger(finger(kind));
            home.raw(drag, ctx, &mut Outbox::default())
        };
        assert!(takes(PointerKind::PanStart { horizontal: false }));
        assert!(takes(PointerKind::Pan { dx: 0.0, dy }));
        assert!(takes(PointerKind::Fling { vx: 0.0, vy: 0.0 }));
    };
    pull(&mut home, &mut ctx, -40.0);
    assert!(home.shelf().is_some(), "a pull up stays in the games");
    frames(&mut home, &mut ctx, 60);
    pull(&mut home, &mut ctx, 80.0);
    assert!(home.shelf().is_none(), "the row has focus again");

    let hover = |x, y| Pointer {
        x,
        y,
        kind: PointerKind::Move,
    };
    home.pointer(hover(640.0, 500.0), &mut ctx, &mut fx);
    assert!(home.shelf().is_none(), "a cursor resting on the games");
    frames(&mut home, &mut ctx, 60);
    home.pointer(hover(200.0, 60.0), &mut ctx, &mut fx);
    home.pointer(hover(640.0, 500.0), &mut ctx, &mut fx);
    assert!(home.shelf().is_some(), "back onto the games from the row");
}

/// A pointer reaches a sort pill short of its edge: the pill is 32 dp high and answers on 44,
/// so a hover 4 dp above it focuses it.
#[test]
fn a_hover_just_above_a_pill_focuses_it() {
    let (mut s, library) = live_shelf();
    let mut settings = pf_client_core::trust::Settings {
        library_view: LibraryView::Grid.id().to_string(),
        ..Default::default()
    };
    grid_frames(&mut s, &library, &mut settings, 60, "pill-reach");
    let pill = (s.hits.iter())
        .find(|(z, _)| *z == Zone::Bar(1))
        .expect("the pill is drawn")
        .1;
    let hover = Pointer {
        x: f64::from(pill.center_x()),
        y: f64::from(pill.top) - 4.0,
        kind: PointerKind::Move,
    };
    let mut fx = Outbox::default();
    s.pointer(hover, &mut Ctx::test(&mut settings, &library), &mut fx);
    assert_eq!(s.zone, Zone::Bar(1));
}

/// On a plain grid, Up from row 0 reaches the pills; anywhere else it is a row move.
#[test]
fn up_reaches_the_pills_from_the_grids_top_row_only() {
    let (mut s, library) = plain_shelf();
    let mut settings = pf_client_core::trust::Settings {
        library_view: LibraryView::Grid.id().to_string(),
        ..Default::default()
    };
    // This test draws no frame; navigation reads the last drawn column count.
    s.grid_cols_last = Some(3);
    press(&mut s, &library, &mut settings, down());
    assert_eq!(s.view_mode, LibraryView::Grid);
    // The desktop tile is a one-tile lead band, so it owns row 0 and the games
    // section restarts at column 0 below it — the same split launchers get.
    assert_eq!(s.cursor, 1, "down moved a row");
    press(&mut s, &library, &mut settings, down());
    assert_eq!(s.cursor, 4, "and a second row inside the games section");

    press(&mut s, &library, &mut settings, up());
    let (pulse, _) = press(&mut s, &library, &mut settings, up());
    assert!(matches!(pulse, Some(MenuPulse::Move)));
    assert_eq!(s.zone, Zone::Grid, "up out of the second row is a row move");
    assert_eq!(s.cursor, 0);

    press(&mut s, &library, &mut settings, up());
    assert!(
        matches!(s.zone, Zone::Bar(_)),
        "…and from the top row it reaches the pills"
    );
}

/// The Games tab's lines: the desktop leaves the grid for its band, focus arrives on
/// the band, Down enters the grid's top row, and above the band sit the chips, then
/// the pills, then the edge. Every step is a direction.
#[test]
fn the_games_tab_walks_chips_bands_and_grid_as_lines() {
    let (mut s, library) = live_shelf();
    let mut settings = pf_client_core::trust::Settings {
        library_view: LibraryView::Grid.id().to_string(),
        ..Default::default()
    };
    s.grid_cols_last = Some(3);
    press(&mut s, &library, &mut settings, down());
    assert_eq!(
        s.zone,
        Zone::Grid,
        "arrival on the Desktops band, Down into the grid"
    );
    assert_eq!(s.focused().map(|g| g.title.as_str()), Some("Zeta"));
    assert!(
        !s.view
            .iter()
            .any(|&i| s.games[i].id == crate::library::DESKTOP_ID),
        "the desktop tile left the grid for its band"
    );
    press(&mut s, &library, &mut settings, down());
    assert_eq!(s.cursor, 3, "inside the grid, Down is a row");
    press(&mut s, &library, &mut settings, up());
    press(&mut s, &library, &mut settings, up());
    assert_eq!(
        s.zone,
        Zone::Band { band: 0, item: 0 },
        "the top row hands up"
    );
    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    let desk = fx.connect.expect("OK on a desktop tile streams");
    assert_eq!(desk.launch, None, "and launches nothing");
    press(&mut s, &library, &mut settings, up());
    assert_eq!(s.zone, Zone::Chip(0));
    press(&mut s, &library, &mut settings, up());
    assert!(
        matches!(s.zone, Zone::Bar(_)),
        "Up from the chips reaches the pills"
    );
    let (pulse, _) = press(&mut s, &library, &mut settings, up());
    assert!(matches!(pulse, Some(MenuPulse::Boundary)), "then the tabs");
    press(&mut s, &library, &mut settings, down());
    assert_eq!(s.zone, Zone::Chip(0), "and Down comes back");
    // The host pill opens Host and profile; Customize sits beside it.
    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    assert!(matches!(
        fx.nav,
        Some(crate::screens::Nav::Push(ref screen)) if matches!(**screen, Screen::Profiles(_))
    ));
    press(&mut s, &library, &mut settings, right());
    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    assert!(matches!(
        fx.nav,
        Some(crate::screens::Nav::Push(ref screen)) if matches!(**screen, Screen::Customize(_))
    ));
}

/// One notch of the wheel over the screen.
fn wheel(
    s: &mut LibraryScreen,
    library: &LibraryShared,
    settings: &mut pf_client_core::trust::Settings,
    up: bool,
) {
    let p = Pointer {
        x: 640.0,
        y: 400.0,
        kind: PointerKind::Scroll { up },
    };
    s.pointer(p, &mut Ctx::test(settings, library), &mut Outbox::default());
}

/// The wheel goes where Up and Down go: from a band it moves the focus a line, inside the
/// grid a row, and from the grid's top row back up to the band and the lines above it.
#[test]
fn the_wheel_follows_the_focus_across_the_lines() {
    let (mut s, library) = live_shelf();
    let mut settings = pf_client_core::trust::Settings {
        library_view: LibraryView::Grid.id().to_string(),
        ..Default::default()
    };
    s.view_mode = LibraryView::Grid;
    s.grid_cols_last = Some(3);
    s.place_zone(&Ctx::test(&mut settings, &library));
    let desktops = Zone::Band { band: 0, item: 0 };
    assert_eq!(s.zone, desktops, "focus arrives on the Desktops band");

    wheel(&mut s, &library, &mut settings, false);
    assert_eq!((s.zone, s.cursor), (Zone::Grid, 0), "down from the band");
    wheel(&mut s, &library, &mut settings, false);
    assert_eq!((s.zone, s.cursor), (Zone::Grid, 3), "down a row");
    wheel(&mut s, &library, &mut settings, true);
    wheel(&mut s, &library, &mut settings, true);
    assert_eq!(s.zone, desktops, "up from the grid's top row");
    wheel(&mut s, &library, &mut settings, true);
    assert_eq!(s.zone, Zone::Chip(0), "up from the band");
}

/// On the coverflow the wheel walks the covers, one a notch.
#[test]
fn the_wheel_walks_the_shelfs_covers() {
    let (mut s, library) = plain_shelf();
    let mut settings = shelf_settings();
    s.place_zone(&Ctx::test(&mut settings, &library));
    assert_eq!((s.zone, s.cursor), (Zone::Grid, 0));
    wheel(&mut s, &library, &mut settings, false);
    wheel(&mut s, &library, &mut settings, false);
    wheel(&mut s, &library, &mut settings, true);
    assert_eq!((s.zone, s.cursor), (Zone::Grid, 1));
}

/// The shelf is the Games section's other arrangement: the tab keeps its rows, and the
/// coverflow is one line — Left and Right walk it, Up and Down leave it.
#[test]
fn the_shelf_is_one_line_among_the_tabs_rows() {
    let (mut s, library) = live_shelf();
    let mut settings = shelf_settings();
    press(&mut s, &library, &mut settings, down());
    assert_eq!(
        s.zone,
        Zone::Grid,
        "Down from the Desktops band enters the shelf"
    );
    press(&mut s, &library, &mut settings, right());
    assert_eq!(s.cursor, 1, "Right walks the covers");
    let (pulse, _) = press(&mut s, &library, &mut settings, down());
    assert!(
        matches!(pulse, Some(MenuPulse::Boundary)),
        "nothing below the shelf"
    );
    press(&mut s, &library, &mut settings, up());
    assert_eq!(s.zone, Zone::Band { band: 0, item: 0 });
    assert_eq!(s.cursor, 1, "and the shelf keeps its place");
}

/// A failed list keeps the chips and the Desktops row, with Retry where the field was.
/// Focus lands on Retry; Up walks to the tabs. A drilled shelf has only the button.
#[test]
fn a_failed_list_offers_retry_and_a_way_up() {
    crate::screens::settings::tests::fake_home();
    let library = LibraryShared::default();
    library.set_phase(
        &library.req(),
        LibraryPhase::Error {
            title: "Couldn't load the library".into(),
            body: "The host refused.".into(),
            can_retry: true,
        },
    );
    let mut settings = pf_client_core::trust::Settings::default();
    let mut s = LibraryScreen::new(&host());
    let (pulse, _) = press(&mut s, &library, &mut settings, right());
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    assert_eq!(s.zone, Zone::State, "focus lands on Retry");
    assert!(hint_keys(&s, &library, &mut settings).contains(&HintKey::Confirm));
    press(&mut s, &library, &mut settings, up());
    assert_eq!(
        s.zone,
        Zone::Band { band: 0, item: 0 },
        "the desk still streams"
    );
    press(&mut s, &library, &mut settings, up());
    assert_eq!(s.zone, Zone::Chip(0));
    let (pulse, _) = press(&mut s, &library, &mut settings, up());
    assert!(
        matches!(pulse, Some(MenuPulse::Boundary)),
        "the tabs are one more Up"
    );
    press(&mut s, &library, &mut settings, down());
    press(&mut s, &library, &mut settings, down());
    let (pulse, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    assert!(matches!(pulse, Some(MenuPulse::Confirm)));
    assert!(
        matches!(fx.cmds.as_slice(), [ConsoleCmd::FetchLibrary { .. }]),
        "Retry fetches again"
    );

    let mut s = LibraryScreen::new(&host());
    s.all_titles();
    library.set_phase(
        &library.req(),
        LibraryPhase::Error {
            title: "Couldn't load the library".into(),
            body: "The host refused.".into(),
            can_retry: true,
        },
    );
    let (pulse, _) = press(&mut s, &library, &mut settings, up());
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    assert_eq!(s.zone, Zone::State);
    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    assert!(!fx.cmds.is_empty());
}

/// A failed list's line that wraps pushes Retry down: between the line's last row and the
/// button stands the same air for a line of two rows as for one, at 1280 and at 710 dp.
#[test]
fn a_wrapped_state_line_keeps_its_air_over_the_button() {
    let fonts = crate::theme::build_fonts().unwrap();
    let short = "The host didn't answer.";
    let long = "The host didn't answer. Check that it is awake, on this network, and that \
                nothing between the two blocks the ports it listens on.";
    // The line's height and the air under it to the button, px.
    let laid = |body: &str, width: i32| -> (f32, f32) {
        crate::screens::settings::tests::fake_home();
        let library = LibraryShared::default();
        let error = LibraryPhase::Error {
            title: "Couldn't load the library".into(),
            body: body.into(),
            can_retry: true,
        };
        library.set_phase(&library.req(), error);
        let mut settings = pf_client_core::trust::Settings::default();
        let mut s = LibraryScreen::new(&host());
        let mut surface = skia_safe::surfaces::raster_n32_premul((width, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, width as f32, 800.0);
        let mut frame = |s: &mut LibraryScreen| {
            let ctx = &mut Ctx::test(&mut settings, &library);
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, ctx);
        };
        for _ in 0..60 {
            frame(&mut s);
        }
        crate::textprobe::begin();
        frame(&mut s);
        let runs = crate::textprobe::end();
        let line = runs
            .iter()
            .find(|r| r.text == body)
            .expect("the line is drawn");
        let button = s.grid.borrow().rect(games::state_id()).expect("Retry");
        (line.y1 - line.y0, button.top - line.y1)
    };
    for width in [1280, 710] {
        let (one, air) = laid(short, width);
        let (two, wrapped_air) = laid(long, width);
        assert!(
            two > 1.5 * one,
            "the long line wraps at {width}: {one} {two}"
        );
        assert!(
            (wrapped_air - air).abs() <= 1.0,
            "at {width} px the button keeps {air} px under a line of one row, {wrapped_air} \
             under two"
        );
    }
}

/// While the list loads the tab's Desktops row holds focus, and Up still leaves.
#[test]
fn a_loading_list_keeps_focus_on_the_desktops_row() {
    crate::screens::settings::tests::fake_home();
    let library = LibraryShared::default();
    let mut settings = pf_client_core::trust::Settings::default();
    let mut s = LibraryScreen::new(&host());
    let (pulse, _) = press(&mut s, &library, &mut settings, down());
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    assert_eq!(s.zone, Zone::Band { band: 0, item: 0 });
    press(&mut s, &library, &mut settings, up());
    let (pulse, _) = press(&mut s, &library, &mut settings, up());
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    assert_eq!(s.zone, Zone::Chip(0));
}

/// One band, or a search's shelf.
#[derive(Clone, Copy, Debug)]
enum Ask {
    Band(crate::library::Section),
    Search(&'static str),
}

/// Recently played, Favorites and a search on one shelf, by title: a launcher played last,
/// one never played, favourites among games and launchers, a title in katakana.
/// `pf_client_core::library_rows` keeps the same table for the desktop shells.
#[test]
fn each_band_holds_what_the_table_says() {
    use crate::library::Section;
    crate::screens::settings::tests::fake_home();
    let library = LibraryShared::default();
    let mut list = games(&[
        ("Steam", None),
        ("Heroic", None),
        ("Zed", None),
        ("ゼルダの伝説", None),
        ("Mid", None),
        ("Alpha", None),
    ]);
    list[0].launcher = true;
    list[1].launcher = true;
    for (i, at) in [(0, 50), (3, 20), (4, 40), (5, 30)] {
        list[i].stats = Some(pf_client_core::library::GameStats {
            last_played_unix_ms: at,
            ..Default::default()
        });
    }
    library.set_games(&library.req(), list);
    // The sort, the Games row on, what is asked, the titles it holds.
    let table: [(&str, bool, Ask, &[&str]); 7] = [
        (
            "host",
            true,
            Ask::Band(Section::Recent),
            &["Mid", "Alpha", "ゼルダの伝説"],
        ),
        (
            "title",
            true,
            Ask::Band(Section::Favorites),
            &["Steam", "Heroic", "Alpha", "Zed"],
        ),
        (
            "title",
            false,
            Ask::Band(Section::Favorites),
            &["Steam", "Heroic", "Alpha", "Zed"],
        ),
        (
            "host",
            true,
            Ask::Band(Section::Favorites),
            &["Steam", "Heroic", "Zed", "Alpha"],
        ),
        ("host", true, Ask::Search("ぜるだ"), &["ゼルダの伝説"]),
        ("host", true, Ask::Search("ｚｅｄ"), &["Zed"]),
        ("host", true, Ask::Search("ZED"), &["Zed"]),
    ];
    for (sort, games_on, ask, want) in table {
        let mut s = LibraryScreen::new(&host());
        s.sync(&library);
        let mut settings = pf_client_core::trust::Settings {
            library_sort: sort.into(),
            library_sections: if games_on { "" } else { "-games" }.into(),
            ..Default::default()
        };
        for id in ["g0", "g1", "g2", "g5"] {
            crate::library::toggle_favorite(&mut settings, &s.host.fp_hex, id);
        }
        s.adopt_settings(&Ctx::test(&mut settings, &library));
        let held: Vec<usize> = match ask {
            Ask::Band(section) => {
                let (bands, _) = s.bands(&Ctx::test(&mut settings, &library));
                (bands.into_iter().filter(|b| b.section == section))
                    .flat_map(|b| b.items)
                    .filter_map(|it| match it {
                        games::Item::Game(i) => Some(i),
                        _ => None,
                    })
                    .collect()
            }
            Ask::Search(q) => {
                s.set_query(q);
                s.view.clone()
            }
        };
        let got: Vec<&str> = held.iter().map(|&i| s.games[i].title.as_str()).collect();
        assert_eq!(got, want, "{sort}, Games row {games_on}, {ask:?}");
    }
}

/// A band holds its titles out of the grid only while it shows; Recently played is
/// newest first and skips what was never played.
#[test]
fn a_band_holds_its_titles_out_of_the_grid_only_while_it_shows() {
    crate::screens::settings::tests::fake_home();
    let library = LibraryShared::default();
    let mut list = games(&[
        ("Steam", None),
        ("Old", None),
        ("New", None),
        ("Never", None),
    ]);
    list[0].launcher = true;
    let played = |at| {
        Some(pf_client_core::library::GameStats {
            last_played_unix_ms: at,
            ..Default::default()
        })
    };
    list[1].stats = played(5);
    list[2].stats = played(9);
    library.set_games(&library.req(), list);
    let mut s = LibraryScreen::new(&host());
    s.sync(&library);
    let mut settings = pf_client_core::trust::Settings::default();
    let titles = |s: &LibraryScreen, band: &games::Band| -> Vec<String> {
        (band.items.iter())
            .map(|it| match it {
                games::Item::Game(i) => s.games[*i].title.clone(),
                games::Item::Desktop(h) => h.name.clone(),
                games::Item::Collection(c) => s.collections[*c].label.clone(),
            })
            .collect()
    };
    s.adopt_settings(&Ctx::test(&mut settings, &library));
    let (bands, before) = s.bands(&Ctx::test(&mut settings, &library));
    let sections: Vec<_> = bands.iter().map(|b| b.section).collect();
    use crate::library::Section;
    assert_eq!(
        sections,
        vec![Section::Desktops, Section::Recent, Section::Launchers]
    );
    assert_eq!(
        before, 3,
        "all three sit above the grid, favorites hidden empty"
    );
    assert_eq!(titles(&s, &bands[1]), vec!["New", "Old"]);
    assert!(!s.view.iter().any(|&i| s.games[i].launcher));

    settings.library_sections = "-launchers,-desktops".into();
    s.adopt_settings(&Ctx::test(&mut settings, &library));
    let (bands, _) = s.bands(&Ctx::test(&mut settings, &library));
    assert!(bands
        .iter()
        .all(|b| !matches!(b.section, Section::Launchers | Section::Desktops)));
    assert!(
        !s.view.iter().any(|&i| s.games[i].leads()),
        "switched off, the launchers and the desktop stay off"
    );
    assert!(!s.view.is_empty(), "the titles still fill the grid");
}

/// The Running row leads every stored order with this device's own games. It comes in above
/// the focus without taking it, and hands the focus down when its game ends.
#[test]
fn the_running_row_leads_and_leaves_the_focus_where_it_is() {
    use crate::library::Section;
    crate::screens::settings::tests::fake_home();
    let library = LibraryShared::default();
    library.set_games(&library.req(), games(&[("Own", None), ("Other", None)]));
    let mut s = LibraryScreen::new(&host());
    let mut settings = pf_client_core::trust::Settings {
        library_sections: "games,desktops".into(),
        ..Default::default()
    };
    let up = |id: &str, endable| pf_client_core::library::RunningGame {
        app_id: Some(id.into()),
        title: String::new(),
        state: "running".into(),
        awaiting_window: false,
        session_id: None,
        endable,
        plane: String::new(),
        outcome: None,
    };
    let mut frame = |s: &mut LibraryScreen| {
        let ctx = Ctx::test(&mut settings, &library);
        s.sync(&library);
        s.adopt_settings(&ctx);
        let (bands, _) = s.place_zone(&ctx);
        let on = match s.zone {
            Zone::Band { band, .. } => Some(bands[band].section),
            _ => None,
        };
        (bands, on)
    };
    let sections = |bands: &[games::Band]| bands.iter().map(|b| b.section).collect::<Vec<_>>();

    library.set_running(&[up("g1", false)]);
    let (bands, _) = frame(&mut s);
    assert_eq!(
        sections(&bands),
        [Section::Desktops],
        "another device's game"
    );

    s.zone = Zone::Band { band: 0, item: 0 };
    frame(&mut s);
    library.set_running(&[up("g0", true), up("g1", false)]);
    let (bands, on) = frame(&mut s);
    assert_eq!(sections(&bands), [Section::Running, Section::Desktops]);
    assert_eq!(on, Some(Section::Desktops), "the focus stays on its row");
    assert!(matches!(bands[0].items[..], [games::Item::Game(i)] if s.games[i].id == "g0"));

    s.zone = Zone::Band { band: 0, item: 0 };
    frame(&mut s);
    library.set_running(&[]);
    let (bands, on) = frame(&mut s);
    assert_eq!(sections(&bands), [Section::Desktops]);
    assert_eq!(on, None, "the grid stood under it");
}

#[test]
fn the_legend_swaps_with_the_focus() {
    let (mut s, library) = plain_shelf();
    let mut settings = shelf_settings();
    let field = hint_keys(&s, &library, &mut settings);
    assert!(field.contains(&HintKey::Confirm) && field.contains(&HintKey::Secondary));
    assert!(
        !field.contains(&HintKey::Up),
        "the pills are in sight, not a hint"
    );

    press(&mut s, &library, &mut settings, up());
    let pills = hint_keys(&s, &library, &mut settings);
    assert!(pills.contains(&HintKey::Confirm) && pills.contains(&HintKey::Back));
    assert!(
        !pills.contains(&HintKey::Secondary),
        "the pills' legend still offered the field's options"
    );
    assert!(
        pills.len() <= 4,
        "the legend is read from a sofa: {} entries",
        pills.len()
    );
}

/// A plain shelf in its art wait draws a spinner, so it offers no pills to walk onto.
#[test]
fn a_plain_shelf_offers_no_pills_until_its_field_shows() {
    let (mut s, library) = plain_shelf();
    s.entrance_armed = false;
    let mut settings = shelf_settings();
    let (pulse, _) = press(&mut s, &library, &mut settings, up());
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    assert_eq!(s.zone, Zone::Grid);
}

/// List landed, no art yet.
fn waiting_shelf() -> LibraryScreen {
    let mut s = LibraryScreen::new(&host());
    s.phase = LibraryPhase::Ready;
    s.games = std::sync::Arc::new(
        (0..6)
            .map(|i| LibraryGame {
                id: format!("g{i}"),
                title: format!("Game {i}"),
                store: "steam".into(),
                ..Default::default()
            })
            .collect(),
    );
    s.recollate();
    s
}

/// Unarmed `None` is not settled. First draw is entrance frame 1 (fade 0).
#[test]
fn a_shelf_is_hidden_until_its_entrance_begins_not_settled() {
    let mut s = waiting_shelf();
    s.arm_entrance(10.0, false);
    assert!(!s.entrance_armed, "armed with nothing to show");
    for steps in 0..s.len() {
        let at = s.entrance_at(steps, 10.0);
        assert_eq!(
            (at.travel, at.fade),
            (0.0, 0.0),
            "card {steps} was drawn before the entrance began"
        );
    }
    s.arm_entrance(10.39, false);
    assert!(!s.entrance_armed, "the deadline is 400 ms");

    s.arm_entrance(10.4, false);
    assert!(s.entrance_armed);
    assert_eq!(s.entrance_at(0, 10.4).fade, 0.0, "the shelf flashed");

    s.entrance = None;
    assert_eq!(s.entrance_at(3, 99.0), EntranceAt::SETTLED);
}

#[test]
fn decoded_art_arms_the_entrance_without_waiting_out_the_deadline() {
    let mut s = waiting_shelf();
    s.arm_entrance(4.0, false);
    assert!(!s.entrance_armed);
    let mut surface = skia_safe::surfaces::raster_n32_premul((2, 2)).expect("2×2 raster");
    s.covers.art.insert("g1".into(), surface.image_snapshot());
    s.arm_entrance(4.05, false);
    assert!(s.entrance_armed, "a decoded poster is the whole point");
}

/// Stamp after draw. Arrival-order LRU drops the neighbourhood the cursor is in.
#[test]
fn eviction_drops_the_coldest_and_keeps_the_focused_neighbourhood() {
    let live: Vec<String> = (0..ArtBudget::DESKTOP.held + 40)
        .map(|i| format!("g{i}"))
        .collect();
    let mut seen = HashMap::new();
    for id in &live {
        seen.insert(id.clone(), 10u64);
    }
    let hot: Vec<String> = (100..112).map(|i| format!("g{i}")).collect();
    for id in &hot {
        seen.insert(id.clone(), 9_000);
    }
    let dropped = art_to_evict(&live, &seen, ArtBudget::DESKTOP.held);
    assert_eq!(dropped.len(), 40, "trimmed back to exactly the budget");
    for id in &hot {
        assert!(!dropped.contains(id), "{id} was on screen and got evicted");
    }
}

#[test]
fn eviction_does_nothing_under_the_budget() {
    let live: Vec<String> = (0..ArtBudget::DESKTOP.held)
        .map(|i| format!("g{i}"))
        .collect();
    assert!(art_to_evict(&live, &HashMap::new(), ArtBudget::DESKTOP.held).is_empty());
}

/// Cache ≥ focused shelf card, ≤ source, source aspect. Smaller magnifies; larger wastes GPU.
#[test]
fn a_cached_poster_is_bounded_by_the_size_it_is_drawn_at() {
    for k in [0.75, 1.0, 1.25, 1.5, 1.8, 2.7, 3.0] {
        for src in [(600, 900), (1000, 1500), (460, 215), (300, 450), (64, 64)] {
            let (w, h) = art_cache_size(src, k);
            assert!(
                w <= src.0 && h <= src.1,
                "{src:?} at k={k} was enlarged to {w}×{h}"
            );
            let drawn = (POSTER_W * k).min(f64::from(src.0));
            assert!(
                f64::from(w) >= drawn - 1.0,
                "{src:?} at k={k} cached {w} px wide, under the {drawn:.0} px drawn"
            );
            assert!(
                f64::from(w) <= ART_CACHE_W * k + 1.0 && f64::from(h) <= ART_CACHE_H * k + 1.0,
                "{src:?} at k={k} cached {w}×{h}, outside the cache box"
            );
            let (want, got) = (
                f64::from(src.0) / f64::from(src.1),
                f64::from(w) / f64::from(h),
            );
            assert!(
                (want - got).abs() < 0.02,
                "{src:?} at k={k} came back {w}×{h} — aspect {got:.3} for a {want:.3} source"
            );
        }
    }
}

/// 8 columns at 16:9 × ~3 visible rows; 6 is generous. `k` is height/800, so the row count
/// is stable.
const SCREENFUL: usize = 8 * 6;

/// What one screen of covers plus the render targets holds at `k`, bytes.
fn screenful_bytes(src: (i32, i32), k: f64) -> usize {
    // RGBA + 1/3 for the mip chain `decode_poster` bakes.
    let bytes = |(w, h): (i32, i32)| (w as usize) * (h as usize) * 4 * 4 / 3;
    bytes(art_cache_size(src, k)) * SCREENFUL + 2 * (1280.0 * k) as usize * (800.0 * k) as usize * 4
}

/// Over budget, Skia purges and the next frame re-decodes JPEG on the render thread.
#[test]
fn a_screenful_of_covers_fits_the_gpu_budget() {
    // Through 1440p. 4K + 1000×1500 art is outside `DEFAULT_GPU_CACHE_BYTES`.
    for k in [0.75, 1.0, 1.35, 1.8] {
        for src in [(600, 900), (1000, 1500)] {
            let need = screenful_bytes(src, k);
            let budget = crate::shell::DEFAULT_GPU_CACHE_BYTES;
            assert!(
                need < budget,
                "{src:?} art at k={k}: {} MB needed over a {} MB budget",
                need >> 20,
                budget >> 20
            );
        }
    }
}

/// The desktop overlay keeps its slots out of the budget and grows it with the surface: a 4K
/// screenful of the largest art fits, and 1080p keeps the budget it had.
#[test]
fn a_4k_screenful_of_covers_fits_the_grown_budget() {
    use crate::shell::{gpu_cache_budget, DEFAULT_GPU_CACHE_BYTES as BASE};
    let k = 2160.0 / 800.0;
    let (w, h) = art_cache_size((1000, 1500), k);
    let covers = w as usize * h as usize * 4 * 4 / 3 * SCREENFUL;
    let budget = gpu_cache_budget(BASE, [k]);
    assert!(
        covers < budget,
        "{} MB of covers over {} MB",
        covers >> 20,
        budget >> 20
    );
    assert_eq!(gpu_cache_budget(BASE, [1.35]), BASE);
    assert_eq!(gpu_cache_budget(BASE, [0.75]), BASE);
    assert_eq!(gpu_cache_budget(BASE, [3.0]), 4 * BASE);
}

/// The floor a memory-tight host may pass, pinned to what 1080p actually needs.
///
/// A television is `k` 1.35. A TV client should copy this number, not a fraction of the
/// desktop default: a cache under the working set re-decodes covers on the render thread
/// every frame.
#[test]
fn the_gpu_budget_floor_covers_a_1080p_screenful() {
    for src in [(600, 900), (1000, 1500)] {
        let need = screenful_bytes(src, 1.35);
        let floor = crate::shell::MIN_GPU_CACHE_BYTES;
        assert!(
            need < floor,
            "{src:?} art at 1080p: {} MB needed under a {} MB floor",
            need >> 20,
            floor >> 20
        );
    }
}

#[test]
fn never_drawn_posters_are_evicted_before_merely_old_ones() {
    let live: Vec<String> = (0..ArtBudget::DESKTOP.held + 2)
        .map(|i| format!("g{i}"))
        .collect();
    let mut seen: HashMap<String, u64> = live.iter().map(|id| (id.clone(), 5)).collect();
    seen.remove("g7");
    seen.remove("g9");
    let dropped = art_to_evict(&live, &seen, ArtBudget::DESKTOP.held);
    assert_eq!(dropped.len(), 2);
    assert!(dropped.contains(&"g7".to_string()));
    assert!(dropped.contains(&"g9".to_string()));
}

/// 200 titles in the grid, the desktop tile leading them.
fn long_grid() -> (
    LibraryScreen,
    LibraryShared,
    pf_client_core::trust::Settings,
) {
    crate::screens::settings::tests::fake_home();
    let library = LibraryShared::default();
    let titles: Vec<String> = (0..200).map(|i| format!("Title {i:03}")).collect();
    let spec: Vec<(&str, Option<&str>)> = titles.iter().map(|t| (t.as_str(), None)).collect();
    library.set_games(&library.req(), games(&spec));
    let mut s = LibraryScreen::new(&host());
    // A drilled shelf's plain grid: no sections above.
    s.all_titles();
    s.sync(&library);
    s.entrance_armed = true;
    let settings = pf_client_core::trust::Settings {
        library_view: LibraryView::Grid.id().to_string(),
        ..Default::default()
    };
    (s, library, settings)
}

/// Frames at 60 Hz; the drawn cells' indices. `PF_GRID_DUMP=<dir>` also writes the frame.
fn grid_frames(
    s: &mut LibraryScreen,
    library: &LibraryShared,
    settings: &mut pf_client_core::trust::Settings,
    frames: usize,
    name: &str,
) -> Vec<usize> {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let rect = Rect::from_xywh(0.0, 0.0, 1280.0, 800.0);
    for _ in 0..frames {
        surface
            .canvas()
            .clear(skia_safe::Color4f::new(0.0, 0.0, 0.0, 1.0));
        s.render(
            surface.canvas(),
            rect,
            1.0,
            1.0 / 60.0,
            &fonts,
            &mut Ctx::test(settings, library),
        );
    }
    if let Ok(dir) = std::env::var("PF_GRID_DUMP") {
        let png = surface
            .image_snapshot()
            .encode(None, skia_safe::EncodedImageFormat::PNG, None)
            .expect("png");
        std::fs::write(format!("{dir}/{name}.png"), png.as_bytes()).expect("write");
    }
    (0..s.geom.len())
        .filter(|i| !s.geom[*i].is_empty())
        .collect()
}

#[test]
fn a_long_grid_draws_only_the_rows_in_view() {
    let (mut s, library, mut settings) = long_grid();
    let drawn = grid_frames(&mut s, &library, &mut settings, 60, "grid-top");
    assert_eq!(drawn.first(), Some(&0), "the desktop tile");
    assert!(drawn.len() < 40, "a screenful, not the library: {drawn:?}");
    assert!(!drawn.contains(&200));

    s.cursor = 57;
    s.seat_grid_col();
    let drawn = grid_frames(&mut s, &library, &mut settings, 90, "grid-mid");
    assert!(drawn.contains(&57) && !drawn.contains(&0), "{drawn:?}");

    s.cursor = 200;
    s.seat_grid_col();
    let drawn = grid_frames(&mut s, &library, &mut settings, 90, "grid-end");
    assert_eq!(drawn.last(), Some(&200), "the last title in view");
    assert!(drawn.len() < 40, "{drawn:?}");
}

/// With no band to run under, the grid stops at its rect: a card cut by the rect's top takes
/// the pointer on its drawn part alone.
#[test]
fn a_card_cut_by_the_grid_top_takes_no_pointer_above_it() {
    crate::blur::set_style_override(Some(crate::blur::Style::Off));
    let (mut s, library, mut settings) = long_grid();
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 1000)).unwrap();
    let rect = Rect::from_xywh(0.0, 300.0, 1280.0, 600.0);
    let mut frame = |s: &mut LibraryScreen, frames: usize| {
        for _ in 0..frames {
            let mut ctx = Ctx::test(&mut settings, &library);
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        }
    };
    s.cursor = 57;
    s.seat_grid_col();
    frame(&mut s, 90);
    // Scroll the top row of whole cards half out over the rect's top.
    let whole = (0..s.geom.len())
        .filter(|&i| !s.geom[i].is_empty() && s.geom[i].top >= rect.top)
        .min_by(|&a, &b| s.geom[a].top.total_cmp(&s.geom[b].top))
        .expect("a whole card");
    let grid = Id::new(GRID, 0);
    let shift = s.geom[whole].top - rect.top + s.geom[whole].height() / 2.0;
    let offset = s.grid.get_mut().offset(grid) + shift;
    s.follow = false;
    s.grid.get_mut().set_offset(grid, offset);
    frame(&mut s, 1);
    crate::blur::set_style_override(None);
    let cut = s.geom[whole];
    assert!(cut.top < rect.top && cut.bottom > rect.top, "{cut:?}");
    let mut ctx = Ctx::test(&mut settings, &library);
    let mut fx = Outbox::default();
    for kind in [PointerKind::Move, PointerKind::Press] {
        let p = Pointer {
            x: f64::from(cut.center_x()),
            y: f64::from(rect.top - 4.0),
            kind,
        };
        assert!(!s.pointer(p, &mut ctx, &mut fx), "{kind:?}");
    }
    assert_eq!(s.cursor, 57);
}

/// The covers asked for from the frames' stamps are the ones a look at every title finds.
#[test]
fn the_stamps_ask_for_what_every_title_would() {
    let (mut s, library, mut settings) = long_grid();
    grid_frames(&mut s, &library, &mut settings, 10, "stamps-top");
    s.cursor = 120;
    s.seat_grid_col();
    grid_frames(&mut s, &library, &mut settings, 2, "stamps-mid");
    s.keep_cover("g7");
    let stamped = s.covers.art_wanted(&s.games, &s.view);
    assert!(stamped.contains(&"g7".to_string()), "{stamped:?}");
    s.covers.stamps_from = u64::MAX;
    assert_eq!(stamped, s.covers.art_wanted(&s.games, &s.view));

    // A title that starts leads the list, so every index moves. The frames after the re-sort
    // ask for the same covers as the full look, the ones with stamps from before it included.
    library.set_running(&[pf_client_core::library::RunningGame {
        app_id: Some("g150".into()),
        title: String::new(),
        state: "running".into(),
        awaiting_window: false,
        session_id: None,
        endable: false,
        plane: String::new(),
        outcome: None,
    }]);
    s.sync(&library);
    assert!(
        s.covers.stamps_from > s.covers.frame,
        "the re-sort restarted the stamps"
    );
    for after in 1..=4 {
        grid_frames(&mut s, &library, &mut settings, 1, "stamps-resort");
        let stamped = s.covers.art_wanted(&s.games, &s.view);
        let from = std::mem::replace(&mut s.covers.stamps_from, u64::MAX);
        assert_eq!(
            stamped,
            s.covers.art_wanted(&s.games, &s.view),
            "frame {after} after the re-sort"
        );
        s.covers.stamps_from = from;
    }
}

/// Under Reduce Motion a jump lands at once, and the row it lands on is drawn in that frame:
/// the reveal reads the layout, and a landing lays the field out again.
#[test]
fn a_landing_jump_draws_its_row_in_the_same_frame() {
    let (mut s, library, mut settings) = long_grid();
    let ui = crate::theme::Frame {
        reduce_motion: true,
        ..Default::default()
    };
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let rect = Rect::from_xywh(0.0, 0.0, 1280.0, 800.0);
    let mut frame = |s: &mut LibraryScreen| {
        let mut ctx = Ctx {
            ui: &ui,
            ..Ctx::test(&mut settings, &library)
        };
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
    };
    for _ in 0..30 {
        frame(&mut s);
    }
    assert!(s.geom[200].is_empty(), "the last row starts out of view");
    s.cursor = 200;
    s.seat_grid_col();
    frame(&mut s);
    assert!(!s.geom[200].is_empty(), "drawn in the frame it lands");
    assert!(s.geom[0].is_empty(), "and the top is left behind");
}

/// A finger drags the grid one to one and a flick carries on; the pad's next move
/// brings the focus row back into view.
#[test]
fn a_finger_pans_the_grid_until_the_pad_moves_focus() {
    let (mut s, library, mut settings) = long_grid();
    grid_frames(&mut s, &library, &mut settings, 30, "pan-0");
    let offset = |s: &LibraryScreen| s.grid.borrow().offset(Id::new(GRID, 0));
    // Title 3 sits in the grid's second row, on screen.
    let cell = s.geom[3];
    assert!(!cell.is_empty());
    let finger = |kind| Pointer {
        x: f64::from(cell.center_x()),
        y: f64::from(cell.center_y()),
        kind,
    };
    assert!(s.pan(finger(PointerKind::PanStart { horizontal: false })));
    assert!(s.pan(finger(PointerKind::Pan {
        dx: 0.0,
        dy: -120.0
    })));
    grid_frames(&mut s, &library, &mut settings, 1, "pan-1");
    assert_eq!(offset(&s), 120.0);
    assert_eq!(
        s.geom[3].top,
        cell.top - 120.0,
        "the cards follow the finger"
    );

    assert!(s.pan(finger(PointerKind::Fling {
        vx: 0.0,
        vy: -1500.0
    })));
    grid_frames(&mut s, &library, &mut settings, 120, "pan-2");
    assert!(offset(&s) > 500.0, "the flick carried on: {}", offset(&s));
    assert!(
        s.geom[0].is_empty() || s.geom[0].bottom <= 0.0,
        "the focus row is left behind"
    );

    let mut fx = Outbox::default();
    s.menu(
        MenuEvent::Move(MenuDir::Down),
        &mut Ctx::test(&mut settings, &library),
        &mut fx,
    );
    grid_frames(&mut s, &library, &mut settings, 120, "pan-3");
    let focus = s.cursor as usize;
    assert!(!s.geom[focus].is_empty(), "focus {focus} back in view");
}

/// Platform-less Steam collates as store: `[None, None]` is one collection, `[Some, None]` two.
fn games(spec: &[(&str, Option<&str>)]) -> Vec<LibraryGame> {
    spec.iter()
        .enumerate()
        .map(|(i, (title, platform))| LibraryGame {
            id: format!("g{i}"),
            title: (*title).to_string(),
            store: "steam".into(),
            platform: platform.map(str::to_string),
            ..Default::default()
        })
        .collect()
}

/// A title hidden in place is no new list: the next title takes its cell, no entrance replays,
/// and one shown again leaves focus where it is.
#[test]
fn a_hidden_title_hands_focus_to_its_neighbour() {
    let (mut s, library) = live_shelf();
    let mut settings = pf_client_core::trust::Settings {
        library_view: LibraryView::Grid.id().to_string(),
        ..Default::default()
    };
    s.grid_cols_last = Some(3);
    press(&mut s, &library, &mut settings, down());
    press(&mut s, &library, &mut settings, right());
    assert_eq!(s.focused().map(|g| g.title.as_str()), Some("Alpha"));
    let entrance = s.entrance_armed;
    let host = library.req().host;
    let alpha = library.drop_title(&host, "g1").expect("on the shelf");
    s.sync(&library);
    s.place_zone(&Ctx::test(&mut settings, &library));
    assert_eq!((s.zone, s.cursor), (Zone::Grid, 1));
    assert_eq!(s.focused().map(|g| g.title.as_str()), Some("Nimbus"));
    assert_eq!(
        s.entrance_armed, entrance,
        "the shelf does not arrive again"
    );

    library.put_title(&host, alpha);
    s.sync(&library);
    assert_eq!(s.focused().map(|g| g.title.as_str()), Some("Nimbus"));
}

/// A band its last title leaves hands focus to the line that takes its place, not the top.
#[test]
fn an_emptied_band_hands_focus_down_not_up() {
    let (mut s, library) = live_shelf();
    let mut settings = pf_client_core::trust::Settings {
        library_view: LibraryView::Grid.id().to_string(),
        ..Default::default()
    };
    crate::library::toggle_favorite(&mut settings, &s.host.fp_hex, "g2");
    s.grid_cols_last = Some(3);
    press(&mut s, &library, &mut settings, down());
    let Zone::Band { band, .. } = s.zone else {
        panic!("Down from Desktops reaches Favorites: {:?}", s.zone);
    };
    let (bands, _) = s.bands(&Ctx::test(&mut settings, &library));
    assert_eq!(bands[band].section, crate::library::Section::Favorites);
    // A frame places the moved focus, as one always does before the host answers.
    s.place_zone(&Ctx::test(&mut settings, &library));

    library.drop_title(&library.req().host, "g2");
    s.sync(&library);
    s.place_zone(&Ctx::test(&mut settings, &library));
    assert_eq!(s.zone, Zone::Grid, "the grid took the band's place");
}

/// A hidden shelf lists the host's answer; OK asks once to show the focused title, and once
/// the host takes it the next one slides into its place.
#[test]
fn a_hidden_shelf_shows_a_title_again() {
    crate::screens::settings::tests::fake_home();
    let library = LibraryShared::default();
    let mut s = LibraryScreen::hidden(&host(), "kid", "Kid");
    s.sync(&library);
    assert!(matches!(
        s.fetch_hidden(),
        Some(ConsoleCmd::FetchHidden { ref profile, .. }) if profile == "kid"
    ));
    let list = games(&[("Alpha", None), ("Bravo", None), ("Charlie", None)]);
    s.set_hidden_list(crate::model::HiddenAnswer::Listed(list));
    let mut settings = shelf_settings();
    press(&mut s, &library, &mut settings, right());
    assert_eq!(s.focused().map(|g| g.title.as_str()), Some("Bravo"));
    let hints = s.hints(&Ctx::test(&mut settings, &library));
    assert_eq!(hints[0].label, "Show for Kid");

    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    match fx.cmds.as_slice() {
        [ConsoleCmd::SetHidden {
            profile,
            app_id,
            hidden: false,
            ..
        }] => assert_eq!((profile.as_str(), app_id.as_str()), ("kid", "g1")),
        other => panic!("one show, got {other:?}"),
    }
    let (pulse, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    assert!(fx.cmds.is_empty(), "asked once until the host answers");
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));

    let back = s.drop_hidden("g1").expect("listed");
    assert_eq!(back.title, "Bravo");
    assert_eq!(s.focused().map(|g| g.title.as_str()), Some("Charlie"));
    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Secondary);
    assert!(
        matches!(fx.cmds.as_slice(), [ConsoleCmd::SetHidden { app_id, .. }] if app_id == "g2"),
        "Y, as the legend says, shows the focused title too"
    );
    s.drop_hidden("g0");
    s.drop_hidden("g2");
    assert!(matches!(s.phase, LibraryPhase::Empty));
    assert_eq!(
        s.state_action(),
        None,
        "nothing to stream from an empty hidden shelf"
    );
}

/// Covers already held do not push the decode-ahead further down the library.
#[test]
fn decode_ahead_is_a_window_of_places() {
    crate::screens::settings::tests::fake_home();
    let library = LibraryShared::default();
    let titles: Vec<String> = (0..300).map(|i| format!("Title {i:03}")).collect();
    let spec: Vec<(&str, Option<&str>)> = titles.iter().map(|t| (t.as_str(), None)).collect();
    library.set_games(&library.req(), games(&spec));
    let mut s = LibraryScreen::new(&host());
    s.all_titles();
    s.sync(&library);
    let poster = skia_safe::surfaces::raster_n32_premul((4, 6))
        .expect("a raster surface")
        .image_snapshot();
    let held: Vec<String> = s
        .view
        .iter()
        .take(48)
        .map(|&g| s.games[g].id.clone())
        .collect();
    for id in held {
        s.covers.art.insert(id, poster.clone());
    }
    assert_eq!(s.covers.art_wanted(&s.games, &s.view), Vec::<String>::new());
    // A launch hold's cover is wanted wherever its tile sits.
    let far = s.games[s.view[299]].id.clone();
    s.keep_cover(&far);
    assert_eq!(s.covers.art_wanted(&s.games, &s.view).first(), Some(&far));
}

/// First list is always "fresh" on an empty screen; adopted art must survive that, not a later one.
#[test]
fn handed_over_posters_survive_the_first_list_and_only_that_one() {
    let poster = || {
        skia_safe::surfaces::raster_n32_premul((4, 6))
            .expect("a raster surface")
            .image_snapshot()
    };
    let library = LibraryShared::default();
    library.set_games(
        &library.req(),
        games(&[("Ico", Some("PS2")), ("Journey", None)]),
    );
    let mut s = LibraryScreen::new(&host());
    s.adopt_art(HashMap::from([("g0".to_string(), poster())]));
    s.sync(&library);
    assert_eq!(
        s.covers.art.len(),
        1,
        "the hand-over was wiped by the first list"
    );

    library.begin(&crate::model::RequestKey::new("bb"));
    library.set_games(&library.req(), games(&[("Rez", Some("PS2"))]));
    s.sync(&library);
    assert!(
        s.covers.art.is_empty(),
        "another host's library kept the old covers"
    );
    assert_eq!(s.cursor, 0, "another host's library starts at the front");
}

/// The same host's list again, with titles added and gone, is no new list: the focused title
/// keeps the focus, its cover stays, and the shelf does not arrive again.
#[test]
fn a_refreshed_list_keeps_the_focused_title_and_the_covers() {
    let (mut s, library) = plain_shelf();
    let bravo = s.view.iter().position(|&i| s.games[i].title == "Bravo");
    s.cursor = bravo.expect("Bravo is listed") as i32;
    let poster = skia_safe::surfaces::raster_n32_premul((4, 6))
        .expect("a raster surface")
        .image_snapshot();
    s.covers.art.insert("g3".into(), poster);
    let entrance = s.entrance_armed;

    // Zeta (g0) leaves, Echo joins ahead of Bravo in every order.
    let mut list = games(&[
        ("Alpha", None),
        ("Nimbus", None),
        ("Bravo", None),
        ("Kilo", None),
        ("Delta", None),
        ("Echo", None),
    ]);
    for (g, id) in list.iter_mut().zip(["g1", "g2", "g3", "g4", "g5", "g6"]) {
        g.id = id.into();
    }
    library.set_games(&library.req(), list);
    s.sync(&library);

    assert_eq!(s.focused().map(|g| g.title.as_str()), Some("Bravo"));
    assert!(
        s.covers.art.contains_key("g3"),
        "the focused title's cover was dropped"
    );
    assert_eq!(s.entrance_armed, entrance, "the shelf arrived again");
}

/// A refresh that drops the focused title hands the focus to the title now in its place.
#[test]
fn a_title_gone_from_a_refresh_hands_focus_to_its_neighbour() {
    let (mut s, library) = plain_shelf();
    let nimbus = s.view.iter().position(|&i| s.games[i].title == "Nimbus");
    let at = nimbus.expect("Nimbus is listed") as i32;
    s.cursor = at;

    let mut list = games(&[
        ("Zeta", None),
        ("Alpha", None),
        ("Bravo", None),
        ("Kilo", None),
        ("Delta", None),
    ]);
    for (g, id) in list.iter_mut().zip(["g0", "g1", "g3", "g4", "g5"]) {
        g.id = id.into();
    }
    library.set_games(&library.req(), list);
    s.sync(&library);

    assert_eq!(s.cursor, at, "the focus left its place");
    assert!(s.focused().is_some_and(|g| g.title != "Nimbus"));
}

/// The tile is the host, not a title: Confirm streams it with no launch id, and Y
/// opens the HOST's options — a title menu here would offer a per-title preset
/// binding for a title that does not exist.
#[test]
fn confirm_on_the_desktop_tile_launches_nothing() {
    let (mut s, library) = plain_shelf();
    let mut settings = shelf_settings();
    assert_eq!(
        s.focused().map(|g| g.id.as_str()),
        Some(crate::library::DESKTOP_ID),
        "the tile is where the cursor starts"
    );

    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    let intent = fx.connect.expect("a connect intent");
    assert_eq!(intent.launch, None, "the desktop tile launched a title");
    assert_eq!(intent.title, "Desk", "the takeover names the host");

    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Secondary);
    assert!(
        matches!(fx.nav, Some(crate::screens::Nav::Push(_))),
        "Y on the tile opens the host's options"
    );
}

/// A host with no plugins is still one press from its desk. The catalog's verdict
/// stands — the empty copy is what explains the missing shelf.
#[test]
fn an_empty_library_still_streams_the_desktop() {
    crate::screens::settings::tests::fake_home();
    let library = LibraryShared::default();
    library.set_games(&library.req(), Vec::new());
    let mut s = LibraryScreen::new(&host());
    s.sync(&library);
    s.entrance_armed = true;
    assert!(matches!(s.phase, LibraryPhase::Empty));

    let mut settings = shelf_settings();
    let (pulse, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    assert!(matches!(pulse, Some(MenuPulse::Confirm)));
    let intent = fx.connect.expect("a connect intent");
    assert_eq!(intent.launch, None);
    assert_eq!(intent.addr, "10.0.0.5");
    assert!(
        hint_keys(&s, &library, &mut settings).contains(&HintKey::Confirm),
        "the legend must offer the press that works"
    );
}

/// The desktop tile opens the desktop and says so, whatever game the host has up.
#[test]
fn the_desktop_tile_streams_the_desktop_while_a_game_runs() {
    let (mut s, library) = plain_shelf();
    let mut settings = shelf_settings();
    s.host.running = "Elden Ring".into();
    let hints = s.hints(&Ctx::test(&mut settings, &library));
    assert_eq!(hints[0].label, "Stream");
    let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
    let intent = fx.connect.expect("a connect");
    assert_eq!((intent.launch, intent.title.as_str()), (None, "Desk"));
}

/// OK on a title this device left running launches it by id, which the host answers with the
/// running copy. Another device's title would start a second copy, so OK streams the desktop.
/// This device's own host streams nothing, so OK starts the title there either way.
#[test]
fn ok_on_a_title_that_is_up_resumes_only_this_devices_own() {
    for (local, own) in [(false, true), (false, false), (true, false)] {
        let (mut s, library) = plain_shelf();
        let mut settings = shelf_settings();
        s.host.local = local;
        library.set_running(&[pf_client_core::library::RunningGame {
            app_id: Some("g2".into()),
            title: String::new(),
            state: "running".into(),
            awaiting_window: false,
            session_id: None,
            endable: own,
            plane: String::new(),
            outcome: None,
        }]);
        s.sync(&library);
        let mut ok_on = |id: &str| {
            let at = s.view.iter().position(|&i| s.games[i].id == id);
            s.cursor = at.expect("the title is listed") as i32;
            let label = (s.hints(&Ctx::test(&mut settings, &library)).into_iter())
                .find(|h| h.key == HintKey::Confirm)
                .map(|h| h.label);
            let (_, fx) = press(&mut s, &library, &mut settings, MenuEvent::Confirm);
            let intent = fx.connect.expect("a connect");
            (label.unwrap_or_default(), intent.launch, intent.title)
        };
        let up = ok_on("g2");
        let idle = ok_on("g1");
        let want = match local || own {
            true => ("Resume".into(), Some("g2".into()), "Nimbus".into()),
            false => ("Stream".into(), None, "Desk".into()),
        };
        assert_eq!(up, want, "local {local}, own {own}");
        let launch = Some("g1".to_string());
        assert_eq!(
            idle,
            ("Play".into(), launch, "Alpha".into()),
            "local {local}"
        );
    }
}

/// A cover one screen took off the decoded queue still reaches a second screen: its bytes
/// stay in the model, and the second screen decodes them for itself.
#[test]
fn a_cover_one_screen_took_reaches_another() {
    let library = LibraryShared::default();
    library.set_games(&library.req(), games(&[("Alpha", None)]));
    let bytes = poster_png(1);
    library.push_art("g0".into(), bytes.clone());
    library.push_decoded("g0".into(), decode_poster_off_thread(&bytes, 1.0).unwrap());
    let mut first = LibraryScreen::new(&host());
    let mut second = LibraryScreen::new(&host());
    first.sync(&library);
    assert!(
        first.covers.art.contains_key("g0"),
        "the first takes the decoded cover"
    );
    second.sync(&library);
    second.sync(&library);
    assert!(
        second.covers.art.contains_key("g0"),
        "the second decodes the bytes"
    );
}

/// Two screens on one host share a cover: the second takes the first's image, with no
/// bytes to decode from and nothing sent to its decoder.
#[test]
fn screens_on_one_host_share_a_cover() {
    let library = LibraryShared::default();
    library.set_games(&library.req(), games(&[("Alpha", None)]));
    let poster = decode_poster_off_thread(&poster_png(2), 1.0).unwrap();
    library.push_decoded("g0".into(), poster);
    let mut first = LibraryScreen::new(&host());
    let mut second = LibraryScreen::new(&host());
    first.sync(&library);
    second.sync(&library);
    assert!(second.covers.art.contains_key("g0"), "shared, not decoded");
    assert!(!second.covers.decoder.pending("g0"));
}

/// The coverflow says what the grid says about a title's files: a title that is not
/// installed wears the files badge on its cover, and one that is installed wears none.
#[test]
fn the_shelf_badges_a_title_that_is_not_installed() {
    crate::screens::settings::tests::fake_home();
    let library = LibraryShared::default();
    let missing = pf_client_core::library::TitleInstall {
        state: "missing".into(),
        size_bytes: Some(26_000_000_000),
        free_bytes: None,
    };
    let mut list = games(&[("Alpha", None), ("Bravo", None)]);
    list[1].install = Some(missing.clone().into());
    library.set_games(&library.req(), list);
    let mut s = LibraryScreen::new(&host());
    s.all_titles();
    s.sync(&library);
    s.entrance_armed = true;
    let mut settings = shelf_settings();
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let rect = Rect::from_xywh(0.0, 0.0, 1280.0, 800.0);
    crate::textprobe::begin();
    for _ in 0..30 {
        let mut ctx = Ctx::test(&mut settings, &library);
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
    }
    let runs = crate::textprobe::end();
    let mark = crate::library::initials("Bravo");
    assert!(runs.iter().any(|r| r.text == mark), "the shelf drew Bravo");
    let badge = pf_client_core::library::TileBadge::for_title(Some(&missing), None);
    let badge = badge.expect("a title not installed has a badge").text;
    let drawn = runs.iter().filter(|r| r.text == badge).count();
    assert!(drawn > 0, "no files badge on the shelf");
}

/// The decoder has room for [`DECODE_QUEUE`] covers and then none until some finish, so a
/// scroll's covers wait behind a bounded queue and not behind every cover it passed.
#[test]
fn the_decoder_queue_is_bounded() {
    let mut decoder = crate::art::ArtDecoder::default();
    let bytes: std::sync::Arc<[u8]> = poster_png(0).into();
    assert_eq!(decoder.room(), DECODE_QUEUE);
    for i in 0..DECODE_QUEUE {
        decoder.want(format!("g{i}"), bytes.clone(), 1.0);
    }
    assert_eq!(decoder.room(), 0, "full");
    decoder.want("over".into(), bytes, 1.0);
    assert_eq!(decoder.room(), 0, "never negative");
    assert_eq!(decoder.finished().len(), DECODE_QUEUE + 1);
    assert_eq!(
        decoder.room(),
        DECODE_QUEUE,
        "finished covers free their places"
    );
}

/// A 2:3 poster, PNG-encoded: a two-hue gradient with a pale disc, colour from `seed`.
fn poster_png(seed: usize) -> Vec<u8> {
    let hues = [
        (0.85, 0.30, 0.35),
        (0.25, 0.50, 0.85),
        (0.30, 0.72, 0.45),
        (0.88, 0.62, 0.22),
        (0.55, 0.30, 0.80),
        (0.20, 0.70, 0.75),
    ];
    let (a, b) = (hues[seed % hues.len()], hues[(seed + 2) % hues.len()]);
    let mut surface = skia_safe::surfaces::raster_n32_premul((300, 450)).unwrap();
    let canvas = surface.canvas();
    let mut p = crate::theme::shaded();
    p.set_shader(skia_safe::gradient::shaders::linear_gradient(
        (Point::new(0.0, 0.0), Point::new(300.0, 450.0)),
        &skia_safe::gradient::Gradient::new(
            skia_safe::gradient::Colors::new_evenly_spaced(
                &[
                    Color4f::new(a.0, a.1, a.2, 1.0),
                    Color4f::new(b.0 * 0.4, b.1 * 0.4, b.2 * 0.4, 1.0),
                ],
                skia_safe::TileMode::Clamp,
                None,
            ),
            skia_safe::gradient::Interpolation::default(),
        ),
        None,
    ));
    canvas.draw_rect(Rect::from_wh(300.0, 450.0), &p);
    let disc = Color4f::new(1.0, 1.0, 1.0, 0.35);
    canvas.draw_circle((150.0, 170.0 + (seed % 3) as f32 * 30.0), 80.0, &fill(disc));
    surface
        .image_snapshot()
        .encode(None, skia_safe::EncodedImageFormat::PNG, 100)
        .unwrap()
        .as_bytes()
        .to_vec()
}

/// Ignored eyeball dump of the Games tab, `PF_CONSOLE_DUMP=<dir> cargo test -p
/// pf-console-ui --release --lib -- --ignored dump_library`: the rows, the pills, the
/// shelf, the three list states, the Collections row, and a phone. All but the phone frames
/// take `PF_DUMP_SIZE` (1280x800 when unset) and `PF_DUMP_SCALE`; the phone keeps its landscape
/// geometry, its subject.
#[test]
#[ignore]
fn dump_library() {
    use crate::shell::{ConsoleOptions, Shell};
    let d = crate::dump::Dump::from_env((1280, 800));
    crate::screens::settings::tests::fake_home();
    let fonts = crate::theme::build_fonts().unwrap();
    let hosts = || {
        let one = HostRow {
            key: "aa11".into(),
            name: "Living Room PC".into(),
            fp_hex: "aa11".into(),
            os: "windows".into(),
            ..host()
        };
        let two = HostRow {
            key: "bb22".into(),
            name: "Office Tower".into(),
            fp_hex: "bb22".into(),
            os: "fedora".into(),
            online: false,
            running: "Hades II".into(),
            ..host()
        };
        vec![one, two]
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let titles = [
        "Steam",
        "Hades II",
        "Elden Ring",
        "Hollow Knight",
        "Celeste",
        "Tunic",
        "Baldur's Gate 3",
        "Deep Rock Galactic",
        "Portal 2",
        "Outer Wilds",
        "Disco Elysium",
        "Stardew Valley",
        "Cyberpunk 2077",
        "Inside",
    ];
    let list = || -> Vec<LibraryGame> {
        let mut list: Vec<LibraryGame> = (titles.iter().enumerate())
            .map(|(i, t)| LibraryGame {
                id: format!("steam:{i}"),
                title: (*t).to_string(),
                store: if i % 5 == 3 { "epic" } else { "steam" }.into(),
                launcher: i == 0,
                icon: if i == 0 {
                    "steam".into()
                } else {
                    String::new()
                },
                platform: (i % 4 == 2).then(|| "PC".to_string()),
                running: i == 1,
                ..Default::default()
            })
            .collect();
        for (i, hours) in [(2, 2), (3, 30), (5, 80)] {
            list[i].stats = Some(pf_client_core::library::GameStats {
                last_played_unix_ms: now - hours * 3_600_000,
                play_time_ms: hours * 1_900_000,
                ..Default::default()
            });
        }
        list
    };
    let shell = |settings: pf_client_core::trust::Settings, library: &LibraryShared, stack| {
        let console = crate::model::ConsoleShared::default();
        console.set_hosts(hosts());
        let mut opts = ConsoleOptions::desktop("deck".into(), false);
        opts.store = Some(std::sync::Arc::new(crate::store::SnapshotStore::new(
            settings,
            Vec::new(),
        )));
        let bus = crate::model::ConsoleBus::default();
        let mut s = Shell::new(console, library.clone(), bus, opts, stack).unwrap();
        s.fake_clock = Some((0.0, 1.0 / 60.0));
        s
    };
    let dump = |s: &mut Shell, frames: usize, name: &str| {
        let mut surface = d.surface();
        for _ in 0..frames {
            s.render_in(
                surface.canvas(),
                &d.viewport(),
                &fonts,
                Some("Xbox Wireless Controller"),
                Some(punktfunk_core::config::GamepadPref::Xbox360),
                &[],
            );
        }
        d.save(&mut surface, name);
    };
    let tab = |view: LibraryView, sort: &str, palette: &str, library: &LibraryShared| {
        let mut settings = pf_client_core::trust::Settings {
            library_view: view.id().to_string(),
            library_sort: sort.to_string(),
            ui_palette: palette.to_string(),
            ..Default::default()
        };
        crate::library::toggle_favorite(&mut settings, "aa11", "steam:4");
        let root = Screen::Library(LibraryScreen::new(&hosts()[0]));
        shell(settings, library, vec![root])
    };
    let games_tab = |view: LibraryView, library: &LibraryShared| tab(view, "", "violet", library);
    let full = || {
        let library = LibraryShared::default();
        library.set_games(&library.req(), list());
        for i in 1..titles.len() {
            if i != 6 {
                library.push_art(format!("steam:{i}"), poster_png(i));
            }
        }
        library
    };
    let menu = |s: &mut Shell, evs: &[MenuEvent]| {
        for ev in evs {
            s.handle_menu(*ev);
        }
    };

    let library = full();
    let mut s = games_tab(LibraryView::Grid, &library);
    dump(&mut s, 90, "L1-games-arrival");
    menu(&mut s, &[down(), down(), down()]);
    dump(&mut s, 50, "L2-games-favorites");
    menu(&mut s, &[down(), down(), right()]);
    dump(&mut s, 50, "L3-games-grid");
    // Under the Recent sort each card captions when it was played; a pale palette.
    let mut s = tab(LibraryView::Grid, "recent", "sky", &full());
    dump(&mut s, 60, "_settle");
    menu(&mut s, &[down(), down(), down(), down()]);
    dump(&mut s, 50, "L3b-games-recent-mint");
    let mut s = games_tab(LibraryView::Grid, &full());
    dump(&mut s, 60, "_settle");
    menu(&mut s, &[up(), up(), right()]);
    dump(&mut s, 12, "L4-games-pills-travel");
    dump(&mut s, 50, "L4-games-pills");

    let mut s = games_tab(LibraryView::Shelf, &full());
    dump(&mut s, 60, "_settle");
    menu(&mut s, &[down(), down(), down(), down(), right(), right()]);
    dump(&mut s, 60, "L5-games-shelf");

    for (name, phase) in [
        (
            "L6-games-error",
            Some(LibraryPhase::Error {
                title: "Couldn't load the library".into(),
                body: "The host didn't answer. Check that it is awake and on this network.".into(),
                can_retry: true,
            }),
        ),
        ("L7-games-loading", None),
        ("L8-games-empty", Some(LibraryPhase::Empty)),
    ] {
        let library = LibraryShared::default();
        match phase {
            Some(LibraryPhase::Empty) => library.set_games(&library.req(), Vec::new()),
            Some(p) => library.set_phase(&library.req(), p),
            None => {}
        }
        let mut s = games_tab(LibraryView::Grid, &library);
        dump(&mut s, 60, name);
    }

    // Drilled: the pills and a coverflow of the whole library.
    let settings = pf_client_core::trust::Settings {
        library_view: LibraryView::Shelf.id().to_string(),
        ..Default::default()
    };
    let mut drilled = LibraryScreen::new(&hosts()[0]);
    drilled.all_titles();
    let root = Screen::Library(LibraryScreen::new(&hosts()[0]));
    let mut s = shell(settings, &full(), vec![root, Screen::Library(drilled)]);
    dump(&mut s, 60, "_settle");
    menu(&mut s, &[right(), right(), right()]);
    dump(&mut s, 60, "L9-shelf-drilled");

    let mixed = LibraryShared::default();
    let mut games = list();
    for (i, g) in games.iter_mut().enumerate() {
        g.platform = Some(["PC", "PS2", "SNES"][i % 3].into());
    }
    mixed.set_games(&mixed.req(), games);
    for i in 1..titles.len() {
        mixed.push_art(format!("steam:{i}"), poster_png(i));
    }
    let mut s = games_tab(LibraryView::Grid, &mixed);
    dump(&mut s, 60, "LA-collections-row");

    // A phone in landscape, as the shell's own phone dump sizes it.
    let phone_size = crate::dump::Dump::fixed((2868, 1320));
    let viewport = crate::console::Viewport {
        width: phone_size.w as u32,
        height: phone_size.h as u32,
        insets: crate::console::Insets {
            left: 186.0,
            top: 0.0,
            right: 186.0,
            bottom: 63.0,
        },
        scale: Some(2.25),
    };
    let mut s = games_tab(LibraryView::Grid, &full());
    s.device.platform = crate::platform::Platform::Apple;
    let phone = |s: &mut Shell, frames: usize, name: &str| {
        let mut surface = phone_size.surface();
        for _ in 0..frames {
            s.render_in(surface.canvas(), &viewport, &fonts, None, None, &[]);
        }
        phone_size.save(&mut surface, name);
    };
    phone(&mut s, 90, "LP1-phone-games");
    menu(&mut s, &[down(), down(), down(), down()]);
    phone(&mut s, 60, "LP2-phone-grid");
}

/// Twelve paired hosts still make two chips: the host pill, naming the shelf's host and
/// who plays there, then Customize. The hosts themselves wait behind the pill.
#[test]
fn many_hosts_wait_behind_one_host_pill() {
    let (mut s, library) = live_shelf();
    let mut settings = pf_client_core::trust::Settings {
        library_view: LibraryView::Grid.id().to_string(),
        ..Default::default()
    };
    let mut hosts: Vec<HostRow> = (0..12)
        .map(|i| HostRow::fixture(&format!("h{i}"), &format!("Living room host {i}")))
        .collect();
    hosts[0] = s.host.clone();
    hosts[0].profile = Some(pf_client_core::profiles::ProfilePick {
        id: "kid".into(),
        display_name: "Kid".into(),
        remember: true,
        ..Default::default()
    });
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let rect = Rect::from_xywh(0.0, 0.0, 1280.0, 800.0);
    let mut frame = |s: &mut LibraryScreen, ev: Option<MenuEvent>| {
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut fx = Outbox::default();
        let pulse = ev.and_then(|ev| s.menu(ev, &mut ctx, &mut fx));
        s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        let title = s.zone_title(&ctx);
        (pulse, fx, title)
    };
    s.grid_cols_last = Some(3);
    frame(&mut s, None);
    let (_, _, title) = frame(&mut s, Some(up()));
    assert_eq!(s.zone, Zone::Chip(0), "Up from the Desktops band");
    assert_eq!(title, Some(format!("{} \u{b7} Kid", s.host.name)));
    frame(&mut s, Some(right()));
    let (pulse, _, _) = frame(&mut s, Some(right()));
    assert_eq!(s.zone, Zone::Chip(1));
    assert!(
        matches!(pulse, Some(MenuPulse::Boundary)),
        "Customize ends it"
    );
}

/// A band wider than its line is a sideways scroll the tree follows: six covers in a 400 px
/// line overflow, and a follow to the end brings the last one into view.
#[test]
fn a_wide_band_scrolls_its_focused_item_into_view() {
    let ui = &crate::theme::Frame::default();
    let (s, _library) = live_shelf();
    let fonts = crate::theme::build_fonts().unwrap();
    let band = games::Band {
        section: crate::library::Section::Favorites,
        items: (0..6).map(games::Item::Game).collect(),
    };
    let hits = std::cell::RefCell::new(Vec::new());
    let mut tree = crate::el::Tree::new();
    let view = Rect::from_xywh(0.0, 0.0, 400.0, 400.0);
    let row = games::band_id(0);
    let el = s.band_el(ui, &band, 0, &fonts, 400.0, (150.0, 200.0), 1.0, &hits);
    let frame = tree.layout(el, view);
    let (_, max) = frame.scroll(row).expect("the band's row is a scroll");
    assert!(max > 0.0, "six covers overflow a 400 px line: {max}");
    tree.follow(row, max, true);
    let el = s.band_el(ui, &band, 0, &fonts, 400.0, (150.0, 200.0), 1.0, &hits);
    let frame = tree.layout(el, view);
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 400)).unwrap();
    tree.paint(surface.canvas(), ui, frame);
    let last = tree
        .rect(games::band_item_id(0, 5))
        .expect("the last item is placed");
    assert!(last.left >= -1.0 && last.right <= 401.0, "{last:?}");
    // The row's viewport leaves the plate's outset room above and below: a plate cut at the
    // tile's edge reads as a second tile.
    let view = tree.rect(row).expect("the row is placed");
    let first = tree
        .rect(games::band_item_id(0, 0))
        .expect("the first item is placed");
    assert!(
        first.top - view.top >= 7.0 && view.bottom - first.bottom >= 7.0,
        "the plate's outset is clipped: tile {first:?} in {view:?}"
    );
    assert!(
        hits.borrow()
            .iter()
            .any(|(z, _)| *z == Zone::Band { band: 0, item: 5 }),
        "and painted"
    );
}

/// The plate lands on the band item it rests on: same rect, scroll offsets and all. A band
/// is a scroll inside the screen's scroll, and a plate in the wrong space sits a shift off.
#[test]
fn the_plate_lands_on_a_band_item() {
    let (mut s, library) = live_shelf();
    let mut settings = pf_client_core::trust::Settings {
        library_view: LibraryView::Grid.id().to_string(),
        ..Default::default()
    };
    s.grid_cols_last = Some(3);
    grid_frames(&mut s, &library, &mut settings, 30, "plate-0");
    assert_eq!(
        s.zone,
        Zone::Band { band: 0, item: 0 },
        "arrival on Desktops"
    );
    grid_frames(&mut s, &library, &mut settings, 180, "plate-1");
    let tree = s.grid.borrow();
    let item = tree
        .rect(games::band_item_id(0, 0))
        .expect("the tile is placed");
    let (plate, _) = tree.plate_rect().expect("the plate shows");
    let off = (
        plate.left - item.left,
        plate.top - item.top,
        plate.right - item.right,
        plate.bottom - item.bottom,
    );
    assert!(
        off.0.abs() < 1.0 && off.1.abs() < 1.0 && off.2.abs() < 1.0 && off.3.abs() < 1.0,
        "plate {plate:?} vs tile {item:?}: off by {off:?}"
    );
}

/// Once a move's glide lands, the grid rests: the offset and the focused card hold still. A
/// reveal started from the moving offset aimed at the last frame's position and swapped
/// between two offsets a fraction of a pixel apart, every frame, for as long as it showed.
#[test]
fn a_landed_grid_rests() {
    let (mut s, library, mut settings) = long_grid();
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let rect = Rect::from_xywh(0.0, 0.0, 1280.0, 800.0);
    for step in 0..6 {
        let mut fx = Outbox::default();
        s.menu(
            MenuEvent::Move(MenuDir::Down),
            &mut Ctx::test(&mut settings, &library),
            &mut fx,
        );
        let mut seen = Vec::new();
        for f in 0..150 {
            s.render(
                surface.canvas(),
                rect,
                1.0,
                1.0 / 60.0,
                &fonts,
                &mut Ctx::test(&mut settings, &library),
            );
            if f >= 120 {
                let card = s.geom[s.cursor.max(0) as usize];
                seen.push((s.grid.borrow().offset(Id::new(GRID, 0)), card));
            }
        }
        assert!(
            seen.iter().all(|f| *f == seen[0]),
            "move {step} still moving after 2 s: {:?}",
            &seen[..4]
        );
    }
}

/// With no room for the title band the focused row has the field to itself: its cards shrink
/// only by what the row, its heading and the plate's air still miss, and smaller cards fill the
/// width with more columns. At the Steam Deck's whole height nothing shrinks.
/// Under the Hosts row the covers keep their size where the row and its captions fit above
/// the hint bar's band. At 600 dp (a quarter of a 1080p TV) they shrink, never under three
/// quarters, keeping the whole cards' captions, and the captions end above the band. At 444
/// and 500 dp the row is short by more: the covers keep their size and the captions fall past
/// the screen's foot. A phone 587 dp high keeps the row as main draws it.
#[test]
fn the_hosts_row_covers_end_above_the_bar() {
    let mut s = LibraryScreen::embedded(&host());
    use crate::glyphs::GlyphStyle::{Letters, Remote};
    // (k, field top, band top, screen foot, shrinks, glyphs), dp. A remote's phone shows
    // no bar, and its row stands as on main.
    for (k, top, band, foot, shrinks, glyphs) in [
        (0.9, 274.0, 358.4, 445.6, false, Letters),
        (0.9, 274.0, 414.0, 501.1, false, Letters),
        (0.9, 274.0, 514.0, 601.1, true, Letters),
        (1.0, 288.0, 714.0, 800.0, false, Letters),
        (2.25, 274.0, 472.7, 587.1, false, Letters),
        (2.25, 274.0, 518.7, 587.1, false, Remote),
    ] {
        let ui = Frame {
            glyphs,
            ..Frame::default()
        };
        let rect = Rect::from_ltrb(0.0, (top * k) as f32, 2868.0, (band * k) as f32);
        let g = s.field_geom(&ui, rect, (foot * k) as f32, k);
        let cover = g.ch / k;
        assert!(cover >= 0.75 * GRID_H - 0.01, "{band}: {cover} dp covers");
        assert_eq!(cover < GRID_H - 0.01, shrinks, "{band}: {cover} dp covers");
        let (caption, end) = (top + g.heading_h / k + cover, g.card_h / k - cover);
        let whole = caption + end <= band + 0.01;
        assert!(
            whole || caption >= foot - 0.01 || k > 2.0,
            "{band}: a caption in view"
        );
        let caption_w = (g.caption_w / k).max(g.cw / k);
        assert!(
            caption_w >= GRID_W - 0.01,
            "{band}: captions {caption_w} dp wide"
        );
        if k > 2.0 {
            assert!(
                (g.pitch_x - g.cw - GRID_GAP * k).abs() < 0.01,
                "the phone's columns"
            );
        }
    }
}

#[test]
fn a_short_field_shrinks_cards_only_by_what_the_row_misses() {
    let (mut s, _library) = live_shelf();
    s.view_mode = LibraryView::Grid;
    let ui = Frame::default();
    let head = |s: &LibraryScreen| match s.sectioned() {
        true => GRID_HEADING.max(games::BAND_HEAD),
        false => GRID_HEADING,
    };
    // The Deck's quartered side, 444 dp high at 0.9, and the least quartered, 500 dp.
    for (w, h, k) in [(640.0, 400.0, 0.9), (534.0, 450.0, 0.9)] {
        let rect = Rect::from_ltrb(0.0, (88.0 * k) as f32, w, (h - 86.0 * k) as f32);
        let g = s.field_geom(&ui, rect, rect.bottom, k);
        assert!(g.short, "{h}: no band room");
        let usable = f64::from(rect.height()) / k;
        let want = usable - head(&s) - card::text_h() - 2.0 * space::ROW_GAP;
        let cover = g.ch / k;
        assert!(
            (cover - want.min(GRID_H)).abs() < 0.01,
            "{h}: {cover} dp, want {want}"
        );
        let cols = s.grid_cols_last.unwrap();
        assert!(
            g.grid_w + g.pitch_x > g.avail,
            "{h}: {cols} columns leave a column's room"
        );
    }
    let rect = Rect::from_ltrb(0.0, 88.0, 1280.0, 714.0);
    let g = s.field_geom(&ui, rect, rect.bottom, 1.0);
    assert!(
        !g.short && (g.ch - GRID_H).abs() < 0.01,
        "a whole Deck keeps its cards"
    );
    // The shelf's rows keep their cards whole in a short side: a caption cut there was whole.
    s.view_mode = LibraryView::Shelf;
    let k = 0.9;
    let rect = Rect::from_ltrb(0.0, (88.0 * k) as f32, 640.0, (400.0 - 86.0 * k) as f32);
    let g = s.field_geom(&ui, rect, rect.bottom, k);
    assert!(
        g.short && (g.ch / k - GRID_H).abs() < 0.01,
        "the shelf keeps its cards"
    );
}
