use super::view::{Places, AIR, CAPTION, CAPTION_AIR, FACE, LINE_H, REMEMBER_AIR};
use super::*;
use crate::pointer::PointerKind;
use crate::screens::Nav;
use crate::testbed::Testbed;
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use pf_client_core::profiles::{Seat, SeatState};
use pf_client_core::trust::Settings;
use skia_safe::{Point, Rect};

type Bed = Testbed<Hosted<ProfilesScreen>>;

fn profile(id: &str, name: &str) -> ListedProfile {
    ListedProfile {
        id: id.into(),
        display_name: name.into(),
        ..Default::default()
    }
}

fn pick(id: &str, name: &str, remember: bool) -> ProfilePick {
    ProfilePick {
        id: id.into(),
        display_name: name.into(),
        remember,
        ..ProfilePick::default()
    }
}

fn host(saved: Option<ProfilePick>) -> HostRow {
    HostRow {
        profile: saved,
        ..HostRow::fixture("aa", "Desk")
    }
}

fn listed() -> Vec<ListedProfile> {
    vec![profile("own", "Ben"), profile("kid", "Kid")]
}

/// The picker a connect to `h` waits on.
fn before(h: &HostRow, listed: Vec<ListedProfile>, gone: Option<&str>) -> ProfilesScreen {
    let intent = ConnectIntent::to_host(h, None);
    let ask = intent.ask.clone().expect("a paired card asks");
    ProfilesScreen::before(intent, ask, listed, gone.map(String::from), None)
}

fn bed(state: ProfilesScreen, hosts: &[HostRow]) -> Bed {
    let mut bed = Testbed::new(Hosted::of(state), hosts);
    bed.frames(60);
    bed
}

/// The host answers, and a frame shows it.
fn answer(bed: &mut Bed, answer: ProfilesAnswer) {
    tell(bed, Msg::Answer(answer));
    bed.frames(1);
}

fn tell(bed: &mut Bed, msg: Msg) {
    bed.with(|s, ctx, fx| s.tell(msg, ctx, fx));
}

/// What the screen asked for since the last time, once it has had `ev`.
fn press(bed: &mut Bed, ev: MenuEvent) -> Outbox {
    bed.pad(ev);
    std::mem::take(&mut bed.fx)
}

/// Goes `dir` until the node `id` has focus.
fn go_to(bed: &mut Bed, dir: MenuDir, id: &str) {
    for _ in 0..40 {
        if bed.focus().as_deref() == Some(id) {
            return;
        }
        bed.go(dir);
        bed.frames(1);
    }
    panic!("{id} is not {dir:?} of {:?}", bed.focus());
}

/// The remembered pick leads and wears the ring; OK remembers the focused one and says so.
#[test]
fn switch_leads_with_the_remembered_pick_and_remembers_the_choice() {
    let s = ProfilesScreen::switch(&host(Some(pick("kid", "Kid", true))), &NO_PROFILES);
    let mut bed = bed(s.expect("a paired host"), &[]);
    assert!(bed.screen.waiting());
    assert_eq!(bed.hints(), [HintKey::Back], "nothing to pick yet");
    assert!(matches!(
        bed.pad(MenuEvent::Confirm),
        Some(MenuPulse::Boundary)
    ));
    answer(&mut bed, ProfilesAnswer::Listed(listed()));
    assert_eq!(bed.screen.listed()[0].id, "kid");
    assert_eq!(bed.spoken().as_deref(), Some("Kid, selected"));
    go_to(&mut bed, MenuDir::Right, "face 1");
    let fx = press(&mut bed, MenuEvent::Confirm);
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::SetProfile {
            key: "aa".into(),
            profile: Some(pick("own", "Ben", true)),
        }]
    );
    assert!(fx.connect.is_none());
    assert_eq!(fx.toast.as_deref(), Some("Playing as Ben on Desk"));
    assert!(matches!(fx.nav, Some(Nav::Pop)));
}

/// Ask every time follows the circles, is current while nothing is remembered, and forgets
/// a saved pick.
#[test]
fn ask_every_time_forgets_the_pick() {
    let book = ProfileBook::with("aa", listed());
    let s = ProfilesScreen::switch(&host(Some(pick("kid", "Kid", false))), &book).unwrap();
    assert!(!s.waiting(), "the book's list shows at once");
    assert_eq!(
        s.listed()[0].id,
        "own",
        "an unremembered pick does not lead"
    );
    let mut bed = bed(s, &[]);
    go_to(&mut bed, MenuDir::Right, "face 2");
    assert_eq!(bed.spoken().as_deref(), Some("Always ask, selected"));
    let fx = press(&mut bed, MenuEvent::Confirm);
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::SetProfile {
            key: "aa".into(),
            profile: None,
        }]
    );
    assert_eq!(
        fx.toast.as_deref(),
        Some("Desk asks who's playing each time")
    );
}

