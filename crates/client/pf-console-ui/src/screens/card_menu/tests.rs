use super::*;
use crate::model::PresetChip;
use crate::platform::Platform;
use crate::screens::settings::tests::fake_home;
use crate::screens::Nav;
use crate::testbed::Testbed;
use crate::widgets::RowSpec;
use pf_client_core::display_targets::{DisplayTarget, Role, RoleInfo, Target, Targets};
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use skia_safe::Rect;

fn with_ctx<R>(f: impl FnOnce(&mut Ctx) -> R) -> R {
    fake_home();
    let mut settings = crate::store::file_store().load();
    let library = crate::library::LibraryShared::default();
    let mut ctx = Ctx::test(&mut settings, &library);
    f(&mut ctx)
}

/// Drive `run` over a scratch config dir. Settings come from the store, so a row that
/// writes one reads its own last write.
fn run_action(s: &mut CardMenu, action: Action, fx: &mut Outbox) {
    with_ctx(|ctx| s.run(action, ctx, fx));
}

fn rows(s: &CardMenu) -> Vec<Action> {
    rows_on(s, &Device::test())
}

fn rows_on(s: &CardMenu, device: &Device) -> Vec<Action> {
    s.actions(
        crate::store::file_store(),
        &crate::screens::profiles::NO_PROFILES,
        device,
    )
}

fn label(s: &CardMenu, a: Action) -> String {
    with_ctx(|ctx| s.label(a, ctx))
}

fn details(h: &HostRow) -> CardMenu {
    CardMenu::on(Subject::Host(Box::new(h.clone())), Mode::Details)
}

/// `h`'s details tab by tab, as the D-pad meets them.
fn tabs(h: &HostRow) -> Vec<Vec<Action>> {
    let n = details(h).sections(crate::store::file_store()).len();
    (0..n)
        .map(|tab| rows(&CardMenu { tab, ..details(h) }))
        .collect()
}

fn all_rows(h: &HostRow) -> Vec<Action> {
    tabs(h).concat()
}

fn host() -> HostRow {
    HostRow {
        addr: "10.0.0.5".into(),
        mgmt_port: 9778,
        ..HostRow::fixture("aa", "Desk")
    }
}

fn powered() -> HostRow {
    let act = |id: &str, label: &str, danger: bool, available: bool| crate::model::HostAction {
        id: id.into(),
        label: label.into(),
        danger,
        available,
        unavailable_reason: if available {
            String::new()
        } else {
            "this machine does not support sleep".into()
        },
    };
    HostRow {
        actions: vec![
            act("power.sleep", "Sleep host", false, true),
            act("power.reboot", "Restart host", true, true),
            act("power.shutdown", "Shut down host", true, true),
        ],
        ..host()
    }
}

/// An older host, without roles: its own screen, the TV this device picked, a head another
/// device streams and one that is off.
fn screened(locked: bool) -> HostRow {
    let head = |id: &str, label: &str| Target {
        id: id.into(),
        label: label.into(),
        connector: Some(id.into()),
        mode: Some("3840x2160@60".into()),
        ..Target::default()
    };
    HostRow {
        screens: Some(Targets {
            locked,
            host_default: DisplayTarget::Own,
            yours: Some(DisplayTarget::Monitor("HDMI-A-1".into())),
            targets: vec![
                Target {
                    id: "own".into(),
                    label: "Own screen".into(),
                    ..Target::default()
                },
                head("HDMI-A-1", "LG TV"),
                Target {
                    in_use_by: Some("Ben's Apple TV".into()),
                    ..head("DP-1", "DELL U2723QE")
                },
                Target {
                    enabled: false,
                    ..head("DP-2", "Samsung Odyssey")
                },
            ],
            ..Targets::default()
        }),
        ..host()
    }
}

/// [`screened`] on a host that offers the three roles, this device a second screen.
fn roled(may_choose: bool) -> HostRow {
    let mut h = screened(false);
    let t = h.screens.as_mut().unwrap();
    t.yours = Some(DisplayTarget::Own);
    t.may_choose = may_choose;
    t.role = Some(RoleInfo {
        yours: Some(Role::Second),
        host_default: Role::Only,
        offered: Role::ALL.to_vec(),
    });
    h
}

