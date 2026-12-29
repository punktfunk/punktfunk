//! The bar over every page: one row of focus, and what stands at its right end.

use super::*;
use crate::model::ProfilesAnswer;
use pf_client_core::profiles::{ListedProfile, UnlockNeed};

/// A host's people, the third behind a password.
const PEOPLE: [(&str, &str); 4] = [
    ("Mara", "#5b8cff"),
    ("Jonas Reed", "#2fbf8f"),
    ("Kid", "#ff9f43"),
    ("Guest", "#8a7dff"),
];

fn people(n: usize) -> ProfilesAnswer {
    let row = |(name, accent): &(&str, &str)| ListedProfile {
        id: name.to_lowercase(),
        display_name: (*name).into(),
        accent: Some((*accent).into()),
        unlock: match *name {
            "Kid" => UnlockNeed::Password,
            _ => UnlockNeed::default(),
        },
        ..ListedProfile::default()
    };
    ProfilesAnswer::Listed(PEOPLE[..n].iter().map(row).collect())
}

/// A console on its first host, which has `n` people.
fn console(stack: Vec<Screen>, n: usize) -> (Shell, ConsoleShared) {
    fake_home();
    let console = ConsoleShared::default();
    let mut all = hosts();
    for (host, os) in all.iter_mut().zip(["windows", "", "linux"]) {
        host.os = os.into();
        host.id = host.saved.then(|| host.key.clone());
    }
    console.set_hosts(all);
    let mut opts = test_options();
    opts.profiles = true;
    let (library, bus) = (LibraryShared::default(), ConsoleBus::default());
    let mut s = Shell::new(console.clone(), library, bus, opts, stack).unwrap();
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    s.sync();
    console.set_profiles("aa11", people(n));
    s.sync();
    (s, console)
}

const PAD: &str = "Xbox Wireless Controller";

fn pad() -> PadInfo {
    PadInfo {
        name: PAD.into(),
        id: "one".into(),
        pref: GamepadPref::Xbox360,
        number: Some(1),
        forwarded: true,
        ..Default::default()
    }
}

/// Settled frames of `s` with a controller in use.
fn draw(s: &mut Shell, d: &Dump, surface: &mut skia_safe::Surface, frames: usize) {
    let fonts = crate::theme::build_fonts().unwrap();
    let pref = Some(GamepadPref::Xbox360);
    for _ in 0..frames {
        let (canvas, viewport) = (surface.canvas(), d.viewport());
        s.render_in(canvas, &viewport, &fonts, Some(PAD), pref, &[pad()]);
    }
}

/// [`draw`] on a surface that keeps no pixels.
fn settle(s: &mut Shell) {
    let (size, k) = match s.last_full {
        (0.0, _) => ((1280, 800), None),
        (w, h) => ((w as i32, h as i32), Some(s.last_k)),
    };
    let d = Dump::blind(size, k);
    draw(s, &d, &mut d.surface(), 40);
}

fn home() -> Vec<Screen> {
    vec![Screen::Home(HomeScreen::new())]
}

fn go(s: &mut Shell, dir: MenuDir) -> Option<String> {
    s.handle_menu(MenuEvent::Move(dir));
    settle(s);
    s.picture.on()
}

/// Up from a page goes into the bar, a step along it goes over the tabs and then the chips, and Down
/// goes back into the page. On a pushed page the chips take the step, and Back is still the page's.
#[test]
fn the_bar_is_one_row_of_focus() {
    let (mut s, _console) = console(home(), 2);
    settle(&mut s);
    assert!(!s.on_bar());
    assert_eq!(go(&mut s, MenuDir::Up).as_deref(), Some("tab 0"));
    s.switch_tab(Tab::Settings);
    settle(&mut s);
    go(&mut s, MenuDir::Up);
    assert!(s.on_bar() && !s.on_chip());
    let mut seen = Vec::new();
    for _ in 0..3 {
        seen.extend(go(&mut s, MenuDir::Right));
    }
    seen.dedup();
    assert_eq!(seen, ["host", "person"]);
    go(&mut s, MenuDir::Left);
    assert_eq!(go(&mut s, MenuDir::Left).as_deref(), Some("tab 3"));
    go(&mut s, MenuDir::Down);
    assert!(!s.on_bar(), "the page has it");

    let host = s.hosts[0].clone();
    let details = crate::screens::card_menu::CardMenu::host_details(&host);
    s.push_screen(Screen::CardMenu(Hosted::of(details)));
    settle(&mut s);
    assert!(!s.on_bar());
    // Over its rows are its own sections.
    go(&mut s, MenuDir::Up);
    assert_eq!(go(&mut s, MenuDir::Up).as_deref(), Some("host"));
    assert!(s.on_bar() && s.on_chip());
    s.handle_menu(MenuEvent::Back);
    settle(&mut s);
    assert_eq!(s.stack.len(), 1, "Back leaves the page");
}

