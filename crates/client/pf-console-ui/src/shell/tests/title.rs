//! A title's page, its options and what leads to them, in the console.

use super::bar::draw;
use super::flights::{hurry, launch, on_games};
use super::home::{save, settle, with_picture, with_titles};
use super::*;
use crate::glyphs::HintKey;
use crate::screens::home::tests::gallery::{self, Pictures};
use crate::screens::title::tests::told;
use crate::store::{PresetEntry, SnapshotStore};
use crate::widgets::framed::DREW;
use pf_client_core::library::ArtKind;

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

/// X on a cover opens the title's page, and Back leaves a person on the cover. What both pages show flies
/// there and back again: the cover of a title without a wide picture, the wide picture that an open cover
/// has, and that with the shade on it where Home has those behind it, with the name and the line under that.
/// Under Reduce Motion nothing flies.
#[test]
fn a_cover_opens_the_page_and_back() {
    let d = Dump::blind((1280, 800), None);
    for (bare, picture, reduced, flying) in [
        (&[][..], false, false, 1),
        (&[0], false, false, 1),
        (&[], true, false, 4),
        (&[0], true, false, 3),
        (&[0], false, true, 0),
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
            assert_eq!(flies, flying, "{case}");
            settle(&mut s, &d, &mut Pictures::default());
        }
        assert_eq!(on(&s), was);
    }
}

/// How strong the page `of` is as a whole, and where its left edge is on screen.
fn stands(s: &Shell, of: ScopeKey) -> (f32, f32) {
    let mut tree = s.picture.tree().borrow_mut();
    if !tree.holds(of) {
        return (0.0, 0.0);
    }
    let around = tree.entered();
    let page = tree.enter(of);
    let at = page.room_from("title").map_or(0.0, |r| r.left);
    let stands = (page.strength(), at);
    tree.enter(around);
    stands
}

/// A page whose wide picture is there comes with it, from the cover that has it: the page fades in within a
/// tenth of a second, a little larger than it is, and settles. It never shows an edge. Back takes it away the same way, also from
/// half-way in, and focus is on the cover again. Under Reduce Motion it only fades.
#[test]
fn a_page_settles_and_goes_back_the_same_way() {
    let d = Dump::blind((1280, 800), None);
    for reduced in [false, true] {
        let (mut s, _console) = on_home(&d, &[], false);
        s.settings.reduce_motion = reduced;
        let was = on(&s);
        // Its picture is there from the first visit on.
        for key in [MenuEvent::Tertiary, MenuEvent::Back] {
            s.handle_menu(key);
            settle(&mut s, &d, &mut Pictures::default());
        }
        s.fake_clock = Some((1000.0, 1.0 / 60.0));
        for frames_in in [40, 4] {
            s.handle_menu(MenuEvent::Tertiary);
            assert!(page(&s));
            let mut of = None;
            let mut way = |s: &mut Shell, key: Option<MenuEvent>, count: usize| {
                key.into_iter().for_each(|key| _ = s.handle_menu(key));
                let mut way = Vec::new();
                for _ in 0..count {
                    DREW.take();
                    frames(s, &d, 1);
                    let wide = |p: &(skia_safe::ISize, Rect)| p.0.width > p.0.height;
                    // The page has joined the console's tree by its first frame.
                    let of = *of.get_or_insert_with(|| s.stack.last().unwrap().view().scope());
                    way.push((stands(s, of), DREW.take().iter().any(wide)));
                }
                way
            };
            let there = way(&mut s, None, frames_in);
            assert!(
                there.iter().all(|f| f.1),
                "the picture is there from the first frame on"
            );
            assert!(there[0].0 .0 < 0.3 && there[3].0 .0 > 0.4, "{there:?}");
            if frames_in == 40 {
                assert!(
                    there[6].0 .0 > 0.7 && there[39].0 == (1.0, 0.0),
                    "{there:?}"
                );
            }
            let back = way(&mut s, Some(MenuEvent::Back), 40);
            assert_eq!(back[39].0 .0, 0.0);
            for (f, next) in there
                .iter()
                .zip(&there[1..])
                .chain(back.iter().zip(&back[1..]))
            {
                let ((_, at), (shows, then)) = (f.0, next.0);
                if shows == 0.0 {
                    continue;
                }
                assert!(at < 0.5 && at > -20.0, "no edge shows: {at}");
                assert!((then - at).abs() < 6.0, "{at}, then {then}");
                assert!(!reduced || at == 0.0, "{at}");
            }
            assert!(
                reduced || there[0].0 .1 < -10.0 && back[20].0 .1 < -10.0,
                "{back:?}"
            );
            let turns = back[0].0 .0 - there[frames_in - 1].0 .0;
            assert!(turns.abs() < 0.3, "it turns where it is: {turns}");
            assert_eq!((page(&s), on(&s)), (false, was.clone()));
        }
    }
}

