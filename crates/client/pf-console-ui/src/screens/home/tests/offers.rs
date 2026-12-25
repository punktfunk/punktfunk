//! What each host card offers: Home's buttons under it, its hold menu's rows, what OK does
//! on it and the word the legend gives OK. Where Home and the hold differ, the row's note
//! says so and whether the difference is kept, wanted or an accident.

use crate::glyphs::HintKey;
use crate::model::PresetChip;
use crate::screens::card_menu::Action;
use crate::screens::home::*;
use crate::screens::{Nav, ScreenView};
use pf_client_core::menu_nav::{MenuDir, MenuEvent};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Flag {
    Paired,
    Saved,
    Online,
    Wakes,
    Local,
    Pinned,
    AutoWakeOff,
    Remembered,
    /// This device left a game running there.
    Running,
    Invited,
    InviteEnded,
}

/// What OK on a tile did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Does {
    Add,
    Rescan,
    Pair,
    Games,
    Details,
    WakeConnect,
    Connect,
}

struct Row {
    card: &'static [Flag],
    home: &'static [Verb],
    hold: &'static [Action],
    ok: Does,
    word: fn() -> &'static str,
    note: &'static str,
}

fn card(flags: &[Flag]) -> HostRow {
    use Flag::*;
    let on = |f| flags.contains(&f);
    HostRow {
        key: if on(Pinned) { "aa\0p1" } else { "aa" }.into(),
        paired: on(Paired),
        saved: on(Saved),
        online: on(Online),
        can_wake: on(Wakes),
        local: on(Local),
        invite_ended: (on(Invited) || on(InviteEnded)).then_some(on(InviteEnded)),
        auto_wake_off: on(AutoWakeOff),
        pin: on(Pinned).then(|| PresetChip {
            id: "p1".into(),
            name: "4K".into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        }),
        profile: on(Remembered).then(|| pf_client_core::profiles::ProfilePick {
            id: "kid".into(),
            display_name: "Kid".into(),
            remember: true,
            ..Default::default()
        }),
        running: if on(Running) { "Hades" } else { "" }.into(),
        resume: on(Running).then(|| pf_client_core::library::ResumeGame {
            id: "steam:1145360".into(),
            title: "Hades".into(),
        }),
        ..HostRow::fixture("aa", "Desk")
    }
}

/// OK on tile `cursor` of `hosts`: what it did, and the word the legend gave it.
fn ok(hosts: &[HostRow], cursor: i32) -> (Does, String) {
    let mut settings = pf_client_core::trust::Settings::default();
    let library = crate::library::LibraryShared::default();
    let mut ctx = Ctx {
        hosts,
        ..Ctx::test(&mut settings, &library)
    };
    let mut s = HomeScreen::new();
    let key = state::keys(&ctx).nth(cursor as usize).unwrap();
    s.focus_tile(&key, &mut ctx);
    let word = (s.hints(&ctx).into_iter())
        .find(|h| h.key == HintKey::Confirm)
        .map(|h| h.label)
        .unwrap_or_default();
    let mut fx = Outbox::default();
    s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
    let pushed = |f: fn(&Screen) -> bool| matches!(&fx.nav, Some(Nav::Push(sc)) if f(sc));
    let does = if pushed(|sc| matches!(sc, Screen::AddHost(_))) {
        Does::Add
    } else if pushed(|sc| matches!(sc, Screen::Pair(_))) {
        Does::Pair
    } else if pushed(|sc| matches!(sc, Screen::CardMenu(_))) {
        Does::Details
    } else if fx.tab == Some(crate::shell::Tab::Games) {
        Does::Games
    } else if fx.cmds == [ConsoleCmd::Probe] {
        Does::Rescan
    } else if matches!(
        fx.cmds.as_slice(),
        [ConsoleCmd::Wake {
            then_connect: true,
            ..
        }]
    ) {
        Does::WakeConnect
    } else if fx.connect.as_ref().is_some_and(|c| c.launch.is_none()) {
        Does::Connect
    } else {
        panic!("OK on tile {cursor} did nothing a row names")
    };
    (does, word)
}