/// `h`'s Screen tab, and its rows.
fn screen_tab(h: &HostRow) -> (CardMenu, Vec<Action>) {
    let d = details(h);
    let sections = d.sections(crate::store::file_store());
    let tab = sections.iter().position(|s| *s == Section::Screen);
    let s = CardMenu {
        tab: tab.expect("a Screen tab"),
        ..d
    };
    let rows = rows(&s);
    (s, rows)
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

/// `menu` on a screen of its own.
fn bed(menu: CardMenu) -> Testbed<Hosted<CardMenu>> {
    fake_home();
    let mut bed = Testbed::new(Hosted::of(menu), &[]);
    bed.settle();
    bed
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

/// Under 600 dp of width the title card stacks its facts under the cover, and its verbs
/// take the screen's width as every menu's do. Wider, both stand beside the cover, and so they do
/// where the rows would lose their two under it.
#[test]
fn a_narrow_title_card_stacks_its_facts_under_the_cover() {
    let mut s = bed(CardMenu::title_details_for_test(&host(), &game(), None));
    let mut row = |w: f32, h: f32, k: f64| {
        (s.rect, s.k) = (Rect::from_wh(w, h), k);
        s.surface = skia_safe::surfaces::raster_n32_premul((w as i32, h as i32)).unwrap();
        s.settle();
        s.place("Play")
    };
    let edge = crate::theme::Frame::default().edge(1.0) as f32;
    let phone = row(780.0, 1500.0, 2.0);
    assert_eq!((phone.left, phone.right), (2.0 * edge, 780.0 - 2.0 * edge));
    let desk = row(1280.0, 800.0, 1.0);
    // The rows' own space starts 4 past the cover's side, and they stand in the middle of it.
    let from = edge + 420.0 * 2.0 / 3.0 + 4.0;
    assert_eq!(desk.center_x(), (from + 1280.0) / 2.0);
    assert!(desk.top < 200.0 && phone.top > 500.0, "{desk:?} {phone:?}");
    let low = row(500.0, 280.0, 1.0);
    assert!(low.left > 2.0 * edge, "beside the cover again: {low:?}");
}

/// A cover that is not 2:3 fills the title card's poster as every other cover does,
/// cropped about its centre: a wide cover's outer thirds stay off the card.
#[test]
fn the_title_card_crops_a_wide_cover() {
    let mut art = skia_safe::surfaces::raster_n32_premul((900, 300)).unwrap();
    let thirds = [(1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)];
    for (i, (r, g, b)) in thirds.into_iter().enumerate() {
        let third = Rect::from_xywh(300.0 * i as f32, 0.0, 300.0, 300.0);
        let ink = skia_safe::Color4f::new(r, g, b, 1.0);
        art.canvas().draw_rect(third, &crate::theme::fill(ink));
    }
    let cover = Some(Cover(art.image_snapshot()));
    let mut s = bed(CardMenu::title_details_for_test(&host(), &game(), cover));
    // The row through the poster's middle: it stands 8 down and is 420 tall at k = 1.
    let info = skia_safe::ImageInfo::new(
        (1280, 1),
        skia_safe::ColorType::RGBA8888,
        skia_safe::AlphaType::Premul,
        None,
    );
    let mut row = vec![0u8; 1280 * 4];
    let middle = (0, s.rect.top as i32 + 8 + 210);
    assert!(s.surface.read_pixels(&info, &mut row, 1280 * 4, middle));
    let count = |rgb: fn(&[u8]) -> bool| row.chunks(4).filter(|p| rgb(p)).count();
    let red = count(|p| p[0] > 200 && p[1] < 60 && p[2] < 60);
    let green = count(|p| p[1] > 200 && p[0] < 60 && p[2] < 60);
    let blue = count(|p| p[2] > 200 && p[0] < 60 && p[1] < 60);
    assert!(
        green > 200,
        "the cover's middle fills the poster: {green} px"
    );
    assert_eq!(
        (red, blue),
        (0, 0),
        "the cover's outer thirds reached the card"
    );
}

/// A row that loses what the player cannot get back stands in the error tone: Forget,
/// Unpair, End game and Remove files, by their action. Every other row keeps its ink.
#[test]
fn a_destructive_row_takes_the_error_tone() {
    use Action::*;
    let host_menu = details(&host());
    let game_menu = CardMenu::for_game(&host(), &game(), None);
    with_ctx(|ctx| {
        let danger = |s: &CardMenu, a: Action| s.row(a, ctx).danger;
        for a in [Forget, Unpair] {
            assert!(danger(&host_menu, a), "{a:?}");
        }
        for a in [EndGame, Files(InstallAction::Remove)] {
            assert!(danger(&game_menu, a), "{a:?}");
        }
        for a in [Pair, Details, SendLogs, Wake] {
            assert!(!danger(&host_menu, a), "{a:?}");
        }
        for a in [Play, Favorite, Files(InstallAction::Install)] {
            assert!(!danger(&game_menu, a), "{a:?}");
        }
    });
}

/// This device's own host offers no stream verb: no Connect with, presets, screen, speed
/// test, clipboard or wake. The library, End game, links, power, logs and Forget stay.
#[test]
fn this_devices_host_offers_no_stream_verb() {
    use Action::*;
    let device = Device::test();
    let here = HostRow {
        local: true,
        actions: powered().actions,
        screens: screened(false).screens,
        ..host()
    };
    assert_eq!(
        rows_on(&CardMenu::for_host(&here), &device),
        vec![Browse, CopyLink, Details]
    );
    let all = all_rows(&here);
    assert!(all.iter().all(|a| !CardMenu::streams(*a)), "{all:?}");
    assert!([Host(0), SendLogs, Forget].iter().all(|a| all.contains(a)));
    let sections = details(&here).sections(crate::store::file_store());
    assert!(!sections.contains(&Section::Presets) && !sections.contains(&Section::Screen));
    let ended = LibraryGame {
        endable: true,
        ..game()
    };
    assert_eq!(
        rows_on(&CardMenu::for_game(&here, &ended, None), &device),
        vec![Favorite, TitleDetails, CopyLink, EndGame]
    );
    let card = CardMenu::on(
        Subject::Game {
            host: Box::new(here.clone()),
            game: Rc::new(ended),
            cover: None,
        },
        Mode::Details,
    );
    let titles = rows_on(&card, &device);
    assert!(
        titles.contains(&Play) && !titles.contains(&BindPreset),
        "{titles:?}"
    );
    // The same rows on a host this device streams.
    assert!(all_rows(&HostRow {
        local: false,
        ..here
    })
    .contains(&SpeedTest));
}

/// The design's three card menus: six rows at most, three on a pin, two on a find.
#[test]
fn each_card_gets_its_own_short_menu() {
    use Action::*;
    let asleep = HostRow {
        can_wake: true,
        online: false,
        ..host()
    };
    assert_eq!(
        rows(&CardMenu::for_host(&asleep)),
        vec![ConnectWith, Browse, Wake, CopyLink, Details]
    );
    let pick = |remember| {
        Some(pf_client_core::profiles::ProfilePick {
            id: "kid".into(),
            display_name: "Kid".into(),
            remember,
            ..Default::default()
        })
    };
    let picked = HostRow {
        profile: pick(true),
        ..asleep.clone()
    };
    assert_eq!(
        rows(&CardMenu::for_host(&picked)),
        vec![ConnectWith, Browse, SwitchProfile, Wake, CopyLink, Details],
        "a remembered pick is one press away from changing"
    );
    let asked = HostRow {
        profile: pick(false),
        ..asleep.clone()
    };
    assert_eq!(
        rows(&CardMenu::for_host(&asked)),
        vec![ConnectWith, Browse, Wake, CopyLink, Details],
        "a pick never remembered offers nothing until the host lists its profiles"
    );
    let profile = |id: &str| pf_client_core::profiles::ListedProfile {
        id: id.into(),
        display_name: id.into(),
        ..Default::default()
    };
    let book =
        crate::screens::profiles::ProfileBook::with("aa", vec![profile("own"), profile("kid")]);
    assert_eq!(
        CardMenu::for_host(&asked).actions(crate::store::file_store(), &book, &Device::test()),
        vec![ConnectWith, Browse, SwitchProfile, Wake, CopyLink, Details],
        "two listed profiles are a choice"
    );
    assert_eq!(
        rows(&CardMenu::for_host(&host())),
        vec![ConnectWith, Browse, CopyLink, Details],
        "an awake host is not offered a wake"
    );
    assert_eq!(
        rows(&CardMenu::for_host(&pinned())),
        vec![Browse, CopyLink, Unpin]
    );
    let found = HostRow {
        saved: false,
        paired: false,
        ..host()
    };
    assert_eq!(rows(&CardMenu::for_host(&found)), vec![Pair, AddHost]);
    let unpaired = HostRow {
        paired: false,
        ..host()
    };
    assert_eq!(rows(&CardMenu::for_host(&unpaired)), vec![Pair, Details]);
    // Commands address the host, not the pin's composite key.
    assert_eq!(CardMenu::for_host(&pinned()).host_key(), "aa");
}

/// Switch profile opens the picker over the menu's place and asks the host for its list.
#[test]
fn switch_profile_asks_for_the_list() {
    let h = HostRow {
        profile: Some(pf_client_core::profiles::ProfilePick {
            id: "kid".into(),
            display_name: "Kid".into(),
            remember: true,
            ..Default::default()
        }),
        ..host()
    };
    let mut s = CardMenu::for_host(&h);
    let mut fx = Outbox::default();
    run_action(&mut s, Action::SwitchProfile, &mut fx);
    assert!(matches!(
        fx.nav,
        Some(Nav::Replace(ref sc)) if matches!(**sc, Screen::Profiles(_))
    ));
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::FetchProfiles {
            addr: "10.0.0.5".into(),
            mgmt: 9778,
            fp_hex: "aa".into(),
        }]
    );
    assert_eq!(label(&s, Action::SwitchProfile), "Switch profile\u{2026}");
}

