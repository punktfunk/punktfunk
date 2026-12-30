//! A title's page, its options and what leads to them, in the console.

use super::bar::draw;
use super::home::{save, settle, with_picture, with_titles};
use super::*;
use crate::glyphs::HintKey;
use crate::screens::home::tests::gallery::{self, Pictures};
use crate::screens::title::tests::told;
use crate::store::{PresetEntry, SnapshotStore};

fn go(s: &mut Shell, dir: MenuDir) -> Option<MenuPulse> {
    s.handle_menu(MenuEvent::Move(dir))
}

/// Home over titles that a host tells everything of.
pub(super) fn on_home(d: &Dump, bare: &[usize], picture: bool) -> (Shell, ConsoleShared) {
    let make = if picture { with_picture } else { with_titles };
    let (mut s, console) = make(d, bare);
    tell(&s, bare);
    let mut shots = Pictures::default();
    settle(&mut s, d, &mut shots);
    (s, console)
}

/// Hands the library the titles again, with the first ones told in full.
fn tell(s: &Shell, bare: &[usize]) {
    let mut games = gallery::games(bare);
    for (i, game) in games.iter_mut().skip(1).take(4).enumerate() {
        let art = game.art.clone();
        *game = told(i);
        game.art = art;
    }
    s.library.set_games(&s.library.req(), games);
    gallery::covers(&s.library);
}

/// Draws `frames` of 1/60 s.
fn frames(s: &mut Shell, d: &Dump, frames: usize) {
    draw(s, d, &mut d.surface(), frames);
}

fn page(s: &Shell) -> bool {
    matches!(s.stack.last(), Some(Screen::Title(_)))
}

/// What has focus on the page in front.
fn on(s: &Shell) -> Option<String> {
    let on = match s.stack.last().unwrap() {
        Screen::Home(home) => home.peek().focused(),
        Screen::Library(games) => games.peek().focused(),
        Screen::Title(title) => title.peek().focused(),
        _ => None,
    };
    on.map(|on| on.0)
}

/// X on a cover opens the title's page, from Home and from Games. The picture flies there and back
/// again, and Back leaves a person on the cover. Under Reduce Motion nothing flies.
#[test]
fn a_cover_flies_into_the_page_and_back() {
    let d = Dump::blind((1280, 800), None);
    for (bare, picture, reduced) in [
        (&[][..], false, false),
        (&[0], false, false),
        (&[], true, false),
        (&[0], true, false),
        (&[], false, true),
    ] {
        let (mut s, _console) = on_home(&d, bare, picture);
        s.settings.reduce_motion = reduced;
        frames(&mut s, &d, 1);
        let was = on(&s);
        for (key, there) in [(MenuEvent::Tertiary, true), (MenuEvent::Back, false)] {
            s.handle_menu(key);
            frames(&mut s, &d, 4);
            assert_eq!(page(&s), there);
            let flies = s.picture.tree().borrow().in_flight().len();
            let case = format!("bare {bare:?}, picture {picture}, reduced {reduced}, {key:?}");
            assert_eq!(flies, usize::from(!reduced), "{case}");
            settle(&mut s, &d, &mut Pictures::default());
        }
        assert_eq!(on(&s), was);
    }
}

/// From Games X opens the page and Y the options, for a title and never for the desktop, whose
/// options are the host's.
#[test]
fn games_lead_to_the_page() {
    let d = Dump::blind((1280, 800), None);
    let (mut s, _console) = on_home(&d, &[], false);
    s.switch_tab(Tab::Games);
    settle(&mut s, &d, &mut Pictures::default());
    let titled = |s: &Shell| on(s).is_some_and(|on| on.starts_with("steam:"));
    for _ in 0..4 {
        if !titled(&s) {
            go(&mut s, MenuDir::Down);
            frames(&mut s, &d, 30);
        }
    }
    assert!(titled(&s), "{:?}", on(&s));
    let was = on(&s);
    s.handle_menu(MenuEvent::Tertiary);
    assert!(page(&s));
    settle(&mut s, &d, &mut Pictures::default());
    s.handle_menu(MenuEvent::Back);
    settle(&mut s, &d, &mut Pictures::default());
    assert_eq!(on(&s), was);
    s.handle_menu(MenuEvent::Secondary);
    frames(&mut s, &d, 30);
    assert_eq!(on(&s).as_deref(), Some("menu PlayWith"));
}

