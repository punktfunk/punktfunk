//! A host's page and what it leads to, as a person sees them: under the bar and over the legend.

use super::home::{settle, with_titles};
use super::*;
use crate::model::{HostAction, PresetChip};
use crate::screens::card_menu::CardMenu;
use crate::screens::home::tests::gallery::{self, Pictures};
use pf_client_core::display_targets::{DisplayTarget, Role, RoleInfo, Target, Targets};

/// A host that has all that a host can have, and runs a title of [`gallery`]'s.
pub(super) fn full(d: &Dump) -> (Shell, ConsoleShared) {
    let (s, console) = with_titles(d, &[]);
    let mut all = s.hosts.clone();
    let act = |id: &str, label: &str, danger: bool, why: &str| HostAction {
        id: id.into(),
        label: label.into(),
        danger,
        available: why.is_empty(),
        unavailable_reason: why.into(),
    };
    let screen = |id: &str, label: &str| Target {
        id: id.into(),
        label: label.into(),
        mode: Some("3840x2160@120".into()),
        ..Target::default()
    };
    let hour = 3600;
    let h = &mut all[0];
    h.last_used = Some(*crate::screens::NOW_MS / 1000 - 2 * hour);
    h.running = "Harbour Lights".into();
    h.resume = Some(pf_client_core::library::ResumeGame {
        id: gallery::id(0),
        title: "Harbour Lights".into(),
    });
    h.clipboard_sync = true;
    h.bound_preset = Some(PresetChip {
        id: "p1".into(),
        name: "Sofa".into(),
        accent: None,
        bitrate_kbps: None,
        host_screen: None,
    });
    h.actions = vec![
        act("power.sleep", "Sleep host", false, ""),
        act("power.reboot", "Restart host", true, ""),
        act(
            "power.shutdown",
            "Shut down host",
            true,
            "A backup is running",
        ),
    ];
    h.screens = Some(Targets {
        host_default: DisplayTarget::Own,
        yours: Some(DisplayTarget::Own),
        may_choose: true,
        role: Some(RoleInfo {
            yours: None,
            host_default: Role::Only,
            offered: Role::ALL.to_vec(),
        }),
        targets: vec![
            screen("own", "Own screen"),
            screen("DP-1", "Desk monitor"),
            screen("HDMI-A-1", "Living room TV"),
        ],
        ..Targets::default()
    });
    console.set_hosts(all);
    (s, console)
}

/// `hosts`, the first of which has `n` monitors more: more than its page has room for.
pub(super) fn with_monitors(hosts: &[HostRow], n: usize) -> Vec<HostRow> {
    let mut hosts = hosts.to_vec();
    let screens = &mut hosts[0].screens.as_mut().expect("its screens").targets;
    let last = screens.last().expect("a screen").clone();
    screens.extend((1..=n).map(|i| Target {
        id: format!("DP-{}", i + 1),
        label: format!("Monitor {i}"),
        ..last.clone()
    }));
    hosts
}

/// The shell with its motion over, and one frame of it kept.
fn save(s: &mut Shell, d: &Dump, name: &str) {
    let blind = Dump::blind((d.w, d.h), d.scale);
    settle(s, &blind, &mut Pictures::default());
    let mut surface = d.surface();
    super::bar::draw(s, d, &mut surface, 2);
    d.save(&mut surface, name);
}

fn go(s: &mut Shell, dirs: &[MenuDir]) {
    for dir in dirs {
        s.handle_menu(MenuEvent::Move(*dir));
        super::bar::settle(s);
    }
}

fn confirm(s: &mut Shell) {
    s.handle_menu(MenuEvent::Confirm);
    super::bar::settle(s);
}

