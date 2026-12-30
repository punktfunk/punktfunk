use super::*;
use crate::model::PresetChip;
use crate::platform::Platform;
use crate::screens::settings::tests::fake_home;
use crate::screens::Nav;

fn with_ctx<R>(f: impl FnOnce(&mut Ctx) -> R) -> R {
    fake_home();
    let mut settings = crate::store::file_store().load();
    let library = crate::library::LibraryShared::default();
    let mut ctx = Ctx::test(&mut settings, &library);
    f(&mut ctx)
}

/// Drive `run` over a scratch config dir. Settings come from the store, so a row that
/// writes one reads its own last write. Whether the sheet closes.
fn run_action(s: &mut TitleMenu, action: Action, fx: &mut Outbox) -> bool {
    with_ctx(|ctx| s.run(action, ctx, fx))
}

fn rows(s: &TitleMenu) -> Vec<Action> {
    rows_on(s, &Device::test())
}

fn rows_on(s: &TitleMenu, device: &Device) -> Vec<Action> {
    with_ctx(|ctx| {
        let mut ctx = Ctx::test(ctx.settings, ctx.library);
        ctx.device = device;
        s.rows(&ctx)
    })
}

fn label(s: &TitleMenu, a: Action) -> String {
    with_ctx(|ctx| s.label(a, ctx))
}

/// The options of `game` on `host`, over a cover.
fn over_cover(host: &HostRow, game: &LibraryGame) -> TitleMenu {
    TitleMenu::new(host, game, Some(Pictures::default()))
}

/// The same over the title's own page.
fn over_page(host: &HostRow, game: &LibraryGame) -> TitleMenu {
    TitleMenu::new(host, game, None)
}

fn host() -> HostRow {
    HostRow {
        addr: "10.0.0.5".into(),
        mgmt_port: 9778,
        ..HostRow::fixture("aa", "Desk")
    }
}

fn pinned() -> HostRow {
    HostRow {
        key: "aa\u{0}prof-1".into(),
        pin: Some(PresetChip {
            id: "prof-1".into(),
            name: "4K".into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        }),
        ..host()
    }
}

fn game() -> LibraryGame {
    LibraryGame {
        id: "steam:367520".into(),
        title: "Hollow Knight".into(),
        store: "steam".into(),
        icon: "steam".into(),
        ..Default::default()
    }
}

/// A row that loses what the player cannot get back stands in the error tone once a press has
/// armed it: End game and Remove files, by their action. Every other row keeps its ink.
#[test]
fn an_armed_row_takes_the_error_tone() {
    use Action::*;
    for (a, loses) in [
        (EndGame, true),
        (Files(InstallAction::Remove), true),
        (Favorite, false),
        (Files(InstallAction::Install), false),
    ] {
        let mut menu = over_cover(&host(), &game());
        assert!(!with_ctx(|ctx| menu.choice(a, ctx).danger), "{a:?} at rest");
        run_action(&mut menu, a, &mut Outbox::default());
        assert_eq!(with_ctx(|ctx| menu.choice(a, ctx).danger), loses, "{a:?}");
    }
}

/// A title of this device's own host offers no stream verb: no preset, for one launch or for
/// all. Play starts it here, and End game, the link and Favorite stay.
#[test]
fn a_title_of_this_device_offers_no_stream_verb() {
    use Action::*;
    let device = Device::test();
    let here = HostRow {
        local: true,
        ..host()
    };
    let ended = LibraryGame {
        endable: true,
        ..game()
    };
    let menu = over_cover(&here, &ended);
    assert_eq!(
        rows_on(&menu, &device),
        vec![Favorite, TitleDetails, CopyLink, EndGame]
    );
    assert!(menu.offers(Play, &device) && !menu.offers(BindPreset, &device));
}

#[test]
fn copy_link_always_closes_the_sheet_and_says_what_happened() {
    let mut s = over_cover(&host(), &game());
    let mut fx = Outbox::default();
    assert!(run_action(&mut s, Action::CopyLink, &mut fx));
    assert!(fx.nav.is_none() && fx.toast.is_some());
}

