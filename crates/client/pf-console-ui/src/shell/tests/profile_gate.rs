//! The profile check before a dial (`profiles-and-seats.md` §10.1), through the shell.

use super::*;
use crate::core::connect::{ASKING_CARD_AFTER, PROFILES_WAIT};
use crate::core::seat::SEAT_POLL;
use crate::model::ProfilesAnswer;
use pf_client_core::profiles::{ListedProfile, ProfilePick, Seat, SeatState};

pub(super) fn listed(ids: &[(&str, &str)]) -> ProfilesAnswer {
    ProfilesAnswer::Listed(
        ids.iter()
            .map(|(id, name)| ListedProfile {
                id: (*id).into(),
                display_name: (*name).into(),
                ..Default::default()
            })
            .collect(),
    )
}

/// A pick the player asked to remember.
fn pick(id: &str, name: &str) -> Option<ProfilePick> {
    Some(ProfilePick {
        id: id.into(),
        display_name: name.into(),
        remember: true,
        ..ProfilePick::default()
    })
}

/// A pick saved without the Remember ask, as another app saves one: its `remember` is off.
fn old_pick(id: &str, name: &str) -> Option<ProfilePick> {
    pick(id, name).map(|p| ProfilePick {
        remember: false,
        ..p
    })
}

fn sets_profile(cmds: &[ConsoleCmd]) -> bool {
    cmds.iter()
        .any(|c| matches!(c, ConsoleCmd::SetProfile { .. }))
}

/// A shell that checks profiles, over `hosts()` with the first card's pick set to `saved`.
fn asking(saved: Option<ProfilePick>) -> (Shell, ConsoleShared, ConsoleBus, HostRow) {
    fake_home();
    let console = ConsoleShared::default();
    let mut rows = hosts();
    rows[0].profile = saved;
    console.set_hosts(rows.clone());
    let bus = ConsoleBus::default();
    let mut opts = test_options();
    opts.profiles = true;
    let mut s = Shell::new(
        console.clone(),
        LibraryShared::default(),
        bus.clone(),
        opts,
        vec![Screen::Home(HomeScreen::new())],
    )
    .unwrap();
    s.fake_clock = Some((10.0, 0.0));
    s.sync();
    (s, console, bus, rows[0].clone())
}

/// The host refused the dial's profile as unknown.
fn gone(msg: &str) -> pf_client_core::connect::ConnectOutcome {
    pf_client_core::connect::ConnectOutcome::Refused {
        msg: msg.into(),
        reason: punktfunk_core::reject::RejectReason::ProfileUnknown,
    }
}

fn launched_as(s: &mut Shell) -> Option<Option<String>> {
    match s.take_action() {
        Some(OverlayAction::Launch { profile, .. }) => Some(profile),
        _ => None,
    }
}

/// The connect waits for the list, asks once, and holds input meanwhile.
#[test]
fn a_connect_asks_for_the_list_before_it_dials() {
    let (mut s, _console, bus, row) = asking(None);
    s.start_connect(ConnectIntent::to_host(&row, None));
    assert!(s.take_action().is_none(), "nothing dials before the answer");
    assert!(bus.drain().iter().any(|c| matches!(
        c,
        ConsoleCmd::FetchProfiles { fp_hex, .. } if fp_hex == "aa11"
    )));
    assert!(s.handle_menu(MenuEvent::Move(MenuDir::Right)).is_none());
    assert!(!s.at_root());
    // Back drops it; nothing was dialed, so nothing is cancelled.
    s.handle_menu(MenuEvent::Back);
    assert!(s.connect.asking().is_none() && s.take_action().is_none());
}

/// Two profiles and no saved pick: the picker, whose pick dials as it and is not saved.
/// The next connect asks again, led by that pick.
#[test]
fn two_profiles_and_no_pick_raise_the_picker() {
    let (mut s, console, bus, row) = asking(None);
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", listed(&[("own", "Ben"), ("kid", "Kid")]));
    s.sync();
    assert!(matches!(s.stack.last(), Some(Screen::Profiles(_))));
    assert!(s.take_action().is_none());
    finish_motion(&mut s);
    // Focus moves over the drawn grid.
    draw(&mut s);
    bus.drain();
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    s.handle_menu(MenuEvent::Confirm);
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));
    assert!(!sets_profile(&bus.drain()), "Remember was off");
    assert_eq!(s.profiles.last_pick("aa11"), Some("kid"));

    finish_motion(&mut s);
    s.session_ended(pf_client_core::connect::ConnectOutcome::Ended(None));
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", listed(&[("own", "Ben"), ("kid", "Kid")]));
    s.sync();
    finish_motion(&mut s);
    draw(&mut s);
    s.handle_menu(MenuEvent::Confirm);
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())), "Kid leads");
}

