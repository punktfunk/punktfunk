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
    for (host, os) in all.iter_mut().zip(["windows", "windows", "linux"]) {
        host.os = os.into();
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
    let d = Dump::blind((1280, 800), None);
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

/// Up from a page goes into the bar, a step along it goes over the tabs, and Down goes back into the
/// page.
#[test]
fn the_bar_is_one_row_of_focus() {
    let (mut s, _console) = console(home(), 2);
    settle(&mut s);
    assert!(!s.on_bar());
    assert_eq!(go(&mut s, MenuDir::Up).as_deref(), Some("tab 0"));
    assert_eq!(go(&mut s, MenuDir::Right).as_deref(), Some("tab 1"));
    assert!(s.on_bar());
    go(&mut s, MenuDir::Down);
    assert!(!s.on_bar(), "the page has it");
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
    s.switch_tab(Tab::Settings);
    save(&mut s, "shell-settings");
    let (mut s, _console) = start(home());
    let host = s.hosts[0].clone();
    let details = crate::screens::card_menu::CardMenu::host_details(&host);
    s.push_screen(Screen::CardMenu(Hosted::of(details)));
    save(&mut s, "shell-pushed");
}