/// Before a connect, OK plays as the pick. Remember is off until turned on; off, nothing is
/// saved and an old pick is cleared.
#[test]
fn a_pick_continues_the_waiting_connect_remembered_only_when_asked() {
    for remember in [false, true] {
        let h = host(Some(pick("gone", "Kid", true)));
        let mut bed = bed(before(&h, listed(), Some("Kid")), &[]);
        let line = bed.screen.line();
        assert_eq!(line.as_deref(), Some("Kid is no longer on this host."));
        if remember {
            go_to(&mut bed, MenuDir::Down, "remember");
            let says = [
                pf_l10n::console::console_profile_remember_off_a11y(),
                pf_l10n::console::console_profile_remember_on_a11y(),
            ];
            assert_eq!(bed.spoken().as_deref(), Some(says[0]));
            let fx = press(&mut bed, MenuEvent::Confirm);
            assert!(
                fx.nav.is_none() && fx.connect.is_none(),
                "the switch only flips"
            );
            assert_eq!(bed.spoken().as_deref(), Some(says[1]));
            go_to(&mut bed, MenuDir::Up, "face 0");
        }
        let fx = press(&mut bed, MenuEvent::Confirm);
        let go = fx.connect.expect("the connect goes on");
        assert_eq!(go.profile.as_deref(), Some("own"));
        assert!(go.ask.is_none());
        assert!(fx.toast.is_none());
        let saved = remember.then(|| pick("own", "Ben", true));
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::SetProfile {
                key: "aa".into(),
                profile: saved,
            }],
            "remember = {remember}"
        );
    }
}

/// Nothing saved and Remember off: the pick plays and nothing is written.
#[test]
fn an_unremembered_pick_writes_nothing() {
    let intent = ConnectIntent::to_host(&host(None), None);
    let ask = intent.ask.clone().unwrap();
    let s = ProfilesScreen::before(intent, ask, listed(), None, Some("kid".into()));
    assert_eq!(s.listed()[0].id, "kid", "the lead goes first");
    let mut bed = bed(s, &[]);
    assert_eq!(
        bed.spoken().as_deref(),
        Some("Kid"),
        "no ring before a connect"
    );
    let fx = press(&mut bed, MenuEvent::Confirm);
    assert!(fx.cmds.is_empty());
    assert_eq!(fx.connect.and_then(|c| c.profile).as_deref(), Some("kid"));
}

/// Back keeps the saved pick and drops a waiting connect.
#[test]
fn back_saves_nothing() {
    let mut bed = bed(before(&host(None), listed(), None), &[]);
    let fx = press(&mut bed, MenuEvent::Back);
    assert!(fx.cmds.is_empty() && fx.connect.is_none());
    assert!(matches!(fx.nav, Some(Nav::Pop)));
}

/// The one line under a card is the shared core's; an empty, lone or missing list says so.
#[test]
fn notes_and_empty_states_read_as_one_line() {
    let s = ProfilesScreen::switch(&host(None), &NO_PROFILES).unwrap();
    let mut bed = bed(s, &[]);
    let busy = ListedProfile {
        seat: Some(Seat {
            state: SeatState::Occupied,
            occupant: Some("Ben's Apple TV".into()),
            ..Default::default()
        }),
        ..profile("kid", "Kid")
    };
    let two = vec![busy, profile("own", "Ben")];
    answer(&mut bed, ProfilesAnswer::Listed(two));
    let says = bed.spoken();
    assert_eq!(says.as_deref(), Some("Kid, In use by Ben's Apple TV"));
    let one = vec![profile("own", "Ben")];
    answer(&mut bed, ProfilesAnswer::Listed(one));
    let line = bed.screen.line();
    assert_eq!(line.as_deref(), Some("Everyone on Desk plays as Ben."));
    answer(&mut bed, ProfilesAnswer::NoProfiles);
    let line = bed.screen.line();
    assert_eq!(line.as_deref(), Some(pf_l10n::client::profile_none()));
    let fx = press(&mut bed, MenuEvent::Confirm);
    assert!(fx.cmds.is_empty(), "nothing to pick");
}

/// A seat somebody used says when, after its state, for the eye and the screen reader.
#[test]
fn a_used_seat_says_when() {
    let s = ProfilesScreen::switch(&host(None), &NO_PROFILES).unwrap();
    let mut bed = bed(s, &[]);
    let used: ListedProfile = serde_json::from_value(serde_json::json!({
        "id": "kid", "display_name": "Kid",
        "seat": {"state": "occupied", "occupant": "iPad",
                 "in_use": {"by": "device", "last_used_s": 720, "may_take": true}},
    }))
    .unwrap();
    crate::textprobe::begin();
    answer(
        &mut bed,
        ProfilesAnswer::Listed(vec![used, profile("own", "Ben")]),
    );
    let drawn: Vec<String> = (crate::textprobe::end().into_iter())
        .map(|r| r.text)
        .collect();
    for line in ["In use by iPad", "Last used 12 min ago"] {
        assert!(drawn.contains(&line.to_string()), "{line}: {drawn:?}");
    }
    let says = bed.spoken();
    assert_eq!(
        says.as_deref(),
        Some("Kid, In use by iPad, Last used 12 min ago")
    );
}