/// Remember on the picker saves the pick; the next connect plays as it unasked.
#[test]
fn remember_on_the_picker_saves_the_pick() {
    let (mut s, console, bus, row) = asking(None);
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", listed(&[("own", "Ben"), ("kid", "Kid")]));
    s.sync();
    finish_motion(&mut s);
    draw(&mut s);
    bus.drain();
    // Down from the circles reaches the switch.
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Confirm);
    draw(&mut s);
    s.handle_menu(MenuEvent::Move(MenuDir::Up));
    s.handle_menu(MenuEvent::Confirm);
    let played = launched_as(&mut s).flatten().expect("a circle plays");
    let name = if played == "own" { "Ben" } else { "Kid" };
    assert!(bus.drain().contains(&ConsoleCmd::SetProfile {
        key: "aa11".into(),
        profile: pick(&played, name),
    }));
}

/// A pick saved without Remember is never applied unasked: the picker comes up, led by it.
#[test]
fn an_unremembered_pick_asks_and_leads() {
    let (mut s, console, bus, row) = asking(old_pick("kid", "Kid"));
    assert_eq!(ConnectIntent::to_host(&row, None).profile, None);
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", listed(&[("own", "Ben"), ("kid", "Kid")]));
    bus.drain();
    s.sync();
    assert!(matches!(s.stack.last(), Some(Screen::Profiles(_))));
    assert!(!sets_profile(&bus.drain()), "asking clears nothing");
    finish_motion(&mut s);
    draw(&mut s);
    s.handle_menu(MenuEvent::Confirm);
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));
    assert!(bus.drain().contains(&ConsoleCmd::SetProfile {
        key: "aa11".into(),
        profile: None,
    }));
}

fn asks_list(sent: &[ConsoleCmd]) -> bool {
    (sent.iter()).any(|c| matches!(c, ConsoleCmd::FetchProfiles { .. }))
}

/// A pick the box drops between its list and the dial: the list is read again, and the
/// card forgets the pick once the list no longer has it. A second miss asks no more.
#[test]
fn a_profile_gone_at_the_dial_is_forgotten_once_the_list_drops_it() {
    let (mut s, console, bus, row) = asking(pick("kid", "Kid"));
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", listed(&[("own", "Ben"), ("kid", "Kid")]));
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));
    bus.drain();
    s.session_ended(gone(
        "That profile is no longer on this host. Pick another one.",
    ));
    let sent = bus.drain();
    assert!(!sets_profile(&sent), "the list settles it first");
    assert!(asks_list(&sent));
    console.set_profiles("aa11", listed(&[("own", "Ben")]));
    s.sync();
    assert!(bus.drain().contains(&ConsoleCmd::SetProfile {
        key: "aa11".into(),
        profile: None,
    }));
    assert_eq!(launched_as(&mut s), Some(Some("own".into())));
    s.session_ended(gone("gone again"));
    assert!(
        !asks_list(&bus.drain()),
        "the second miss does not ask again"
    );
}

/// Back on the second ask drops it whole: the next connect may ask once more.
#[test]
fn a_cancelled_second_ask_leaves_the_next_connect_armed() {
    let (mut s, console, bus, row) = asking(pick("kid", "Kid"));
    let both = || listed(&[("own", "Ben"), ("kid", "Kid")]);
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", both());
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));
    s.session_ended(gone("gone"));
    assert!(s.connect.asking().is_some(), "the second ask");
    s.handle_menu(MenuEvent::Back);
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", both());
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));
    bus.drain();
    s.session_ended(gone("gone"));
    assert!(asks_list(&bus.drain()), "the next connect asks once more");
}

