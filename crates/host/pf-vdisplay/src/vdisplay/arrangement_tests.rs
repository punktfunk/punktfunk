use super::*;

const DEV: &str = "aa";

fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn ask(index: u8, x: i32, y: i32, w: u32, h: u32) -> ScreenAsk {
    ScreenAsk {
        index,
        x,
        y,
        w,
        h,
        ..Default::default()
    }
}

/// A Mac's screens as its records give them: a 2560×1440 monitor, a 4K that looks like
/// 2560×1440 right of it, a MacBook Pro right of that.
fn mixed_row() -> Vec<ScreenAsk> {
    vec![
        ask(0, 0, 0, 2560, 1440),
        ask(1, 2560, 0, 3840, 2160),
        ask(2, 5120, 0, 3024, 1964),
    ]
}

/// A screen still to build at its own mode, as on a desktop where a position is a pixel.
fn at_mode(a: &ScreenAsk) -> (i32, i32) {
    let side = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    (side(a.w), side(a.h))
}

fn screen(index: u8, live: Rect) -> Member<'static> {
    Member {
        live: Some(live),
        screen: Some((DEV, index)),
        ..Default::default()
    }
}

fn run(
    members: &[Member],
    asks: &[ScreenAsk],
    changed: bool,
    lit: &[Rect],
    restores: bool,
) -> Vec<Option<(i32, i32)>> {
    run_on(members, asks, (changed, true), lit, restores)
}

/// [`run`], with whether the host arranged this device on this set of outputs before.
fn run_on(
    members: &[Member],
    asks: &[ScreenAsk],
    (changed, restored): (bool, bool),
    lit: &[Rect],
    restores: bool,
) -> Vec<Option<(i32, i32)>> {
    let clients = [Client {
        device: DEV,
        asks,
        changed,
        restored,
    }];
    let desktop = Desktop {
        members,
        clients: &clients,
        lit,
        restores,
        origin_is_primary: false,
        unbuilt: &at_mode,
    };
    let got = plan(&desktop);
    // The recheck runs the plan again on its result, and moves nothing.
    let after: Vec<Member> = (members.iter().zip(&got))
        .map(|(m, p)| Member {
            live: m.live.map(|l| {
                p.map_or(l, |p| Rect {
                    x: p.x,
                    y: p.y,
                    ..l
                })
            }),
            new: false,
            was: None,
            ..*m
        })
        .collect();
    let clients = [Client {
        changed: false,
        restored: true,
        ..clients[0]
    }];
    let again = Desktop {
        members: &after,
        clients: &clients,
        ..desktop
    };
    assert!(
        plan(&again).iter().all(Option::is_none),
        "not settled: {got:?}"
    );
    got.into_iter().map(|p| p.map(|p| (p.x, p.y))).collect()
}

/// With no record, the client's arrangement applies: the MacBook KWin stacked on the 4K leaves
/// it.
#[test]
fn a_stacked_screen_takes_the_clients_place() {
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        screen(1, r(2560, 0, 3840, 2160)),
        Member {
            new: true,
            ..screen(2, r(2560, 0, 3024, 1964))
        },
    ];
    assert_eq!(
        run(&members, &mixed_row(), true, &[], true),
        [None, None, Some((6400, 0))]
    );
}

/// An arrangement made by hand in KDE, which KWin brought back for this set of outputs, stays
/// while the client's arrangement is the one it was made from.
#[test]
fn a_place_made_by_hand_stays() {
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        screen(1, r(2560, 0, 2560, 1440)),
        Member {
            new: true,
            ..screen(2, r(5120, 200, 2016, 1309))
        },
    ];
    assert_eq!(
        run(&members, &mixed_row(), false, &[], true),
        [None, None, None]
    );
}

/// The same record, but KWin stacked two screens: an invalid place is repaired.
#[test]
fn a_stacked_place_is_repaired_whatever_the_record() {
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        screen(1, r(2560, 0, 2560, 1440)),
        screen(2, r(2560, 0, 2016, 1309)),
    ];
    for changed in [false, true] {
        assert_eq!(
            run(&members, &mixed_row(), changed, &[], true),
            [None, None, Some((5120, 0))],
            "{changed}"
        );
    }
}

/// A compositor that brings no place back: a new screen takes the client's place, valid or not.
#[test]
fn a_new_screen_elsewhere_takes_the_clients_place() {
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        screen(1, r(2560, 0, 2560, 1440)),
        Member {
            new: true,
            ..screen(2, r(0, 1440, 2016, 1309))
        },
    ];
    assert_eq!(
        run(&members, &mixed_row(), false, &[], false),
        [None, None, Some((5120, 0))]
    );
}