/// A host that did not answer offers Retry, and OK on it asks the host again and waits. The circles
/// get focus once they come, though a host's tab has kept it from them before.
#[test]
fn a_failed_answer_offers_retry() {
    let h = host(None);
    let hosts = [h.clone()];
    let failed = || ProfilesAnswer::Failed("the host refused it (500)".into());
    for games in [false, true] {
        let s = match games {
            true => ProfilesScreen::games(&h, &hosts, &NO_PROFILES),
            false => ProfilesScreen::switch(&h, &NO_PROFILES).unwrap(),
        };
        let mut bed = bed(s, &hosts);
        crate::textprobe::begin();
        answer(&mut bed, failed());
        let said: Vec<String> = (crate::textprobe::end().into_iter())
            .map(|r| r.text)
            .collect();
        let line = "Couldn't load the profiles \u{2014} the host refused it (500)";
        assert!(said.contains(&line.to_string()), "{said:?}");
        if games {
            assert_eq!(bed.focus().as_deref(), Some("host aa"), "it stays there");
            bed.settle();
            bed.go(MenuDir::Down);
        }
        let ok = bed.with(|s, ctx, _| s.hints(ctx)).remove(0);
        assert_eq!((ok.key, ok.label.as_ref()), (HintKey::Confirm, "Retry"));
        let fx = press(&mut bed, MenuEvent::Confirm);
        assert_eq!(fx.cmds, vec![ProfilesScreen::fetch(&h)]);
        assert!(bed.screen.waiting());
        bed.frames(1);
        answer(&mut bed, ProfilesAnswer::Listed(listed()));
        assert_eq!(bed.focus().as_deref(), Some("face 0"));
    }
}

#[test]
fn an_unpaired_card_has_no_profiles_to_switch() {
    let h = HostRow {
        paired: false,
        ..host(None)
    };
    assert!(ProfilesScreen::switch(&h, &NO_PROFILES).is_none());
}

/// Two paired hosts, Desk and Attic.
fn desk_and_attic() -> [HostRow; 2] {
    let attic = HostRow {
        addr: "10.0.0.7".into(),
        ..HostRow::fixture("bb", "Attic")
    };
    [host(None), attic]
}

/// The Games tab's chooser: focus starts on the shelf's host; another host's circles come
/// from the book or a fetch; OK on a host shows its games; a circle remembers and shows.
#[test]
fn the_games_chooser_follows_the_focused_host() {
    let hosts = desk_and_attic();
    let book = ProfileBook::with("aa", listed());
    let chooser = || {
        let mut bed = bed(ProfilesScreen::games(&hosts[0], &hosts, &book), &hosts);
        bed.profiles = ProfileBook::with("aa", listed());
        bed
    };
    let mut bed = chooser();
    assert_eq!(bed.screen.title(), "Host and profile");
    assert_eq!(bed.focus().as_deref(), Some("host aa"));
    assert_eq!(bed.screen.faces().len(), 2);
    let fx = press(&mut bed, MenuEvent::Move(MenuDir::Right));
    assert!(bed.screen.waiting(), "Attic is not in the book");
    assert_eq!(fx.cmds, vec![ProfilesScreen::fetch(&hosts[1])]);
    let two = vec![profile("x", "Xan"), profile("y", "Yu")];
    answer(&mut bed, ProfilesAnswer::Listed(two));
    bed.settle();
    bed.go(MenuDir::Down);
    go_to(&mut bed, MenuDir::Left, "face 0");
    go_to(&mut bed, MenuDir::Right, "face 1");
    let fx = press(&mut bed, MenuEvent::Confirm);
    assert_eq!(
        fx.cmds,
        vec![ConsoleCmd::SetProfile {
            key: "bb".into(),
            profile: Some(pick("y", "Yu", true)),
        }]
    );
    assert_eq!(fx.shelf.map(|h| h.key).as_deref(), Some("bb"));

    let mut bed = chooser();
    press(&mut bed, MenuEvent::Move(MenuDir::Right));
    let fx = press(&mut bed, MenuEvent::Confirm);
    assert!(fx.cmds.is_empty());
    assert_eq!(fx.shelf.map(|h| h.key).as_deref(), Some("bb"));
    assert!(matches!(fx.nav, Some(Nav::Pop)));
}