/// A pad alone runs the speed test from the host's page and comes back to the row it left. A host that
/// stops answering says so and is asked again, and a result that comes after Back opens nothing.
#[test]
fn a_pad_runs_the_speed_test_from_the_hosts_page() {
    use MenuDir::{Down, Left, Right};
    let d = Dump::blind((1280, 800), None);
    let (mut s, console) = full(&d);
    s.sync();
    let page = CardMenu::host_details(&s.hosts[0]);
    let key = s.hosts[0].key.clone();
    s.push_screen(Screen::CardMenu(Hosted::of(page)));
    super::bar::settle(&mut s);
    go(&mut s, &[Left, Down, Down, Right]);
    // The page's own row, and what the bar has.
    let on = |s: &mut Shell| {
        let page = match s.stack.last_mut() {
            Some(Screen::CardMenu(m)) => m.tree().focused(),
            Some(Screen::SpeedTest(t)) => t.tree().focused(),
            _ => None,
        };
        page.map(|on| on.0)
    };
    // Right goes to the row beside the section, and the test is over that one.
    let mut rows = vec![on(&mut s)];
    while rows.last().unwrap().as_deref() != Some("SpeedTest") {
        go(&mut s, &[MenuDir::Up]);
        rows.push(on(&mut s));
        assert!(rows.len() < 8, "{rows:?}");
    }
    let row = on(&mut s);
    let asked = |s: &mut Shell| {
        let all = s.bus.drain().into_iter();
        all.filter(|c| matches!(c, ConsoleCmd::SpeedTest { key: of, .. } if *of == key))
            .count()
    };
    asked(&mut s);

    confirm(&mut s);
    assert!(
        matches!(s.stack.last(), Some(Screen::SpeedTest(_))),
        "{row:?}"
    );
    assert_eq!(asked(&mut s), 1);
    assert_eq!(
        console.speed().map(|t| t.phase),
        Some(SpeedPhase::Connecting)
    );
    assert!(s.takeover().is_none(), "nothing stands over the page");
    console.advance_speed(&key, SpeedPhase::Progress { kbps: 300_000 });
    s.sync();
    super::bar::settle(&mut s);

    console.advance_speed(
        &key,
        SpeedPhase::Failed("The host stopped answering".into()),
    );
    s.sync();
    super::bar::settle(&mut s);
    assert_eq!(on(&mut s).as_deref(), Some("Again"));
    confirm(&mut s);
    assert_eq!(asked(&mut s), 1, "OK asks again");
    assert_eq!(
        console.speed().map(|t| t.phase),
        Some(SpeedPhase::Connecting)
    );

    s.handle_menu(MenuEvent::Back);
    super::bar::settle(&mut s);
    assert!(matches!(s.stack.last(), Some(Screen::CardMenu(m)) if m.is_page()));
    assert_eq!(on(&mut s), row, "back on the row that opened it");
    console.advance_speed(
        &key,
        SpeedPhase::Failed("The host stopped answering".into()),
    );
    s.sync();
    assert_eq!(console.speed(), None);
    assert!(matches!(s.stack.last(), Some(Screen::CardMenu(_))));
}

/// The page on top once `s` rests, by name, and that the focus plate stands in it.
fn on_top(s: &mut Shell) -> &'static str {
    super::bar::settle(s);
    let (name, tree) = match s.stack.last_mut() {
        Some(Screen::CardMenu(m)) if m.is_page() => ("host", m.tree()),
        Some(Screen::AddHost(p)) => ("add", p.tree()),
        Some(Screen::Pair(p)) => ("pair", p.tree()),
        Some(Screen::Unlock(p)) => ("unlock", p.tree()),
        Some(Screen::Profiles(p)) => ("who", p.tree()),
        Some(Screen::Home(_)) => return "home",
        _ => return "another",
    };
    assert!(tree.plate_rect().is_some(), "{name} shows no plate");
    name
}