#[test]
fn browse_closes_the_menu_onto_the_games_below() {
    let mut s = CardMenu::for_host(&host());
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Browse, &mut fx);
    assert!(fx.browse && fx.tab.is_none());
    assert!(matches!(fx.nav, Some(Nav::Pop)));
}

#[test]
fn details_and_connect_with_replace_the_menu() {
    for action in [Action::Details, Action::ConnectWith] {
        let mut s = CardMenu::for_host(&host());
        let mut fx = Outbox::default();
        run_action(&mut s, action, &mut fx);
        assert!(
            matches!(fx.nav, Some(Nav::Replace(ref sc)) if matches!(**sc, Screen::CardMenu(_)))
        );
    }
}

/// Connect with… connects once; the default row leaves the preset to the binding.
#[test]
fn connect_with_default_settings_names_no_preset() {
    let mut s = CardMenu::connect_with(&host());
    assert_eq!(rows(&s).first(), Some(&Action::Preset(None)));
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Preset(None), &mut fx);
    let intent = fx.connect.expect("a connect");
    assert_eq!(intent.preset, None);
    assert_eq!(intent.launch, None);
    assert!(matches!(fx.nav, Some(Nav::Pop)));
}

#[test]
fn a_discovered_card_adds_the_host() {
    let found = HostRow {
        saved: false,
        paired: false,
        ..host()
    };
    let mut s = CardMenu::for_host(&found);
    let mut fx = Outbox::default();
    run_action(&mut s, Action::AddHost, &mut fx);
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::SaveHost {
            name: "Desk".into(),
            addr: "10.0.0.5".into(),
            port: 9777,
        }]
    );
}

/// A found host's details hold no row, whatever opens them: each row writes to a record
/// the host does not have.
#[test]
fn a_found_host_has_no_details() {
    let found = HostRow {
        saved: false,
        paired: false,
        ..host()
    };
    assert_eq!(all_rows(&found), Vec::new());
    assert_eq!(rows(&details(&found)), Vec::new());
}

/// The details of a host joined through an invite, before and after the invite ended, hold
/// what this device keeps for it and its removal.
#[test]
fn an_invited_hosts_details_ask_it_nothing() {
    for ended in [false, true] {
        let h = HostRow {
            invite_ended: Some(ended),
            online: false,
            ..host()
        };
        let mut rows = all_rows(&h);
        rows.retain(|a| !matches!(a, Action::Pin(_)));
        assert_eq!(
            rows,
            [Action::BindPreset, Action::Clipboard, Action::Forget]
        );
    }
}

/// Details holds the rest, one section per tab: the speed test, logs and wake need what
/// they always needed, and removal is the last tab.
#[test]
fn details_holds_everything_else_in_section_tabs() {
    let h = HostRow {
        id: Some("rec-1".into()),
        ..host()
    };
    for tab in tabs(&h) {
        let sections: Vec<Section> = tab.iter().map(|a| CardMenu::section(*a)).collect();
        assert!(
            sections.windows(2).all(|w| w[0] == w[1]),
            "one per tab: {sections:?}"
        );
    }
    let r = all_rows(&h);
    for a in [
        Action::BindPreset,
        Action::Controller,
        Action::SpeedTest,
        Action::Clipboard,
        Action::KeepAddress,
        Action::Edit,
        Action::MakeDefault,
        Action::Pair,
        Action::SendLogs,
    ] {
        assert!(r.contains(&a), "{a:?} missing");
    }
    assert_eq!(r.last(), Some(&Action::Forget));

    let offline = all_rows(&HostRow {
        online: false,
        can_wake: true,
        ..host()
    });
    assert!(offline.contains(&Action::Wake));
    assert!(!offline.contains(&Action::SpeedTest) && !offline.contains(&Action::SendLogs));
    assert!(!offline.contains(&Action::Controller));
    let unpaired = all_rows(&HostRow {
        paired: false,
        id: Some("rec-1".into()),
        ..host()
    });
    assert!(!unpaired.contains(&Action::MakeDefault));
}

/// Up from a tab's first row stands on the tabs, Right shows the next section from its
/// top, and Down goes back to the rows.
#[test]
fn the_details_tabs_walk_by_dpad() {
    let mut s = bed(details(&host()));
    let tab = |s: &Testbed<Hosted<CardMenu>>| (s.screen.tab, s.screen.on_tabs);
    let first = s.focus();
    assert!(matches!(s.go(MenuDir::Up), Some(MenuPulse::Move)));
    assert_eq!(tab(&s), (0, true));
    s.go(MenuDir::Right);
    assert_eq!(tab(&s), (1, true));
    s.go(MenuDir::Down);
    assert_eq!(tab(&s), (1, false));
    s.settle();
    let at = s.focus();
    let rows = s.with(|m, ctx, _| m.actions(ctx.store, ctx.profiles, ctx.device));
    assert_eq!(at, rows.first().map(|a| a.id()));
    assert_ne!(at, first);
    s.pad(MenuEvent::JumpBack);
    assert_eq!(tab(&s), (0, false));
    s.settle();
    assert_eq!(s.focus(), first);
    // The far end wraps.
    s.pad(MenuEvent::JumpBack);
    let n = s.with(|m, ctx, _| m.sections(ctx.store).len());
    assert_eq!(tab(&s), (n - 1, false));
}