/// Left and Right end at the ends of the hosts and of a row of circles: a step past them would show
/// another host.
#[test]
fn left_and_right_never_change_between_hosts_and_circles() {
    let hosts = desk_and_attic();
    let book = ProfileBook::with("aa", listed());
    let mut bed = Testbed::new(
        Hosted::of(ProfilesScreen::games(&hosts[0], &hosts, &book)),
        &hosts,
    );
    // One column of circles.
    bed.rect.right = 360.0;
    bed.settle();
    let refuses = |bed: &mut Bed, dir, id: &str| {
        assert!(matches!(bed.go(dir), Some(MenuPulse::Boundary)));
        assert_eq!(bed.focus().as_deref(), Some(id));
    };
    refuses(&mut bed, MenuDir::Left, "host aa");
    go_to(&mut bed, MenuDir::Down, "face 1");
    for dir in [MenuDir::Left, MenuDir::Right] {
        refuses(&mut bed, dir, "face 1");
    }
}

/// Focus goes to the tab that takes its place, and that host's profiles show: it is asked for them,
/// once.
#[test]
fn a_host_that_goes_leaves_its_place_to_the_next() {
    let hosts = desk_and_attic();
    let book = ProfileBook::with("aa", listed());
    let mut bed = bed(ProfilesScreen::games(&hosts[0], &hosts, &book), &hosts);
    bed.hosts.remove(0);
    bed.frames(60);
    assert_eq!(bed.focus().as_deref(), Some("host bb"));
    assert_eq!(bed.spoken().as_deref(), Some("Attic"));
    assert_eq!(bed.fx.cmds, [ProfilesScreen::fetch(&hosts[1])]);
    answer(&mut bed, ProfilesAnswer::Listed(listed()));
    let fx = press(&mut bed, MenuEvent::Move(MenuDir::Down));
    assert_eq!(fx.cmds.len(), 1, "and no other");
    let on = bed.focus();
    assert!(on.is_some_and(|on| on.starts_with("face")), "they show");
}

/// Where the room ends right under a circle's caption, the edge goes no further up than to it.
#[test]
fn an_edge_ends_under_the_circles() {
    let row = FACE / 2.0 + CAPTION_AIR + CAPTION;
    for left in [0.25, 0.0] {
        let p = Places::of((1000.0, AIR + row + left), 40, CAPTION);
        assert!((p.soft - left).abs() < 1e-9, "{}", p.soft);
    }
}

/// Nine circles on each of two hosts, in a room that shows two rows of them.
fn two_long_grids() -> Bed {
    let hosts = desk_and_attic();
    let nine = || (0..9).map(|i| profile(&i.to_string(), "Ben")).collect();
    let mut book = ProfileBook::with("aa", nine());
    book.learn("bb", &ProfilesAnswer::Listed(nine()));
    let screen = ProfilesScreen::games(&hosts[0], &hosts, &book);
    let mut bed = Testbed::new(Hosted::of(screen), &hosts);
    (bed.profiles, bed.rect) = (book, Rect::from_wh(700.0, 480.0));
    bed.settle();
    bed
}

/// A pointer that takes focus up to the hosts moves no circle.
#[test]
fn the_circles_stay_where_they_are_under_the_hosts() {
    let mut bed = two_long_grids();
    let first = bed.place("face 0").top;
    go_to(&mut bed, MenuDir::Down, "face 6");
    bed.settle();
    let there = bed.place("face 0").top;
    assert!(there < first, "it scrolled");
    let tab = bed.place("host aa");
    let tab = Point::new(tab.center_x(), tab.center_y());
    bed.point(tab, PointerKind::Move);
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("host aa"));
    assert_eq!(bed.place("face 0").top, there);
}

/// A wheel scrolls the circles by 80 dp a notch, as far as they go, wherever the pointer is. Focus
/// stays, also where no circles are.
#[test]
fn a_wheel_scrolls_the_circles_and_leaves_focus() {
    let mut bed = two_long_grids();
    bed.k = 1.25;
    bed.settle();
    let tab = bed.place("host bb").center();
    let turn = |bed: &mut Bed, up| {
        assert!(bed.point(tab, PointerKind::Scroll { up }));
        bed.frames(1);
        let soon = bed.place("face 0").top;
        bed.settle();
        assert_eq!(bed.focus().as_deref(), Some("host aa"));
        (soon, bed.place("face 0").top)
    };
    let first = bed.place("face 0").top;
    let (soon, there) = turn(&mut bed, false);
    assert_eq!(first - there, 100.0);
    assert!(soon > there && soon < first, "it goes there: {soon}");
    turn(&mut bed, true);
    assert_eq!(turn(&mut bed, true).1, first, "it is at its start");
    for _ in 0..20 {
        turn(&mut bed, false);
    }
    let end = turn(&mut bed, false).1;
    assert_eq!(turn(&mut bed, true).1 - end, 100.0);
    go_to(&mut bed, MenuDir::Down, "face 8");
    bed.settle();
    assert_eq!(bed.place("face 0").top, end, "it follows focus again");

    let (failed, hosts) = (ProfilesAnswer::Failed("down".into()), desk_and_attic());
    let screen = ProfilesScreen::games(&hosts[0], &hosts, &NO_PROFILES);
    let mut bed = Testbed::new(Hosted::of(screen), &hosts);
    for ask in [false, true] {
        if ask {
            answer(&mut bed, failed.clone());
        }
        bed.frames(60);
        for up in [false, true] {
            assert!(bed.point(tab, PointerKind::Scroll { up }));
            assert_eq!(bed.focus().as_deref(), Some("host aa"));
        }
    }
}