/// A saved pick still listed dials as it; a single profile dials as that one.
#[test]
fn a_listed_pick_or_a_lone_profile_dials_at_once() {
    let (mut s, console, _bus, row) = asking(pick("kid", "Kid"));
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", listed(&[("own", "Ben"), ("kid", "Kid")]));
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));

    let (mut s, console, _bus, row) = asking(None);
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", listed(&[("own", "Ben")]));
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("own".into())));
}

/// A gone pick raises the picker with its line and stays saved until a pick replaces it. A
/// box without profiles, or with an empty list, sends none and keeps the pick.
#[test]
fn a_gone_pick_asks_again_and_no_profiles_sends_none() {
    let (mut s, console, bus, row) = asking(pick("theo", "Theo"));
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", listed(&[("own", "Ben"), ("kid", "Kid")]));
    bus.drain();
    s.sync();
    assert!(matches!(s.stack.last(), Some(Screen::Profiles(_))));
    assert!(!sets_profile(&bus.drain()), "the picker forgets nothing");

    for answer in [ProfilesAnswer::NoProfiles, listed(&[])] {
        let (mut s, console, bus, row) = asking(pick("theo", "Theo"));
        s.start_connect(ConnectIntent::to_host(&row, None));
        console.set_profiles("aa11", answer);
        bus.drain();
        s.sync();
        assert_eq!(launched_as(&mut s), Some(None));
        assert!(!sets_profile(&bus.drain()), "the pick stays");
    }
}

/// The legacy seat is preselected and saved without a picker.
#[test]
fn a_legacy_seat_is_picked_and_saved() {
    let (mut s, console, bus, row) = asking(None);
    s.start_connect(ConnectIntent::to_host(&row, None));
    let ProfilesAnswer::Listed(mut l) = listed(&[("own", "Ben"), ("kid", "Kid")]) else {
        unreachable!()
    };
    l[1].legacy_seat = true;
    console.set_profiles("aa11", ProfilesAnswer::Listed(l));
    bus.drain();
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));
    assert!(bus.drain().contains(&ConsoleCmd::SetProfile {
        key: "aa11".into(),
        profile: pick("kid", "Kid"),
    }));
}

/// No answer in time, or a failed one, dials with the card's pick and keeps it: never a dead
/// end.
#[test]
fn a_silent_or_failed_host_dials_with_the_cards_pick() {
    let (mut s, _console, _bus, row) = asking(pick("kid", "Kid"));
    s.start_connect(ConnectIntent::to_host(&row, None));
    s.fake_clock = Some((10.0 + ASKING_CARD_AFTER, 0.0));
    s.sync();
    assert!(s.connect.card().is_some(), "a slow list puts the card up");
    s.fake_clock = Some((10.0 + PROFILES_WAIT, 0.0));
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));

    let (mut s, console, bus, row) = asking(pick("kid", "Kid"));
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles(
        "aa11",
        ProfilesAnswer::Failed("couldn't reach the host".into()),
    );
    bus.drain();
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));
    assert!(!sets_profile(&bus.drain()), "the pick stays");

    // A pick never remembered is not the card's to send.
    let (mut s, console, _bus, row) = asking(old_pick("kid", "Kid"));
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", ProfilesAnswer::Failed("down".into()));
    s.sync();
    assert_eq!(launched_as(&mut s), Some(None));
}

/// A host that can't answer never gets asked: the connect dials as before.
#[test]
fn a_host_without_profile_support_dials_at_once() {
    let (mut s, _console, bus, row) = asking(pick("kid", "Kid"));
    s.profiles = crate::screens::profiles::ProfileBook::new(false);
    bus.drain();
    s.start_connect(ConnectIntent::to_host(&row, None));
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));
    assert!(!bus
        .drain()
        .iter()
        .any(|c| matches!(c, ConsoleCmd::FetchProfiles { .. })));
}

pub(super) fn seated(state: SeatState, detail: Option<&str>) -> ProfilesAnswer {
    let ProfilesAnswer::Listed(mut l) = listed(&[("own", "Ben"), ("kid", "Kid")]) else {
        unreachable!()
    };
    l[1].seat = Some(Seat {
        state,
        detail: detail.map(Into::into),
        ..Default::default()
    });
    ProfilesAnswer::Listed(l)
}

fn woke(row: &HostRow) -> ConsoleCmd {
    ConsoleCmd::WakeProfile {
        addr: row.addr.clone(),
        mgmt: row.mgmt_port,
        fp_hex: "aa11".into(),
        id: "kid".into(),
    }
}