/// A console pin outranks the client's arrangement; the next screen sits against the pinned one.
#[test]
fn a_pin_outranks_the_clients_arrangement() {
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        Member {
            pin: Some(Placement { x: 0, y: 1440 }),
            ..screen(1, r(2560, 0, 2560, 1440))
        },
        Member {
            new: true,
            ..screen(2, r(5120, 0, 2016, 1309))
        },
    ];
    assert_eq!(
        run(&members, &mixed_row(), true, &[], true),
        [None, Some((0, 1440)), Some((2560, 1440))]
    );
}

/// A mode change makes screen 0 anew while the old further screens are kept: the one it
/// lands on moves past the row, the other stays.
#[test]
fn a_kept_screen_its_session_does_not_use_yields() {
    let members = [
        Member {
            new: true,
            ..screen(0, r(0, 0, 3840, 2160))
        },
        Member {
            unused: true,
            ..screen(1, r(2560, 0, 2560, 1440))
        },
        Member {
            unused: true,
            ..screen(2, r(5120, 0, 2016, 1309))
        },
    ];
    assert_eq!(
        run(&members, &mixed_row(), false, &[], true),
        [None, Some((7136, 0)), None]
    );
}

/// Screen 1 reaches screen 0 only through screen 2, whose session is still to reconnect. Screen
/// 2 is on the desktop, so the arrangement made by hand holds.
#[test]
fn a_kept_screen_its_session_does_not_use_still_joins_the_desktop() {
    let members = [
        screen(0, r(5973, 0, 2560, 1440)),
        screen(1, r(2560, 0, 1707, 960)),
        Member {
            unused: true,
            ..screen(2, r(4267, 0, 1706, 960))
        },
    ];
    let row = [
        ask(0, 0, 0, 2560, 1440),
        ask(1, 2560, 0, 2560, 1440),
        ask(2, 5120, 0, 2560, 1440),
    ];
    assert_eq!(run(&members, &row, false, &[], false), [None, None, None]);
}

/// Alone on the desktop, screen 0 leaves room for a screen left of it before that one is
/// built; the left screen then lands at the origin, or right of it, never left.
#[test]
fn a_screen_left_of_screen_0_never_reaches_past_the_origin() {
    let asks = [ask(0, 0, 0, 2560, 1440), ask(1, -2560, 0, 2560, 1440)];
    let first = [Member {
        new: true,
        ..screen(0, r(0, 0, 2560, 1440))
    }];
    assert_eq!(run(&first, &asks, true, &[], false), [Some((2560, 0))]);
    // KWin keeps a new screen 0 where it comes up; the room is made all the same.
    assert_eq!(run(&first, &asks, true, &[], true), [Some((2560, 0))]);
    // A reconnect finds screen 0 alone in its session: its kept screen 1 keeps its room.
    let kept = [
        screen(0, r(2560, 0, 2560, 1440)),
        Member {
            unused: true,
            ..screen(1, r(0, 0, 2560, 1440))
        },
    ];
    assert_eq!(run(&kept, &asks, false, &[], true), [None, None]);
    for (w, x) in [(2560, 0), (1706, 854)] {
        let both = [
            screen(0, r(2560, 0, 2560, 1440)),
            Member {
                new: true,
                ..screen(1, r(5120, 0, w, 960))
            },
        ];
        assert_eq!(
            run(&both, &asks, false, &[], false),
            [None, Some((x, 0))],
            "{w}"
        );
    }
}