/// Each way into a host's page, adding, pairing, the prompt for a PIN and who plays: a pad opens it with
/// the plate on it, and Back goes to where it was opened.
#[test]
fn every_way_in_leads_back_out() {
    use super::bar::{console, home, open, press};
    use crate::screens::pair::{Offer, Pair};
    use pf_client_core::connect::ConnectOutcome;
    use pf_client_core::console::SessionPhase;
    use pf_client_core::profiles::ListedProfile;
    let sheet = |s: &mut Shell, row: &str| {
        open(s, "host");
        assert!(s.picture.go_to(row), "{row}");
        super::bar::settle(s);
    };
    // Down the sections to the one with `row`, and OK on it.
    let on_row = |s: &mut Shell, row: &str| {
        go(s, &[MenuDir::Left]);
        for _ in 0..6 {
            let Some(Screen::CardMenu(m)) = s.stack.last_mut() else {
                panic!("{row} is on a host's page");
            };
            if m.tree().rect(row).is_some() {
                m.tree().focus_on(row, &mut |_, _| false);
                break;
            }
            go(s, &[MenuDir::Down]);
        }
        press(s, MenuEvent::Confirm);
    };
    let details = |s: &mut Shell| {
        let page = CardMenu::host_details(&s.hosts[0]);
        s.push_screen(Screen::CardMenu(Hosted::of(page)));
        assert_eq!(on_top(s), "host");
    };
    // A connect to a host whose people are `who`.
    let connect = |s: &mut Shell, who: &[&str]| {
        let person = |name: &&str| ListedProfile {
            id: (*name).into(),
            display_name: (*name).into(),
            ..ListedProfile::default()
        };
        let who = ProfilesAnswer::Listed(who.iter().map(person).collect());
        s.start_connect(ConnectIntent::to_host(&s.hosts[0].clone(), None));
        s.console.set_profiles("aa11", who);
        s.sync();
        super::bar::settle(s);
    };
    type Way<'a> = (&'a str, &'a str, &'a dyn Fn(&mut Shell));
    let ways: [Way; 8] = [
        ("host", "home", &|s| {
            sheet(s, "host aa11");
            press(s, MenuEvent::Secondary);
            assert!(s.picture.go_to("Details"));
            press(s, MenuEvent::Confirm);
        }),
        ("add", "home", &|s| {
            sheet(s, "add");
            press(s, MenuEvent::Confirm);
        }),
        ("pair", "home", &|s| {
            sheet(s, "host 10.0.0.30:9777");
            press(s, MenuEvent::Confirm);
        }),
        ("add", "host", &|s| {
            details(s);
            on_row(s, "Edit");
        }),
        ("pair", "host", &|s| {
            details(s);
            on_row(s, "Pair");
        }),
        // The host no longer takes the pin this device holds for it.
        ("pair", "home", &|s| {
            connect(s, &["Mara"]);
            let said = "The host's identity changed.".into();
            s.session_phase(SessionPhase::Ended(ConnectOutcome::TrustRejected(said)));
        }),
        // What a link to a host that is not paired opens the console with.
        ("pair", "home", &|s| {
            let pair = Pair::new(&s.hosts[2], "deck", Offer::Any);
            s.stack.push(Screen::Pair(Hosted::of(pair)));
        }),
        ("who", "home", &|s| connect(s, &["Mara", "Kid"])),
    ];
    for (i, (page, from, way)) in ways.into_iter().enumerate() {
        let (mut s, _console) = console(home(), 1);
        super::bar::settle(&mut s);
        way(&mut s);
        assert_eq!(on_top(&mut s), page, "way {i}");
        press(&mut s, MenuEvent::Back);
        assert_eq!(on_top(&mut s), from, "way {i}");
    }
}

/// Every page here, for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_host_pages() {
    use MenuDir::{Down, Right};
    let d = Dump::from_env((1280, 800));
    let (mut s, _console) = full(&d);
    s.sync();
    let page = CardMenu::host_details(&s.hosts[0]);
    s.push_screen(Screen::CardMenu(Hosted::of(page)));
    save(&mut s, &d, "host-overview");
    // The sections are a list at the left, or a strip over the rows on a narrow screen.
    let (along, into) = match d.w > d.h {
        true => (Down, Right),
        false => (Right, Down),
    };
    for (name, down) in [
        ("stream", 0),
        ("connection", 3),
        ("power", 2),
        ("device", 3),
    ] {
        if let Some(Screen::CardMenu(m)) = s.stack.last_mut() {
            m.tree().focus_on("sections", &mut |_, _| false);
        }
        go(&mut s, &[along, into]);
        go(&mut s, &vec![Down; down]);
        if name == "device" {
            s.handle_menu(MenuEvent::Confirm);
        }
        save(&mut s, &d, &format!("host-{name}"));
    }
}

/// Adding a host and editing one, before a field is open and while it is typed into, for a look.
#[test]
#[ignore]
fn dump_add_host() {
    use crate::screens::add_host::AddHost;
    use pf_client_core::trust::AddrRow;
    let d = Dump::from_env((1280, 800));
    let (mut s, console) = full(&d);
    s.sync();
    s.push_screen(Screen::AddHost(Hosted::of(AddHost::new())));
    save(&mut s, &d, "add-rest");
    s.handle_menu(MenuEvent::Confirm);
    super::bar::settle(&mut s);
    s.text_input("Den P");
    save(&mut s, &d, "add-typing");
    s.handle_menu(MenuEvent::Back);
    super::bar::settle(&mut s);
    s.handle_menu(MenuEvent::Back);
    super::bar::settle(&mut s);

    let mut all = s.hosts.clone();
    let addr = |addr: &str, in_use, added| AddrRow {
        addr: addr.into(),
        port: 9777,
        in_use,
        added,
    };
    all[0].keep_addr = true;
    all[0].addrs = vec![
        addr("192.168.1.20", true, false),
        addr("100.64.0.5", false, true),
        addr("den-pc.local", false, false),
    ];
    let edit = AddHost::edit(&all[0]);
    console.set_hosts(all);
    s.sync();
    s.push_screen(Screen::AddHost(Hosted::of(edit)));
    save(&mut s, &d, "edit-rest");
    go(&mut s, &[MenuDir::Down, MenuDir::Down]);
    s.handle_menu(MenuEvent::Confirm);
    save(&mut s, &d, "edit-address");
}