/// Power is the first tab when the host offers it: sleep is a nightly row, presets are
/// set once. A host with nothing to offer opens on Presets.
#[test]
fn power_leads_the_details_when_the_host_offers_it() {
    let first = |h: &HostRow| details(h).sections(crate::store::file_store())[0];
    assert_eq!(first(&powered()), Section::Power);
    assert_eq!(first(&host()), Section::Presets);
    let asleep = HostRow {
        online: false,
        can_wake: true,
        ..host()
    };
    assert_eq!(first(&asleep), Section::Power);
}

#[test]
fn host_actions_appear_only_when_the_host_offered_them() {
    assert!(!all_rows(&host())
        .iter()
        .any(|a| matches!(a, Action::Host(_))));
    let s = details(&powered());
    assert_eq!(
        all_rows(&powered())
            .iter()
            .filter(|a| matches!(a, Action::Host(_)))
            .count(),
        3
    );
    assert_eq!(label(&s, Action::Host(0)), "Sleep host");
    assert_eq!(s.icon(Action::Host(0)), "moon");
}

/// Sleep fires on one press. Restart and shut down arm; arming one must not leave the
/// other live.
#[test]
fn destructive_host_actions_arm_before_they_fire() {
    let mut s = details(&powered());
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Host(0), &mut fx);
    assert!(matches!(
        fx.cmds.first(),
        Some(ConsoleCmd::HostAction { action_id, .. }) if action_id == "power.sleep"
    ));

    let mut s = details(&powered());
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Host(2), &mut fx);
    assert!(fx.cmds.is_empty(), "the first press only arms");
    assert_eq!(
        label(&s, Action::Host(2)),
        "Shut down host \u{2014} press again"
    );
    assert_eq!(label(&s, Action::Host(1)), "Restart host");
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Host(1), &mut fx);
    assert!(
        fx.cmds.is_empty(),
        "arming shut down must not leave restart armed"
    );
    let mut s = details(&powered());
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Host(2), &mut fx);
    run_action(&mut s, Action::Host(2), &mut fx);
    assert!(matches!(
        fx.cmds.first(),
        Some(ConsoleCmd::HostAction { action_id, .. }) if action_id == "power.shutdown"
    ));
}

#[test]
fn an_unavailable_action_explains_itself_instead_of_firing() {
    let mut s = details(&HostRow {
        actions: vec![crate::model::HostAction {
            id: "power.sleep".into(),
            label: "Sleep host".into(),
            danger: false,
            available: false,
            unavailable_reason: "this machine does not support sleep".into(),
        }],
        ..host()
    });
    assert!(!s.enabled(Action::Host(0)));
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Host(0), &mut fx);
    assert!(fx.cmds.is_empty(), "no request the host would refuse");
    assert_eq!(
        fx.toast.as_deref(),
        Some("this machine does not support sleep")
    );
}

#[test]
fn default_preset_opens_the_chooser_on_the_hosts_plain_key() {
    let mut s = details(&host());
    let mut fx = Outbox::default();
    run_action(&mut s, Action::BindPreset, &mut fx);
    match fx.nav {
        Some(Nav::Replace(screen)) => match *screen {
            Screen::BindPreset(b) => assert_eq!(b.host_name(), "Desk"),
            _ => panic!("expected the bind-preset chooser"),
        },
        _ => panic!("expected a replace"),
    }
}

#[test]
fn the_clipboard_toggle_flips_the_stored_state() {
    let mut s = details(&host());
    assert!(label(&s, Action::Clipboard).ends_with("Off"));
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Clipboard, &mut fx);
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::SetClipboard {
            key: "aa".into(),
            on: true,
        }]
    );
    let mut s = details(&HostRow {
        clipboard_sync: true,
        ..host()
    });
    assert!(label(&s, Action::Clipboard).ends_with("On"));
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Clipboard, &mut fx);
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::SetClipboard {
            key: "aa".into(),
            on: false,
        }]
    );
}

#[test]
fn the_keep_address_toggle_flips_the_stored_state() {
    let mut s = details(&host());
    assert!(label(&s, Action::KeepAddress).ends_with("Off"));
    let mut fx = Outbox::default();
    run_action(&mut s, Action::KeepAddress, &mut fx);
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::SetKeepAddress {
            key: "aa".into(),
            on: true,
        }]
    );
    let mut s = details(&HostRow {
        keep_addr: true,
        ..host()
    });
    assert!(label(&s, Action::KeepAddress).ends_with("On"));
    let mut fx = Outbox::default();
    run_action(&mut s, Action::KeepAddress, &mut fx);
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::SetKeepAddress {
            key: "aa".into(),
            on: false,
        }]
    );
}

#[test]
fn remove_needs_two_presses() {
    let mut s = details(&host());
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Forget, &mut fx);
    assert!(fx.cmds.is_empty(), "the first press only arms");
    assert!(label(&s, Action::Forget).contains("press again"));
    run_action(&mut s, Action::Forget, &mut fx);
    assert_eq!(fx.cmds, vec![ConsoleCmd::ForgetHost { key: "aa".into() }]);
}

#[test]
fn leaving_the_remove_row_disarms_it() {
    let armed = |s: &Testbed<Hosted<CardMenu>>| s.screen.armed;
    // Its tab has one row: the way off it is the tabs, or another section.
    for leave in [MenuEvent::Move(MenuDir::Up), MenuEvent::JumpForward] {
        let mut s = bed(details(&host()));
        s.pad(MenuEvent::JumpBack);
        s.settle();
        assert_eq!(s.focus(), Some(Action::Forget.id()));
        s.pad(MenuEvent::Confirm);
        assert_eq!(armed(&s), Some(Action::Forget));
        s.pad(leave);
        assert_eq!(armed(&s), None);
    }
    // Another row of the same section.
    let mut s = bed(details(&powered()));
    let at = |s: &mut Testbed<Hosted<CardMenu>>, i: usize| {
        _ = s.with(|m, ctx, fx| m.tell(Msg::On(i), ctx, fx));
    };
    s.screen.state_mut().armed = Some(Action::Host(1));
    at(&mut s, 1);
    assert_eq!(armed(&s), Some(Action::Host(1)), "it is on that row");
    at(&mut s, 0);
    assert_eq!(armed(&s), None);
}