/// A 4K screen left of screen 0 whose panel fits 150 % takes 2560 units once built, so screen
/// 0 leaves that much room for it, not the 3840 of its mode.
#[test]
fn an_unbuilt_screen_left_of_screen_0_reserves_its_fitted_size() {
    let asks = [
        ask(0, 0, 0, 2560, 1440),
        ScreenAsk {
            panel_mm: Some((597, 336)),
            ..ask(1, -3840, 0, 3840, 2160)
        },
    ];
    let first = [Member {
        new: true,
        ..screen(0, r(0, 0, 2560, 1440))
    }];
    let clients = [Client {
        device: DEV,
        asks: &asks,
        changed: true,
        restored: true,
    }];
    let place = |unbuilt: &dyn Fn(&ScreenAsk) -> (i32, i32)| {
        let desktop = Desktop {
            members: &first,
            clients: &clients,
            lit: &[],
            restores: false,
            origin_is_primary: false,
            unbuilt,
        };
        plan(&desktop)[0].map(|p| (p.x, p.y))
    };
    let fitted: fn(&ScreenAsk) -> (i32, i32) = |a| {
        let kwin = crate::DisplayKind::Own(crate::Compositor::Kwin);
        let s = crate::Screen::predict(kwin, (a.w, a.h), a.panel_mm);
        let side = |px: u32| crate::layout::desktop_extent(px.into(), s);
        (side(a.w), side(a.h))
    };
    assert_eq!(place(&at_mode), Some((3840, 0)));
    assert_eq!(place(&fitted), Some((2560, 0)));
}

/// A lone display sits at the origin: Plasma before KWin 6.7 places popups off any other.
#[test]
fn a_lone_display_sits_at_the_origin() {
    let lone = [Member {
        live: Some(r(1920, 0, 1920, 1080)),
        ..Default::default()
    }];
    assert_eq!(run(&lone, &mixed_row(), false, &[], true), [Some((0, 0))]);
    let beside = [Member {
        live: Some(r(1920, 0, 1920, 1080)),
        ..Default::default()
    }];
    let lit = [r(0, 0, 1920, 1080)];
    assert_eq!(
        run(&beside, &mixed_row(), false, &lit, true),
        [None],
        "beside a lit monitor"
    );
}

/// Another device's display stays when this client's arrangement changes; the client's screen
/// slides along screen 0 clear of it.
#[test]
fn another_devices_display_stays_put() {
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        Member {
            live: Some(r(2560, 0, 1920, 1080)),
            screen: Some(("bb", 0)),
            ..Default::default()
        },
        Member {
            new: true,
            ..screen(1, r(4480, 0, 2560, 1440))
        },
    ];
    let asks = &mixed_row()[..2];
    assert_eq!(
        run(&members, asks, true, &[], true),
        [None, None, Some((2560, 1080))]
    );
}

/// KWin stacked a new further screen on screen 0: the new one moves, screen 0 and the other
/// device's display stay.
#[test]
fn of_two_stacked_the_new_one_moves() {
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        Member {
            new: true,
            ..screen(1, r(0, 0, 2560, 1440))
        },
        Member {
            live: Some(r(2560, 0, 1920, 1080)),
            screen: Some(("bb", 0)),
            ..Default::default()
        },
    ];
    let asks = &mixed_row()[..2];
    assert_eq!(
        run(&members, asks, false, &[], true),
        [None, Some((2560, 1080)), None]
    );
}

/// Hyprland makes screen 0 anew for a bigger mode: it takes the old one's place, and the
/// further screen it now overlaps moves to sit beside it.
#[test]
fn a_mode_switch_takes_the_replaced_displays_place() {
    let members = [
        Member {
            new: true,
            was: Some(Placement { x: 0, y: 0 }),
            ..screen(0, r(5120, 0, 3840, 2160))
        },
        screen(1, r(2560, 0, 2560, 1440)),
    ];
    assert_eq!(
        run(&members, &mixed_row()[..2], false, &[], false),
        [Some((0, 0)), Some((3840, 0))]
    );
}

/// A screen that leaves moves nobody: the rest are valid where they are.
#[test]
fn a_leaver_moves_nobody() {
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        screen(1, r(2560, 0, 2560, 1440)),
    ];
    assert_eq!(run(&members, &mixed_row(), false, &[], true), [None, None]);
}

/// Beside a lit monitor a new group starts right of it; the monitor never moves.
#[test]
fn a_new_group_starts_right_of_a_lit_monitor() {
    let lit = [r(0, 0, 1920, 1080)];
    let members = [
        Member {
            new: true,
            ..screen(0, r(0, 0, 2560, 1440))
        },
        Member {
            new: true,
            ..screen(1, r(0, 0, 2560, 1440))
        },
    ];
    assert_eq!(
        run(&members, &mixed_row()[..2], true, &lit, false),
        [Some((1920, 0)), Some((4480, 0))]
    );
}