fn polled(bus: &ConsoleBus) -> bool {
    bus.drain()
        .iter()
        .any(|c| matches!(c, ConsoleCmd::FetchProfiles { fp_hex, .. } if fp_hex == "aa11"))
}

/// A stopped seat is woken, then the list is read every `SEAT_POLL` until it is ready.
#[test]
fn a_stopped_seat_is_woken_and_waited_for_before_the_dial() {
    let (mut s, console, bus, row) = asking(pick("kid", "Kid"));
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", seated(SeatState::Stopped, None));
    bus.drain();
    s.sync();
    assert!(s.take_action().is_none(), "a stopped seat is not dialed");
    assert!(bus.drain().contains(&woke(&row)));
    assert!(!s.at_root(), "the wait holds input");

    s.fake_clock = Some((10.0 + SEAT_POLL, 0.0));
    s.sync();
    assert!(polled(&bus));
    console.set_profiles("aa11", seated(SeatState::Starting, Some("Signing in")));
    s.sync();
    assert!(s.take_action().is_none());
    let wait = s.connect.seat_wait().expect("still waiting");
    assert_eq!(wait.detail.as_deref(), Some("Signing in"));

    s.fake_clock = Some((10.0 + 2.0 * SEAT_POLL, 0.0));
    s.sync();
    assert!(polled(&bus));
    console.set_profiles("aa11", seated(SeatState::Ready, None));
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));
    assert!(s.connect.seat_wait().is_none());
}

/// A starting seat is not woken again; an occupied one is dialed as it is.
#[test]
fn a_starting_seat_waits_and_an_occupied_one_dials() {
    let (mut s, console, bus, row) = asking(pick("kid", "Kid"));
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", seated(SeatState::Starting, Some("Setting up")));
    bus.drain();
    s.sync();
    assert!(s.take_action().is_none());
    assert!(!bus.drain().contains(&woke(&row)));
    assert_eq!(
        s.connect.seat_wait().and_then(|w| w.detail.as_deref()),
        Some("Setting up")
    );
    s.fake_clock = Some((10.0 + SEAT_POLL, 0.0));
    console.set_profiles("aa11", seated(SeatState::Occupied, None));
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));
}

/// Cancel, by Back or by a click on the hint, drops the wait: nothing dials, nothing polls.
#[test]
fn cancel_leaves_the_wait_without_a_dial() {
    for by_click in [false, true] {
        let (mut s, console, bus, row) = asking(pick("kid", "Kid"));
        s.start_connect(ConnectIntent::to_host(&row, None));
        console.set_profiles("aa11", seated(SeatState::Stopped, None));
        s.sync();
        assert!(s.connect.seat_wait().is_some());
        if by_click {
            let fonts = crate::theme::build_fonts().unwrap();
            let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
            s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
            let (_, rect) = *s
                .hint_rects()
                .iter()
                .find(|(key, _)| *key == crate::glyphs::HintKey::Back)
                .expect("the wait draws a Cancel");
            assert!(s.pointer(crate::pointer::Pointer {
                x: f64::from(rect.center_x()),
                y: f64::from(rect.center_y()),
                kind: crate::pointer::PointerKind::Press,
            }));
        } else {
            s.handle_menu(MenuEvent::Back);
        }
        assert!(s.connect.seat_wait().is_none(), "by_click = {by_click}");
        bus.drain();
        s.fake_clock = Some((10.0 + 2.0 * SEAT_POLL, 0.0));
        console.set_profiles("aa11", seated(SeatState::Ready, None));
        s.sync();
        assert!(s.take_action().is_none() && !polled(&bus));
    }
}