/// A home-screen shortcut is Android's, and no TV has one: a column per platform in
/// [`Platform::ALL`]'s order.
#[test]
fn only_android_off_a_tv_offers_a_home_screen_shortcut() {
    let offers = |tv: bool| {
        Platform::ALL.map(|platform| {
            let device = Device {
                tv,
                platform,
                ..Device::test()
            };
            rows_on(&over_page(&host(), &game()), &device).contains(&Action::HomeScreen)
        })
    };
    let android = Platform::ALL.map(|p| p == Platform::Android);
    assert_eq!((offers(false), offers(true)), (android, [false; 9]));
}

/// The options of a cover are the Mac's four rows: nothing that OK on the cover already does. Over
/// the title's page nothing leads to that page.
#[test]
fn the_options_of_a_cover_are_the_macs_four_rows() {
    let s = over_cover(&host(), &game());
    assert_eq!(
        rows(&s),
        vec![
            Action::PlayWith,
            Action::Favorite,
            Action::TitleDetails,
            Action::CopyLink
        ]
    );
    assert_eq!(
        rows(&over_page(&host(), &game())),
        vec![Action::PlayWith, Action::Favorite, Action::CopyLink]
    );
}

/// End game shows only on a title this device launched and the host still runs, and
/// it arms before it asks the host.
#[test]
fn end_game_is_offered_on_this_devices_running_launch_and_arms_first() {
    let mut running = game();
    running.running = true;
    assert!(!rows(&over_cover(&host(), &running)).contains(&Action::EndGame));
    running.endable = true;
    let page = over_page(&host(), &running);
    assert_eq!(rows(&page).last(), Some(&Action::EndGame));
    let mut s = over_cover(&host(), &running);
    assert_eq!(rows(&s).last(), Some(&Action::EndGame));
    let mut fx = Outbox::default();
    assert!(!run_action(&mut s, Action::EndGame, &mut fx));
    assert!(fx.cmds.is_empty(), "the first press only arms");
    assert!(label(&s, Action::EndGame).contains("press again"));
    assert!(run_action(&mut s, Action::EndGame, &mut fx));
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::EndGame {
            addr: "10.0.0.5".into(),
            mgmt: 9778,
            fp_hex: "aa".into(),
            app_id: "steam:367520".into(),
            title: "Hollow Knight".into(),
            profile: None,
        }]
    );
}

/// A title's files row is the one its store state allows, and Remove arms first.
#[test]
fn a_titles_files_row_follows_its_install_and_remove_arms_first() {
    let installed = |action| {
        let mut g = game();
        g.install = Some(crate::library::TitleFiles {
            install: pf_client_core::library::TitleInstall {
                state: "installed".into(),
                size_bytes: Some(26_000_000_000),
                free_bytes: None,
            },
            download: None,
            action,
        });
        g
    };
    assert!(!rows(&over_cover(&host(), &installed(None)))
        .iter()
        .any(|a| matches!(a, Action::Files(_))));
    let remove = Action::Files(InstallAction::Remove);
    let mut s = over_cover(&host(), &installed(Some(InstallAction::Remove)));
    assert!(rows(&s).contains(&remove));
    assert_eq!(label(&s, remove), "Remove download \u{b7} 26 GB");
    let mut fx = Outbox::default();
    run_action(&mut s, remove, &mut fx);
    assert!(fx.cmds.is_empty(), "the first press only arms");
    run_action(&mut s, remove, &mut fx);
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::Install {
            addr: "10.0.0.5".into(),
            mgmt: 9778,
            fp_hex: "aa".into(),
            app_id: "steam:367520".into(),
            title: "Hollow Knight".into(),
            action: InstallAction::Remove,
        }]
    );
}

#[test]
fn the_options_keep_the_whole_host_so_a_pinned_cards_preset_survives() {
    let mut s = over_cover(&pinned(), &game());
    assert_eq!(s.host_key(), "aa");
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Preset(None), &mut fx);
    let intent = fx.connect.expect("a launch");
    assert_eq!(intent.launch.as_deref(), Some("steam:367520"));
    assert_eq!(intent.preset, None, "Default settings names no preset");
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Play, &mut fx);
    let intent = fx.connect.expect("a launch");
    assert_eq!(
        intent.preset.as_deref(),
        Some("prof-1"),
        "the card's preset"
    );
    assert_eq!(intent.title, "Hollow Knight \u{b7} 4K");
}