/// While the options are up over a root, neither L1 and R1 nor Up from the first row leave them. Back
/// closes them, and then the same keys go to the bar again.
#[test]
fn the_options_keep_the_keys_of_the_bar() {
    let d = Dump::blind((1280, 800), None);
    let (mut s, _console) = on_home(&d, &[], false);
    s.handle_menu(MenuEvent::Secondary);
    frames(&mut s, &d, 30);
    for key in [
        MenuEvent::JumpBack,
        MenuEvent::JumpForward,
        MenuEvent::Move(MenuDir::Up),
    ] {
        s.handle_menu(key);
        frames(&mut s, &d, 30);
        assert_eq!(s.tab, Tab::Hosts, "{key:?}");
        assert!(!s.on_bar(), "{key:?}");
        assert_eq!(on(&s).as_deref(), Some("menu PlayWith"), "{key:?}");
    }
    let keys = |s: &Shell| -> Vec<_> {
        let shown = s.picture.shown();
        let hints = shown
            .as_ref()
            .unwrap()
            .screens
            .iter()
            .flat_map(|s| &s.hints);
        hints.map(|h| h.key).collect()
    };
    assert_eq!(keys(&s), [HintKey::Confirm, HintKey::Back]);
    assert_eq!(s.handle_menu(MenuEvent::Back), Some(MenuPulse::Back));
    frames(&mut s, &d, 30);
    assert!(keys(&s).contains(&HintKey::Shoulders) && !keys(&s).contains(&HintKey::Back));
    s.handle_menu(MenuEvent::JumpForward);
    assert_eq!(s.tab, Tab::Games);
}

/// The page says its title once, on its picture: the bar has no line for it.
#[test]
fn the_page_says_its_title_once() {
    let d = Dump::blind((1280, 800), None);
    let (mut s, _console) = on_home(&d, &[0], false);
    s.handle_menu(MenuEvent::Tertiary);
    settle(&mut s, &d, &mut Pictures::default());
    crate::textprobe::begin();
    frames(&mut s, &d, 1);
    let runs = crate::textprobe::end();
    let said = runs.iter().filter(|r| r.text == "Harbour Lights").count();
    assert_eq!(said, 1);
}

/// A title's page as a person sees it: with a wide picture and with a cover alone, its options over
/// it and over Home, and the presets that are more than fit. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_title() {
    let d = Dump::from_env((1280, 800));
    for (name, bare, picture) in [
        ("title-picture", &[][..], true),
        ("title-cover", &[0], false),
    ] {
        let (mut s, _console) = on_home(&d, bare, picture);
        save(&mut s, &d, &format!("{name}-home"));
        s.handle_menu(MenuEvent::Tertiary);
        save(&mut s, &d, name);
        while go(&mut s, MenuDir::Down) == Some(MenuPulse::Move) {}
        save(&mut s, &d, &format!("{name}-down"));
        s.handle_menu(MenuEvent::Secondary);
        save(&mut s, &d, &format!("{name}-options"));
    }
    let (mut s, _console) = on_home(&d, &[], false);
    s.handle_menu(MenuEvent::Secondary);
    save(&mut s, &d, "options-home");
    let named = |i| PresetEntry::named(&format!("p{i}"), &format!("Preset number {i}"));
    let presets = (0..40).map(named).collect();
    s.store = Arc::new(SnapshotStore::new(s.settings.clone(), presets));
    s.handle_menu(MenuEvent::Confirm);
    save(&mut s, &d, "options-presets");
}
