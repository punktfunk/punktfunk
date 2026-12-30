use super::*;
use crate::model::PresetChip;
use crate::platform::Platform;
use crate::screens::profiles::NO_PROFILES;
use crate::screens::settings::tests::fake_home;
use crate::screens::Nav;
use crate::testbed::Testbed;
use crate::view::kit::{End, Mark};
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
    s.actions(crate::store::file_store(), &NO_PROFILES, device)
}

fn label(s: &CardMenu, a: Action) -> String {
    with_ctx(|ctx| s.label(a, ctx))
}

fn details(h: &HostRow) -> CardMenu {
    CardMenu::on(h.clone(), Mode::Details)
}

fn sections(h: &HostRow) -> Vec<Section> {
    let store = crate::store::file_store();
    let menu = details(h);
    menu.sections(&menu.every_row(store, &NO_PROFILES, &Device::test()))
}

/// `h`'s page section by section, as the D-pad meets them.
fn tabs(h: &HostRow) -> Vec<Vec<Action>> {
    (0..sections(h).len())
        .map(|tab| rows(&CardMenu { tab, ..details(h) }))
        .collect()
}

/// `h`'s page on one of its sections.
fn on_section(h: &HostRow, section: Section) -> CardMenu {
    let tab = sections(h).iter().position(|s| *s == section);
    CardMenu {
        tab: tab.unwrap_or_else(|| panic!("no {section:?}")),
        ..details(h)
    }
}

/// Every row that `h`'s page has on `device`.
fn page_on(h: &HostRow, device: &Device) -> Vec<Action> {
    details(h).every_row(crate::store::file_store(), &NO_PROFILES, device)
}