/// The Mac's four rows: nothing the poster's own OK already does.
#[test]
fn a_poster_menu_is_the_macs_four_rows() {
    let s = CardMenu::for_game(&host(), &game(), None);
    assert_eq!(
        rows(&s),
        vec![
            Action::PlayWith,
            Action::Favorite,
            Action::TitleDetails,
            Action::CopyLink
        ]
    );
    assert_eq!(s.title(), "Hollow Knight");
    let details = CardMenu::on(s.subject.clone(), Mode::Details);
    assert_eq!(
        rows(&details),
        vec![
            Action::Play,
            Action::Favorite,
            Action::BindPreset,
            Action::CopyLink
        ]
    );
    assert_eq!(
        label(&details, Action::BindPreset),
        "Settings preset\u{2026}"
    );
}

/// End game shows only on a title this device launched and the host still runs, and
/// it arms before it asks the host.
#[test]
fn end_game_is_offered_on_this_devices_running_launch_and_arms_first() {
    let mut running = game();
    running.running = true;
    assert!(!rows(&CardMenu::for_game(&host(), &running, None)).contains(&Action::EndGame));
    running.endable = true;
    let mut s = CardMenu::for_game(&host(), &running, None);
    assert_eq!(rows(&s).last(), Some(&Action::EndGame));
    let details = CardMenu::on(s.subject.clone(), Mode::Details);
    assert_eq!(rows(&details).last(), Some(&Action::EndGame));
    let mut fx = Outbox::default();
    run_action(&mut s, Action::EndGame, &mut fx);
    assert!(fx.cmds.is_empty(), "the first press only arms");
    assert!(label(&s, Action::EndGame).contains("press again"));
    run_action(&mut s, Action::EndGame, &mut fx);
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
    assert!(!rows(&CardMenu::for_game(&host(), &installed(None), None))
        .iter()
        .any(|a| matches!(a, Action::Files(_))));
    let remove = Action::Files(InstallAction::Remove);
    let mut s = CardMenu::for_game(&host(), &installed(Some(InstallAction::Remove)), None);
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
fn a_posters_menu_keeps_the_shelfs_whole_host_so_a_pinned_cards_preset_survives() {
    let mut s = CardMenu::for_game(&pinned(), &game(), None);
    assert_eq!(s.host_key(), "aa");
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Preset(None), &mut fx);
    let intent = fx.connect.expect("a launch");
    assert_eq!(intent.launch.as_deref(), Some("steam:367520"));
    assert_eq!(intent.preset, None, "Default settings names no preset");
    let mut s = CardMenu::on(s.subject.clone(), Mode::Details);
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
        let mut s = CardMenu::on(
            Subject::Game {
                host: Box::new(h),
                game: Rc::new(g),
                cover: None,
            },
            Mode::Details,
        );
        assert_eq!(label(&s, Action::Play), word);
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Play, &mut fx);
        let intent = fx.connect.expect("a connect");
        assert_eq!(intent.launch.as_deref(), launch);
        assert!(matches!(fx.nav, Some(Nav::Pop)));
    }
}

/// A preset picked for a title connects as Play does: the preset is the stream's.
#[test]
fn a_preset_resumes_a_running_title_as_play_does() {
    for (h, g, word, launches) in title_states() {
        let launch = launches.then_some("steam:367520");
        let name = if launches { "Hollow Knight" } else { "Desk" };
        let mut s = CardMenu::on(
            Subject::Game {
                host: Box::new(h),
                game: Rc::new(g),
                cover: None,
            },
            Mode::ConnectWith,
        );
        let title = match word {
            "Stream" => "Connect to Desk with".to_string(),
            _ => format!("{word} Hollow Knight with"),
        };
        assert_eq!(s.title(), title);
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Preset(None), &mut fx);
        let intent = fx.connect.expect("a connect");
        assert_eq!(intent.launch.as_deref(), launch);
        assert_eq!(intent.title, name);
    }
}

/// Resume leads a host card's menu while this device's game runs there, launches it by id
/// and keeps a pinned card's preset. Another device's game offers none.
#[test]
fn a_host_cards_resume_launches_this_devices_game() {
    let up = |h: HostRow| HostRow {
        running: "Hades".into(),
        resume: Some(pf_client_core::library::ResumeGame {
            id: "steam:1145360".into(),
            title: "Hades".into(),
        }),
        ..h
    };
    for (h, preset) in [(host(), None), (pinned(), Some("prof-1"))] {
        let mut s = CardMenu::for_host(&up(h));
        assert_eq!(rows(&s)[0], Action::Resume);
        assert_eq!(label(&s, Action::Resume), "Resume Hades");
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Resume, &mut fx);
        let intent = fx.connect.expect("a connect");
        assert_eq!(intent.launch.as_deref(), Some("steam:1145360"));
        assert_eq!(intent.preset.as_deref(), preset);
        assert!(matches!(fx.nav, Some(Nav::Pop)));
    }
    let asleep = HostRow {
        online: false,
        ..up(host())
    };
    let other = HostRow {
        resume: None,
        ..up(host())
    };
    for h in [asleep, other] {
        assert!(!rows(&CardMenu::for_host(&h)).contains(&Action::Resume));
    }
}

#[test]
fn copy_link_always_closes_the_menu_and_says_what_happened() {
    for mut s in [
        CardMenu::for_host(&host()),
        CardMenu::for_game(&host(), &game(), None),
    ] {
        let mut fx = Outbox::default();
        run_action(&mut s, Action::CopyLink, &mut fx);
        assert!(matches!(fx.nav, Some(Nav::Pop)));
        assert!(fx.toast.is_some());
    }
}

/// Favorites are this device's, per host, in the settings document; the label follows.
#[test]
fn favorite_marks_the_title_on_this_host() {
    let mut s = CardMenu::on(
        CardMenu::for_game(&host(), &game(), None).subject,
        Mode::Details,
    );
    let before = label(&s, Action::Favorite);
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Favorite, &mut fx);
    let marked = crate::library::favorites(&crate::store::file_store().load(), "aa")
        .contains(&"steam:367520".to_string());
    assert_ne!(label(&s, Action::Favorite), before, "the label flips");
    assert!(fx.nav.is_none(), "the card stays up to show it");
    run_action(&mut s, Action::Favorite, &mut fx);
    let again = crate::library::favorites(&crate::store::file_store().load(), "aa")
        .contains(&"steam:367520".to_string());
    assert_ne!(marked, again, "a second press undoes the first");
}