/// The shelf's title on `host` in each state that changes what a press does: idle, left
/// running by this device, run by another one, and run on this device's own host.
fn title_states() -> [(HostRow, LibraryGame, &'static str, bool); 4] {
    let up = LibraryGame {
        running: true,
        ..game()
    };
    let own = LibraryGame {
        resumable: true,
        ..up.clone()
    };
    let here = HostRow {
        local: true,
        ..host()
    };
    [
        (host(), game(), "Play", true),
        (host(), own, "Resume", true),
        (host(), up.clone(), "Stream", false),
        (here, up, "Resume", true),
    ]
}

/// Play names the title, and the host gives this device its running copy back. Another
/// device's title would start twice, so there Play streams the desktop and says so.
#[test]
fn play_resumes_a_running_title_as_its_poster_does() {
    for (h, g, word, launches) in title_states() {
        let launch = launches.then_some("steam:367520");
        let mut s = over_page(&h, &g);
        assert_eq!(label(&s, Action::Play), word);
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Play, &mut fx);
        let intent = fx.connect.expect("a connect");
        assert_eq!(intent.launch.as_deref(), launch);
        assert!(fx.nav.is_none(), "the page stays under the stream");
    }
}

/// A preset picked for a title connects as Play does: the preset is the stream's.
#[test]
fn a_preset_resumes_a_running_title_as_play_does() {
    for (h, g, word, launches) in title_states() {
        let launch = launches.then_some("steam:367520");
        let name = if launches { "Hollow Knight" } else { "Desk" };
        let mut s = over_cover(&h, &g);
        assert!(!run_action(
            &mut s,
            Action::PlayWith,
            &mut Outbox::default()
        ));
        let title = match word {
            "Stream" => "Connect to Desk with".to_string(),
            _ => format!("{word} Hollow Knight with"),
        };
        assert_eq!(s.heading(), Some(title));
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Preset(None), &mut fx);
        let intent = fx.connect.expect("a connect");
        assert_eq!(intent.launch.as_deref(), launch);
        assert_eq!(intent.title, name);
    }
}

/// Favorites are this device's, per host, in the settings document; the label follows.
#[test]
fn favorite_marks_the_title_on_this_host() {
    let mut s = over_cover(&host(), &game());
    let before = label(&s, Action::Favorite);
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Favorite, &mut fx);
    let marked = crate::library::favorites(&crate::store::file_store().load(), "aa")
        .contains(&"steam:367520".to_string());
    assert_ne!(label(&s, Action::Favorite), before, "the label flips");
    assert!(fx.nav.is_none());
    run_action(&mut s, Action::Favorite, &mut fx);
    let again = crate::library::favorites(&crate::store::file_store().load(), "aa")
        .contains(&"steam:367520".to_string());
    assert_ne!(marked, again, "a second press undoes the first");
}

/// Hide for the shelf's profile follows Favorite only where the profile's row says this
/// device is its person, and pressing it asks the host.
#[test]
fn hide_is_offered_only_where_the_box_lets_this_device() {
    use crate::model::ProfilesAnswer;
    use pf_client_core::profiles::{ListedProfile, ProfilePick};
    fake_home();
    let book = |person| {
        let kid = ListedProfile {
            id: "kid".into(),
            display_name: "Kid".into(),
            person,
            ..Default::default()
        };
        let mut book = ProfileBook::new(true);
        book.learn("aa", &ProfilesAnswer::Listed(vec![kid]));
        book
    };
    let picked = HostRow {
        profile: Some(ProfilePick {
            id: "kid".into(),
            display_name: "Kid".into(),
            remember: true,
            ..Default::default()
        }),
        ..host()
    };
    let rows_in = |menu: &TitleMenu, book: &ProfileBook, d: &Device| {
        with_ctx(|ctx| {
            let mut ctx = Ctx::test(ctx.settings, ctx.library);
            (ctx.profiles, ctx.device) = (book, d);
            menu.rows(&ctx)
        })
    };
    let offered = |host: &HostRow, game: &LibraryGame, book: &ProfileBook, d: &Device| {
        rows_in(&over_cover(host, game), book, d).contains(&Action::Hide)
    };
    let (yes, device) = (book(true), Device::test());
    let rows = rows_on(&over_cover(&picked, &game()), &device);
    assert!(!rows.contains(&Action::Hide), "no book, no row");
    let rows = rows_in(&over_cover(&picked, &game()), &yes, &device);
    assert_eq!(
        rows[..3],
        [Action::PlayWith, Action::Favorite, Action::Hide]
    );
    assert!(
        !offered(&picked, &game(), &book(false), &device),
        "not its person"
    );
    assert!(!offered(&host(), &game(), &yes, &device), "no saved pick");
    let shell = Device {
        hides: false,
        ..Device::test()
    };
    assert!(
        !offered(&picked, &game(), &yes, &shell),
        "an embedder without the call"
    );
    let desk = LibraryGame {
        id: crate::library::DESKTOP_ID.into(),
        ..game()
    };
    assert!(
        !offered(&picked, &desk, &yes, &device),
        "the desktop tile is the host"
    );

    let mut settings = crate::store::file_store().load();
    let library = crate::library::LibraryShared::default();
    let mut ctx = Ctx {
        profiles: &yes,
        ..Ctx::test(&mut settings, &library)
    };
    let mut s = over_page(&picked, &game());
    assert_eq!(s.label(Action::Hide, &ctx), "Hide for Kid");
    let mut fx = Outbox::default();
    s.run(Action::Hide, &mut ctx, &mut fx);
    assert!(matches!(fx.nav, Some(Nav::Pop)), "its page goes with it");
    let mut fx = Outbox::default();
    over_cover(&picked, &game()).run(Action::Hide, &mut ctx, &mut fx);
    assert!(fx.nav.is_none(), "the screen with the cover stays");
    match fx.cmds.as_slice() {
        [ConsoleCmd::SetHidden {
            profile,
            name,
            app_id,
            hidden: true,
            ..
        }] => assert_eq!(
            (profile.as_str(), name.as_str(), app_id.as_str()),
            ("kid", "Kid", "steam:367520")
        ),
        other => panic!("one SetHidden, got {other:?}"),
    }
}

