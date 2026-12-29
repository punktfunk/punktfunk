//! What the menu of a host offers, for each state that a host can be in.

use crate::model::{ConsoleCmd, HostRow, PresetChip};
use crate::screens::card_menu::{Action, CardMenu};
use crate::screens::{Ctx, Nav, Outbox, ScreenView};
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

/// The rows of a host's menu. A host joined through an invite is asked for nothing but the join, and
/// the card of a pinned preset has the three rows of the pin.
#[test]
fn a_hosts_menu_offers_what_its_row_says() {
    use crate::screens::card_menu::Action as A;
    use Flag::*;
    let table: [(&[Flag], &[Action]); 17] = [
        (
            &[Paired, Saved, Online],
            &[A::ConnectWith, A::Browse, A::CopyLink, A::Details],
        ),
        (
            &[Paired, Saved, Online, Running],
            &[
                A::Resume,
                A::ConnectWith,
                A::Browse,
                A::CopyLink,
                A::Details,
            ],
        ),
        (
            &[Paired, Saved, Online, Remembered],
            &[
                A::ConnectWith,
                A::Browse,
                A::SwitchProfile,
                A::CopyLink,
                A::Details,
            ],
        ),
        (
            &[Paired, Saved, Wakes],
            &[A::ConnectWith, A::Browse, A::Wake, A::CopyLink, A::Details],
        ),
        (
            &[Paired, Saved, Wakes, AutoWakeOff],
            &[A::ConnectWith, A::Browse, A::Wake, A::CopyLink, A::Details],
        ),
        (
            &[Paired, Saved],
            &[A::ConnectWith, A::Browse, A::CopyLink, A::Details],
        ),
        (&[Saved, Online], &[A::Pair, A::Details]),
        (&[Saved, Wakes], &[A::Pair, A::Wake, A::Details]),
        (&[Online], &[A::Pair, A::AddHost]),
        (
            &[Paired, Saved, Online, Local],
            &[A::Browse, A::CopyLink, A::Details],
        ),
        (
            &[Paired, Saved, Local],
            &[A::Browse, A::CopyLink, A::Details],
        ),
        (
            &[Paired, Saved, Online, Pinned],
            &[A::Browse, A::CopyLink, A::Unpin],
        ),
        (
            &[Paired, Saved, Wakes, Pinned],
            &[A::Browse, A::CopyLink, A::Unpin],
        ),
        (
            &[Saved, Online, Pinned],
            &[A::Browse, A::CopyLink, A::Unpin],
        ),
        (
            &[Paired, Saved, Remembered, Running, Invited],
            &[A::ConnectWith, A::Details],
        ),
        (&[Paired, Saved, InviteEnded], &[A::Details]),
        (&[Paired, Saved, Pinned, Invited], &[A::Unpin]),
    ];
    let mut settings = pf_client_core::trust::Settings::default();
    let library = crate::library::LibraryShared::default();
    let ctx = Ctx::test(&mut settings, &library);
    for (flags, rows) in table {
        let menu = CardMenu::for_host(&card(flags));
        let menu = menu.actions(ctx.store, ctx.profiles, ctx.device);
        assert_eq!(menu, rows, "{flags:?}");
    }
}

/// The menu's Wake closes it unsaid, and its Browse games leaves the way to the games to the shell.
#[test]
fn a_hosts_menu_wakes_and_browses() {
    let mut settings = pf_client_core::trust::Settings::default();
    let library = crate::library::LibraryShared::default();
    let mut ctx = Ctx::test(&mut settings, &library);
    let asleep = card(&[Flag::Paired, Flag::Saved, Flag::Wakes]);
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