/// What the row of `a` says it is set to.
fn value(s: &CardMenu, a: Action) -> Option<String> {
    with_ctx(|ctx| s.row(a, ctx).value)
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

/// `h`'s page on Stream, and its rows for the screen.
fn screen_rows(h: &HostRow) -> (CardMenu, Vec<Action>) {
    let s = on_section(h, Section::Stream);
    let mut rows = rows(&s);
    rows.retain(|a| matches!(a, Action::Screen(_)));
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

/// A row that loses what the player cannot get back stands in the error tone: Forget and
/// Unpair, by their action. Every other row keeps its ink.
#[test]
fn a_destructive_row_takes_the_error_tone() {
    use Action::*;
    let host_menu = details(&host());
    with_ctx(|ctx| {
        let danger = |s: &CardMenu, a: Action| s.row(a, ctx).danger;
        for a in [Forget, Unpair] {
            assert!(danger(&host_menu, a), "{a:?}");
        }
        for a in [Pair, Details, SendLogs, Wake] {
            assert!(!danger(&host_menu, a), "{a:?}");
        }
    });
}

/// This device's own host offers no stream verb: no Connect with, presets, screen, speed
/// test, clipboard or wake. The library, links, power, logs and Forget stay.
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
    assert!(!sections(&here).contains(&Section::Stream));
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

/// The page of a host joined through an invite, before and after the invite ended, asks the host
/// nothing: it joins while the invite lasts, and keeps what this device has of it and its removal.
#[test]
fn an_invited_hosts_page_asks_it_nothing() {
    for (ended, joins) in [
        (false, vec![Action::Connect, Action::ConnectWith]),
        (true, vec![]),
    ] {
        let h = HostRow {
            invite_ended: Some(ended),
            online: false,
            ..powered()
        };
        let mut rows = all_rows(&h);
        rows.retain(|a| !matches!(a, Action::Pin(_)));
        let kept = [Action::BindPreset, Action::Clipboard, Action::Forget];
        assert_eq!(rows, [joins, kept.to_vec()].concat());
        let head = details(&h).head();
        assert!(
            head.online.is_none(),
            "no dot: nothing says whether it answers"
        );
    }
}

/// The page holds all that a host offers, and each row stands in one section. The speed test, logs
/// and wake need what they always needed, and removal comes last.
#[test]
fn the_page_holds_every_row_once() {
    let h = powered();
    let r = all_rows(&h);
    for a in [
        Action::Connect,
        Action::ConnectWith,
        Action::Browse,
        Action::BindPreset,
        Action::SpeedTest,
        Action::Controller,
        Action::Clipboard,
        Action::KeepAddress,
        Action::Edit,
        Action::Host(0),
        Action::Host(1),
        Action::Host(2),
        Action::Pair,
        Action::Unpair,
        Action::SendLogs,
        Action::Forget,
    ] {
        assert_eq!(r.iter().filter(|b| **b == a).count(), 1, "{a:?}");
    }
    assert_eq!(r.last(), Some(&Action::Forget));
    assert_eq!(
        r,
        page_on(&h, &Device::test()),
        "in the order of the sections"
    );

    let offline = all_rows(&HostRow {
        online: false,
        can_wake: true,
        ..host()
    });
    assert!(offline.contains(&Action::Wake));
    assert!(!offline.contains(&Action::SpeedTest) && !offline.contains(&Action::SendLogs));
    assert!(!offline.contains(&Action::Controller));
}

/// The sections in their order, and the ones that a host has no row for. The first one has facts in
/// any case.
#[test]
fn a_page_has_the_sections_its_host_fills() {
    use Section::*;
    let all = [Overview, Stream, Connection, Power, Device];
    assert_eq!(sections(&powered()), all);
    assert_eq!(sections(&host()), [Overview, Stream, Connection, Device]);
    let asleep = HostRow {
        online: false,
        can_wake: true,
        ..host()
    };
    assert_eq!(sections(&asleep), all);
    let ended = HostRow {
        invite_ended: Some(true),
        ..host()
    };
    assert_eq!(sections(&ended), [Overview, Stream, Connection, Device]);
}

/// Left leads from the rows to the sections, a step along those shows the next one, and Right goes
/// back into the rows.
#[test]
fn the_sections_walk_by_dpad() {
    let mut s = bed(details(&powered()));
    let at = |s: &Testbed<Hosted<CardMenu>>| (s.screen.tab, s.screen.on_tabs);
    assert_eq!(s.focus(), Some(Action::Connect.id()));
    s.go(MenuDir::Left);
    assert_eq!(at(&s), (0, true));
    s.settle();
    s.go(MenuDir::Down);
    s.settle();
    assert_eq!(at(&s), (1, true));
    s.go(MenuDir::Right);
    s.settle();
    assert_eq!(at(&s), (1, false));
    assert_eq!(s.focus(), Some(Action::BindPreset.id()));
    // From the sections, OK leads into the rows too. The last section is the end of them.
    s.go(MenuDir::Left);
    for _ in 0..4 {
        s.go(MenuDir::Down);
        s.settle();
    }
    assert_eq!(at(&s), (4, true));
    s.pad(MenuEvent::Confirm);
    s.settle();
    assert_eq!((at(&s), s.focus()), ((4, false), Some(Action::Pair.id())));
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
        Some(Nav::Push(screen)) => match *screen {
            Screen::BindPreset(b) => assert_eq!(b.host_name(), "Desk"),
            _ => panic!("expected the bind-preset chooser"),
        },
        _ => panic!("it opens over the page"),
    }
}

#[test]
fn the_clipboard_toggle_flips_the_stored_state() {
    let mut s = details(&host());
    assert_eq!(value(&s, Action::Clipboard).as_deref(), Some("Off"));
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
    assert_eq!(value(&s, Action::Clipboard).as_deref(), Some("On"));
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
    assert_eq!(value(&s, Action::KeepAddress).as_deref(), Some("Off"));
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
    assert_eq!(value(&s, Action::KeepAddress).as_deref(), Some("On"));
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

/// The way off an armed row takes the arm along: to another row, or to the sections.
#[test]
fn leaving_the_remove_row_disarms_it() {
    let armed = |s: &Testbed<Hosted<CardMenu>>| s.screen.armed;
    for leave in [MenuEvent::Move(MenuDir::Up), MenuEvent::Move(MenuDir::Left)] {
        let mut s = bed(on_section(&host(), Section::Device));
        for _ in 0..3 {
            s.go(MenuDir::Down);
        }
        assert_eq!(s.focus(), Some(Action::Forget.id()));
        s.pad(MenuEvent::Confirm);
        assert_eq!(armed(&s), Some(Action::Forget));
        s.pad(leave);
        assert_eq!(armed(&s), None, "{leave:?}");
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
    let mut s = CardMenu::for_host(&host());
    let mut fx = Outbox::default();
    run_action(&mut s, Action::CopyLink, &mut fx);
    assert!(matches!(fx.nav, Some(Nav::Pop)));
    assert!(fx.toast.is_some());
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
        page_on(&host(), &on).contains(&Action::Clipboard)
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
    let offers = |a: Action, tv: bool| {
        let cells: Vec<&str> = Platform::ALL
            .into_iter()
            .map(|platform| {
                let device = Device {
                    tv,
                    platform,
                    ..Device::test()
                };
                if page_on(&host(), &device).contains(&a) {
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
        format!("network check: {}", check.join(" ")),
        format!("controller: {}", offers(Action::Controller, false)),
        format!("controller on a TV: {}", offers(Action::Controller, true)),
    ];
    let want = [
        "clipboard: yes yes yes yes yes yes yes yes yes",
        "clipboard on a TV: no yes no no no no no no no",
        "keep address: yes yes no no yes no no no no",
        "keep address on a TV: yes yes no no yes no no no no",
        "network check: check speed speed speed speed speed speed speed speed",
        "controller: yes yes no no yes no no no no",
        "controller on a TV: yes yes no no no no no no no",
    ];
    assert_eq!(got.join("\n"), want.join("\n"));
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
    let connection = on_section(&host(), Section::Connection);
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
    details(&host()).run(Action::LauncherFiles, &mut ctx, &mut fx);
    assert!(
        matches!(&fx.action, Some(OverlayAction::SaveLauncherFiles { url })
            if url.starts_with("punktfunk://connect/") && !url.contains("launch=")),
        "the folder takes the host's link: {:?}",
        fx.action
    );
    assert!(fx.toast.is_none() && fx.nav.is_none());
}

/// The rows of `rows` that carry the check.
fn picked(s: &CardMenu, rows: &[Action]) -> Vec<Action> {
    let all = rows.iter().copied();
    all.filter(|a| s.end(*a) == End::Check).collect()
}

/// An older host's rows come in its order; the pick carries the check; a taken or switched-off
/// head is greyed and says why.
#[test]
fn the_page_lists_the_hosts_screens_and_marks_the_pick() {
    let (s, rows) = screen_rows(&screened(false));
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
    assert_eq!(picked(&s, &rows), [Action::Screen(1)]);
    let enabled: Vec<bool> = rows.iter().map(|a| s.enabled(*a)).collect();
    assert_eq!(enabled, [true, true, false, false]);

    for (i, why) in [(2, "Streamed by Ben's Apple TV"), (3, "Off")] {
        let mut s = screen_rows(&screened(false)).0;
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Screen(i), &mut fx);
        assert!(fx.cmds.is_empty(), "no write the host would not open");
        assert_eq!(fx.toast.as_deref(), Some(why));
    }

    let mut follows = screened(false);
    follows.screens.as_mut().unwrap().yours = None;
    let (s, _) = screen_rows(&follows);
    let default = "no pick of its own: the host's default";
    assert_eq!(picked(&s, &rows), [Action::Screen(0)], "{default}");
}

/// A host with roles reads as one pick: the roles with their hints, then the monitors
/// under one heading. Its own-screen row is the roles'.
#[test]
fn a_role_host_lists_the_roles_then_the_monitors() {
    let (s, rows) = screen_rows(&roled(true));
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
    assert_eq!(picked(&s, &rows), [Action::Screen(2)]);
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

/// A pick is one write of this device's row, and the page stays. A role writes its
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
        let mut s = screen_rows(h).0;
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
        assert!(fx.nav.is_none());
    }
    for (h, checked) in [(&follows, 0), (&roled(true), 2)] {
        let mut s = screen_rows(h).0;
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Screen(checked), &mut fx);
        assert!(fx.cmds.is_empty() && fx.toast.is_none() && fx.nav.is_none());
    }
}

/// What stands under the first of the screens.
fn note(s: &CardMenu) -> Option<String> {
    with_ctx(|ctx| s.row(Action::Screen(0), ctx).note)
}

/// A locked host, or one that keeps the choice, shows the pick greyed and why under it, and writes
/// nothing.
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
        let (mut s, rows) = screen_rows(&h);
        assert_eq!(rows, vec![Action::Screen(0)]);
        assert_eq!(label(&s, Action::Screen(0)), pick);
        assert_eq!(s.end(Action::Screen(0)), End::Locked);
        assert_eq!(note(&s).as_deref(), Some(why));
        assert!(!s.enabled(Action::Screen(0)));
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Screen(0), &mut fx);
        assert!(fx.cmds.is_empty());
        assert_eq!(fx.toast.as_deref(), Some(why));
    }
}