/// Hide for the shelf's profile follows Favorite only where the profile's row says this
/// device is its person, and pressing it asks the host, then closes the menu.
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
    let offered = |host: &HostRow, game: &LibraryGame, book: &ProfileBook, d: &Device| {
        let menu = CardMenu::for_game(host, game, None);
        menu.actions(crate::store::file_store(), book, d)
            .contains(&Action::Hide)
    };
    let (yes, device) = (book(true), Device::test());
    let rows = rows_on(&CardMenu::for_game(&picked, &game(), None), &device);
    assert!(!rows.contains(&Action::Hide), "no book, no row");
    let rows = CardMenu::for_game(&picked, &game(), None).actions(
        crate::store::file_store(),
        &yes,
        &device,
    );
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
    let mut s = CardMenu::for_game(&picked, &game(), None);
    assert_eq!(s.label(Action::Hide, &ctx), "Hide for Kid");
    let mut fx = Outbox::default();
    s.run(Action::Hide, &mut ctx, &mut fx);
    assert!(matches!(fx.nav, Some(Nav::Pop)));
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

/// The label reads back the explicit pointer; pressing the row again clears it.
#[test]
fn make_default_sets_then_clears_the_pointer() {
    let saved = HostRow {
        id: Some("rec-1".into()),
        ..host()
    };
    let mut s = details(&saved);
    assert_eq!(label(&s, Action::MakeDefault), "Default host: Off");
    let mut fx = Outbox::default();
    run_action(&mut s, Action::MakeDefault, &mut fx);
    assert_eq!(
        crate::store::file_store().load().default_host.as_deref(),
        Some("rec-1")
    );
    assert_eq!(label(&s, Action::MakeDefault), "Default host: On");
    let mut fx = Outbox::default();
    run_action(&mut s, Action::MakeDefault, &mut fx);
    assert_eq!(crate::store::file_store().load().default_host, None);
}

/// A TV has no clipboard: Copy link leaves every menu, and nothing else does.
#[test]
fn a_tv_offers_no_copy_link() {
    let menu = CardMenu::for_host(&host());
    let desk = rows(&menu);
    let tv = rows_on(
        &menu,
        &Device {
            tv: true,
            ..Device::test()
        },
    );
    assert!(desk.contains(&Action::CopyLink));
    assert!(!tv.contains(&Action::CopyLink));
    assert_eq!(desk.len(), tv.len() + 1);
}

/// Shared clipboard is offered where a session shares one: not on a TV, but Android TV's do.
#[test]
fn a_tv_offers_shared_clipboard_only_on_android() {
    let offers = |tv, platform| {
        let on = Device {
            tv,
            platform,
            ..Device::test()
        };
        (0..details(&host()).sections(crate::store::file_store()).len())
            .flat_map(|tab| {
                let menu = CardMenu {
                    tab,
                    ..details(&host())
                };
                rows_on(&menu, &on)
            })
            .any(|a| a == Action::Clipboard)
    };
    assert!(offers(false, Platform::Desktop));
    assert!(offers(false, Platform::Android));
    assert!(offers(true, Platform::Android));
    assert!(!offers(true, Platform::WebOS));
    assert!(!offers(true, Platform::Apple));
    assert!(!offers(true, Platform::Ps5));
    assert!(!offers(true, Platform::Switch));
}