/// Pairing with a host that was found, from its first frame to a refusal, for a look.
#[test]
#[ignore]
fn dump_pair() {
    use crate::screens::pair::{Offer, Pair};
    let d = Dump::from_env((1280, 800));
    let (mut s, _console) = full(&d);
    s.sync();
    s.device.code = Some("4F2A 91C3 07BE D512".into());
    let found = HostRow {
        name: "workshop".into(),
        addr: "192.168.1.34".into(),
        saved: false,
        paired: false,
        ..s.hosts[0].clone()
    };
    s.push_screen(Screen::Pair(Hosted::of(Pair::new(
        &found,
        "deck",
        Offer::Any,
    ))));
    save(&mut s, &d, "pair-rest");
    go(&mut s, &[MenuDir::Down]);
    confirm(&mut s);
    save(&mut s, &d, "pair-device");
    s.handle_menu(MenuEvent::Back);
    super::bar::settle(&mut s);
    // Where the field stands under the rows there is nothing at the right.
    go(
        &mut s,
        &[MenuDir::Right, MenuDir::Down, MenuDir::Down, MenuDir::Right],
    );
    confirm(&mut s);
    s.text_input("47");
    save(&mut s, &d, "pair-typing");
    s.handle_menu(MenuEvent::Secondary);
    super::bar::settle(&mut s);
    save(&mut s, &d, "pair-asks");
    s.carry_out(vec![Effect::PairFailed("Wrong PIN".into())]);
    save(&mut s, &d, "pair-refused");
}

/// The prompt for a password and for a PIN, for a look.
#[test]
#[ignore]
fn dump_unlock() {
    use crate::screens::unlock::Unlock;
    let d = Dump::from_env((1280, 800));
    let (mut s, _console) = full(&d);
    s.sync();
    for (pin, name) in [(true, "unlock-pin"), (false, "unlock-password")] {
        let intent = ConnectIntent::to_host(&s.hosts[0], None);
        let of = ("Kid".into(), s.hosts[0].name.clone());
        let said = pin.then(|| "Wrong PIN.".to_string());
        s.push_screen(Screen::Unlock(Hosted::of(Unlock::new(
            intent, of, pin, said,
        ))));
        save(&mut s, &d, name);
        confirm(&mut s);
        s.text_input("246");
        save(&mut s, &d, &format!("{name}-typing"));
        s.handle_menu(MenuEvent::Back);
        super::bar::settle(&mut s);
        s.handle_menu(MenuEvent::Back);
        super::bar::settle(&mut s);
    }
}