/// Under a default preset that pins the screen, the page shows the preset's pick greyed with
/// whose it is, and the card's line names it. One the host can't give leaves the card's rows.
#[test]
fn a_preset_that_pins_the_screen_decides_the_rows() {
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
    let (mut s, rows) = screen_rows(&bound("main"));
    assert_eq!(rows, vec![Action::Screen(0)]);
    assert_eq!(label(&s, Action::Screen(0)), "Main screen");
    assert_eq!(s.end(Action::Screen(0)), End::Locked);
    assert_eq!(note(&s).as_deref(), Some("Set by the preset Couch"));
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

    let (_, taken) = screen_rows(&bound("monitor:DP-1"));
    assert_eq!(
        taken,
        screen_rows(&roled(true)).1,
        "a taken monitor is no wish now"
    );
}

/// No answer from the host, or no pairing to ask with, is no screen to pick.
#[test]
fn no_screens_no_screen_rows() {
    let unpaired = HostRow {
        paired: false,
        ..screened(false)
    };
    for h in [host(), unpaired] {
        assert_eq!(screen_rows(&h).1, []);
    }
}

/// A paired host's page offers Unpair beside Pair again; it arms, then sends one UnpairHost. A host
/// that is not paired is paired first, and has nothing to forget.
#[test]
fn unpair_arms_then_forgets_the_identity() {
    let device = rows(&on_section(&host(), Section::Device));
    assert_eq!(device[..2], [Action::Pair, Action::Unpair]);
    let unpaired = HostRow {
        paired: false,
        ..host()
    };
    assert_eq!(rows(&details(&unpaired)), vec![Action::Pair]);
    assert!(!all_rows(&unpaired).contains(&Action::Unpair));

    let mut s = details(&host());
    let mut fx = Outbox::default();
    run_action(&mut s, Action::Unpair, &mut fx);
    assert!(fx.cmds.is_empty(), "the first press only arms");
    assert_eq!(label(&s, Action::Unpair), "Unpair \u{2014} press again");
    run_action(&mut s, Action::Unpair, &mut fx);
    assert_eq!(fx.cmds, vec![ConsoleCmd::UnpairHost { key: "aa".into() }]);
}

