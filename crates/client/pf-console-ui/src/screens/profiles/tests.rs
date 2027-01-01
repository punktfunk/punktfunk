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
/// get focus once they come.
#[test]
fn a_failed_answer_offers_retry() {
    let h = host(None);
    let s = ProfilesScreen::switch(&h, &NO_PROFILES).unwrap();
    let mut bed = bed(s, std::slice::from_ref(&h));
    crate::textprobe::begin();
    let failed = ProfilesAnswer::Failed("the host refused it (500)".into());
    answer(&mut bed, failed);
    let said: Vec<String> = (crate::textprobe::end().into_iter())
        .map(|r| r.text)
        .collect();
    let line = "Couldn't load the profiles \u{2014} the host refused it (500)";
    assert!(said.contains(&line.to_string()), "{said:?}");
    let ok = bed.with(|s, ctx, _| s.hints(ctx)).remove(0);
    assert_eq!((ok.key, ok.label.as_ref()), (HintKey::Confirm, "Retry"));
    let fx = press(&mut bed, MenuEvent::Confirm);
    assert_eq!(fx.cmds, vec![ProfilesScreen::fetch(&h)]);
    assert!(bed.screen.waiting());
    bed.frames(1);
    answer(&mut bed, ProfilesAnswer::Listed(listed()));
    assert_eq!(bed.focus().as_deref(), Some("face 0"));
}

#[test]
fn an_unpaired_card_has_no_profiles_to_switch() {
    let h = HostRow {
        paired: false,
        ..host(None)
    };
    assert!(ProfilesScreen::switch(&h, &NO_PROFILES).is_none());
}

/// Left and Right end at the ends of a row of circles, also where it is one circle long.
#[test]
fn left_and_right_never_leave_a_row_of_circles() {
    let screen = ProfilesScreen::switch(&host(None), &ProfileBook::with("aa", listed()));
    let mut bed = Testbed::new(Hosted::of(screen.unwrap()), &[]);
    // One column of circles.
    bed.rect.right = 320.0;
    bed.settle();
    go_to(&mut bed, MenuDir::Down, "face 1");
    for dir in [MenuDir::Left, MenuDir::Right] {
        assert!(matches!(bed.go(dir), Some(MenuPulse::Boundary)));
        assert_eq!(bed.focus().as_deref(), Some("face 1"));
    }
}

/// A wheel scrolls the circles by 80 dp a notch, as far as they go, wherever the pointer is. Focus
/// stays, also where no circles are.
#[test]
fn a_wheel_scrolls_the_circles_and_leaves_focus() {
    // Two in a row, in a room that shows two rows of them.
    let nine = (0..9).map(|i| profile(&i.to_string(), "Ben")).collect();
    let screen = ProfilesScreen::switch(&host(None), &ProfileBook::with("aa", nine));
    let mut bed = Testbed::new(Hosted::of(screen.unwrap()), &[]);
    (bed.k, bed.rect) = (1.25, Rect::from_wh(480.0, 480.0));
    bed.settle();
    let edge = Point::new(4.0, 4.0);
    let turn = |bed: &mut Bed, up| {
        assert!(bed.point(edge, PointerKind::Scroll { up }));
        bed.frames(1);
        let soon = bed.place("face 0").top;
        bed.settle();
        assert_eq!(bed.focus().as_deref(), Some("face 0"));
        (soon, bed.place("face 0").top)
    };
    // To the start.
    (0..5).for_each(|_| _ = turn(&mut bed, true));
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

    let screen = ProfilesScreen::switch(&host(None), &NO_PROFILES).unwrap();
    let mut bed = Testbed::new(Hosted::of(screen), &[]);
    for ask in [false, true] {
        if ask {
            answer(&mut bed, ProfilesAnswer::Failed("down".into()));
        }
        bed.frames(60);
        let on = bed.focus();
        for up in [false, true] {
            assert!(bed.point(edge, PointerKind::Scroll { up }));
            assert_eq!(bed.focus(), on);
        }
    }
}

/// Up from Remember goes back to the circle that had focus last, not to the one over it.
#[test]
fn up_goes_back_to_the_circle_it_left() {
    let four = (0..4).map(|i| profile(&i.to_string(), "Ben")).collect();
    let mut bed = bed(before(&host(None), four, None), &[]);
    assert_eq!(bed.focus().as_deref(), Some("face 0"));
    bed.go(MenuDir::Down);
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("remember"));
    bed.go(MenuDir::Up);
    assert_eq!(bed.focus().as_deref(), Some("face 0"));
}

/// A shell that never asks waits on no list, and a remembered pick offers no switch.
#[test]
fn a_shell_that_never_asks_never_waits_on_profiles() {
    let desk = host(Some(pick("kid", "Kid", true)));
    let book = ProfileBook::new(false);
    assert!(!book.choice(&desk));
    let mut fx = Outbox::default();
    let screen = ProfilesScreen::switch(&desk, &book).unwrap();
    let Screen::Profiles(s) = screen.opened(&desk, &mut fx) else {
        unreachable!()
    };
    let mut bed = Testbed::new(s, &[desk]);
    bed.profiles = book;
    bed.settle();
    assert!(!bed.screen.waiting());
    assert_eq!(bed.screen.line(), None);
    assert!(fx.cmds.is_empty() && bed.fx.cmds.is_empty());
}

