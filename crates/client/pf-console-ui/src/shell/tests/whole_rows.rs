//! The rows at the two ends of a list in a sheet: each is whole on screen once it has focus.

use super::bar::{console, draw, home};
use super::games::{rated, tell};
use super::insets::address;
use super::*;
use crate::glyphs::HintKey;
use crate::model::ProfilesAnswer;
use crate::render::Tree;
use crate::screens as sc;
use crate::screens::library::{Choice, Msg};
use crate::store::{PresetEntry, SnapshotStore};
use pf_client_core::profiles::ListedProfile;

pub(super) type Opened = (Shell, ConsoleShared);
/// What a sheet is called here, and what opens it with so many of what it lists.
pub(super) type List = (&'static str, fn(&Dump, usize) -> Opened);

/// More of anything than the highest screen shows.
const MANY: usize = 24;

/// The sizes of `scripts/console-dump.sh`: px, and the scale where the shell does not choose it.
const SIZES: [((i32, i32), Option<f64>); 5] = [
    ((1280, 800), None),
    ((710, 800), None),
    ((960, 540), Some(0.9)),
    ((780, 1688), Some(2.0)),
    ((2130, 2400), Some(3.0)),
];

/// Every sheet with a list that can be longer than its screen, opened with so many hosts, people,
/// presets or answers. The stream's own menu has the same test beside it (`ring/tests/menu.rs`).
pub(super) const LISTS: [List; 15] = [
    ("hosts", hosts_sheet),
    ("a host's options", |d, n| {
        let (mut s, console) = hosts_sheet(d, n);
        s.handle_menu(MenuEvent::Secondary);
        (s, console)
    }),
    ("people", |d, n| {
        let (mut s, console) = console(home(), 1);
        let person = |i| ListedProfile {
            id: format!("p{i}"),
            display_name: format!("Guest {i}"),
            ..Default::default()
        };
        let all = (0..n).map(person).collect();
        console.set_profiles("aa11", ProfilesAnswer::Listed(all));
        rest(&mut s, d);
        assert_eq!(s.open_sheet(sheets::Open::People), Some(MenuPulse::Open));
        (s, console)
    }),
    ("the sort", |d, n| of_games(d, n, Choice::Sort)),
    ("the view", |d, n| of_games(d, n, Choice::View)),
    ("the age limit", |d, n| of_games(d, n, Choice::Age)),
    ("all options of Games", |d, n| of_games(d, n, Choice::All)),
    ("a title's options", |d, n| {
        let (mut s, console) = on_games(d, n);
        s.handle_menu(MenuEvent::Secondary);
        (s, console)
    }),
    ("the presets of a title", |d, n| {
        let (mut s, console) = on_games(d, n);
        s.handle_menu(MenuEvent::Secondary);
        rest(&mut s, d);
        s.handle_menu(MenuEvent::Confirm);
        (s, console)
    }),
    ("a question", |d, n| {
        let ask = crate::Prompt {
            id: "q".into(),
            title: "Which controller is this?".into(),
            message: "Several of this kind are here. ".repeat(6),
            choices: (0..n).map(|i| format!("Controller {i}")).collect(),
        };
        pushed(d, n, |_| {
            Screen::Prompt(Hosted::of(sc::prompt::Question::new(ask)))
        })
    }),
    ("a preset's menu", |d, n| {
        let menu = sc::preset::PresetMenu::new("p0".into(), "Preset 0".into());
        pushed(d, n, |_| Screen::PresetMenu(Hosted::of(menu)))
    }),
    ("where a preset starts", |d, n| {
        pushed(d, n, |_| {
            Screen::PresetStarter(Hosted::of(sc::preset::PresetStarter))
        })
    }),
    ("Power", |d, n| {
        let menu = |s: &Shell| {
            let actions = sc::power::actions_for_test();
            sc::power::PowerMenu::new(actions, &s.hosts, &s.settings, None)
        };
        pushed(d, n, |s| Screen::Power(Hosted::of(menu(s))))
    }),
    ("the actions of a shortcut", |d, n| {
        let row = |s: &Shell| {
            let mut settings = s.settings.clone();
            let ctx = sc::Ctx::test(&mut settings, &s.library);
            let client = sc::shortcuts::client(ctx.device.platform);
            sc::shortcuts::ShortcutRowScreen::edit(&ctx, Default::default(), client, 0)
        };
        let (mut s, console) = pushed(d, n, |s| Screen::ShortcutRow(Hosted::of(row(s))));
        rest(&mut s, d);
        s.handle_menu(MenuEvent::Confirm);
        (s, console)
    }),
    ("the actions of the ring", |d, n| {
        let ring = sc::ring_editor::RingEditorScreen::new(Default::default());
        let (mut s, console) = pushed(d, n, |_| Screen::RingEditor(Hosted::of(ring)));
        rest(&mut s, d);
        s.handle_menu(MenuEvent::Confirm);
        (s, console)
    }),
];

pub(super) fn rest(s: &mut Shell, d: &Dump) {
    draw(s, d, &mut d.surface(), 60);
}

fn presets(n: usize) -> Vec<PresetEntry> {
    let one = |i| PresetEntry::named(&format!("p{i}"), &format!("Preset {i}"));
    (0..n).map(one).collect()
}

fn hosts_sheet(d: &Dump, n: usize) -> Opened {
    let (mut s, console) = console(home(), 2);
    let first = s.hosts[0].clone();
    let host = |i: usize| HostRow {
        key: format!("host{i}"),
        name: format!("Tower {i}"),
        ..first.clone()
    };
    let others = (1..n).map(host);
    console.set_hosts(std::iter::once(first.clone()).chain(others).collect());
    rest(&mut s, d);
    let open = sheets::Open::Hosts(None);
    assert_eq!(s.open_sheet(open), Some(MenuPulse::Open));
    rest(&mut s, d);
    (s, console)
}

/// A console on a title in Games, which has every age limit.
fn on_games(d: &Dump, n: usize) -> Opened {
    let (mut s, console) = rated(d);
    s.store = std::sync::Arc::new(SnapshotStore::new(s.settings.clone(), presets(n)));
    rest(&mut s, d);
    (s, console)
}

fn of_games(d: &Dump, n: usize, choice: Choice) -> Opened {
    let (mut s, console) = on_games(d, n);
    tell(&mut s, Msg::Sheet(choice));
    // A press has the page show at once what comes of it. A message of a test waits for a frame.
    rest(&mut s, d);
    (s, console)
}

/// A console on Home with what `screen` gives over it.
pub(super) fn pushed(d: &Dump, n: usize, screen: impl FnOnce(&Shell) -> Screen) -> Opened {
    let (mut s, console) = console(home(), 2);
    s.store = std::sync::Arc::new(SnapshotStore::new(s.settings.clone(), presets(n)));
    rest(&mut s, d);
    let screen = screen(&s);
    s.push_screen(screen);
    (s, console)
}

/// What `read` makes of the tree that the open sheet stands in.
pub(super) fn in_tree<T>(s: &Shell, read: impl FnOnce(&Tree) -> T) -> T {
    if s.sheet.is_some() {
        return read(&s.picture.around());
    }
    let scope = s.stack.last().expect("a screen").view().scope();
    let mut tree = s.picture.tree().borrow_mut();
    let around = tree.entered();
    let on = read(tree.enter(scope));
    tree.enter(around);
    on
}

/// What the open sheet has in focus: its name, all of it and the part that nothing lies over, and the
/// sheet around it, px.
fn on(s: &Shell) -> Option<(String, Rect, Rect, Rect)> {
    in_tree(s, |tree| {
        let (row, seen) = tree.focused_shown()?;
        Some((tree.focused()?.0, row, seen, tree.modal_rect()?))
    })
}

/// Takes focus as far as `dir` goes.
pub(super) fn to_the_end(s: &mut Shell, d: &Dump, dir: MenuDir) {
    let mut was = None;
    loop {
        s.handle_menu(MenuEvent::Move(dir));
        draw(s, d, &mut d.surface(), 1);
        let now = on(s).map(|on| on.0);
        assert!(now.is_some(), "a row has focus");
        if std::mem::replace(&mut was, now.clone()) == now {
            break;
        }
    }
    rest(s, d);
}

/// At both ends of each of [`LISTS`] the row in focus is whole: in its sheet, in the part of the list
/// that nothing is pinned over, and over the legend of the page.
fn both_ends_are_whole((size, k): ((i32, i32), Option<f64>)) {
    let d = Dump::blind(size, k);
    let mut cut = Vec::new();
    for (name, open) in LISTS {
        let (mut s, _console) = open(&d, MANY);
        rest(&mut s, &d);
        for dir in [MenuDir::Down, MenuDir::Up] {
            to_the_end(&mut s, &d, dir);
            let (id, row, seen, sheet) = on(&s).expect("a row has focus");
            if s.on_bar() && s.sheet.is_none() {
                cut.push(format!(
                    "{name}, {dir:?}: the bar behind the sheet has focus"
                ));
            }
            let legends = s.picture.legends();
            let legend = legends.last().and_then(|keys| keys.first());
            // The sheets of the bar stand over the page's legend.
            let foot = legend.filter(|_| s.sheet.is_none()).map(|key| key.1.top);
            let within = |all: Rect| {
                let over = [all.left - row.left, all.top - row.top];
                let under = [row.right - all.right, row.bottom - all.bottom];
                over.iter().chain(&under).all(|past| *past < 0.5)
            };
            if !within(seen) || !within(sheet) || foot.is_some_and(|foot| row.bottom > foot) {
                cut.push(format!(
                    "{name}, {dir:?}: {id} at {row:?}, seen {seen:?}, in {sheet:?}, over {foot:?}"
                ));
            }
        }
    }
    assert!(cut.is_empty(), "{size:?}\n{}", cut.join("\n"));
}

/// One test a size, side by side.
macro_rules! at {
    ($($name:ident: $size:expr;)*) => {$(
        #[test]
        fn $name() {
            both_ends_are_whole($size);
        }
    )*};
}

at! {
    rows_at_both_ends_are_whole: SIZES[0];
    rows_at_both_ends_are_whole_in_half: SIZES[1];
    rows_at_both_ends_are_whole_in_a_quarter: SIZES[2];
    rows_at_both_ends_are_whole_on_a_phone: SIZES[3];
    rows_at_both_ends_are_whole_at_three_times: SIZES[4];
}

/// While a sheet is up over any kind of page, L1 and R1 leave the tab, the page and the sheet as they are,
/// also before a frame drew the sheet. Its legend does not name them.
#[test]
fn a_sheet_keeps_the_tab_under_it() {
    let d = Dump::blind(SIZES[0].0, None);
    let of_a_title: List = ("the options on a title's page", |d, n| {
        let (mut s, console) = on_games(d, n);
        s.handle_menu(MenuEvent::Tertiary);
        rest(&mut s, d);
        s.handle_menu(MenuEvent::Secondary);
        (s, console)
    });
    let mut left = Vec::new();
    for (name, open) in LISTS
        .into_iter()
        .chain([("an address", address as _), of_a_title])
    {
        let (mut s, _console) = open(&d, 3);
        let was = (s.tab, s.stack.len());
        for ev in [
            MenuEvent::JumpForward,
            MenuEvent::JumpBack,
            MenuEvent::JumpForward,
        ] {
            s.handle_menu(ev);
            rest(&mut s, &d);
            let named = s
                .hint_rects()
                .iter()
                .any(|(key, _)| *key == HintKey::Shoulders);
            if (s.tab, s.stack.len()) != was || on(&s).is_none() || named && s.sheet.is_none() {
                left.push(format!(
                    "{name}, {ev:?}: {:?} from {was:?}, named: {named}",
                    s.tab
                ));
                break;
            }
        }
    }
    assert!(left.is_empty(), "{}", left.join("\n"));
}

/// The age limits with focus on the first and on the last. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_age_limits() {
    let d = Dump::from_env((1280, 800));
    let (mut s, _console) = of_games(&d.unseen(), MANY, Choice::Age);
    rest(&mut s, &d.unseen());
    for (dir, name) in [(MenuDir::Up, "first"), (MenuDir::Down, "last")] {
        to_the_end(&mut s, &d.unseen(), dir);
        let mut surface = d.surface();
        draw(&mut s, &d, &mut surface, 1);
        d.save(&mut surface, &format!("games-age-{name}"));
    }
}