/// Each platform's answer at the menu's gates, a column per platform in
/// [`Platform::ALL`]'s order.
#[test]
fn each_platform_answers_at_the_menus_gates() {
    let game_card = || {
        CardMenu::on(
            CardMenu::for_game(&host(), &game(), None).subject,
            Mode::Details,
        )
    };
    let offers = |a: Action, tv: bool| {
        let cells: Vec<&str> = Platform::ALL
            .into_iter()
            .map(|platform| {
                let device = Device {
                    tv,
                    platform,
                    ..Device::test()
                };
                let tabs = details(&host()).sections(crate::store::file_store()).len();
                let mut all: Vec<Action> = (0..tabs)
                    .flat_map(|tab| {
                        let menu = CardMenu {
                            tab,
                            ..details(&host())
                        };
                        rows_on(&menu, &device)
                    })
                    .collect();
                all.extend(rows_on(&game_card(), &device));
                if all.contains(&a) {
                    "yes"
                } else {
                    "no"
                }
            })
            .collect();
        cells.join(" ")
    };
    let check = Platform::ALL.map(|platform| {
        fake_home();
        let device = Device {
            platform,
            ..Device::test()
        };
        let mut settings = crate::store::file_store().load();
        let library = crate::library::LibraryShared::default();
        let ctx = Ctx {
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        let label = details(&host()).label(Action::SpeedTest, &ctx);
        if label == pf_l10n::console::console_card_check_network() {
            "check"
        } else {
            "speed"
        }
    });
    let got = [
        format!("clipboard: {}", offers(Action::Clipboard, false)),
        format!("clipboard on a TV: {}", offers(Action::Clipboard, true)),
        format!("keep address: {}", offers(Action::KeepAddress, false)),
        format!(
            "keep address on a TV: {}",
            offers(Action::KeepAddress, true)
        ),
        format!("home screen: {}", offers(Action::HomeScreen, false)),
        format!("home screen on a TV: {}", offers(Action::HomeScreen, true)),
        format!("network check: {}", check.join(" ")),
        format!("controller: {}", offers(Action::Controller, false)),
        format!("controller on a TV: {}", offers(Action::Controller, true)),
    ];
    let want = [
        "clipboard: yes yes yes yes yes yes yes yes yes",
        "clipboard on a TV: no yes no no no no no no no",
        "keep address: yes yes no no yes no no no no",
        "keep address on a TV: yes yes no no yes no no no no",
        "home screen: no yes no no no no no no no",
        "home screen on a TV: no no no no no no no no no",
        "network check: check speed speed speed speed speed speed speed speed",
        "controller: yes yes no no yes no no no no",
        "controller on a TV: yes yes no no no no no no no",
    ];
    assert_eq!(got.join("\n"), want.join("\n"));
}

/// An Android handheld's title card offers a home-screen shortcut and a launcher file; a
/// TV, the desktop and the four-row poster menu do not. Each hands the OS the title's link.
#[test]
fn android_hands_a_titles_link_to_the_home_screen_or_a_launcher_file() {
    use pf_client_core::trust::{KnownHost, KnownHosts, Settings};
    let out = [Action::HomeScreen, Action::LauncherFile];
    let card =
        |g: &LibraryGame| CardMenu::on(CardMenu::for_game(&host(), g, None).subject, Mode::Details);
    let phone = Device {
        platform: Platform::Android,
        ..Device::test()
    };
    let tv = Device {
        tv: true,
        ..phone.clone()
    };
    let offers = |s: &CardMenu, d: &Device| rows_on(s, d).iter().any(|a| out.contains(a));
    assert!(out
        .iter()
        .all(|a| rows_on(&card(&game()), &phone).contains(a)));
    assert!(!offers(&card(&game()), &tv));
    assert!(!offers(&card(&game()), &Device::test()));
    assert!(!offers(&CardMenu::for_game(&host(), &game(), None), &phone));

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
    assert!(fx.toast.is_none() && matches!(fx.nav, Some(Nav::Pop)));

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

/// An Android handheld's host details offer a launcher file for every title, on the
/// Connection tab; a TV and the desktop do not. The row hands the OS the host's link.
#[test]
fn android_saves_a_launcher_file_for_every_title_of_a_host() {
    use pf_client_core::trust::{KnownHost, KnownHosts, Settings};
    let phone = Device {
        platform: Platform::Android,
        ..Device::test()
    };
    let tv = Device {
        tv: true,
        ..phone.clone()
    };
    let sections = details(&host()).sections(crate::store::file_store());
    let tab = sections
        .iter()
        .position(|s| *s == Section::Connection)
        .unwrap();
    let connection = CardMenu {
        tab,
        ..details(&host())
    };
    assert!(rows_on(&connection, &phone).contains(&Action::LauncherFiles));
    assert!(!rows_on(&connection, &tv).contains(&Action::LauncherFiles));
    assert!(!rows_on(&connection, &Device::test()).contains(&Action::LauncherFiles));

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
    CardMenu {
        tab,
        ..details(&host())
    }
    .run(Action::LauncherFiles, &mut ctx, &mut fx);
    assert!(
        matches!(&fx.action, Some(OverlayAction::SaveLauncherFiles { url })
            if url.starts_with("punktfunk://connect/") && !url.contains("launch=")),
        "the folder takes the host's link: {:?}",
        fx.action
    );
    assert!(fx.toast.is_none() && matches!(fx.nav, Some(Nav::Pop)));
}

/// The Screen tab sits between Presets and Connection. An older host's rows come in its
/// order; the pick carries the check; a taken or switched-off head is greyed and says why.
#[test]
fn the_screen_tab_lists_the_hosts_screens_and_marks_the_pick() {
    let sections = details(&screened(false)).sections(crate::store::file_store());
    let at = |want| sections.iter().position(|s| *s == want).unwrap();
    assert_eq!(at(Section::Screen), at(Section::Presets) + 1);
    assert_eq!(at(Section::Connection), at(Section::Screen) + 1);

    let (s, rows) = screen_tab(&screened(false));
    assert_eq!(
        rows,
        (0..4).map(Action::Screen).collect::<Vec<_>>(),
        "one row per screen, in order"
    );
    let names: Vec<String> = rows.iter().map(|a| label(&s, *a)).collect();
    assert_eq!(
        names,
        ["Own screen", "LG TV", "DELL U2723QE", "Samsung Odyssey"]
    );
    let icons: Vec<&str> = rows.iter().map(|a| s.icon(*a)).collect();
    assert_eq!(icons, ["monitor", "check", "monitor", "monitor"]);
    let enabled: Vec<bool> = rows.iter().map(|a| s.enabled(*a)).collect();
    assert_eq!(enabled, [true, true, false, false]);

    for (i, why) in [(2, "Streamed by Ben's Apple TV"), (3, "Off")] {
        let mut s = screen_tab(&screened(false)).0;
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Screen(i), &mut fx);
        assert!(fx.cmds.is_empty(), "no write the host would not open");
        assert_eq!(fx.toast.as_deref(), Some(why));
    }

    let mut follows = screened(false);
    follows.screens.as_mut().unwrap().yours = None;
    let (s, _) = screen_tab(&follows);
    assert_eq!(
        s.icon(Action::Screen(0)),
        "check",
        "no row of its own: the host's default"
    );
    assert_eq!(s.icon(Action::Screen(1)), "monitor");
}

/// A host with roles reads as one pick: the roles with their hints, then the monitors
/// under one heading. Its own-screen row is the roles'.
#[test]
fn a_role_host_lists_the_roles_then_the_monitors() {
    let (s, rows) = screen_tab(&roled(true));
    assert_eq!(rows, (0..6).map(Action::Screen).collect::<Vec<_>>());
    let names: Vec<String> = rows.iter().map(|a| label(&s, *a)).collect();
    assert_eq!(
        names,
        [
            "Only screen",
            "Main screen",
            "Second screen",
            "LG TV",
            "DELL U2723QE",
            "Samsung Odyssey"
        ]
    );
    let icons: Vec<&str> = rows.iter().map(|a| s.icon(*a)).collect();
    assert_eq!(
        icons,
        ["monitor", "monitor", "check", "monitor", "monitor", "monitor"]
    );
    let specs: Vec<RowSpec> = with_ctx(|ctx| rows.iter().map(|a| s.row(*a, ctx)).collect());
    let headers: Vec<Option<&str>> = specs.iter().map(|r| r.header).collect();
    assert_eq!(
        headers,
        [None, None, None, Some("Show a monitor"), None, None]
    );
    assert_eq!(
        specs[0].note.as_deref(),
        Some("The host's monitors turn off while you stream.")
    );
    let tv = "HDMI-A-1 \u{b7} 3840x2160@60";
    assert_eq!(specs[3].value.as_deref(), Some(tv));
    assert_eq!(specs[4].note.as_deref(), Some("Streamed by Ben's Apple TV"));
}

/// A pick is one write of this device's row, and the menu closes on it. A role writes its
/// topology beside the own screen; the checked row writes nothing.
#[test]
fn picking_a_screen_writes_it_once() {
    let mut follows = screened(false);
    follows.screens.as_mut().unwrap().yours = None;
    let own = DisplayTarget::Own;
    let tv = DisplayTarget::Monitor("HDMI-A-1".into());
    for (h, i, screen, topology, name, toast) in [
        (&follows, 1, tv, None, "LG TV", "Streams LG TV"),
        (
            &screened(false),
            0,
            own.clone(),
            None,
            "Own screen",
            "Own screen",
        ),
        (
            &roled(true),
            0,
            own,
            Some("exclusive"),
            "Only screen",
            "Only screen",
        ),
    ] {
        let mut s = screen_tab(h).0;
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Screen(i), &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::SetScreen {
                addr: "10.0.0.5".into(),
                mgmt: 9778,
                fp_hex: "aa".into(),
                screen,
                topology: topology.map(String::from),
                label: name.into(),
                profile: None,
            }]
        );
        assert_eq!(fx.toast.as_deref(), Some(toast));
        assert!(matches!(fx.nav, Some(Nav::Pop)));
    }
    for (h, checked) in [(&follows, 0), (&roled(true), 2)] {
        let mut s = screen_tab(h).0;
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Screen(checked), &mut fx);
        assert!(fx.cmds.is_empty() && fx.toast.is_none() && fx.nav.is_none());
    }
}