/// A seat that can't play says why and does not dial, at the gate or mid-wait.
#[test]
fn an_unavailable_seat_shows_its_line_and_stops() {
    let (mut s, console, _bus, row) = asking(pick("kid", "Kid"));
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles(
        "aa11",
        seated(SeatState::Unavailable, Some("Seats are off.")),
    );
    s.sync();
    assert!(s.take_action().is_none() && s.connect.seat_wait().is_none());
    assert_eq!(
        s.toast.as_ref().map(|t| t.text.as_str()),
        Some("Seats are off.")
    );

    let (mut s, console, _bus, row) = asking(pick("kid", "Kid"));
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", seated(SeatState::Starting, None));
    s.sync();
    s.fake_clock = Some((10.0 + SEAT_POLL, 0.0));
    console.set_profiles(
        "aa11",
        seated(SeatState::Unavailable, Some("Sign-in failed.")),
    );
    s.sync();
    assert!(s.take_action().is_none() && s.connect.seat_wait().is_none());
    assert_eq!(
        s.toast.as_ref().map(|t| t.text.as_str()),
        Some("Sign-in failed.")
    );
}

/// A pick made on the picker goes through the same gate.
#[test]
fn a_picked_stopped_seat_is_woken() {
    let (mut s, console, bus, row) = asking(None);
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", seated(SeatState::Stopped, None));
    s.sync();
    assert!(matches!(s.stack.last(), Some(Screen::Profiles(_))));
    finish_motion(&mut s);
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    s.render(surface.canvas(), 1280, 800, &fonts, None, None, &[]);
    bus.drain();
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    s.handle_menu(MenuEvent::Confirm);
    assert!(s.take_action().is_none(), "the seat is not up yet");
    assert!(bus.drain().contains(&woke(&row)));
    assert!(s.connect.seat_wait().is_some());
}

/// Switch profile's list arrives through the shell, keyed on the host, and the book keeps it.
#[test]
fn the_switch_screen_takes_its_hosts_answer() {
    let (mut s, console, _bus, row) = asking(pick("kid", "Kid"));
    let screen = crate::screens::profiles::ProfilesScreen::switch(&row, &s.profiles).unwrap();
    s.push_screen(Screen::Profiles(crate::view::Hosted::of(screen)));
    console.set_profiles("bb22", listed(&[("x", "Other")]));
    s.sync();
    assert!(matches!(s.stack.last(), Some(Screen::Profiles(p)) if p.waiting()));
    console.set_profiles("aa11", listed(&[("own", "Ben"), ("kid", "Kid")]));
    s.sync();
    assert!(matches!(s.stack.last(), Some(Screen::Profiles(p)) if !p.waiting()));
    assert_eq!(s.profiles.listed("aa11").map(<[_]>::len), Some(2));
}

/// A card the row rests on is asked for its profiles with its games; the answer nobody
/// waits on goes into the book, and the card offers who plays.
#[test]
fn a_resting_card_learns_its_profiles() {
    let (mut s, console, bus, row) = asking(None);
    s.sync();
    let sent = bus.drain();
    let asks = |cmds: &[ConsoleCmd]| {
        cmds.iter()
            .filter(|c| matches!(c, ConsoleCmd::FetchProfiles { fp_hex, .. } if fp_hex == "aa11"))
            .count()
    };
    assert_eq!(asks(&sent), 1, "{sent:?}");
    assert!(!s.profiles.choice(&row));
    console.set_profiles("aa11", listed(&[("own", "Ben"), ("kid", "Kid")]));
    s.sync();
    assert!(s.profiles.choice(&row));
    assert!(s.profiles.asked().is_empty());
}

fn pictures_asked(bus: &ConsoleBus) -> Vec<String> {
    let cmds = bus.drain().into_iter();
    cmds.filter_map(|c| match c {
        ConsoleCmd::FetchAvatar { url, .. } => Some(url),
        _ => None,
    })
    .collect()
}

/// A saved pick's picture is asked for once. One that never came is asked again when the host
/// next lists its profiles; one that came, even as bytes that won't decode, is not.
#[test]
fn a_picture_is_asked_for_once_until_the_host_lists_again() {
    let saved = ProfilePick {
        avatar: Some("/kid?v=1".into()),
        ..pick("kid", "Kid").unwrap()
    };
    let (mut s, console, bus, _row) = asking(Some(saved));
    assert_eq!(pictures_asked(&bus), ["/kid?v=1"]);
    s.sync();
    assert!(pictures_asked(&bus).is_empty());

    let ProfilesAnswer::Listed(mut rows) = listed(&[("own", "Ben"), ("kid", "Kid")]) else {
        unreachable!()
    };
    rows[0].avatar = Some("/own?v=1".into());
    rows[1].avatar = Some("/kid?v=1".into());
    console.set_profiles("aa11", ProfilesAnswer::Listed(rows));
    s.sync();
    let mut asked = pictures_asked(&bus);
    asked.sort();
    assert_eq!(asked, ["/kid?v=1", "/own?v=1"]);

    console.set_avatar("/kid?v=1", vec![1, 2, 3]);
    s.sync();
    s.profiles.ask("aa11");
    console.set_profiles("aa11", listed(&[("own", "Ben")]));
    s.sync();
    assert!(pictures_asked(&bus).is_empty());
}