/// The words of the page come one after another: the name, the buttons, the facts. Each rises a little to
/// its place, and all stand within 0.45 s of the press. Under Reduce Motion they are there with the page.
#[test]
fn the_words_of_a_page_come_in_turn() {
    let d = Dump::blind((1280, 1080), Some(1.0));
    for reduced in [false, true] {
        let (mut s, _console) = on_home(&d, &[0], false);
        s.settings.reduce_motion = reduced;
        s.fake_clock = Some((1000.0, 1.0 / 60.0));
        s.handle_menu(MenuEvent::Tertiary);
        frames(&mut s, &d, 1);
        let mut way = Vec::new();
        for _ in 0..30 {
            let of = s.stack.last().unwrap().view().scope();
            let mut tree = s.picture.tree().borrow_mut();
            let around = tree.entered();
            let words = ["name", "Play", "facts"].map(|id| {
                let page = tree.enter(of);
                let all = page.stand();
                let (.., at, there) = all.iter().find(|w| w.1 == id).expect(id);
                (at.top, there / page.strength())
            });
            tree.enter(around);
            drop(tree);
            way.push(words);
            frames(&mut s, &d, 1);
        }
        let last = way[29];
        for (i, now) in way.iter().enumerate() {
            let there = now.map(|w| w.1);
            assert!(
                there[0] >= there[1] && there[1] >= there[2],
                "{i}: {there:?}"
            );
            assert!(!reduced || there == [1.0; 3], "{i}: {there:?}");
            assert!(i < 26 || *now == last, "{i}: {now:?}");
        }
        assert_eq!(last.map(|w| w.1), [1.0; 3]);
        let early = way[4];
        assert!(reduced || early[0].1 > early[2].1 + 0.3, "{early:?}");
        assert!(reduced || way[1][0].0 > last[0].0 + 3.0, "{:?}", way[1]);
    }
}

/// What stands on the line of the title's name on a page.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Named {
    Nothing,
    /// How strong it is.
    Logo(f32),
    /// The same of the name in type.
    Type(f32),
}

/// What stands on the name's line of the page in front, and where what is under it stands on that page:
/// the first button and the facts, where it has those.
fn named(s: &Shell) -> (Named, Vec<Rect>) {
    let of = s.stack.last().unwrap().view().scope();
    let mut tree = s.picture.tree().borrow_mut();
    let around = tree.entered();
    let page = tree.enter(of);
    let (all, strength) = (page.stand(), page.strength());
    tree.enter(around);
    let at = |id: &str| {
        all.iter()
            .find(|w| w.1 == id)
            .map(|w| (w.2, w.3 / strength))
    };
    // The type has the line to itself, and a logo is as wide as it is.
    let named = match at("name") {
        Some((at, there)) if at.width() > 400.0 => Named::Type(there),
        Some((_, there)) => Named::Logo(there),
        None => Named::Nothing,
    };
    let under = ["Play", "facts"].into_iter().filter_map(at);
    (named, under.map(|w| w.0).collect())
}