/// Presses `ev`, and what has the shell's focus once that settled.
fn press(s: &mut Shell, ev: MenuEvent) -> Option<String> {
    s.handle_menu(ev);
    settle(s);
    s.picture.on()
}

/// The sheet opened from the bar's chip called `chip`.
fn open(s: &mut Shell, chip: &str) {
    settle(s);
    s.enter_bar();
    assert!(s.picture.go_to(chip));
    press(s, MenuEvent::Confirm);
    assert!(s.sheet.is_some());
}

/// OK on a host in its sheet makes it the host in use, and it still is in a console that starts anew
/// on the same store. Games then shows it. Focus is back on the chip.
#[test]
fn a_pick_in_the_hosts_sheet_is_kept() {
    let (mut s, console) = console(home(), 2);
    assert_eq!(s.host_in_use().unwrap().name, "Living Room PC");
    open(&mut s, "host");
    assert_eq!(s.picture.on().as_deref(), Some("host aa11"));
    assert_eq!(go(&mut s, MenuDir::Down).as_deref(), Some("host bb22"));
    assert_eq!(press(&mut s, MenuEvent::Confirm).as_deref(), Some("host"));
    assert!(s.sheet.is_none() && s.on_bar());
    assert_eq!(s.host_in_use().unwrap().name, "Office Tower");
    s.switch_tab(Tab::Games);
    assert!(matches!(s.stack.first(), Some(Screen::Library(l)) if l.shelf_of(&s.hosts[1])));

    let mut opts = test_options();
    opts.store = Some(s.store.clone());
    let (library, bus) = (LibraryShared::default(), ConsoleBus::default());
    let mut again = Shell::new(console, library, bus, opts, home()).unwrap();
    again.sync();
    assert_eq!(again.host_in_use().unwrap().name, "Office Tower");
}

/// Y on a host opens its options beside it, and what they do leaves the host in use as it is. Back
/// closes them before the sheet.
#[test]
fn options_on_a_host_leave_the_host_in_use() {
    let used = |s: &Shell| s.host_in_use().unwrap().name.clone();
    let options = |s: &mut Shell| {
        open(s, "host");
        go(s, MenuDir::Down);
        press(s, MenuEvent::Secondary);
        assert!(matches!(&s.sheet, Some(sheets::Open::Hosts(Some((key, _)))) if key == "bb22"));
    };
    let (mut s, _console) = console(home(), 2);
    options(&mut s);
    assert_eq!(press(&mut s, MenuEvent::Back).as_deref(), Some("host bb22"));
    assert_eq!(press(&mut s, MenuEvent::Back).as_deref(), Some("host"));
    assert!(s.sheet.is_none());

    // Wake host is the third of the four.
    options(&mut s);
    s.bus.drain();
    go(&mut s, MenuDir::Down);
    go(&mut s, MenuDir::Down);
    s.handle_menu(MenuEvent::Confirm);
    let woke = |c: &ConsoleCmd| matches!(c, ConsoleCmd::Wake { key, then_connect: false, .. } if key == "bb22");
    assert!(s.bus.drain().iter().any(woke));
    assert_eq!(used(&s), "Living Room PC");

    let (mut s, _console) = console(home(), 2);
    options(&mut s);
    go(&mut s, MenuDir::Down);
    press(&mut s, MenuEvent::Confirm);
    assert!(matches!(s.stack.last(), Some(Screen::CardMenu(_))));
    assert!(s.sheet.is_none());
    assert_eq!(used(&s), "Living Room PC");
}

/// The options close with their host, and a sheet with the screen that it was laid out for.
#[test]
fn a_sheet_closes_with_what_it_is_about() {
    let (mut s, console) = console(home(), 2);
    open(&mut s, "host");
    go(&mut s, MenuDir::Down);
    press(&mut s, MenuEvent::Secondary);
    let left = s.hosts.iter().filter(|h| h.key != "bb22").cloned();
    console.set_hosts(left.collect());
    settle(&mut s);
    assert!(s.sheet.is_none() && s.on_bar());

    open(&mut s, "host");
    let d = Dump::blind((400, 800), None);
    draw(&mut s, &d, &mut d.surface(), 40);
    assert!(s.sheet.is_none());
}

/// A host that is not paired yet is paired first, and one that nobody has saved has no options.
#[test]
fn a_found_host_is_paired_from_the_sheet() {
    let (mut s, _console) = console(home(), 2);
    open(&mut s, "host");
    go(&mut s, MenuDir::Down);
    assert_eq!(
        go(&mut s, MenuDir::Down).as_deref(),
        Some("host 10.0.0.30:9777")
    );
    assert_eq!(
        s.handle_menu(MenuEvent::Secondary),
        Some(MenuPulse::Boundary)
    );
    press(&mut s, MenuEvent::Confirm);
    assert!(matches!(s.stack.last(), Some(Screen::Pair(_))));
}