fn library_fetches(bus: &ConsoleBus) -> usize {
    let cmds = bus.drain().into_iter();
    cmds.filter(|c| matches!(c, ConsoleCmd::FetchLibrary { .. }))
        .count()
}

/// The games under a card are its remembered profile's: a new remembered pick asks again, and
/// a pick never remembered is no pick the console plays as.
#[test]
fn a_new_remembered_pick_reloads_the_games_under_the_card() {
    let (mut s, console, bus, mut row) = asking(None);
    bus.drain();
    let mut rows = hosts();
    rows[0].profile = pick("kid", "Kid");
    console.set_hosts(rows.clone());
    s.sync();
    assert_eq!(library_fetches(&bus), 1);
    s.sync();
    assert_eq!(library_fetches(&bus), 0, "asked once");
    row.profile = old_pick("kid", "Kid");
    rows[0] = row;
    console.set_hosts(rows);
    s.sync();
    assert_eq!(library_fetches(&bus), 1, "back to the box's games");
}

/// A Games root follows its card's remembered pick, once the stream under it is over.
#[test]
fn a_games_root_follows_the_remembered_pick_after_the_stream() {
    let row = hosts().remove(0);
    let (mut s, console, _library) = shell(vec![Screen::Library(LibraryScreen::new(&row))]);
    s.sync();
    s.bus.drain();
    let mut rows = hosts();
    rows[0].profile = pick("kid", "Kid");
    console.set_hosts(rows.clone());
    s.in_stream = true;
    s.sync();
    assert_eq!(library_fetches(&s.bus), 0, "the stream's shelf stays");
    s.in_stream = false;
    s.sync();
    assert_eq!(library_fetches(&s.bus), 1);
    assert!(matches!(s.stack.as_slice(), [Screen::Library(l)] if l.shelf_of(&rows[0])));
    s.sync();
    assert_eq!(library_fetches(&s.bus), 0, "asked once");
}

/// A connect that ends over a Games root whose card remembers another profile by now leaves no
/// frame with the shelf of the last one.
#[test]
fn a_games_root_follows_the_remembered_pick_in_the_call_that_ends_the_connect() {
    let row = hosts().remove(0);
    let (mut s, console, _library) = shell(vec![Screen::Library(LibraryScreen::new(&row))]);
    s.fake_clock = Some((10.0, 0.0));
    s.sync();
    s.connect_step(crate::core::connect::Event::Press {
        intent: Box::new(ConnectIntent::to_host(&row, None)),
        ask: crate::screens::ProfileAsk::of(&row),
        relist: Some("No such profile.".into()),
    });
    s.bus.drain();
    let mut rows = hosts();
    rows[0].profile = pick("kid", "Kid");
    console.set_hosts(rows.clone());
    s.sync();
    assert_eq!(
        library_fetches(&s.bus),
        0,
        "the shelf under a connect stays"
    );
    console.set_profiles("aa11", ProfilesAnswer::Failed("busy".into()));
    s.sync();
    assert!(!s.dialing(), "the refusal stands");
    assert!(matches!(s.stack.as_slice(), [Screen::Library(l)] if l.shelf_of(&rows[0])));
    assert_eq!(library_fetches(&s.bus), 1);
}

/// Under a field already up, the ask's card is up at once, and the dial's card keeps it.
#[test]
fn a_covered_connect_keeps_its_card_through_the_ask() {
    let (mut s, console, _bus, row) = asking(pick("kid", "Kid"));
    s.start_connect_covered(ConnectIntent::to_host(&row, None));
    assert_eq!(s.connect.card().map(|c| c.appear), Some(1.0));
    assert!(s.connect.asking().is_some(), "the ask still comes first");
    draw(&mut s);
    console.set_profiles("aa11", listed(&[("kid", "Kid")]));
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("kid".into())));
    assert_eq!(s.connect.card().map(|c| c.appear), Some(1.0));
}