/// While the read does not name a held display once, nothing moves: a move could land on it.
#[test]
fn an_unread_display_is_left_alone() {
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        Member {
            live: None,
            ..screen(1, r(0, 0, 0, 0))
        },
    ];
    assert_eq!(run(&members, &mixed_row(), true, &[], true), [None, None]);
    let switching = [
        Member {
            live: None,
            new: true,
            ..screen(0, r(0, 0, 0, 0))
        },
        screen(1, r(2560, 0, 3840, 2160)),
    ];
    assert_eq!(
        run(&switching, &mixed_row()[..2], false, &[], true),
        [None, None]
    );
    let stranded = [
        Member {
            live: None,
            new: true,
            ..screen(0, r(0, 0, 0, 0))
        },
        screen(1, r(9000, 0, 2560, 1440)),
    ];
    assert_eq!(
        run(&stranded, &mixed_row()[..2], true, &[], false),
        [None, None]
    );
    let past_the_origin = [
        screen(0, r(-2560, 0, 2560, 1440)),
        Member {
            live: None,
            ..screen(1, r(0, 0, 0, 0))
        },
    ];
    assert_eq!(
        run(&past_the_origin, &mixed_row()[..2], true, &[], false),
        [None, None]
    );
}

/// Two displays that show one client screen, as while a mode switch replaces one: nothing moves
/// until the old one is gone.
#[test]
fn two_displays_of_one_screen_are_left_alone() {
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        screen(1, r(2560, 0, 3840, 2160)),
        screen(0, r(2560, 0, 3840, 2160)),
    ];
    assert_eq!(
        run(&members, &mixed_row()[..2], false, &[], false),
        [None, None, None]
    );
}

/// A display beside a screen that moves is judged by where it is left: it follows at once
/// rather than at the next pass.
#[test]
fn a_neighbour_about_to_move_is_no_neighbour() {
    let below = [ask(0, 0, 0, 2560, 1440), ask(1, 0, 1440, 2560, 1440)];
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        screen(1, r(2560, 0, 2560, 1440)),
        Member {
            live: Some(r(5120, 0, 1920, 1080)),
            ..Default::default()
        },
    ];
    assert_eq!(
        run(&members, &below, true, &[], true),
        [None, Some((0, 1440)), Some((2560, 0))]
    );
}

/// A chain of moves: the one whose target is free goes first.
#[test]
fn no_move_lands_on_a_display_still_to_move() {
    let live = [Some(r(0, 0, 100, 100)), Some(r(100, 0, 100, 100))];
    let moves = [(0, r(100, 0, 100, 100)), (1, r(200, 0, 100, 100))];
    let order: Vec<usize> = move_order(&live, &moves).iter().map(|m| m.0).collect();
    assert_eq!(order, [1, 0]);
}

#[test]
fn the_record_is_the_arrangement_relative_to_screen_0() {
    let moved = [ask(0, 100, 50, 2560, 1440), ask(1, 2660, 50, 3840, 2160)];
    assert_eq!(
        arrangement_key(&moved),
        "0:0,0,2560x1440;1:2560,0,3840x2160"
    );
    assert_eq!(arrangement_key(&moved), arrangement_key(&mixed_row()[..2]));
    assert_ne!(
        arrangement_key(&mixed_row()),
        arrangement_key(&mixed_row()[..2])
    );
}

/// Two displays that trade places: one steps past both first.
#[test]
fn a_swap_parks_one_display_first() {
    let live = [Some(r(0, 0, 100, 100)), Some(r(100, 0, 100, 100))];
    let moves = [(0, r(100, 0, 100, 100)), (1, r(0, 0, 100, 100))];
    let order: Vec<(usize, i32)> = (move_order(&live, &moves).iter())
        .map(|m| (m.0, m.1.x))
        .collect();
    assert_eq!(order, [(0, 200), (1, 0), (0, 100)]);
}

/// A pin holds the desktop where it is: a screen left of a pinned screen 0 goes left of it.
#[test]
fn a_pin_holds_the_origin() {
    let asks = [ask(0, 0, 0, 2560, 1440), ask(1, -2560, 0, 2560, 1440)];
    let members = [
        Member {
            pin: Some(Placement { x: 0, y: 0 }),
            ..screen(0, r(0, 0, 2560, 1440))
        },
        Member {
            new: true,
            ..screen(1, r(2560, 0, 2560, 1440))
        },
    ];
    assert_eq!(
        run(&members, &asks, true, &[], false),
        [None, Some((-2560, 0))]
    );
}