/// Down on another host goes to the circle that had focus last, also where that host has yet to list
/// its profiles.
#[test]
fn down_goes_back_to_the_circle_it_left_on_any_host() {
    for known in [true, false] {
        let mut bed = two_long_grids();
        if !known {
            bed.profiles = ProfileBook::default();
        }
        go_to(&mut bed, MenuDir::Down, "face 0");
        bed.settle();
        bed.go(MenuDir::Up);
        bed.go(MenuDir::Right);
        bed.frames(3);
        if !known {
            assert!(bed.screen.waiting());
            let nine = (0..9).map(|i| profile(&i.to_string(), "Kid")).collect();
            answer(&mut bed, ProfilesAnswer::Listed(nine));
        }
        bed.settle();
        bed.go(MenuDir::Down);
        assert_eq!(bed.focus().as_deref(), Some("face 0"), "known: {known}");
    }
}

/// A shell that never asks: the Games chooser shows its hosts and waits on no list, and a
/// remembered pick offers no switch.
#[test]
fn a_shell_that_never_asks_never_waits_on_profiles() {
    let desk = host(Some(pick("kid", "Kid", true)));
    let hosts = [desk.clone(), desk_and_attic()[1].clone()];
    let book = ProfileBook::new(false);
    assert!(!book.choice(&desk));
    let mut fx = Outbox::default();
    let Screen::Profiles(s) = ProfilesScreen::games(&desk, &hosts, &book).opened(&desk, &mut fx)
    else {
        unreachable!()
    };
    let mut bed = Testbed::new(s, &hosts);
    bed.profiles = book;
    bed.settle();
    assert!(!bed.screen.waiting());
    assert_eq!(bed.screen.line(), None);
    let more = press(&mut bed, MenuEvent::Move(MenuDir::Right));
    assert_eq!(bed.focus().as_deref(), Some("host bb"));
    assert!(!bed.screen.waiting());
    assert!(fx.cmds.is_empty() && more.cmds.is_empty());
}

/// A finger focuses a host or a circle and then picks it, and turns the switch at once.
#[test]
fn a_finger_picks_with_its_second_press() {
    let mut bed = bed(before(&host(None), listed(), None), &[]);
    let at = |bed: &mut Bed, id: &str| {
        let r = bed.place(id);
        Point::new(r.center_x(), r.center_y())
    };
    let (own, kid) = (at(&mut bed, "face 0"), at(&mut bed, "face 1"));
    bed.point(kid, PointerKind::Press);
    assert_eq!(bed.focus().as_deref(), Some("face 1"));
    assert!(bed.fx.connect.is_none());
    let switch = at(&mut bed, "remember");
    bed.point(switch, PointerKind::Press);
    assert!(bed.screen.remember);
    bed.point(own, PointerKind::Press);
    assert!(bed.fx.connect.is_none());
    bed.point(own, PointerKind::Press);
    let go = bed.fx.connect.take().expect("the connect goes on");
    assert_eq!(go.profile.as_deref(), Some("own"));
}

/// Retry takes a second press too, where focus is on a host.
#[test]
fn a_finger_retries_with_its_second_press() {
    let hosts = desk_and_attic();
    let mut bed = bed(
        ProfilesScreen::games(&hosts[0], &hosts, &NO_PROFILES),
        &hosts,
    );
    answer(&mut bed, ProfilesAnswer::Failed("down".into()));
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("host aa"));
    let retry = bed.with(|s, _, _| s.tree().target_rect(2)).unwrap();
    let retry = Point::new(retry.center_x(), retry.center_y());
    bed.point(retry, PointerKind::Press);
    assert_eq!(bed.screen.on, On::Retry);
    assert!(bed.fx.cmds.is_empty());
    bed.point(retry, PointerKind::Press);
    assert_eq!(bed.fx.cmds, [ProfilesScreen::fetch(&hosts[0])]);
}