/// A finger focuses a circle and then picks it, and turns the switch at once.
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

/// Focus goes down a grid that scrolls, onto Remember and back, and stays with a page whose circles
/// come once its host is asked again.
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
    let asks = || {
        let screen = ProfilesScreen::switch(&host(None), &NO_PROFILES);
        Testbed::new(Hosted::of(screen.unwrap()), &[host(None)])
    };
    let again: [fn(&mut Bed); 4] = [
        |bed| tell(bed, Msg::Answer(ProfilesAnswer::Failed("down".into()))),
        |bed| tell(bed, Msg::Retry),
        |bed| tell(bed, Msg::Answer(ProfilesAnswer::Listed(listed()))),
        |bed| _ = bed.go(MenuDir::Right),
    ];
    for ms in [50, 100, 200, 300] {
        Testbed::walk(grid, ms, &over);
        Testbed::walk(asks, ms, &again);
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
    let some = (names.iter().cycle().take(n))
        .map(|m| profile(m, m))
        .collect();
    let mut bed = Testbed::new(Hosted::of(before(&host(None), some, gone)), &[]);
    let kf = k as f32;
    (bed.rect, bed.k) = (Rect::from_ltrb(0.0, 88.0 * kf, w, h - 86.0 * kf), k);
    bed.settle();
    bed
}

fn faces(bed: &mut Bed, n: usize) -> Vec<Rect> {
    (0..n).map(|i| bed.place(&format!("face {i}"))).collect()
}

/// A circle's name and note end above Remember, however little room there is.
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
            assert!(f.bottom + 54.0 <= switch.top, "{f:?} over {}", switch.top);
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

/// What has focus stands whole in the page with the words that belong to it, for 3 to 30 people at 444,
/// 500 and 600 dp, with and without a line under the question.
#[test]
fn a_circle_shows_with_its_words() {
    for (w, h) in [(640.0, 400.0), (534.0, 450.0), (960.0, 540.0)] {
        for (n, gone) in [(3, None), (3, Some("Theo")), (8, None), (30, Some("Theo"))] {
            let mut bed = side(w, h, n, gone);
            let words = 54.0 * bed.k as f32;
            let some = [0, n / 2, n - 1].map(|i| format!("face {i}"));
            for on in some.into_iter().chain(["remember".into()]) {
                bed.with(|s, _, _| s.tree().focus_on(&on, &mut |_, _| false));
                bed.settle();
                let (at, room) = (bed.place(&on), bed.rect);
                let foot = at.bottom + if on == "remember" { 0.0 } else { words };
                assert!(
                    at.top >= room.top && foot <= room.bottom,
                    "{w}x{h}, {n} faces, {gone:?}: {on} at {at:?} in {room:?}"
                );
            }
        }
    }
}

/// Every stop of the page shows the plate, names its OK in the legend with the person's name, and lets a
/// person leave with Back, in every room. So does a page whose host did not answer, and one that waits
/// lets go too.
#[test]
fn every_stop_shows_the_plate_and_leads_out() {
    use crate::screens::card_menu::tests::{stands_plated, ROOMS};
    let leaves = |bed: &mut Bed, ok: &[&str]| {
        let hints = bed.with(|s, ctx, _| s.hints(ctx));
        let words: Vec<_> = hints.into_iter().map(|h| h.label).collect();
        assert_eq!(words, [ok, &["Back"]].concat());
        let fx = press(bed, MenuEvent::Back);
        assert!(matches!(fx.nav, Some(Nav::Pop)), "in {:?}", bed.rect);
    };
    for room in ROOMS {
        let page = |state: ProfilesScreen| {
            let mut bed = Testbed::new(Hosted::of(state), &[]);
            bed.rect = Rect::from_size(room);
            bed.frames(60);
            bed
        };
        for (stop, ok) in [
            ("face 0", "Play as Ben"),
            ("face 1", "Play as Kid"),
            ("remember", "Change"),
        ] {
            let mut bed = page(before(&host(None), listed(), None));
            stands_plated(&mut bed, stop);
            leaves(&mut bed, &[ok]);
        }
        let switch = || ProfilesScreen::switch(&host(None), &NO_PROFILES).unwrap();
        leaves(&mut page(switch()), &[]);
        let mut failed = switch();
        failed.set_answer(ProfilesAnswer::Failed("the host isn't answering".into()));
        let mut bed = page(failed);
        stands_plated(&mut bed, "retry");
        leaves(&mut bed, &["Retry"]);
    }
}

/// The page asks its question itself: the line in the bar names nothing.
#[test]
fn the_question_stands_on_the_page_alone() {
    let hosts = [host(None)];
    let mut bed = bed(before(&hosts[0], listed(), None), &hosts);
    crate::textprobe::begin();
    bed.frames(1);
    let said = crate::textprobe::end();
    let asks = pf_l10n::client::profile_title("Desk");
    assert_eq!(said.iter().filter(|r| r.text == asks).count(), 1);
    let line = bed.with(|s, ctx, _| s.titled(ctx));
    assert!(line.name.is_empty() && line.mark.is_none());
}