/// A locked host, or one that keeps the choice, shows the pick greyed and why under it;
/// nothing in the tab writes.
#[test]
fn a_host_that_decides_shows_its_pick_and_why() {
    for (h, pick, why) in [
        (
            screened(true),
            "LG TV",
            "The host's settings file sets which screen is streamed.",
        ),
        (
            roled(false),
            "Second screen",
            "Only the host's owner can change the screen for this device.",
        ),
    ] {
        let (mut s, rows) = screen_tab(&h);
        assert_eq!(rows, vec![Action::Screen(0), Action::ScreenNote]);
        assert_eq!(label(&s, Action::Screen(0)), pick);
        assert_eq!(s.icon(Action::Screen(0)), "check");
        assert_eq!(label(&s, Action::ScreenNote), why);
        assert!(!s.enabled(Action::Screen(0)) && !s.enabled(Action::ScreenNote));
        for a in rows {
            let mut fx = Outbox::default();
            run_action(&mut s, a, &mut fx);
            assert!(fx.cmds.is_empty());
            assert_eq!(fx.toast.as_deref(), Some(why));
        }
    }
}

/// Under a default preset that pins the screen, the tab shows the preset's pick greyed with
/// whose it is, and the card's line names it. One the host can't give leaves the card's rows.
#[test]
fn a_preset_that_pins_the_screen_decides_the_tab() {
    let bound = |host_screen: &str| HostRow {
        bound_preset: Some(PresetChip {
            id: "couch".into(),
            name: "Couch".into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: Some(host_screen.into()),
        }),
        ..roled(true)
    };
    let (mut s, rows) = screen_tab(&bound("main"));
    assert_eq!(rows, vec![Action::Screen(0), Action::ScreenNote]);
    assert_eq!(label(&s, Action::Screen(0)), "Main screen");
    assert_eq!(s.icon(Action::Screen(0)), "check");
    assert_eq!(label(&s, Action::ScreenNote), "Set by the preset Couch");
    assert!(!s.enabled(Action::Screen(0)));
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Screen(0), &mut fx);
    assert!(fx.cmds.is_empty(), "the card's own pick stays as it is");
    assert_eq!(fx.toast.as_deref(), Some("Set by the preset Couch"));
    let h = bound("main");
    assert_eq!(
        h.screens
            .as_ref()
            .unwrap()
            .card_line_under(h.screen_preset()),
        Some("Main screen".into())
    );

    let (_, taken) = screen_tab(&bound("monitor:DP-1"));
    assert_eq!(
        taken,
        screen_tab(&roled(true)).1,
        "a taken monitor is no wish now"
    );
}

/// No answer from the host, or no pairing to ask with, is no Screen tab.
#[test]
fn no_screens_no_screen_tab() {
    let has_tab = |h: &HostRow| {
        details(h)
            .sections(crate::store::file_store())
            .contains(&Section::Screen)
    };
    assert!(!has_tab(&host()));
    assert!(!has_tab(&HostRow {
        paired: false,
        ..screened(false)
    }));
}

/// A paired host's Pairing tab offers Unpair beside Pair again; it arms, then sends one
/// UnpairHost. An unpaired host has nothing to forget.
#[test]
fn unpair_arms_then_forgets_the_identity() {
    let pairing = |h: &HostRow| -> Vec<Action> {
        let d = details(h);
        let sections = d.sections(crate::store::file_store());
        let tab = sections.iter().position(|s| *s == Section::Pairing);
        rows(&CardMenu {
            tab: tab.expect("a Pairing tab"),
            ..d
        })
    };
    assert_eq!(pairing(&host()), vec![Action::Pair, Action::Unpair]);
    let unpaired = HostRow {
        paired: false,
        ..host()
    };
    assert_eq!(pairing(&unpaired), vec![Action::Pair]);

    let mut s = details(&host());
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Unpair, &mut fx);
    assert!(fx.cmds.is_empty(), "the first press only arms");
    assert_eq!(label(&s, Action::Unpair), "Unpair \u{2014} press again");
    run_action(&mut s, Action::Unpair, &mut fx);
    assert_eq!(fx.cmds, vec![ConsoleCmd::UnpairHost { key: "aa".into() }]);
}

impl CardMenu {
    /// The title's details, as its menu's Title details row opens them.
    pub(crate) fn title_details_for_test(
        host: &HostRow,
        game: &LibraryGame,
        cover: Option<Cover>,
    ) -> CardMenu {
        let menu = CardMenu::for_game(host, game, cover);
        CardMenu::on(menu.subject, Mode::Details)
    }
}

/// A host's sections stand where every strip has them, under the line that says what the host is.
#[test]
fn the_sections_stand_on_the_margin() {
    use crate::view::kit::tests::blurb::blurb_height;
    use crate::view::kit::tests::tabs::{the_strip_stands, ROOMS};
    let saved = |h| HostRow { saved: true, ..h };
    for host in [powered(), saved(powered()), saved(screened(false))] {
        let sections = details(&host).sections(crate::store::file_store());
        let names: Vec<&str> = sections.iter().map(|s| s.name()).collect();
        let words = details(&host).blurb();
        for (k, w, h) in ROOMS {
            for (tab, on_tabs) in (0..names.len()).flat_map(|t| [(t, true), (t, false)]) {
                let menu = CardMenu {
                    tab,
                    on_tabs,
                    ..details(&host)
                };
                let mut bed = Testbed::new(Hosted::of(menu), &[]);
                (bed.k, bed.rect) = (k, Rect::from_ltrb(0.0, (88.0 * k as f32).round(), w, h));
                let top = bed.rect.top + blurb_height(&bed.ui, &words, bed.rect, k) as f32;
                the_strip_stands(bed, top, &names, (tab, on_tabs, k == 2.0));
            }
        }
    }
}

/// Host details by touch and by pad: the tabs, their rows and a row that arms, at each scale.
#[test]
fn the_details_move_by_the_rules() {
    let steps: [fn(&mut Testbed<Hosted<CardMenu>>); 6] = [
        |s| _ = s.go(MenuDir::Down),
        |s| _ = s.go(MenuDir::Up),
        |s| _ = s.go(MenuDir::Up),
        |s| _ = s.go(MenuDir::Right),
        |s| _ = s.go(MenuDir::Down),
        |s| _ = s.pad(MenuEvent::JumpForward),
    ];
    Testbed::walk(|| bed(details(&powered())), 400, &steps);
}