/// On an Android handheld the options of a title's page have a home-screen shortcut and a launcher
/// file; on a TV, on the desktop and over a cover they do not. Each hands the OS the title's link.
#[test]
fn android_hands_a_titles_link_to_the_home_screen_or_a_launcher_file() {
    use pf_client_core::trust::{KnownHost, KnownHosts, Settings};
    let out = [Action::HomeScreen, Action::LauncherFile];
    let card = |g: &LibraryGame| over_page(&host(), g);
    let phone = Device {
        platform: Platform::Android,
        ..Device::test()
    };
    let tv = Device {
        tv: true,
        ..phone.clone()
    };
    let offers = |s: &TitleMenu, d: &Device| rows_on(s, d).iter().any(|a| out.contains(a));
    assert!(out
        .iter()
        .all(|a| rows_on(&card(&game()), &phone).contains(a)));
    assert!(!offers(&card(&game()), &tv));
    assert!(!offers(&card(&game()), &Device::test()));
    assert!(!offers(&over_cover(&host(), &game()), &phone));

    let store = std::sync::Arc::new(crate::store::SnapshotStore::new(
        Settings::default(),
        Vec::new(),
    ));
    store.set_known_hosts(KnownHosts {
        hosts: vec![KnownHost {
            name: "Desk".into(),
            addr: "10.0.0.5".into(),
            port: 9777,
            fp_hex: "aa".into(),
            paired: true,
            ..Default::default()
        }],
    });
    let mut settings = Settings::default();
    let library = crate::library::LibraryShared::default();
    let mut ctx = Ctx {
        store: store.as_ref(),
        device: &phone,
        ..Ctx::test(&mut settings, &library)
    };
    let mut fx = Outbox::default();
    card(&game()).run(Action::HomeScreen, &mut ctx, &mut fx);
    match fx.action {
        Some(OverlayAction::PinShortcut { url, title }) => {
            assert!(url.starts_with("punktfunk://connect/") && url.contains("367520"));
            assert_eq!(title, "Hollow Knight");
        }
        other => panic!("expected a shortcut, got {other:?}"),
    }
    assert!(fx.toast.is_none() && fx.nav.is_none());

    let desktop = LibraryGame {
        id: crate::library::DESKTOP_ID.into(),
        title: "Desktop".into(),
        ..game()
    };
    let mut fx = Outbox::default();
    card(&desktop).run(Action::LauncherFile, &mut ctx, &mut fx);
    assert!(
        matches!(&fx.action, Some(OverlayAction::SaveLauncherFile { url, title })
            if title == "Desk" && !url.contains("launch=")),
        "the desktop's file is its host's link, named after it: {:?}",
        fx.action
    );
}