/// The page by touch and by pad: the rows, the sections, a row that arms, at each scale.
#[test]
fn the_page_moves_by_the_rules() {
    let steps: [fn(&mut Testbed<Hosted<CardMenu>>); 8] = [
        |s| _ = s.go(MenuDir::Right),
        |s| _ = s.go(MenuDir::Left),
        |s| _ = s.go(MenuDir::Left),
        |s| _ = s.go(MenuDir::Down),
        |s| _ = s.go(MenuDir::Right),
        |s| _ = s.go(MenuDir::Down),
        |s| _ = s.go(MenuDir::Left),
        |s| _ = s.go(MenuDir::Down),
    ];
    Testbed::walk(|| bed(details(&powered())), 400, &steps);
}

/// The sizes a page has a layout for: wide, medium, narrow, and short.
pub(crate) const ROOMS: [(f32, f32); 4] = [
    (1280.0, 800.0),
    (900.0, 700.0),
    (390.0, 844.0),
    (844.0, 390.0),
];

/// `menu` in a room of its own.
fn bed_in(menu: CardMenu, (w, h): (f32, f32)) -> Testbed<Hosted<CardMenu>> {
    fake_home();
    let mut bed = Testbed::new(Hosted::of(menu), &[]);
    bed.rect = Rect::from_wh(w, h);
    bed.settle();
    bed
}