/// Focus goes down a grid that scrolls, onto Remember and back, and along the hosts while their
/// circles come and go.
#[test]
fn it_moves_by_the_rules() {
    let grid = || {
        let nine = (0..9).map(|i| profile(&i.to_string(), "Ben")).collect();
        let mut bed = Testbed::new(Hosted::of(before(&host(None), nine, None)), &[]);
        bed.rect = Rect::from_wh(700.0, 420.0);
        bed
    };
    let turn = |bed: &mut Bed| {
        let up = PointerKind::Scroll { up: false };
        _ = bed.point(Point::new(350.0, 100.0), up);
    };
    let over: [fn(&mut Bed); 9] = [
        turn,
        |bed| _ = bed.go(MenuDir::Down),
        |bed| _ = bed.go(MenuDir::Right),
        |bed| _ = bed.go(MenuDir::Down),
        |bed| _ = bed.go(MenuDir::Down),
        |bed| tell(bed, Msg::Remember),
        |bed| _ = bed.go(MenuDir::Up),
        turn,
        |bed| _ = bed.go(MenuDir::Left),
    ];
    let hosts = || {
        let (hosts, book) = (desk_and_attic(), ProfileBook::with("aa", listed()));
        let screen = ProfilesScreen::games(&hosts[0], &hosts, &book);
        let mut bed = Testbed::new(Hosted::of(screen), &hosts);
        bed.profiles = book;
        bed
    };
    let along: [fn(&mut Bed); 6] = [
        |bed| _ = bed.go(MenuDir::Right),
        |bed| tell(bed, Msg::Answer(ProfilesAnswer::Failed("down".into()))),
        |bed| _ = bed.go(MenuDir::Down),
        |bed| tell(bed, Msg::Retry),
        |bed| tell(bed, Msg::Answer(ProfilesAnswer::Listed(listed()))),
        |bed| _ = bed.go(MenuDir::Up),
    ];
    for ms in [50, 100, 200, 300] {
        Testbed::walk(grid, ms, &over);
        Testbed::walk(hosts, ms, &along);
    }
}

/// The book learns lists and drops an ask once answered; a failure keeps the last list.
#[test]
fn the_book_learns_and_keeps_what_it_knew() {
    let mut book = ProfileBook::default();
    assert!(book.ask("aa"));
    assert!(!book.ask("aa"), "one ask at a time");
    book.learn("aa", &ProfilesAnswer::Listed(listed()));
    assert!(book.asked().is_empty());
    book.learn("aa", &ProfilesAnswer::Failed("down".into()));
    assert_eq!(book.listed("aa").map(<[_]>::len), Some(2));
    assert!(book.choice(&host(None)));
    book.learn("aa", &ProfilesAnswer::NoProfiles);
    assert!(!book.choice(&host(None)));
    assert!(book.choice(&host(Some(pick("kid", "Kid", true)))));
}