/// The frame of a page number `i`, where the logo comes `after` so many. No other picture does.
fn with_logo(s: &mut Shell, d: &Dump, i: usize, after: usize, asked: &mut Vec<String>) {
    let asks = s.library.take_picture_asks().into_iter();
    asked.extend(asks.filter(|a| a.1 == ArtKind::Logo).map(|a| a.0));
    let now = if i >= after { asked.len() } else { 0 };
    for id in asked.drain(..now) {
        let logo = gallery::answer(&id, ArtKind::Logo);
        s.library.push_picture(&id, ArtKind::Logo, Some(logo));
    }
    frames(s, d, 1);
    if (after..after + 5).contains(&i) {
        // Another thread decodes it.
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
}

/// The frames of the page in front over two seconds, where the logo comes `after` so many.
fn waits(s: &mut Shell, d: &Dump, after: usize) -> Vec<(Named, Vec<Rect>)> {
    let mut asked = Vec::new();
    let frame = |i| {
        with_logo(s, d, i, after, &mut asked);
        named(s)
    };
    (0..120).map(frame).collect()
}

/// A page always has the name of its title. Where the title has no logo the name stands in type from the
/// first frame. A logo on its way is waited for a quarter of a second, and fades in; one that is later is
/// for the next visit, and this one keeps the name in type. What is under the line stays where it is.
#[test]
fn a_page_always_has_its_name() {
    for size in [(1280, 800), (800, 640)] {
        let d = Dump::blind(size, Some(1.0));
        let page = |after: usize, logos: bool| {
            let (mut s, _console) = on_games(&d, &[], false);
            if !logos {
                let mut games = s.library.shelf_for_test().1;
                games.iter_mut().for_each(|g| g.art.logo = None);
                s.library.set_games(&s.library.req(), games);
                frames(&mut s, &d, 1);
            }
            s.fake_clock = Some((1000.0, 1.0 / 60.0));
            hurry(&mut s, &d);
            waits(&mut s, &d, after)
        };
        let (bare, soon, late) = (page(0, false), page(6, true), page(36, true));
        let typed = |w: &(Named, Vec<Rect>)| matches!(w.0, Named::Type(_));
        assert!(bare.iter().all(typed), "{:?}", bare[0].0);
        assert_eq!(bare[30].0, Named::Type(1.0));

        assert!(!soon.iter().any(typed), "never the name");
        let first = soon.iter().position(|w| w.0 != Named::Nothing);
        let first = first.expect("the logo");
        assert!((6..12).contains(&first), "{first}");
        assert!(matches!(soon[first].0, Named::Logo(there) if there < 0.5));
        assert_eq!(soon[60].0, Named::Logo(1.0));

        let first = late.iter().position(|w| w.0 != Named::Nothing);
        assert!((15..18).contains(&first.expect("the name")), "{first:?}");
        assert!(late[18..].iter().all(typed), "{:?}", late[119].0);
        assert_eq!(late[119].0, Named::Type(1.0));

        assert_eq!(bare[60].1, bare[119].1);
        for (i, (soon, late)) in soon.iter().zip(&late).enumerate() {
            assert_eq!(soon.1.len(), 2);
            assert_eq!(soon.1, late.1, "{size:?}, frame {i}");
        }
        assert_eq!(late[30].1, late[119].1, "{size:?}");
    }
}

/// Home keeps to that too where its page is about the title in focus, from when focus came to it, and so
/// does the wait for a stream.
#[test]
fn home_and_the_wait_have_the_name_too() {
    let d = Dump::blind((1280, 800), Some(1.0));
    let (mut s, _console) = on_home(&d, &[], true);
    s.fake_clock = Some((1000.0, 1.0 / 60.0));
    for (after, logo) in [(6, true), (36, false)] {
        go(&mut s, MenuDir::Right);
        let way = waits(&mut s, &d, after);
        assert_eq!(way[2].0, Named::Nothing);
        let last = if logo {
            Named::Logo(1.0)
        } else {
            Named::Type(1.0)
        };
        assert_eq!(way[119].0, last);
        let other = |w: &(Named, Vec<Rect>)| matches!(w.0, Named::Type(_)) == logo;
        assert!(!way[2..].iter().any(|w| w.0 != Named::Nothing && other(w)));
    }
    let (mut s, _console) = on_games(&d, &[], false);
    s.fake_clock = Some((1000.0, 1.0 / 60.0));
    go(&mut s, MenuDir::Right);
    frames(&mut s, &d, 2);
    launch(&mut s, &d);
    let (mut asked, mut said) = (Vec::new(), Vec::new());
    for i in 0..120 {
        with_logo(&mut s, &d, i, 36, &mut asked);
        let shown = s.picture.shown().clone().and_then(|s| s.wait);
        let face = shown.expect("it waits").face;
        said.push((face.name.is_empty(), face.logo.is_some()));
    }
    assert!(said[..14].iter().all(|w| *w == (true, false)), "{said:?}");
    assert!(said[18..].iter().all(|w| *w == (false, false)), "{said:?}");
}

/// X dips the cover that it opens in the frame after the press, as OK does what it opens.
#[test]
fn x_dips_the_cover_that_it_opens() {
    let d = Dump::blind((1280, 800), None);
    let (mut s, _console) = on_home(&d, &[], false);
    s.fake_clock = Some((1000.0, 1.0 / 60.0));
    let plate = |s: &mut Shell| {
        crate::render::frame_begins();
        frames(s, &d, 1);
        let plates = crate::render::drawn();
        plates.iter().map(|p| p.rect.height()).fold(0.0, f32::max)
    };
    let rests = plate(&mut s);
    s.handle_menu(MenuEvent::Tertiary);
    // The page steps back as well, by a tenth of that.
    let dipped = plate(&mut s) / rests;
    assert!(dipped < 0.98, "{dipped}");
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