/// The page that asks who plays: four people, thirty of them, the wait for them and a host that did not
/// answer, for a look.
#[test]
#[ignore]
fn dump_profiles() {
    use crate::model::ProfilesAnswer;
    use crate::screens::profiles::{ProfileBook, ProfilesScreen};
    use pf_client_core::profiles::{ListedProfile, UnlockNeed};
    let d = Dump::from_env((1280, 800));
    let (mut s, _console) = full(&d);
    s.sync();
    let person = |name: &str, accent: &str, unlock| ListedProfile {
        id: name.into(),
        display_name: name.into(),
        accent: Some(accent.into()),
        unlock,
        ..ListedProfile::default()
    };
    let four = || {
        let seat = r##"{"id":"Mara","display_name":"Mara","accent":"#7aa2ff",
            "seat":{"state":"ready","in_use":{"last_used_s":7200}}}"##;
        vec![
            serde_json::from_str(seat).unwrap(),
            person("Jonas Reed", "#f2a65a", UnlockNeed::None),
            person("Kid", "#58c08d", UnlockNeed::Pin),
            person("Guest", "#8a7cf6", UnlockNeed::None),
        ]
    };
    let many = (0..30).map(|i| person(&format!("Player {}", i + 1), "#58c08d", UnlockNeed::None));
    let asked = |s: &Shell, of: Vec<ListedProfile>, gone: Option<&str>| {
        let intent = ConnectIntent::to_host(&s.hosts[0], None);
        let ask = intent.ask.clone().expect("a paired host asks");
        ProfilesScreen::before(intent, ask, of, gone.map(String::from), None)
    };
    let switch = |s: &Shell, answer: Option<ProfilesAnswer>| {
        let mut page = ProfilesScreen::switch(&s.hosts[0], &ProfileBook::default()).unwrap();
        answer.into_iter().for_each(|a| page.set_answer(a));
        page
    };
    let failed = ProfilesAnswer::Failed("the host isn't answering".into());
    for (page, name) in [
        (asked(&s, four(), None), "who-four"),
        (asked(&s, four(), Some("Theo")), "who-gone"),
        (asked(&s, many.collect(), None), "who-thirty"),
        (
            switch(&s, Some(ProfilesAnswer::Listed(four()))),
            "who-switch",
        ),
        (switch(&s, None), "who-waits"),
        (switch(&s, Some(failed)), "who-failed"),
    ] {
        s.push_screen(Screen::Profiles(Hosted::of(page)));
        save(&mut s, &d, name);
        s.handle_menu(MenuEvent::Back);
        super::bar::settle(&mut s);
    }
}

/// The speed test in each of its states, for a look.
#[test]
#[ignore]
fn dump_speed_test() {
    let d = Dump::from_env((1280, 800));
    let (mut s, console) = full(&d);
    s.sync();
    let mut fx = Outbox::default();
    let page = crate::screens::speed_test::SpeedTest::open(&s.hosts[0], &mut fx);
    fx.push(page);
    s.apply(fx);
    let mut test = console.speed().expect("a test runs");
    test.phase = SpeedPhase::Measuring;
    // Samples on set seconds of a burst that is over, so that two pictures agree.
    let burst = [310, 520, 610, 700, 760, 810, 798, 842, 836, 850, 842];
    let at = |i: usize| i as f32 * 0.2;
    test.trace = burst
        .iter()
        .enumerate()
        .map(|(i, m)| (at(i), m * 1_000))
        .collect();
    test.trace_start = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(60));
    console.set_speed(Some(test.clone()));
    save(&mut s, &d, "speed-measuring");
    test.phase = SpeedPhase::Done {
        throughput_kbps: 842_000,
        wall: true,
        clean: Some(crate::model::CleanRound {
            rate_kbps: 421_000,
            loss_pct: 0.3,
            jitter_us: 1_200,
        }),
        recommended_kbps: 589_400,
        findings: vec![],
    };
    console.set_speed(Some(test.clone()));
    save(&mut s, &d, "speed-done");
    test.phase = SpeedPhase::Failed("The speed test didn't finish in time".into());
    test.trace.clear();
    console.set_speed(Some(test));
    save(&mut s, &d, "speed-failed");
}

/// The rows of a section that takes the place of another one arrive from the first one on, as in Settings.
#[test]
fn the_rows_of_another_section_arrive() {
    let d = Dump::probe((1280, 800), Some(1.0));
    let (mut s, _console) = full(&d);
    s.sync();
    let page = CardMenu::host_details(&s.hosts[0]);
    s.push_screen(Screen::CardMenu(Hosted::of(page)));
    super::bar::settle(&mut s);
    go(&mut s, &[MenuDir::Left, MenuDir::Down]);
    let mut surface = d.surface();
    // How many points of white words there are at the labels of the rows.
    let mut words = |s: &mut Shell| {
        super::bar::draw(s, &d, &mut surface, 1);
        let shot = surface.image_snapshot();
        let map = shot.peek_pixels().unwrap();
        let all = (120..700).flat_map(|y| (330..620).map(move |x| (x, y)));
        all.filter(|at| map.get_color(*at).g() > 200).count()
    };
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    let way: Vec<usize> = (0..60).map(|_| words(&mut s)).collect();
    let there = way[59];
    assert!(there > 200, "{way:?}");
    assert!(way[2] < there / 2, "they are there at once: {way:?}");
    let some = way
        .iter()
        .filter(|n| **n > there / 10 && **n < there * 9 / 10);
    assert!(some.count() >= 3, "one after the other: {way:?}");
}