/// OK on a person has the device remember them for that host, and "Always ask" forgets.
#[test]
fn a_pick_in_the_people_sheet_is_remembered() {
    let (mut s, _console) = console(home(), 3);
    let picked = |s: &mut Shell| {
        let mut cmds = s.bus.drain().into_iter();
        let set = cmds.find_map(|c| match c {
            ConsoleCmd::SetProfile { key, profile } => Some((key, profile)),
            _ => None,
        });
        set.expect("a pick")
    };
    open(&mut s, "person");
    assert_eq!(
        s.picture.on().as_deref(),
        Some("ask"),
        "nobody is remembered"
    );
    go(&mut s, MenuDir::Up);
    assert_eq!(go(&mut s, MenuDir::Up).as_deref(), Some("who jonas reed"));
    press(&mut s, MenuEvent::Confirm);
    let (key, profile) = picked(&mut s);
    let profile = profile.expect("a person");
    assert_eq!(
        (key.as_str(), &*profile.id, profile.remember),
        ("aa11", "jonas reed", true)
    );
    open(&mut s, "person");
    press(&mut s, MenuEvent::Confirm);
    assert_eq!(picked(&mut s), ("aa11".into(), None));
}

/// Under a sheet the page's legend is empty: the sheet's keys stand at its own foot.
#[test]
fn a_sheet_empties_the_legend() {
    let (mut s, _console) = console(home(), 2);
    settle(&mut s);
    assert_eq!(s.picture.legends().len(), 1);
    open(&mut s, "host");
    assert!(s.picture.legends().is_empty());
    press(&mut s, MenuEvent::Back);
    assert_eq!(s.picture.legends().len(), 1);
}

/// A mouse opens the sheet from its chip, picks a host, and closes it with a press beside it.
#[test]
fn a_mouse_works_the_hosts_sheet() {
    let (mut s, _console) = console(home(), 2);
    settle(&mut s);
    let at = |s: &Shell, id: &str| {
        let r = s.picture.around().stands(id).expect("it stands");
        (f64::from(r.center_x()), f64::from(r.center_y()))
    };
    let click = |s: &mut Shell, (x, y): (f64, f64)| {
        s.pointer(Pointer {
            x,
            y,
            kind: PointerKind::Press,
        });
        settle(s);
    };
    let chip = at(&s, "host");
    click(&mut s, chip);
    assert!(s.sheet.is_some());
    click(&mut s, (40.0, 700.0));
    assert!(s.sheet.is_none(), "a press beside it closes it");
    click(&mut s, chip);
    let row = at(&s, "host bb22");
    click(&mut s, row);
    assert!(s.sheet.is_none());
    assert_eq!(s.host_in_use().unwrap().name, "Office Tower");
}

/// The bar shows a face where the host has two people or more.
#[test]
fn a_host_with_one_profile_has_no_face() {
    for (n, face) in [(1, false), (2, true)] {
        let (mut s, _console) = console(home(), n);
        settle(&mut s);
        let around = s.picture.around();
        assert_eq!(around.stands("person").is_some(), face, "{n}");
        assert!(around.stands("host").is_some());
    }
}

/// The shell's own frames for a look: every page under the bar and what opens from it, the smallest
/// set that shows them. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_shell() {
    let d = Dump::from_env((1280, 800));
    let save = |s: &mut Shell, name: &str| {
        let mut surface = d.surface();
        draw(s, &d, &mut surface, 60);
        d.save(&mut surface, name);
    };
    let start = |stack| {
        let (mut s, console) = console(stack, 4);
        d.ground(&mut s.settings);
        (s, console)
    };
    let (mut s, _console) = start(home());
    save(&mut s, "shell-home");
    open(&mut s, "host");
    save(&mut s, "shell-hosts");
    go(&mut s, MenuDir::Down);
    press(&mut s, MenuEvent::Secondary);
    save(&mut s, "shell-options");
    press(&mut s, MenuEvent::Back);
    press(&mut s, MenuEvent::Back);
    open(&mut s, "person");
    save(&mut s, "shell-people");
    press(&mut s, MenuEvent::Back);
    s.switch_tab(Tab::Settings);
    save(&mut s, "shell-settings");
    let (mut s, _console) = start(home());
    let host = s.hosts[0].clone();
    let details = crate::screens::card_menu::CardMenu::host_details(&host);
    s.push_screen(Screen::CardMenu(Hosted::of(details)));
    save(&mut s, "shell-pushed");
}
