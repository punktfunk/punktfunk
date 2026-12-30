//! The bar over every page: one row of focus, and what stands at its right end.

use super::*;
use crate::glyphs::HintKey;
use crate::model::ProfilesAnswer;
use pf_client_core::menu_nav::MENU_REPEAT_INTERVAL;
use pf_client_core::profiles::{ListedProfile, UnlockNeed};
use pf_client_core::sides::{SideId, Sides, Who};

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
pub(super) fn console(stack: Vec<Screen>, n: usize) -> (Shell, ConsoleShared) {
    fake_home();
    let console = ConsoleShared::default();
    let mut all = hosts();
    for (host, os) in all.iter_mut().zip(["windows", "", "linux"]) {
        host.os = os.into();
        host.id = host.saved.then(|| host.key.clone());
    }
    console.set_hosts(all);
    over(console, test_options(), stack, n)
}

/// A console on the hosts that `console` has, whose first one has `n` people.
fn over(
    console: ConsoleShared,
    mut opts: ConsoleOptions,
    stack: Vec<Screen>,
    n: usize,
) -> (Shell, ConsoleShared) {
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
pub(super) fn draw(s: &mut Shell, d: &Dump, surface: &mut skia_safe::Surface, frames: usize) {
    // Built once for a test, as for a console: that takes longer than most frames.
    thread_local!(static FONTS: crate::theme::Fonts = crate::theme::build_fonts().unwrap());
    let pref = Some(GamepadPref::Xbox360);
    for _ in 0..frames {
        let (canvas, viewport) = (surface.canvas(), d.viewport());
        FONTS.with(|fonts| s.render_in(canvas, &viewport, fonts, Some(PAD), pref, &[pad()]));
    }
}

/// [`draw`] on a surface that keeps no pixels.
pub(super) fn settle(s: &mut Shell) {
    let (size, k) = match s.last_full {
        (0.0, _) => ((1280, 800), None),
        (w, h) => ((w as i32, h as i32), Some(s.last_k)),
    };
    let d = Dump::blind(size, k);
    draw(s, &d, &mut d.surface(), 40);
}

pub(super) fn home() -> Vec<Screen> {
    vec![Screen::Home(HomeScreen::new())]
}

pub(super) fn go(s: &mut Shell, dir: MenuDir) -> Option<String> {
    s.handle_menu(MenuEvent::Move(dir));
    settle(s);
    s.picture.on()
}

/// The frames between two steps of a direction that is held, at 60 a second.
pub(super) const HELD: usize = MENU_REPEAT_INTERVAL.as_millis() as usize * 60 / 1000;

/// What has focus, by its name: in the bar, in a sheet over the page, or on the page in front.
pub(super) fn on(s: &Shell) -> String {
    let on = match s.stack.last() {
        _ if s.on_bar() || s.sheet.is_some() => s.picture.on(),
        Some(Screen::Home(page)) => page.peek().focused().map(|on| on.0),
        Some(Screen::Library(page)) => page.peek().focused().map(|on| on.0),
        Some(Screen::Settings(page)) => page.peek().focused().map(|on| on.0),
        _ => None,
    };
    on.expect("something has focus")
}

/// Goes `downs` steps down and up again, `frames` apart. Each step down goes on, and each step up is
/// back where the way down was.
pub(super) fn retrace(s: &mut Shell, downs: usize, frames: usize) {
    let d = Dump::blind((s.last_full.0 as i32, s.last_full.1 as i32), Some(s.last_k));
    let mut surface = d.surface();
    let mut step = |s: &mut Shell, dir| {
        s.handle_menu(MenuEvent::Move(dir));
        draw(s, &d, &mut surface, frames);
        on(s)
    };
    let mut way = vec![on(s)];
    way.extend((0..downs).map(|_| step(s, MenuDir::Down)));
    let back: Vec<_> = (0..downs).map(|_| step(s, MenuDir::Up)).collect();
    assert!(way.windows(2).all(|two| two[0] != two[1]), "{way:?}");
    way.pop();
    way.reverse();
    assert_eq!(
        back, way,
        "{downs} down, {frames} frames apart, {:?}",
        s.last_full
    );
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

/// Down from the last of the few rows of a section stays there: the section's own label lies lower than
/// that row, but beside it.
#[test]
fn down_from_the_last_row_stays_out_of_the_sections() {
    use super::shots::focus_row;
    use crate::screens::settings::rows::{RowId, Section};
    let (mut s, _console) = console(home(), 2);
    settle(&mut s);
    s.switch_tab(Tab::Settings);
    settle(&mut s);
    focus_row(&mut s, Section::Presets, RowId::NewPreset);
    settle(&mut s);
    let on = |s: &Shell| match s.stack.last() {
        Some(Screen::Settings(page)) => page.peek().focused().map(|on| on.0),
        _ => unreachable!("Settings is in front"),
    };
    let last = on(&s);
    assert!(last.is_some());
    for _ in 0..2 {
        go(&mut s, MenuDir::Down);
        assert_eq!(on(&s), last);
    }
}

/// With focus on a chip the legend names the chip's OK, and no other key of the page but Back. The
/// page's own words are there again once focus is back in it.
#[test]
fn a_chip_has_its_own_words() {
    let words = |s: &Shell| -> Vec<(HintKey, String)> {
        let shown = s.picture.shown();
        let front = s.stack.last().unwrap().view().scope();
        let screens = &shown.as_ref().unwrap().screens;
        let front = screens.iter().find(|w| w.key == front).unwrap();
        front
            .hints
            .iter()
            .map(|h| (h.key, h.label.clone()))
            .collect()
    };
    let open = (HintKey::Confirm, pf_l10n::common::common_open().to_owned());
    let (mut s, _console) = console(home(), 2);
    settle(&mut s);
    let page = words(&s);
    s.enter_bar();
    for chip in ["host", "person"] {
        assert!(s.picture.go_to(chip));
        settle(&mut s);
        let keys = words(&s);
        assert_eq!(keys[0], open, "{chip}");
        assert_eq!(
            keys[1..].iter().map(|k| k.0).collect::<Vec<_>>(),
            [HintKey::Shoulders]
        );
    }
    go(&mut s, MenuDir::Down);
    assert_eq!(words(&s), page);

    let details = crate::screens::card_menu::CardMenu::host_details(&s.hosts[0]);
    s.push_screen(Screen::CardMenu(Hosted::of(details)));
    settle(&mut s);
    assert!(s.enter_bar());
    settle(&mut s);
    let keys = words(&s);
    assert_eq!(keys[0], open);
    assert_eq!(keys[1].0, HintKey::Back);
    assert_eq!(keys.len(), 2);
}

/// Presses `ev`, and what has the shell's focus once that settled.
pub(super) fn press(s: &mut Shell, ev: MenuEvent) -> Option<String> {
    s.handle_menu(ev);
    settle(s);
    s.picture.on()
}

/// OK on the controllers' chip asks for the map for the controller that pressed it. A click there and
/// the keyboard's own OK ask for the keyboard, whatever was used before.
#[test]
fn the_controllers_chip_asks_for_the_map_for_who_pressed() {
    use crate::console::InputSource;
    use pf_client_core::sides::{Sides, Who};
    let (mut s, _console) = console(home(), 1);
    let sides = Sides::new(4);
    s.set_sides(&sides, sides.keyboard(), |_| None);
    settle(&mut s);
    assert!(s.enter_bar() && s.picture.go_to("pads"));
    settle(&mut s);
    let pads = |acting: Option<u32>| {
        let pad = |id: u32| PadInfo {
            id: id.to_string(),
            number: Some(id as u8),
            acting: acting == Some(id),
            ..pad()
        };
        [1, 2].map(pad).to_vec()
    };
    let ok = |s: &mut Shell, source| {
        s.note_input_source(source);
        s.handle_menu(MenuEvent::Confirm);
        s.map_asked()
    };
    s.pads = pads(Some(2));
    assert_eq!(ok(&mut s, InputSource::Pad), Some(Who::Pad(2)));
    s.pads = pads(None);
    let someone = ok(&mut s, InputSource::Pad);
    assert!(matches!(someone, Some(Who::Pad(_))), "{someone:?}");
    let at = s.picture.place("pads").expect("the chip stands");
    s.pointer(Pointer {
        x: f64::from(at.center_x()),
        y: f64::from(at.center_y()),
        kind: PointerKind::Press,
    });
    assert_eq!(s.map_asked(), Some(Who::Keyboard), "a click");
    assert_eq!(ok(&mut s, InputSource::Keys), Some(Who::Keyboard));
    assert_eq!(s.map_asked(), None, "asked once");
}

/// The sheet opened from the bar's chip called `chip`.
pub(super) fn open(s: &mut Shell, chip: &str) {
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

/// The options of the first row of the open hosts sheet, with focus on their last one, which is
/// Remove. The key of that host.
fn to_remove(s: &mut Shell) -> String {
    press(s, MenuEvent::Secondary);
    let Some(sheets::Open::Hosts(Some((key, _)))) = s.sheet.clone() else {
        panic!("a saved host has options");
    };
    for _ in 0..4 {
        go(s, MenuDir::Down);
    }
    assert_eq!(s.picture.on().as_deref(), Some("Remove"));
    key
}

/// The host whose removal `s` asked for.
fn removed(s: &Shell) -> Option<String> {
    let mut cmds = s.bus.drain().into_iter();
    cmds.find_map(|c| match c {
        ConsoleCmd::ForgetHost { key } => Some(key),
        _ => None,
    })
}

/// Remove is the last option of every saved host, one that never answered too. The first press only
/// arms it, and focus on another option takes that back. The sheet stays, without the host.
#[test]
fn a_host_is_removed_with_two_presses() {
    let (mut s, console) = console(home(), 2);
    let mut all = s.hosts.clone();
    all.push(HostRow {
        key: "192.0.2.9:9777".into(),
        name: "192.0.2.9".into(),
        addr: "192.0.2.9".into(),
        port: 9777,
        saved: true,
        ..HostRow::default()
    });
    console.set_hosts(all.clone());
    open(&mut s, "host");
    go(&mut s, MenuDir::Down);
    assert_eq!(
        go(&mut s, MenuDir::Down).as_deref(),
        Some("host 192.0.2.9:9777")
    );
    let key = to_remove(&mut s);
    assert_eq!(key, "192.0.2.9:9777");
    press(&mut s, MenuEvent::Confirm);
    go(&mut s, MenuDir::Up);
    go(&mut s, MenuDir::Down);
    press(&mut s, MenuEvent::Confirm);
    assert_eq!(removed(&s), None, "armed anew");
    press(&mut s, MenuEvent::Confirm);
    assert_eq!(removed(&s), Some(key));
    all.pop();
    console.set_hosts(all);
    settle(&mut s);
    assert!(matches!(s.sheet, Some(sheets::Open::Hosts(None))));
    assert!(s.picture.on().is_some_and(|on| on.starts_with("host ")));
}

/// Removing the host in use takes the console to the next paired one, on Games to its shelf. With
/// none left Home asks for a host, and the sheet closes.
#[test]
fn the_host_in_use_moves_on_when_it_is_removed() {
    let (mut s, console) = console(home(), 2);
    settle(&mut s);
    s.switch_tab(Tab::Games);
    for next in [Some("bb22"), None] {
        open(&mut s, "host");
        let key = to_remove(&mut s);
        press(&mut s, MenuEvent::Confirm);
        press(&mut s, MenuEvent::Confirm);
        assert_eq!(removed(&s).as_ref(), Some(&key));
        console.set_hosts(s.hosts.iter().filter(|h| h.key != key).cloned().collect());
        settle(&mut s);
        assert_eq!(s.host_in_use().map(|h| h.key.as_str()), next);
        match next {
            Some(next) => {
                assert!(
                    matches!(s.stack.first(), Some(Screen::Library(l)) if l.host_key() == next)
                );
                press(&mut s, MenuEvent::Back);
            }
            None => assert!(matches!(s.stack.first(), Some(Screen::Home(_)))),
        }
        assert!(s.sheet.is_none());
    }
    assert!(!s.hosts.is_empty(), "one that was found is there still");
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

/// A window split in two: the console of the side that was there first, and that of the new one.
struct Two {
    sides: Sides,
    first: Shell,
    new: Shell,
    /// The hosts of both.
    hosts: ConsoleShared,
}

impl Two {
    fn new() -> Two {
        let (mut first, hosts) = console(home(), 3);
        let mut rows = hosts.hosts_snapshot().0;
        rows[1].online = true;
        hosts.set_hosts(rows);
        let mut sides = Sides::new(4);
        first.set_sides(&sides, SideId::FIRST, |_| None);
        let side = sides.open(Who::Pad(2)).unwrap();
        first.set_sides(&sides, SideId::FIRST, |_| None);
        let new = Two::opened(&first, &hosts, &sides, side);
        let mut two = Two {
            sides,
            first,
            new,
            hosts,
        };
        two.frame();
        two
    }

    /// The console of `side`, new over what the device has stored.
    fn opened(first: &Shell, hosts: &ConsoleShared, sides: &Sides, side: SideId) -> Shell {
        let mut opts = test_options();
        opts.store = Some(first.store.clone());
        let (mut new, _) = over(hosts.another(), opts, home(), 3);
        new.set_sides(sides, side, |_| None);
        new
    }

    /// Both show what is stored by now.
    fn frame(&mut self) {
        settle(&mut self.first);
        settle(&mut self.new);
    }

    /// The hosts that they are on, and the stored one.
    fn on(&mut self) -> (String, String, Option<String>) {
        self.frame();
        let on = |s: &Shell| s.host_in_use().unwrap().key.clone();
        let stored = self.first.store.load().default_host;
        (on(&self.first), on(&self.new), stored)
    }

    /// Who plays on the first host in each.
    fn people(&mut self) -> [Option<String>; 2] {
        self.frame();
        [&self.first, &self.new].map(|s| s.hosts[0].remembered().map(|p| p.id.clone()))
    }
}

/// OK on `item` in the sheet of `chip`, and what the console asks for then.
fn pick(s: &mut Shell, chip: &str, item: &str) -> Vec<ConsoleCmd> {
    open(s, chip);
    s.bus.drain();
    assert!(s.picture.go_to(item), "{item}");
    press(s, MenuEvent::Confirm);
    settle(s);
    s.bus.drain()
}

/// The library that a console asked for: its host, and whose it is.
fn fetched(cmds: &[ConsoleCmd]) -> Option<(&str, Option<&str>)> {
    cmds.iter().find_map(|c| match c {
        ConsoleCmd::FetchLibrary {
            fp_hex, profile, ..
        } => Some((fp_hex.as_str(), profile.as_deref())),
        _ => None,
    })
}

/// Each side of a split window is on a host of its own. The device stores what the side picks that has
/// been open longest, and a new side opens on that.
#[test]
fn a_side_has_its_own_host_in_use() {
    let [aa, bb] = ["aa11", "bb22"].map(String::from);
    let mut two = Two::new();
    let asked = pick(&mut two.new, "host", "host bb22");
    assert_eq!(fetched(&asked), Some(("bb22", None)));
    assert_eq!(two.on(), (aa.clone(), bb.clone(), None));

    let mut two = Two::new();
    pick(&mut two.first, "host", "host bb22");
    assert_eq!(two.on(), (bb.clone(), aa.clone(), Some(bb.clone())));

    let third = two.sides.open(Who::Pad(3)).unwrap();
    let mut third = Two::opened(&two.first, &two.hosts, &two.sides, third);
    settle(&mut third);
    assert_eq!(third.host_in_use().unwrap().key, bb);

    // The side that is left takes over what the first one did.
    let new = two.new.split.as_ref().unwrap().this;
    two.sides.close(SideId::FIRST);
    two.new.set_sides(&two.sides, new, |_| None);
    pick(&mut two.new, "host", "host aa11");
    assert_eq!(two.on().2, Some(aa));
}

/// Games on each side shows the titles of the host that this side is on.
#[test]
fn games_shows_the_host_of_its_side() {
    let mut two = Two::new();
    pick(&mut two.new, "host", "host bb22");
    two.first.switch_tab(Tab::Games);
    two.new.switch_tab(Tab::Games);
    two.frame();
    let of = |s: &Shell| match s.stack.first() {
        Some(Screen::Library(l)) => l.host_key().to_owned(),
        _ => panic!("Games is up"),
    };
    assert_eq!([of(&two.first), of(&two.new)], ["aa11", "bb22"]);
}

/// Each side plays as a person of its own, and "Always ask" is for one side too. The device stores
/// only what the side picks that has been open longest.
#[test]
fn a_side_has_its_own_person() {
    let id = |id: &str| Some(id.to_owned());
    let stores = |c: &ConsoleCmd| matches!(c, ConsoleCmd::SetProfile { .. });
    let mut two = Two::new();
    let asked = pick(&mut two.new, "person", "who jonas reed");
    assert_eq!(fetched(&asked), Some(("aa11", Some("jonas reed"))));
    assert!(!asked.iter().any(stores));
    assert_eq!(two.people(), [None, id("jonas reed")]);

    let asked = pick(&mut two.first, "person", "who mara");
    let stored = asked.into_iter().find_map(|c| match c {
        ConsoleCmd::SetProfile { profile, .. } => profile,
        _ => None,
    });
    let mut rows = two.hosts.hosts_snapshot().0;
    rows[0].profile = stored;
    two.hosts.set_hosts(rows);
    assert_eq!(two.people(), [id("mara"), id("jonas reed")]);

    let asked = pick(&mut two.new, "person", "ask");
    assert!(!asked.iter().any(stores));
    assert_eq!(two.people(), [id("mara"), None]);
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

/// A page is told how far the screen goes on past it: under the bar and the legend, which stand over a
/// picture behind the page too.
#[test]
fn a_page_knows_what_is_past_it() {
    let (mut s, _console) = console(home(), 2);
    settle(&mut s);
    let page = s.picture.room(s.stack[0].view().scope()).unwrap();
    let k = s.last_k;
    let [left, top, right, foot] = s.ui.past.get().map(|side| (side * k) as f32);
    assert_eq!((left, top), (page.left, page.top));
    assert!(top > 0.0 && foot > 0.0 && right == 0.0);
}

/// A sheet's frost takes the place of the trays' blur, which is back once the sheet is gone.
#[test]
fn an_open_sheet_has_the_blur() {
    let (mut s, _console) = console(home(), 2);
    settle(&mut s);
    assert_eq!(s.blur.get().strength, 1.0);
    open(&mut s, "host");
    assert_eq!(s.blur.get().strength, 0.0);
    press(&mut s, MenuEvent::Back);
    assert_eq!(s.blur.get().strength, 1.0);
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

/// The focus plate is whole in every frame of its way from a host to the options and back, in a list
/// that scrolls too: its rim is bright along all of its top edge, also over the options, which go.
#[test]
fn the_plate_is_whole_between_a_host_and_its_options() {
    for n in [2, 9] {
        let (mut s, console) = console(home(), 2);
        let host = s.hosts[1].clone();
        let named = |i: usize| HostRow {
            key: format!("cc{i}"),
            fp_hex: format!("cc{i}"),
            id: Some(format!("cc{i}")),
            ..host.clone()
        };
        console.set_hosts((0..n).map(named).collect());
        open(&mut s, "host");
        go(&mut s, MenuDir::Down);
        let d = Dump::blind((1280, 800), None);
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        for ev in [MenuEvent::Secondary, MenuEvent::Back] {
            s.handle_menu(ev);
            for frame in 0..20 {
                crate::render::frame_begins();
                draw(&mut s, &d, &mut surface, 1);
                assert_eq!(
                    crate::render::cut_plates(),
                    [],
                    "{n} hosts, {ev:?}, {frame}"
                );
                let plates = crate::render::drawn();
                let plate = plates.iter().find(|p| p.shown == 1.0).expect("it is there");
                let pixels = surface.peek_pixels().unwrap();
                let bright = |x: i32| {
                    let top = plate.plate.top as i32;
                    let light = |y| skia_safe::Color4f::from(pixels.get_color((x, y))).r;
                    (top - 1..top + 3).map(light).fold(0.0, f32::max)
                };
                let (left, right) = (
                    plate.plate.left + plate.round,
                    plate.plate.right - plate.round,
                );
                let least = (left as i32 + 1..right as i32)
                    .map(bright)
                    .fold(1.0, f32::min);
                assert!(least > 0.5, "{n} hosts, {ev:?}, {frame}: {least}");
            }
        }
    }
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
    let flight = |s: &mut Shell, ev: MenuEvent, name: &str| {
        let mut surface = d.surface();
        s.handle_menu(ev);
        for i in 1..4 {
            draw(s, &d, &mut surface, 2);
            d.save(&mut surface, &format!("shell-flight-{name}-{i}"));
        }
    };
    flight(&mut s, MenuEvent::Secondary, "to");
    save(&mut s, "shell-options");
    (0..4).for_each(|_| _ = go(&mut s, MenuDir::Down));
    press(&mut s, MenuEvent::Confirm);
    save(&mut s, "shell-options-armed");
    flight(&mut s, MenuEvent::Back, "back");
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

/// Hosts that nobody has asked yet make no claim in their sheet, in their options or in the bar, and OK
/// on one's desktop dials with no wake card. After a real no they read as today.
#[test]
fn hosts_that_nobody_has_asked_make_no_claim() {
    use crate::view::shell::sheets::{Opened, Verb};
    use pf_client_core::host_status::Tile;
    let (mut s, console) = console(vec![Screen::Home(HomeScreen::new())], 0);
    let mut rows = s.hosts.clone();
    for h in rows.iter_mut().filter(|h| h.saved) {
        (h.online, h.unasked, h.can_wake) = (false, true, true);
    }
    let says = |s: &mut Shell, rows: &[HostRow]| {
        console.set_hosts(rows.to_vec());
        s.sync();
        s.sheet = Some(sheets::Open::Hosts(Some(("bb22".into(), 0.0))));
        let Some(Opened::Hosts { rows, options }) = s.opened() else {
            panic!("no sheet");
        };
        s.sheet = None;
        let wake = options.unwrap().0.contains(&Verb::Wake);
        let saved = rows.into_iter().filter(|h| !h.found);
        (saved.map(|h| (h.state, h.tile)).collect::<Vec<_>>(), wake)
    };
    let nothing = (String::new(), Tile::Outline);
    assert_eq!(says(&mut s, &rows), (vec![nothing; 2], false));
    assert_eq!(s.over(None).host.map(|h| h.on), Some(None));
    super::draw(&mut s);
    s.handle_menu(MenuEvent::Confirm);
    assert!(s.wake.card().is_none());
    let asked = s.bus.drain();
    assert!(!asked.iter().any(|c| matches!(c, ConsoleCmd::Wake { .. })));
    assert!(s.dialing() || s.take_action().is_some(), "it connects");

    rows.iter_mut().for_each(|h| h.unasked = false);
    let (said, wake) = says(&mut s, &rows);
    assert!(
        wake && said
            .iter()
            .all(|(state, tile)| !state.is_empty() && *tile == Tile::Asleep)
    );
}

/// A screen that hands over nothing else has its title line from its title, its player's tag and its
/// line of facts, with no dot.
#[test]
fn a_title_line_is_made_of_the_screens_own_words() {
    use crate::screens::ScreenState;
    use crate::view::kit::Mark;
    use crate::view::shell::Title;
    use crate::{glyphs::Hint, widgets::Tag};
    struct One(bool);
    impl ScreenState for One {
        type Msg = ();
        fn step(&mut self, _: (), _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
            None
        }
        fn title(&self) -> String {
            "Name".into()
        }
        fn title_tag(&self, _: &Ctx) -> Option<Tag> {
            self.0.then(|| Tag::player(2))
        }
        fn title_line(&self, _: &Ctx) -> Option<String> {
            self.0.then(|| "Facts".into())
        }
        fn hints(&self, _: &Ctx) -> Vec<Hint> {
            Vec::new()
        }
    }
    let (mut settings, library) = (Default::default(), LibraryShared::default());
    let ctx = Ctx::test(&mut settings, &library);
    let title = |mark, state| Title {
        mark,
        name: "Name".into(),
        state,
        online: None,
    };
    assert!(One(false).titled(&ctx) == title(None, Vec::new()));
    let all = title(Some(Mark::Player(Tag::player(2))), vec!["Facts".into()]);
    assert!(One(true).titled(&ctx) == all);
}