/// A split screen whose left side plays on host `aa11` as Kid; the shell is the right side's
/// console, with controller 2 on it.
fn split_beside_kid(s: &mut Shell) -> pf_client_core::sides::SideId {
    use crate::screens::map::Plays;
    use pf_client_core::sides::{Sides, Who};
    let mut sides = Sides::new(4);
    sides.came_into_use(1);
    sides.came_into_use(2);
    let left = sides.keyboard();
    let right = sides.open(Who::Pad(2)).unwrap();
    let plays = |side| {
        (side == left).then(|| Plays {
            host: "Battlestation".into(),
            fp_hex: "aa11".into(),
            profile_id: Some("kid".into()),
            ..Plays::default()
        })
    };
    s.set_sides(&sides, right, plays);
    left
}

/// `ids` listed, each profile on a seat of its own: a box's door.
pub(super) fn on_seats(ids: &[(&str, &str)]) -> ProfilesAnswer {
    let ProfilesAnswer::Listed(rows) = listed(ids) else {
        unreachable!()
    };
    let seat = Some(Seat::default());
    ProfilesAnswer::Listed(
        rows.into_iter()
            .map(|p| ListedProfile {
                seat: seat.clone(),
                ..p
            })
            .collect(),
    )
}

/// A host whose profiles all play on its own desktop has no second seat: the right side's
/// controller moves to the left side, which plays there, and nothing dials.
#[test]
fn a_host_without_a_second_seat_joins_the_side_that_plays_on_it() {
    use pf_client_core::sides::{MapAction, Who};
    let (mut s, console, _bus, row) = asking(pick("own", "Ben"));
    let left = split_beside_kid(&mut s);
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", listed(&[("kid", "Kid"), ("own", "Ben")]));
    s.sync();
    assert_eq!(launched_as(&mut s), None, "nothing dials");
    assert!(!matches!(s.stack.last(), Some(Screen::Profiles(_))));
    assert_eq!(
        s.take_map_action(),
        Some(MapAction::Move(Who::Pad(2), left))
    );
    assert_eq!(s.take_map_action(), None, "the keyboard stays on the left");
}

/// The desktop of a host another side plays on names that side first, whether OK joins it or the
/// host's list offers this device a second seat. With one side no card names any.
#[test]
fn a_desktop_names_the_side_that_plays_on_its_host() {
    let (mut s, _console, _bus, _row) = asking(None);
    let said = |s: &mut Shell| {
        draw(s);
        s.focus_announcement().unwrap_or_default()
    };
    let alone = said(&mut s);
    assert_eq!(alone, "Desktop, Online");
    split_beside_kid(&mut s);
    let named = alone.replacen(", ", ", Left side \u{b7} ", 1);
    assert_eq!(said(&mut s), named);
    s.profiles
        .learn("aa11", &on_seats(&[("kid", "Kid"), ("own", "Ben")]));
    assert_eq!(said(&mut s), named, "a second seat hides nothing");
}

/// A side plays from its host's answer, which is when the run loop tells the other sides: its
/// connect card is still up then, waiting for the first picture.
#[test]
fn a_side_plays_from_the_hosts_answer() {
    use pf_client_core::connect::ConnectOutcome;
    use pf_client_core::console::SessionPhase;
    let (mut s, console, _bus, row) = asking(pick("own", "Ben"));
    s.pictures = true;
    let game = Some(("steam:1", "Aurora Drift"));
    s.start_connect(ConnectIntent::to_host(&row, game));
    console.set_profiles("aa11", listed(&[("kid", "Kid"), ("own", "Ben")]));
    s.sync();
    assert_eq!(launched_as(&mut s), Some(Some("own".into())));
    assert!(s.plays().is_none(), "no answer yet");
    s.session_phase(SessionPhase::Streaming);
    assert!(!s.in_stream, "the card waits for the first picture");
    let plays = s.plays().expect("it plays");
    assert_eq!(plays.fp_hex, "aa11");
    assert_eq!(plays.profile_id.as_deref(), Some("own"));
    assert_eq!(plays.game.as_deref(), Some("Aurora Drift"));
    assert_eq!(plays.app_id.as_deref(), Some("steam:1"), "its picture");
    s.session_ended(ConnectOutcome::Ended(None));
    assert!(s.plays().is_none(), "the stream is over");
}