/// Ignored eyeball dump of this area's screens with nothing to list or nothing yet: Who plays
/// loading, failed and with no profiles, a default preset with no presets, a pin with no saved
/// host, the input test before a press and the licences before the host's arrive. Each stands
/// over Home at `PF_DUMP_SIZE` (1280x800 when unset) and `PF_DUMP_SCALE`.
/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_people_states`.
#[test]
#[ignore]
fn dump_people_states() {
    use crate::model::{ConsoleBus, ConsoleShared};
    use crate::screens::bind_preset::BindPreset;
    use crate::screens::pin_hosts::PinHosts;
    use crate::shell::{ConsoleOptions, Shell};
    let d = crate::dump::Dump::from_env((1280, 800));
    let fonts = crate::theme::build_fonts().unwrap();
    crate::screens::settings::tests::fake_home();
    let shoot = |hosts: Vec<HostRow>, top: Screen, name: &str| {
        let console = ConsoleShared::default();
        console.set_hosts(hosts);
        let mut opts = ConsoleOptions::desktop("deck".into(), false);
        let store = crate::store::SnapshotStore::new(Settings::default(), Vec::new());
        opts.store = Some(std::sync::Arc::new(store));
        let library = crate::library::LibraryShared::default();
        let stack = vec![Screen::Home(crate::screens::home::HomeScreen::new()), top];
        let mut s = Shell::new(console, library, ConsoleBus::default(), opts, stack).unwrap();
        s.fake_clock = Some((0.0, 1.0 / 60.0));
        let mut surface = d.surface();
        for _ in 0..40 {
            s.render_in(surface.canvas(), &d.viewport(), &fonts, None, None, &[]);
        }
        d.save(&mut surface, name);
    };
    let desk = || vec![host(None)];
    let who = || ProfilesScreen::switch(&host(None), &NO_PROFILES).unwrap();
    shoot(
        desk(),
        Screen::Profiles(Hosted::of(who())),
        "12e-profiles-loading",
    );
    let mut failed = who();
    failed.set_answer(ProfilesAnswer::Failed("the host isn't answering".into()));
    shoot(
        desk(),
        Screen::Profiles(Hosted::of(failed)),
        "12f-profiles-failed",
    );
    let mut none = who();
    none.set_answer(ProfilesAnswer::NoProfiles);
    shoot(
        desk(),
        Screen::Profiles(Hosted::of(none)),
        "12g-profiles-none",
    );
    let bind = BindPreset::new("aa".into(), "Desk".into(), Vec::new());
    let bind = Hosted::of(bind);
    shoot(desk(), Screen::BindPreset(bind), "15-bind-preset-empty");
    let pin = Hosted::of(PinHosts::new("p1".into(), "Work".into()));
    shoot(Vec::new(), Screen::PinHosts(pin), "16-pin-hosts-empty");
    let test = crate::screens::input_test::InputTestScreen::new("7", Default::default());
    let test = Hosted::of(test);
    shoot(desk(), Screen::InputTest(test), "17-input-test");
    let licenses = crate::screens::licenses::LicensesScreen::new(&mut Outbox::default());
    let licenses = Hosted::of(licenses);
    shoot(desk(), Screen::Licenses(licenses), "18-licenses");
}

/// The picker over `n` circles in a side of the screen that is `w` by `h` px, between the shell's
/// bands.
fn side(w: f32, h: f32, n: usize, gone: Option<&str>) -> Bed {
    let k = crate::theme::SIDE_FLOOR;
    let names = ["Ben", "Mia", "Kid", "Guest", "Ana", "Leo", "Ida", "Max"];
    let some = names[..n].iter().map(|m| profile(m, m)).collect();
    let mut bed = Testbed::new(Hosted::of(before(&host(None), some, gone)), &[]);
    let kf = k as f32;
    (bed.rect, bed.k) = (Rect::from_ltrb(0.0, 88.0 * kf, w, h - 86.0 * kf), k);
    bed.settle();
    bed
}

fn faces(bed: &mut Bed, n: usize) -> Vec<Rect> {
    (0..n).map(|i| bed.place(&format!("face {i}"))).collect()
}

/// Where the circles show: from under the line to over Remember.
fn view(bed: &mut Bed) -> Rect {
    let line = bed.screen.line().map_or(0.0, |_| LINE_H) * bed.k;
    let (top, foot) = (bed.rect.top + line as f32, bed.place("remember").top);
    let foot = foot - (REMEMBER_AIR[0] * bed.k) as f32;
    Rect::from_ltrb(bed.rect.left, top, bed.rect.right, foot)
}

/// In a side with little room a circle's name and note end above Remember: the circles give way.
#[test]
fn every_caption_stands_above_remember() {
    let five = ["Ben", "Kid", "Anna", "Mia", "Leo"].map(|n| profile(n, n));
    let sides = [
        (Rect::from_xywh(0.0, 88.0, 711.0, 270.0), listed()),
        // Three rows.
        (Rect::from_xywh(0.0, 88.0, 640.0, 626.0), five.to_vec()),
    ];
    for (rect, all) in sides {
        let n = all.len();
        let mut bed = Testbed::new(Hosted::of(before(&host(None), all, None)), &[]);
        bed.rect = rect;
        bed.settle();
        let switch = bed.place("remember");
        for f in faces(&mut bed, n) {
            assert!(f.top >= rect.top, "{f:?} runs over the top");
            assert!(f.bottom + 66.0 <= switch.top, "{f:?} over {}", switch.top);
            assert!((66.0..132.0).contains(&f.width()), "it gave way: {f:?}");
        }
    }
}

/// Down from the first row of faces walks every row of faces before it reaches Remember, also
/// where the grid shows one row and the rest lie hidden past its foot: 3 to 8 profiles at
/// 444, 500 and 600 dp, a line over the circles taking its room.
#[test]
fn down_walks_every_row_of_faces_before_remember() {
    for (w, h) in [(640.0, 400.0), (534.0, 450.0), (960.0, 540.0)] {
        for n in 3..=8 {
            let mut bed = side(w, h, n, Some("Theo"));
            let mut tops: Vec<i32> = (faces(&mut bed, n).iter()).map(|r| r.top as i32).collect();
            tops.dedup();
            for row in 0..tops.len() {
                let on = bed.focus().unwrap();
                assert!(on.starts_with("face"), "{h} with {n}: {on} in row {row}");
                bed.go(MenuDir::Down);
                bed.settle();
            }
            assert_eq!(bed.focus().as_deref(), Some("remember"), "{h} with {n}");
        }
    }
}

/// While a row of faces lies hidden past an end of the grid, a face of the next row shows part
/// drawn at that end: 3 to 8 profiles in the two narrow sides at 444, 500 and 600 dp, with and
/// without a line over the circles, resting on the first face and on the last.
#[test]
fn a_hidden_row_of_faces_peeks_at_its_end() {
    let sides = [640.0f32, 534.0].map(|w| [400.0f32, 450.0, 540.0].map(|h| (w, h)));
    for (w, h) in sides.into_iter().flatten() {
        for (n, gone) in (3..=8).flat_map(|n| [(n, None), (n, Some("Theo"))]) {
            let mut bed = side(w, h, n, gone);
            for (end, id) in [("foot", 0), ("top", n - 1)] {
                bed.with(|s, _, _| s.tree().focus_on(&format!("face {id}"), &mut |_, _| false));
                bed.settle();
                let at = format!("{w}x{h}, {n} faces, {gone:?}, at the {end}");
                let (view, faces) = (view(&mut bed), faces(&mut bed, n));
                // A row's span: its circle and the caption under it.
                let under = ((CAPTION_AIR + CAPTION) * bed.k) as f32;
                let span = |f: &Rect| (f.top, f.bottom + under);
                let seen = |f: &Rect| {
                    let (a, b) = span(f);
                    (b.min(view.bottom) - a.max(view.top)).max(0.0) / (b - a)
                };
                let past = |f: &Rect| match end {
                    "foot" => span(f).0 >= view.bottom,
                    _ => span(f).1 <= view.top,
                };
                if faces.iter().any(past) {
                    let shares: Vec<f32> = faces.iter().map(seen).collect();
                    let part = shares.iter().any(|s| (0.05..0.99).contains(s));
                    assert!(part, "{at}: a row hides with none part drawn: {shares:?}");
                }
                let floor = (FACE * bed.k / 2.0) as f32 - 1.0;
                assert!(faces.iter().all(|f| f.width() >= floor), "{at}");
            }
        }
    }
}

/// Where the grid rests: on a face, that face's whole cell stands clear of the fading ends; on
/// Remember, the grid rests on its end, the last row whole and clear of Remember's plate, and
/// a caption of a part-hidden row shows only inside the fading end. 3 to 8 profiles at 444,
/// 500 and 600 dp, with and without a line over the circles.
#[test]
fn the_grid_rests_with_the_focused_cell_whole() {
    for (w, h) in [(640.0, 400.0), (534.0, 450.0), (960.0, 540.0)] {
        for (n, gone) in (3..=8).flat_map(|n| [(n, None), (n, Some("Theo"))]) {
            let mut bed = side(w, h, n, gone);
            let k = bed.k;
            // Remember's plate: its outset, and its shadow's reach above it (blur less offset).
            let plate = (crate::render::PLATE_OUTSET + 14.0) * k as f32;
            // A cell's ink: its circle, then its name and its note, whose baseline lies 42 dp
            // down the caption and whose descent is under a third of its 14 dp.
            let cell = |f: Rect| {
                let ink = (CAPTION_AIR + 42.0 + 14.0 / 3.0) * k;
                (f.top, f.bottom + ink as f32)
            };
            let caption = |f: Rect| (f.bottom + (CAPTION_AIR * k) as f32, cell(f).1);
            let at = format!("{w}x{h}, {n} faces, {gone:?}");
            // Remember last, reached from the first face.
            let walk = (0..n).map(|i| format!("face {i}"));
            for on in walk.chain(["face 0".into(), "remember".into()]) {
                bed.with(|s, _, _| s.tree().focus_on(&on, &mut |_, _| false));
                bed.settle();
                let (view, faces) = (view(&mut bed), faces(&mut bed, n));
                let wide = f64::from(w) / k - 2.0 * bed.ui.edge(k) / k;
                let p = Places::of((wide, f64::from(view.height()) / k), n, CAPTION);
                let soft = (p.soft * k) as f32;
                // An end fades while the grid goes on past it.
                let air = (AIR * k) as f32;
                let low = faces.last().unwrap();
                let last = low.bottom + ((CAPTION_AIR + CAPTION) * k) as f32 + air;
                let fades = |more: f32| if more > 1.0 { soft } else { 0.0 };
                let top = view.top + fades(view.top - (faces[0].top - air));
                let foot = view.bottom - fades(last - view.bottom);
                if let Some(i) = on.strip_prefix("face ") {
                    let (a, b) = cell(faces[i.parse::<usize>().unwrap()]);
                    assert!(
                        a >= top - 1.0 && b <= foot + 1.0,
                        "{at}: {on} spans {a}..{b}, clear {top}..{foot}"
                    );
                    continue;
                }
                let r = bed.place("remember");
                for f in faces.iter().filter(|f| f.top >= low.top - 0.5) {
                    let (a, b) = cell(*f);
                    assert!(
                        a >= top - 1.0 && b <= foot + 1.0 && b <= r.top - plate + 1.0,
                        "{at}, on Remember: the last row spans {a}..{b}, clear {top}..{foot}, \
                         plate from {}",
                        r.top - plate
                    );
                }
                for f in &faces {
                    let (a, b) = cell(*f);
                    if a >= view.top - 1.0 && b <= view.bottom + 1.0 {
                        continue;
                    }
                    let (a, b) = caption(*f);
                    let (a, b) = (a.max(view.top), b.min(view.bottom));
                    assert!(
                        b <= a || b <= top + 1.0 || a >= foot - 1.0,
                        "{at}, on Remember: a part-hidden caption shows at {a}..{b}, \
                         fading only above {top} and below {foot}"
                    );
                }
            }
        }
    }
}