/// The origin rule moves no display of another device that stays put: the newcomer's screen
/// left of its screen 0 reaches past the origin instead.
#[test]
fn the_origin_rule_moves_no_other_devices_display() {
    let asks = [ask(0, 0, 0, 2560, 1440), ask(1, -2560, 0, 2560, 1440)];
    let members = [
        Member {
            live: Some(r(0, 0, 1920, 1080)),
            screen: Some(("bb", 0)),
            ..Default::default()
        },
        Member {
            new: true,
            ..screen(0, r(1920, 0, 2560, 1440))
        },
    ];
    assert_eq!(run(&members, &asks, true, &[], false), [None, None]);
}

/// Screen 0 that has to move takes its further screens along: a pin of another device's
/// display took screen 0's place.
#[test]
fn further_screens_follow_a_screen_0_that_moves() {
    let members = [
        Member {
            pin: Some(Placement { x: 0, y: 0 }),
            live: Some(r(5120, 0, 2560, 1440)),
            screen: Some(("bb", 0)),
            ..Default::default()
        },
        screen(0, r(0, 0, 2560, 1440)),
        screen(1, r(2560, 0, 2560, 1440)),
    ];
    assert_eq!(
        run(&members, &mixed_row()[..2], false, &[], true),
        [Some((0, 0)), Some((2560, 0)), Some((5120, 0))]
    );
}

/// Screen 0 made anew at another mode takes the old one's place. Further screens that no longer
/// reach it, through each other or not, close up against it.
#[test]
fn further_screens_close_up_on_a_remade_screen_0() {
    for (w, h, to) in [(1920, 1080, [1920, 4480]), (3840, 2160, [3840, 6400])] {
        let members = [
            Member {
                new: true,
                was: Some(Placement { x: 0, y: 0 }),
                ..screen(0, r(7680, 0, w, h))
            },
            screen(1, r(2560, 0, 2560, 1440)),
            screen(2, r(5120, 0, 2016, 1309)),
        ];
        assert_eq!(
            run(&members, &mixed_row(), false, &[], true),
            [Some((0, 0)), Some((to[0], 0)), Some((to[1], 0))],
            "{w}"
        );
    }
}

/// A pinned kept screen its session does not use yields to a used screen that lands on its pin,
/// and stays yielded at the next pass.
#[test]
fn a_yielded_pinned_screen_stays_yielded() {
    let below = [ask(0, 0, 0, 2560, 1440), ask(1, 0, 1440, 2560, 1440)];
    let members = [
        screen(0, r(0, 0, 2560, 1440)),
        Member {
            new: true,
            ..screen(1, r(2560, 0, 2560, 1440))
        },
        Member {
            unused: true,
            pin: Some(Placement { x: 0, y: 1440 }),
            ..screen(2, r(0, 1440, 2560, 1440))
        },
    ];
    assert_eq!(
        run(&members, &below, false, &[], false),
        [None, Some((0, 1440)), Some((2560, 0))]
    );
}

/// A set of outputs the host never arranged this device on: KWin made up the new screen's place,
/// so it takes the client's, left of screen 0.
#[test]
fn a_new_screen_on_an_unrecorded_set_takes_the_clients_place() {
    let asks = [ask(0, 0, 0, 2560, 1440), ask(1, -2560, 0, 2560, 1440)];
    let members = [
        screen(0, r(2560, 0, 2560, 1440)),
        Member {
            new: true,
            ..screen(1, r(5120, 0, 2560, 1440))
        },
    ];
    assert_eq!(
        run_on(&members, &asks, (false, false), &[], true),
        [None, Some((0, 0))]
    );
    assert_eq!(
        run_on(&members, &asks, (false, true), &[], true),
        [None, None],
        "restored"
    );
}

/// Where the display at the origin is the primary, a display coming back to the origin takes
/// it again, and the display Windows promoted there meanwhile moves to the end of the row.
#[test]
fn a_display_back_at_the_origin_takes_it_from_the_promoted_one() {
    let members = [
        Member {
            live: Some(r(0, 0, 1920, 1080)),
            ..Default::default()
        },
        Member {
            live: Some(r(1920, 0, 2560, 1440)),
            new: true,
            was: Some(Placement { x: 0, y: 0 }),
            ..Default::default()
        },
    ];
    let desktop = Desktop {
        members: &members,
        clients: &[],
        lit: &[],
        restores: false,
        origin_is_primary: true,
        unbuilt: &at_mode,
    };
    let got: Vec<_> = (plan(&desktop).iter())
        .map(|p| p.map(|p| (p.x, p.y)))
        .collect();
    assert_eq!(got, [Some((2560, 0)), Some((0, 0))]);
}