/// A stream that fails before its first picture while another side plays offers that side: its
/// row moves everyone here there and closes this side, and no toast says the failure twice. An
/// end, a stream that played, or a screen of one side keeps the toast alone.
#[test]
fn a_failed_second_stream_offers_to_join_the_side_that_plays() {
    use pf_client_core::connect::ConnectOutcome;
    use pf_client_core::sides::{MapAction, Who};
    let failed = || ConnectOutcome::ConnectFailed("no decoder".into());
    let (mut s, _console, _bus, _row) = asking(None);
    let depth = s.stack.len();
    s.session_ended(failed());
    assert_eq!(s.stack.len(), depth, "one side: the toast alone");
    let left = split_beside_kid(&mut s);
    let here = s.split.as_ref().map(|split| split.this).unwrap();
    s.session_ended(ConnectOutcome::Ended(None));
    assert_eq!(s.stack.len(), depth, "an end is no failure");
    s.in_stream = true;
    s.session_ended(failed());
    assert_eq!(s.stack.len(), depth, "a stream that played dropped");
    s.toast = None;
    s.session_ended(failed());
    assert!(matches!(s.stack.last(), Some(Screen::Prompt(_))));
    assert!(s.toast.is_none(), "the question says the failure, no toast");
    finish_motion(&mut s);
    draw(&mut s);
    let say = s.focus_announcement().unwrap_or_default();
    assert!(say.ends_with("Left side"), "{say}");
    s.handle_menu(MenuEvent::Confirm);
    assert_eq!(
        s.take_map_action(),
        Some(MapAction::Move(Who::Pad(2), left))
    );
    assert_eq!(s.take_map_action(), Some(MapAction::Close(here)));
    assert_eq!(s.take_map_action(), None);
}

/// A door asks who plays even with a pick remembered: the profile the left side plays as is
/// marked and can't be picked, and the side that streams names its own profile in a call for
/// its seat while the screen is split, and no profile once it is whole.
#[test]
fn a_door_asks_who_plays_with_the_profile_in_use_marked() {
    let (mut s, console, bus, row) = asking(pick("kid", "Kid"));
    split_beside_kid(&mut s);
    s.start_connect(ConnectIntent::to_host(&row, None));
    console.set_profiles("aa11", on_seats(&[("kid", "Kid"), ("own", "Ben")]));
    s.sync();
    assert_eq!(
        launched_as(&mut s),
        None,
        "Kid, remembered and in use, is not applied"
    );
    assert!(matches!(s.stack.last(), Some(Screen::Profiles(_))));
    finish_motion(&mut s);
    draw(&mut s);
    // Ben leads; Kid beside him plays on the left.
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    let say = s.focus_announcement().unwrap_or_default();
    assert!(say.contains(pf_l10n::console::console_side_left()), "{say}");
    s.handle_menu(MenuEvent::Confirm);
    assert_eq!(launched_as(&mut s), None, "Kid can't be picked here");
    s.handle_menu(MenuEvent::Move(MenuDir::Left));
    s.handle_menu(MenuEvent::Confirm);
    assert_eq!(launched_as(&mut s), Some(Some("own".into())));

    s.session_phase(pf_client_core::console::SessionPhase::Streaming);
    s.first_picture();
    let end = || ConsoleCmd::EndGame {
        addr: row.addr.clone(),
        mgmt: row.mgmt_port,
        fp_hex: "aa11".into(),
        app_id: "steam:570".into(),
        title: "Dota 2".into(),
        profile: None,
    };
    let sent = |bus: &ConsoleBus| {
        bus.drain().into_iter().find_map(|c| match c {
            ConsoleCmd::EndGame { profile, .. } => Some(profile),
            _ => None,
        })
    };
    bus.drain();
    s.send_cmd(end());
    assert_eq!(
        sent(&bus),
        Some(Some("own".into())),
        "split: the side's profile"
    );
    let mut whole = pf_client_core::sides::Sides::new(4);
    whole.came_into_use(2);
    s.set_sides(&whole, whole.keyboard(), |_| None);
    s.send_cmd(end());
    assert_eq!(sent(&bus), Some(None), "one side: no name");
}