/// Takes focus to `stop`, which then has to stand whole on the page with the focus plate on it.
pub(crate) fn stands_plated<S: crate::view::Drawn>(bed: &mut Testbed<Hosted<S>>, stop: &str) {
    let to = crate::screens::Focus::On(stop.into());
    bed.with(|m, ctx, fx| {
        fx.focus = Some(to);
        m.follow(ctx, fx);
    });
    // Not until nothing moves: a page can have a spinner that never rests.
    bed.frames(60);
    assert_eq!(bed.focus().as_deref(), Some(stop));
    let on = bed.place(stop);
    let (plate, _) = bed
        .screen
        .tree()
        .plate_rect()
        .unwrap_or_else(|| panic!("no plate on {stop} in {:?}", bed.rect));
    let off = (plate.center_x() - on.center_x()).abs() + (plate.center_y() - on.center_y()).abs();
    assert!(off < 12.0, "{stop} in {:?}: {plate:?} {on:?}", bed.rect);
    let room = bed.rect.with_outset((1.0, 1.0));
    assert!(
        skia_safe::Contains::contains(&room, on),
        "{stop} at {on:?} is cut by {room:?}"
    );
}

/// A page that types leads out of everything on it, in every room and with either keyboard: each of
/// `stops` shows the plate, and Back leaves from it. OK on the field opens it, Back closes it to a stop
/// that shows the plate, and the next Back leaves.
pub(crate) fn typing_leads_out<S>(make: impl Fn() -> Testbed<Hosted<S>>, stops: &[&str])
where
    S: crate::view::Drawn,
{
    use crate::screens::ScreenView;
    for (room, system) in ROOMS.iter().flat_map(|r| [(*r, false), (*r, true)]) {
        let fresh = |stop: &str| {
            let mut bed = make();
            bed.rect = Rect::from_size(room);
            bed.device.system_keyboard = system;
            bed.settle();
            bed.fx = Outbox::default();
            stands_plated(&mut bed, stop);
            bed
        };
        let words = |bed: &mut Testbed<Hosted<S>>| -> Vec<String> {
            let hints = bed.with(|s, ctx, _| s.hints(ctx));
            hints.into_iter().map(|h| h.label).collect()
        };
        for stop in stops {
            let mut bed = fresh(stop);
            assert_eq!(words(&mut bed), ["Select", "Cancel"], "{stop}");
            bed.pad(MenuEvent::Back);
            assert!(matches!(bed.fx.nav, Some(Nav::Pop)), "{stop} in {room:?}");
        }
        let mut bed = fresh("field");
        bed.pad(MenuEvent::Confirm);
        bed.frames(60);
        assert!(bed.screen.edit_field().is_some());
        if let Some(key) = bed.focus().filter(|on| on.starts_with("key")) {
            stands_plated(&mut bed, &key);
            assert_eq!(words(&mut bed), ["Type", "Delete", "Done"]);
        } else {
            assert!(system, "the drawn keys have focus in {room:?}");
        }
        bed.pad(MenuEvent::Back);
        bed.frames(60);
        assert!(bed.screen.edit_field().is_none() && bed.fx.nav.is_none());
        let on = bed.focus().expect("it closes to a stop");
        stands_plated(&mut bed, &on);
        bed.pad(MenuEvent::Back);
        assert!(matches!(bed.fx.nav, Some(Nav::Pop)), "in {room:?}");
    }
}