/// Home's buttons, the hold's rows, and OK, for each kind of host card.
#[test]
fn each_card_offers_what_its_row_says() {
    use crate::screens::card_menu::Action as A;
    use Flag::*;
    use Verb as V;
    let connect = pf_l10n::common::common_connect as fn() -> &'static str;
    let pair = pf_l10n::console::console_card_pair as fn() -> &'static str;
    let wake = pf_l10n::console::console_hint_wake_connect as fn() -> &'static str;
    let games = pf_l10n::console::console_verb_games as fn() -> &'static str;
    let details = pf_l10n::console::console_verb_details as fn() -> &'static str;
    let invited = "kept: a host joined through an invite is asked for nothing but the join.";
    let copy = "wanted: Copy link is the hold's alone; the hold's Browse games is Home's Games.";
    let asleep = "kept: a card whose host does not answer offers Wake and Details under it.";
    let pinned = "kept: a pinned card offers its host's buttons; its hold, the pin's three rows.";
    let table = [
        Row {
            card: &[Paired, Saved, Online],
            home: &[V::Games, V::ConnectWith, V::Details],
            hold: &[A::ConnectWith, A::Browse, A::CopyLink, A::Details],
            ok: Does::Connect,
            word: connect,
            note: copy,
        },
        Row {
            card: &[Paired, Saved, Online, Running],
            home: &[V::Games, V::ConnectWith, V::Details],
            hold: &[
                A::Resume,
                A::ConnectWith,
                A::Browse,
                A::CopyLink,
                A::Details,
            ],
            ok: Does::Connect,
            word: connect,
            note: "wanted: Resume is the hold's alone, as Copy link is.",
        },
        Row {
            card: &[Paired, Saved, Online, Remembered],
            home: &[V::Games, V::ConnectWith, V::Profile, V::Details],
            hold: &[
                A::ConnectWith,
                A::Browse,
                A::SwitchProfile,
                A::CopyLink,
                A::Details,
            ],
            ok: Does::Connect,
            word: connect,
            note: copy,
        },
        Row {
            card: &[Paired, Saved, Wakes],
            home: &[V::Wake, V::Details],
            hold: &[A::ConnectWith, A::Browse, A::Wake, A::CopyLink, A::Details],
            ok: Does::WakeConnect,
            word: wake,
            note: asleep,
        },
        Row {
            card: &[Paired, Saved, Wakes, AutoWakeOff],
            home: &[V::Wake, V::Details],
            hold: &[A::ConnectWith, A::Browse, A::Wake, A::CopyLink, A::Details],
            ok: Does::Connect,
            word: connect,
            note: asleep,
        },
        Row {
            card: &[Paired, Saved],
            home: &[V::Details],
            hold: &[A::ConnectWith, A::Browse, A::CopyLink, A::Details],
            ok: Does::Connect,
            word: connect,
            note: asleep,
        },
        Row {
            card: &[Saved, Online],
            home: &[V::Pair, V::Details],
            hold: &[A::Pair, A::Details],
            ok: Does::Pair,
            word: pair,
            note: "",
        },
        Row {
            card: &[Saved, Wakes],
            home: &[V::Pair, V::Details],
            hold: &[A::Pair, A::Wake, A::Details],
            ok: Does::Pair,
            word: pair,
            note: "kept: a card that is not paired offers no Wake under it; the hold does.",
        },
        Row {
            card: &[Online],
            home: &[V::Pair, V::AddHost],
            hold: &[A::Pair, A::AddHost],
            ok: Does::Pair,
            word: pair,
            note: "",
        },
        Row {
            card: &[Paired, Saved, Online, Local],
            home: &[V::Games, V::Details],
            hold: &[A::Browse, A::CopyLink, A::Details],
            ok: Does::Games,
            word: games,
            note: copy,
        },
        Row {
            card: &[Paired, Saved, Local],
            home: &[V::Details],
            hold: &[A::Browse, A::CopyLink, A::Details],
            ok: Does::Games,
            word: games,
            note: asleep,
        },
        Row {
            card: &[Paired, Saved, Online, Pinned],
            home: &[V::Games, V::ConnectWith, V::Details],
            hold: &[A::Browse, A::CopyLink, A::Unpin],
            ok: Does::Connect,
            word: connect,
            note: pinned,
        },
        Row {
            card: &[Paired, Saved, Wakes, Pinned],
            home: &[V::Wake, V::Details],
            hold: &[A::Browse, A::CopyLink, A::Unpin],
            ok: Does::WakeConnect,
            word: wake,
            note: pinned,
        },
        Row {
            card: &[Saved, Online, Pinned],
            home: &[V::Pair, V::Details],
            hold: &[A::Browse, A::CopyLink, A::Unpin],
            ok: Does::Pair,
            word: pair,
            note: pinned,
        },
        Row {
            card: &[Paired, Saved, Remembered, Running, Invited],
            home: &[V::Details],
            hold: &[A::ConnectWith, A::Details],
            ok: Does::Connect,
            word: connect,
            note: invited,
        },
        Row {
            card: &[Paired, Saved, InviteEnded],
            home: &[V::Details],
            hold: &[A::Details],
            ok: Does::Details,
            word: details,
            note: "kept: an ended invite connects nothing.",
        },
        Row {
            card: &[Paired, Saved, Pinned, Invited],
            home: &[V::Details],
            hold: &[A::Unpin],
            ok: Does::Connect,
            word: connect,
            note: invited,
        },
    ];
    let mut settings = pf_client_core::trust::Settings::default();
    let library = crate::library::LibraryShared::default();
    let ctx = Ctx::test(&mut settings, &library);
    for row in table {
        let h = card(row.card);
        let what = format!("{:?} ({})", row.card, row.note);
        let home = verbs(&Slot::Host(&h), &ctx);
        assert_eq!(home, row.home, "Home's buttons on {what}");
        let hold = CardMenu::for_host(&h).actions(ctx.store, ctx.profiles, ctx.device);
        assert_eq!(hold, row.hold, "the hold's rows on {what}");
        let (does, word) = ok(std::slice::from_ref(&h), 0);
        assert_eq!(
            (does, word.as_str()),
            (row.ok, (row.word)()),
            "OK on {what}"
        );
    }
    // The two action tiles after the cards: OK is all they do.
    let hosts = [card(&[Paired, Saved, Online])];
    for (i, does, word) in [
        (1, Does::Add, pf_l10n::client::hosts_add()),
        (2, Does::Rescan, pf_l10n::client::hosts_rescan()),
    ] {
        assert!(verbs(&slot_at(i, &hosts), &ctx).is_empty());
        assert_eq!(ok(&hosts, i as i32), (does, word.to_string()));
    }
}

/// Where a button and its hold row act apart, kept: Home's Wake says it is waking and its
/// Games opens the Games tab; the hold's Wake closes the menu unsaid and its Browse games
/// drops to the games under the row.
#[test]
fn a_button_acts_apart_from_its_hold_row_where_kept() {
    let mut settings = pf_client_core::trust::Settings::default();
    let library = crate::library::LibraryShared::default();
    let mut ctx = Ctx::test(&mut settings, &library);
    let asleep = card(&[Flag::Paired, Flag::Saved, Flag::Wakes]);
    let mut fx = Outbox::default();
    run_verb(Verb::Wake, &asleep, &mut ctx, &mut fx);
    assert!(fx.toast.is_some() && fx.nav.is_none());
    let mut fx = Outbox::default();
    run_verb(Verb::Games, &asleep, &mut ctx, &mut fx);
    assert_eq!(fx.tab, Some(crate::shell::Tab::Games));
    assert!(!fx.browse);

    let mut hold = |at: usize| {
        let mut menu = crate::view::Hosted::of(CardMenu::for_host(&asleep));
        let mut fx = Outbox::default();
        for _ in 0..at {
            menu.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        }
        menu.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        fx
    };
    // ConnectWith, Browse, Wake, CopyLink, Details.
    let fx = hold(2);
    assert!(matches!(fx.cmds.as_slice(), [ConsoleCmd::Wake { .. }]));
    assert!(fx.toast.is_none() && matches!(fx.nav, Some(Nav::Pop)));
    let fx = hold(1);
    assert!(fx.browse && fx.tab.is_none() && matches!(fx.nav, Some(Nav::Pop)));
}

/// A found card's Add host saves the host as its hold row does, and Home stays.
#[test]
fn a_found_cards_add_host_saves_it() {
    let mut settings = pf_client_core::trust::Settings::default();
    let library = crate::library::LibraryShared::default();
    let mut ctx = Ctx::test(&mut settings, &library);
    let mut fx = Outbox::default();
    run_verb(Verb::AddHost, &card(&[Flag::Online]), &mut ctx, &mut fx);
    assert!(matches!(fx.cmds.as_slice(), [ConsoleCmd::SaveHost { .. }]));
    assert!(fx.toast.is_some() && fx.nav.is_none());
}

/// Back closes the card menu from anywhere in it, a details tab or its strip included: it
/// is a pushed screen with a place to return to. Wanted.
#[test]
fn back_closes_the_card_menu() {
    crate::screens::settings::tests::fake_home();
    let mut settings = pf_client_core::trust::Settings::default();
    let library = crate::library::LibraryShared::default();
    let mut ctx = Ctx::test(&mut settings, &library);
    let h = card(&[Flag::Paired, Flag::Saved, Flag::Online]);
    for (menu, steps) in [
        (CardMenu::for_host(&h), vec![MenuEvent::Move(MenuDir::Down)]),
        (CardMenu::host_details(&h), vec![MenuEvent::JumpForward]),
        (
            CardMenu::host_details(&h),
            vec![MenuEvent::Move(MenuDir::Up)],
        ),
    ] {
        let mut menu = crate::view::Hosted::of(menu);
        let mut fx = Outbox::default();
        for ev in steps {
            menu.menu(ev, &mut ctx, &mut fx);
        }
        let mut fx = Outbox::default();
        menu.menu(MenuEvent::Back, &mut ctx, &mut fx);
        assert!(matches!(fx.nav, Some(Nav::Pop)));
    }
}