/// Every stop of the page shows the plate on what has focus, names its OK in the legend, and lets a
/// controller out: the sections, each row of each section, and a row that is armed.
#[test]
fn every_stop_shows_the_plate_and_leads_out() {
    let h = HostRow {
        screens: roled(true).screens,
        ..powered()
    };
    for room in ROOMS {
        for tab in 0..sections(&h).len() {
            let mut s = bed_in(CardMenu { tab, ..details(&h) }, room);
            s.draw_over();
            s.settle();
            let rows = rows(&CardMenu { tab, ..details(&h) });
            let mut stops: Vec<String> = rows.iter().map(|a| a.id()).collect();
            stops.push(view::SECTIONS.into());
            for stop in stops {
                stands_plated(&mut s, &stop);
                assert_eq!(s.hints(), [HintKey::Confirm, HintKey::Back]);
                s.fx = Outbox::default();
                s.pad(MenuEvent::Back);
                assert!(matches!(s.fx.nav, Some(Nav::Pop)), "{stop} in {room:?}");
            }
        }
    }
}

/// Thirty screens of a host and thirty things that it offers to do: the first, a middle one and the last
/// stand whole on the page as they take focus, in every room.
#[test]
fn a_long_section_shows_what_has_focus() {
    let mut h = powered();
    let action = h.actions[0].clone();
    h.actions = (0..30)
        .map(|i| crate::model::HostAction {
            id: format!("power.{i}"),
            ..action.clone()
        })
        .collect();
    h.screens = roled(true).screens;
    let all = h.screens.as_mut().unwrap();
    let one = all.targets[0].clone();
    all.targets = (0..30)
        .map(|i| Target {
            id: format!("DP-{i}"),
            ..one.clone()
        })
        .collect();
    for room in ROOMS {
        for section in [Section::Stream, Section::Power] {
            let menu = || on_section(&h, section);
            let rows = rows(&menu());
            assert!(rows.len() >= 30);
            let mut s = bed_in(menu(), room);
            for i in [0, rows.len() / 2, rows.len() - 1] {
                stands_plated(&mut s, &rows[i].id());
            }
        }
    }
}

/// The legend's OK is what the thing in focus does.
#[test]
fn the_legend_names_what_ok_does() {
    let ok = |menu: CardMenu, stop: Option<Action>| {
        let mut s = bed(menu);
        if let Some(stop) = stop {
            stands_plated(&mut s, &stop.id());
        }
        s.with(|m, ctx, _| m.hints(ctx)[0].label.clone())
    };
    let runs = HostRow {
        resume: Some(pf_client_core::library::ResumeGame {
            id: "g1".into(),
            title: "Harbor Lights".into(),
        }),
        ..host()
    };
    assert_eq!(ok(details(&runs), None), "Resume");
    assert_eq!(ok(details(&host()), None), "Stream");
    let connection = || on_section(&host(), Section::Connection);
    assert_eq!(ok(connection(), Some(Action::KeepAddress)), "Change");
    assert_eq!(ok(connection(), Some(Action::SpeedTest)), "Open");
    let mut s = bed(details(&host()));
    stands_plated(&mut s, view::SECTIONS);
    let label = s.with(|m, ctx, _| m.hints(ctx)[0].label.clone());
    assert_eq!(label, "Select");
}

/// The page shows its host as the console lists it now, and a row armed by its place among the
/// host's actions is not armed once those are others. It closes when its host is gone.
#[test]
fn the_page_follows_its_host() {
    fake_home();
    let mut s = Testbed::new(
        Hosted::of(on_section(&powered(), Section::Power)),
        &[powered()],
    );
    s.settle();
    s.go(MenuDir::Down);
    s.pad(MenuEvent::Confirm);
    assert_eq!(s.screen.armed, Some(Action::Host(1)));
    s.hosts[0].actions.remove(0);
    s.frames(1);
    assert_eq!(s.screen.armed, None);
    assert_eq!(s.screen.host.actions.len(), 2);
    s.hosts[0].clipboard_sync = true;
    s.frames(1);
    assert_eq!(value(&s.screen, Action::Clipboard).as_deref(), Some("On"));
    assert!(s.fx.nav.is_none());
    s.hosts.clear();
    s.frames(1);
    assert!(matches!(s.fx.nav, Some(Nav::Pop)));
    // One that the console never listed stays: it has nothing to follow.
    let mut s = bed(details(&host()));
    s.frames(2);
    assert!(s.fx.nav.is_none());
}

/// The title line has the host's state with its dot, its system and its address.
#[test]
fn the_title_line_says_how_the_host_is() {
    let h = HostRow {
        os: "linux/fedora/bazzite".into(),
        ..host()
    };
    let head = details(&h).head();
    assert_eq!(head.state, ["Online", "Bazzite", "10.0.0.5"]);
    assert_eq!(head.online, Some(true));
    let asleep = HostRow {
        online: false,
        os: "something/else".into(),
        ..host()
    };
    let head = details(&asleep).head();
    assert_eq!(head.state, ["Offline", "10.0.0.5"]);
    assert_eq!(head.online, Some(false));
}

/// Each row of the page says what it does, and a row that is off says why.
#[test]
fn every_row_explains_itself() {
    let mut h = HostRow {
        screens: roled(true).screens,
        can_wake: true,
        ..powered()
    };
    h.actions[0].available = false;
    h.actions[0].unavailable_reason = "this machine does not support sleep".into();
    for on in [true, false] {
        let h = HostRow {
            online: on,
            ..h.clone()
        };
        let s = details(&h);
        for a in page_on(&h, &Device::test()) {
            if s.section(a) == Section::Overview {
                continue;
            }
            let said = with_ctx(|ctx| s.explains(a, ctx));
            assert!(!said.words.is_empty() && !said.title.is_empty(), "{a:?}");
            assert!(!said.title.ends_with('\u{2026}'), "{}", said.title);
        }
    }
    let why = with_ctx(|ctx| details(&h).explains(Action::Host(0), ctx).words);
    assert_eq!(why, "this machine does not support sleep");
}

/// The page of a host that nobody has asked yet makes no claim: no word on how the host is, no Wake and a
/// mark without a light. After a real no it has all three.
#[test]
fn a_host_that_nobody_has_asked_has_no_state_on_its_page() {
    let mut h = HostRow {
        online: false,
        unasked: true,
        can_wake: true,
        ..host()
    };
    let says = |h: &HostRow| {
        let head = details(h).head();
        let Some(Mark::Host { on, .. }) = head.mark else {
            panic!("the line starts with the host's mark");
        };
        let words = head.state.len();
        (on, head.online, words, all_rows(h).contains(&Action::Wake))
    };
    assert_eq!(says(&h), (None, None, 1, false), "its address alone");
    h.unasked = false;
    assert_eq!(says(&h), (Some(false), Some(false), 2, true));
}

/// A host with an invite is never asked, so its page does not wait for an answer: the mark is a whole
/// one, and no dot says whether the host is up.
#[test]
fn an_invited_host_does_not_wait_to_be_asked() {
    for ended in [false, true] {
        let head = details(&HostRow {
            online: false,
            invite_ended: Some(ended),
            ..host()
        })
        .head();
        let Some(Mark::Host { on, .. }) = head.mark else {
            panic!("the line starts with the host's mark");
        };
        assert_eq!((on, head.online), (Some(true), None), "ended: {ended}");
    }
}

/// When this device last connected counts from the time of the frame.
#[test]
fn the_last_connect_counts_from_the_frame() {
    let menu = details(&HostRow {
        last_used: Some(*crate::screens::NOW_MS / 1000 - 7200),
        ..host()
    });
    let ago = |later: u64| {
        with_ctx(|ctx| {
            ctx.now_ms += later;
            let facts = menu.facts(&[], ctx);
            let mut facts = facts.into_iter().flat_map(|(_, facts)| facts);
            let last = pf_l10n::client::player_host_sort_last_connected();
            facts.find(|(name, _)| name == last).expect("a fact").1
        })
    };
    assert_eq!([ago(0), ago(3_600_000)], ["2 h ago", "3 h ago"]);
}
