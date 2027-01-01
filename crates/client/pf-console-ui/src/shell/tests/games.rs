//! Games as a person sees it: on the host in use, under the bar and over the legend.

use super::bar::{console, draw, home, on, retrace, settle, HELD};
use super::*;
use crate::glyphs::HintKey;
use crate::library::{DecodedPoster, LibraryGame};
use crate::screens::home::tests::gallery;
use crate::screens::library::{Choice, Filter, Msg};
use crate::view::kit::tests::pictures::picture;
use crate::view::shell::Shows;

pub(super) fn tell(s: &mut Shell, msg: Msg) {
    let mut fx = Outbox::default();
    let (mut ctx, top) = s.ctx_and_top();
    let Screen::Library(l) = top else {
        panic!("Games is on top");
    };
    l.tell(msg, &mut ctx, &mut fx);
    s.apply(fx);
}

fn fetches(s: &Shell) -> Vec<String> {
    let asked = s.bus.drain().into_iter();
    let host = asked.filter_map(|c| match c {
        ConsoleCmd::FetchLibrary { fp_hex, .. } => Some(fp_hex),
        _ => None,
    });
    host.collect()
}

fn shows(s: &Shell) -> (&str, bool) {
    match s.stack.first() {
        Some(Screen::Library(l)) => (l.host_key(), l.shelf_of(s.host_in_use().unwrap())),
        _ => panic!("Games is up"),
    }
}

/// Games is on the host in use, without a preset, though the tile of a preset that is pinned to it had
/// focus on Home.
#[test]
fn games_shows_the_host_in_use_and_no_card() {
    let (mut s, console) = console(home(), 1);
    let mut rows = console.hosts_snapshot().0;
    let pin = crate::model::PresetChip {
        id: "p1".into(),
        name: "Couch".into(),
        accent: None,
        bitrate_kbps: None,
        host_screen: None,
    };
    rows.push(HostRow {
        key: "aa11\0p1".into(),
        pin: Some(pin),
        ..rows[0].clone()
    });
    console.set_hosts(rows);
    settle(&mut s);
    s.library.set_games(&s.library.req(), gallery::games(&[]));
    settle(&mut s);
    press_until(&mut s, MenuEvent::Move(MenuDir::Left), "the preset", |s| {
        let said = s.focus_announcement().unwrap_or_default();
        said.contains("Couch")
    });
    s.handle_menu(MenuEvent::JumpForward);
    settle(&mut s);
    assert_eq!(shows(&s), ("aa11", true));
}

/// A host that sleeps is not asked for its titles, which would wake it: the page says that it sleeps.
/// Once it answers it is asked, once.
#[test]
fn a_sleeping_host_is_asked_once_it_answers() {
    let (mut s, console) = console(home(), 1);
    s.settings.default_host = Some("bb22".into());
    s.store.save(&s.settings);
    settle(&mut s);
    s.bus.drain();
    s.switch_tab(Tab::Games);
    settle(&mut s);
    assert_eq!(shows(&s).0, "bb22");
    assert!(fetches(&s).is_empty());
    let said = s.focus_announcement();
    assert_eq!(said.as_deref(), Some("Wake"));
    let mut rows = console.hosts_snapshot().0;
    rows[1].online = true;
    console.set_hosts(rows);
    settle(&mut s);
    assert_eq!(fetches(&s), ["bb22"]);
}

/// A host that nobody has asked yet is asked for its titles. Where that fails it is asked once more when it
/// is up.
#[test]
fn a_host_that_comes_up_is_asked_once_more() {
    let (mut s, console) = console(home(), 1);
    let mut rows = console.hosts_snapshot().0;
    (rows[0].online, rows[0].unasked, rows[0].can_wake) = (false, true, true);
    console.set_hosts(rows.clone());
    settle(&mut s);
    s.bus.drain();
    s.switch_tab(Tab::Games);
    settle(&mut s);
    assert_eq!(fetches(&s), ["aa11"]);
    s.library.set_phase(
        &s.library.req(),
        crate::library::LibraryPhase::Error {
            title: "Couldn't load the library".into(),
            body: "No answer.".into(),
            can_retry: true,
            pair: false,
        },
    );
    settle(&mut s);
    assert_eq!(s.focus_announcement().as_deref(), Some("Details\u{2026}"));
    assert!(fetches(&s).is_empty(), "nobody has answered yet");
    (rows[0].online, rows[0].unasked) = (true, false);
    console.set_hosts(rows);
    settle(&mut s);
    assert_eq!(fetches(&s), ["aa11"]);
}

/// Another host is picked from the bar while a collection is open: that goes with the titles it was of,
/// and Games is on the new host.
#[test]
fn a_collection_goes_with_its_host() {
    let (mut s, console) = console(home(), 1);
    let mut rows = console.hosts_snapshot().0;
    rows[1].online = true;
    console.set_hosts(rows);
    settle(&mut s);
    s.library.set_games(&s.library.req(), gallery::games(&[]));
    s.switch_tab(Tab::Games);
    settle(&mut s);
    tell(&mut s, Msg::Narrow(Filter::Collections));
    settle(&mut s);
    s.handle_menu(MenuEvent::Move(MenuDir::Down));
    s.handle_menu(MenuEvent::Confirm);
    settle(&mut s);
    assert_eq!(s.stack.len(), 2);
    let other = s.hosts[1].clone();
    s.use_host(&other);
    settle(&mut s);
    assert_eq!(s.stack.len(), 1);
    assert_eq!(shows(&s), ("bb22", true));
}

/// The search and the filters stand on the blur of the titles that run on under them: the shell's tray
/// reaches past both.
#[test]
fn the_finder_stands_on_the_blur_of_the_titles() {
    let d = Dump::blind((1280, 800), None);
    let (mut s, _console) = games(&d, 300, "grid");
    settle(&mut s);
    tell(&mut s, Msg::Letter(7));
    settle(&mut s);
    let Some(Screen::Library(page)) = s.stack.last() else {
        unreachable!("Games is in front")
    };
    let foot = page.peek().stands("search").expect("it is there").bottom;
    let tray = (super::TOP_BAND * s.last_k) as f32 + s.reach.get().0;
    assert!(tray > foot, "{tray} is over {foot}");
}

/// Back is named where it does something of the page's own, also on a root. While the field is open it
/// ends the typing. The shoulders go to no other tab then, nor while a sheet is up.
#[test]
fn the_legend_names_back_where_it_does_something() {
    let d = Dump::blind((1280, 800), None);
    let (mut s, _console) = games(&d, 30, "grid");
    settle(&mut s);
    let keys = |s: &Shell| -> Vec<HintKey> {
        let shown = s.picture.shown();
        let words = shown.as_ref().unwrap().screens.iter();
        words.flat_map(|w| w.hints.iter().map(|h| h.key)).collect()
    };
    assert!(keys(&s).contains(&HintKey::Shoulders));
    tell(&mut s, Msg::Search);
    settle(&mut s);
    let named = keys(&s);
    assert!(
        named.contains(&HintKey::Back) && !named.contains(&HintKey::Shoulders),
        "{named:?}"
    );
    s.text_input("har");
    s.handle_menu(MenuEvent::Back);
    settle(&mut s);
    assert!(!s.editing());
    let both = [HintKey::Shoulders, HintKey::Back];
    let named = |s: &Shell| both.map(|key| keys(s).contains(&key));
    assert_eq!(named(&s), [true, true], "Back clears the search");
    s.handle_menu(MenuEvent::Back);
    settle(&mut s);
    assert_eq!(named(&s), [true, false], "Back goes up to the tab");
    tell(&mut s, Msg::Sheet(Choice::Sort));
    settle(&mut s);
    assert_eq!(named(&s), [false, true], "Back shuts the sheet");
}

/// From what a controller of each family holds to what the page does: a pull of R2 goes a letter on, one
/// of L2 back, and ⧉ opens the search. The legend has all of them.
#[test]
fn every_controller_reaches_the_search_and_the_letters() {
    use pf_client_core::menu_nav::{MenuNav, MenuSample};
    let d = Dump::blind((1280, 800), None);
    let fonts = crate::theme::build_fonts().unwrap();
    let t = Instant::now();
    for pref in [
        GamepadPref::Xbox360,
        GamepadPref::DualSense,
        GamepadPref::SwitchPro,
    ] {
        let (mut s, _console) = games(&d, 300, "grid");
        let (mut surface, mut nav) = (d.surface(), MenuNav::new());
        let pad = PadInfo {
            name: "In hand".into(),
            pref,
            number: Some(1),
            ..Default::default()
        };
        let mut hold = |s: &mut Shell, view: bool, triggers: [i16; 2]| {
            let mut sample = MenuSample {
                triggers,
                ..Default::default()
            };
            sample.buttons[7] = view;
            let mut events = Vec::new();
            nav.poll(&sample, t, &mut events);
            for ev in events {
                s.handle_menu(ev);
            }
            for _ in 0..30 {
                let (canvas, viewport) = (surface.canvas(), d.viewport());
                let pads = std::slice::from_ref(&pad);
                s.render_in(canvas, &viewport, &fonts, Some("In hand"), Some(pref), pads);
            }
            let said = s.focus_announcement().unwrap_or_default();
            said.chars().next()
        };
        // The first title opens a launcher and has no letter.
        hold(&mut s, false, [0, 0]);
        let first = hold(&mut s, false, [0, i16::MAX]);
        hold(&mut s, false, [0, 0]);
        let hints = |shown: &Shows| -> Vec<HintKey> {
            let words = shown.screens.iter().flat_map(|w| &w.hints);
            words.map(|h| h.key).collect()
        };
        let keys = s.picture.shown().as_ref().map(hints).unwrap();
        for key in [HintKey::View, HintKey::Triggers] {
            assert!(keys.contains(&key), "{pref:?}: {keys:?}");
        }
        hold(&mut s, false, [0, 12_000]);
        let next = hold(&mut s, false, [0, i16::MAX]);
        assert!(next > first, "{pref:?}: {first:?} to {next:?}");
        assert_eq!(hold(&mut s, false, [0, 12_000]), next, "one pull");
        hold(&mut s, false, [0, 0]);
        assert_eq!(hold(&mut s, false, [i16::MAX, 0]), first);
        assert!(!s.editing());
        hold(&mut s, true, [0, 0]);
        assert!(s.editing(), "{pref:?}");
    }
}

/// The legend of Games names a button only where the controller in hand has it, by the drawing of its
/// family. A GameCube controller has no −, and so no key for the search.
#[test]
fn the_legend_names_the_buttons_of_the_controller_in_hand() {
    use crate::pad_art::Part;
    let d = Dump::blind((1280, 800), None);
    let fonts = crate::theme::build_fonts().unwrap();
    let (mut s, _console) = games(&d, 300, "grid");
    draw(&mut s, &d, &mut d.surface(), 60);
    let mut surface = d.surface();
    let ids = |key: HintKey| -> &[&str] {
        match key {
            HintKey::Confirm => &["A"],
            HintKey::Back => &["B"],
            HintKey::Tertiary => &["X"],
            HintKey::Secondary => &["Y"],
            HintKey::Shoulders => &["LB", "RB"],
            HintKey::Triggers => &["LT", "RT"],
            HintKey::View => &["Back"],
            HintKey::Menu => &["Start"],
            key => panic!("{key:?} is no button"),
        }
    };
    for &pref in GamepadPref::ALL {
        let art = crate::widgets::pad::art_for(Some(pref));
        let drawn = |id: &&str| {
            (art.parts.iter())
                .any(|p| matches!(p, Part::Button(on, _) | Part::Trigger(on, _) if on == id))
        };
        let has = |key| ids(key).iter().all(drawn);
        let pad = PadInfo {
            pref,
            ..Default::default()
        };
        for _ in 0..3 {
            let pads = std::slice::from_ref(&pad);
            s.render_in(
                surface.canvas(),
                &d.viewport(),
                &fonts,
                None,
                Some(pref),
                pads,
            );
        }
        let keys: Vec<HintKey> = s.hint_rects().into_iter().map(|(key, _)| key).collect();
        assert!(keys.contains(&HintKey::Confirm), "{pref:?}: {keys:?}");
        for &key in &keys {
            assert!(has(key), "{pref:?} has no {key:?}");
        }
        for key in [HintKey::View, HintKey::Triggers] {
            assert_eq!(keys.contains(&key), has(key), "{pref:?}: {key:?}");
        }
        let view = pref != GamepadPref::Switch2GameCube;
        assert_eq!(keys.contains(&HintKey::View), view, "{pref:?}");
    }
}

/// A page that has no use for ⧉ and the triggers is as it was after each of them.
#[test]
fn other_pages_leave_view_and_the_triggers_be() {
    let (mut s, _console) = console(home(), 2);
    for tab in TABS.into_iter().filter(|tab| *tab != Tab::Games) {
        s.switch_tab(tab);
        settle(&mut s);
        let state = |s: &mut Shell| {
            let over = (s.editing(), s.sheet.is_some(), s.on_bar());
            (s.tab, s.stack.len(), s.focus_announcement(), over)
        };
        let was = state(&mut s);
        for ev in [MenuEvent::View, MenuEvent::PageBack, MenuEvent::PageForward] {
            assert_eq!(s.handle_menu(ev), None, "{tab:?}: {ev:?}");
            settle(&mut s);
            assert_eq!(state(&mut s), was, "{tab:?}: {ev:?}");
        }
    }
}

/// A tab is a step away from every state of Games, and Games is as it was left on the way back.
#[test]
fn games_is_as_it_was_left() {
    let (mut s, _console) = console(home(), 1);
    settle(&mut s);
    s.library.set_games(&s.library.req(), gallery::games(&[]));
    s.switch_tab(Tab::Games);
    settle(&mut s);
    tell(&mut s, Msg::Narrow(Filter::Collections));
    settle(&mut s);
    let on = |s: &Shell| match s.stack.last() {
        Some(Screen::Library(l)) => l.peek().focused().map(|on| on.0),
        _ => None,
    };
    s.handle_menu(MenuEvent::Move(MenuDir::Right));
    settle(&mut s);
    let left = on(&s);
    assert!(
        left.as_ref().is_some_and(|on| on.starts_with("\0deck")),
        "{left:?}"
    );
    s.handle_menu(MenuEvent::JumpForward);
    settle(&mut s);
    s.handle_menu(MenuEvent::JumpBack);
    settle(&mut s);
    assert_eq!(on(&s), left);
}

/// The gallery's titles and `more` after them, most with a picture.
fn titles(more: usize) -> (Vec<LibraryGame>, Vec<(String, skia_safe::Image)>) {
    const FIRST: [&str; 12] = [
        "Amber", "Birch", "Cobalt", "Drift", "Ember", "Fjord", "Granite", "Hazel", "Indigo",
        "Jade", "Willow", "Yonder",
    ];
    const THEN: [&str; 9] = [
        "Harbour", "Orchard", "Meridian", "Parade", "Engine", "Ferry", "Station", "Choir", "Road",
    ];
    let mut list = gallery::games(&[]);
    let mut covers = Vec::new();
    for i in 0..more {
        let id = format!("more:{i}");
        let name = [
            FIRST[i % FIRST.len()],
            THEN[(i / FIRST.len() + i) % THEN.len()],
        ]
        .join(" ");
        if i % 9 != 4 && i < 60 {
            covers.push((id.clone(), picture(i + 20, (300, 450)).0));
        }
        list.push(LibraryGame {
            id,
            title: match i / 108 {
                0 => name,
                n => format!("{name} {}", n + 1),
            },
            store: ["steam", "steam", "gog", "heroic"][i % 4].into(),
            ..Default::default()
        });
    }
    for (g, name) in list
        .iter_mut()
        .skip(1)
        .zip(["PEGI 3", "PEGI 7", "PEGI 12", "PEGI 16"])
    {
        g.age_ratings = pf_client_core::library::AgeRating::parse(name)
            .into_iter()
            .collect();
    }
    (list, covers)
}

/// A console on Games over [`titles`], sorted by name.
pub(super) fn games(d: &Dump, more: usize, view: &str) -> (Shell, ConsoleShared) {
    let (mut s, console) = console(home(), 4);
    d.ground(&mut s.settings);
    s.settings.library_sort = "title".into();
    s.settings.library_view = view.into();
    for i in [2, 5, 7, 9, 11] {
        crate::library::toggle_favorite(&mut s.settings, "aa11", &gallery::id(i));
    }
    s.store.save(&s.settings);
    s.sync();
    let (list, covers) = titles(more);
    s.library.set_games(&s.library.req(), list);
    gallery::covers(&s.library);
    for (id, cover) in covers {
        s.library
            .push_decoded(id, DecodedPoster::new(cover).unwrap());
    }
    s.switch_tab(Tab::Games);
    (s, console)
}

/// [`games`], with titles that every board rated: the most limits that the age sheet can offer.
pub(super) fn rated(d: &Dump) -> (Shell, ConsoleShared) {
    let (s, console) = games(d, 40, "grid");
    let (mut list, _) = titles(40);
    let all = pf_client_core::library::AgeRating::all();
    for (game, rating) in list.iter_mut().zip(all) {
        game.age_ratings = vec![rating];
    }
    s.library.set_games(&s.library.req(), list);
    (s, console)
}

/// Up from any cover of the first row goes to the line of the filters, and along that line is what is
/// hidden for a person: past one filter and past many, in every window. Down from there is back at the
/// covers.
#[test]
fn what_is_hidden_is_along_the_line_over_the_covers() {
    use crate::model::ProfilesAnswer;
    use pf_client_core::profiles::{ListedProfile, ProfilePick};
    use MenuDir::{Down, Left, Right, Up};
    const HIDDEN: &str = "\0hidden";
    let person = |id: &str, name: &str| ListedProfile {
        id: id.into(),
        display_name: name.into(),
        owner: id == "own",
        person: id != "own",
        ..Default::default()
    };
    let on = |s: &Shell| match s.stack.last() {
        Some(Screen::Library(l)) if !s.on_bar() => l.peek().focused().expect("a stop"),
        _ => panic!("focus has left the page"),
    };
    let mut lost = Vec::new();
    for (size, k) in [
        ((1280, 800), None),
        ((710, 800), None),
        ((960, 540), Some(0.9)),
        ((780, 1688), Some(2.0)),
        ((2130, 2400), Some(3.0)),
    ] {
        for stores in [1, 4] {
            let d = Dump::blind(size, k);
            let mut surface = d.surface();
            let (mut s, console) = games(&d, 0, "grid");
            let list = (0..9).map(|i| LibraryGame {
                id: format!("t{i}"),
                title: format!("Title {i}"),
                store: ["steam", "gog", "heroic", "epic"][i % stores].into(),
                ..Default::default()
            });
            s.library.set_games(&s.library.req(), list.collect());
            let mut rows = console.hosts_snapshot().0;
            rows[0].profile = Some(ProfilePick {
                id: "kid".into(),
                display_name: "Kid".into(),
                remember: true,
                ..Default::default()
            });
            console.set_hosts(rows);
            let listed = vec![person("own", "Mara"), person("kid", "Kid")];
            s.profiles.learn("aa11", &ProfilesAnswer::Listed(listed));
            draw(&mut s, &d, &mut surface, 60);
            let top = on(&s).1.top;
            let mut go = |s: &mut Shell, dir| {
                s.handle_menu(MenuEvent::Move(dir));
                draw(s, &d, &mut surface, 30);
                on(s)
            };
            for i in 0..9 {
                // The line remembers no more than its first filter.
                for to in ["\0all".to_owned(), format!("t{i}")] {
                    tell(&mut s, Msg::Go(to));
                    draw(&mut s, &d, &mut d.surface(), 30);
                }
                let (from, at) = on(&s);
                if at.top > top + 1.0 {
                    break;
                }
                let mut now = go(&mut s, Up);
                let mut path = vec![now.0.clone()];
                for dir in [Right, Left] {
                    while now.0 != HIDDEN {
                        let next = go(&mut s, dir);
                        let along = (next.1.center_y() - now.1.center_y()).abs() < 1.0;
                        if next.0 == now.0 || !along {
                            break;
                        }
                        now = next;
                        path.push(now.0.clone());
                    }
                }
                if now.0 != HIDDEN {
                    lost.push(format!("{size:?}, {stores} stores, {from}: {path:?}"));
                } else {
                    let down = go(&mut s, Down).0;
                    assert!(down.starts_with('t'), "{size:?}: down to {down}");
                }
            }
        }
    }
    assert!(lost.is_empty(), "{}", lost.join("\n"));
}

/// Up goes back through the covers the way that Down came, a row a step, from any depth and column, however
/// fast the steps come. Only from the first row does it go on to the line over the covers.
#[test]
fn up_goes_back_through_the_covers_the_way_down_came() {
    let d = Dump::blind((1280, 800), None);
    let (mut s, _console) = games(&d, 66 - gallery::games(&[]).len(), "grid");
    settle(&mut s);
    let mut columns = 0;
    while !on(&s).starts_with('\0') {
        columns += 1;
        let from = on(&s);
        for frames in [HELD, 40] {
            for downs in [3, 8] {
                retrace(&mut s, downs, frames);
            }
            s.handle_menu(MenuEvent::Move(MenuDir::Up));
            settle(&mut s);
            let over = on(&s);
            assert!(over == "search" || over.starts_with('\0'), "{from}: {over}");
            tell(&mut s, Msg::Go(from.clone()));
            settle(&mut s);
        }
        s.handle_menu(MenuEvent::Move(MenuDir::Right));
        settle(&mut s);
        if on(&s) == from {
            break;
        }
    }
    assert_eq!(columns, 6);
}

/// A title goes, and the first cover of the next row flies up to the end of its row. However far that has
/// come, a step from the first row takes it for one beside: Up goes to the line over the covers, and Down
/// to the row under them.
#[test]
fn a_cover_in_flight_is_in_the_row_that_it_goes_to() {
    let mut lost = Vec::new();
    for (size, k) in [((1280, 800), None), ((960, 540), Some(0.9))] {
        let d = Dump::blind(size, k);
        let mut surface = d.surface();
        let (mut s, _console) = games(&d, 0, "grid");
        let all: Vec<_> = (0..16)
            .map(|i| LibraryGame {
                id: format!("t{i:02}"),
                title: format!("Title {i:02}"),
                store: "steam".into(),
                ..Default::default()
            })
            .collect();
        let mut fewer = all.clone();
        fewer.remove(2);
        let row = |s: &Shell, id: &str| match s.stack.last() {
            Some(Screen::Library(l)) => l.peek().stands(id).expect("a cover").center_y(),
            _ => unreachable!("Games is open"),
        };
        for dir in [MenuDir::Up, MenuDir::Down] {
            for frames in (1..40).step_by(3) {
                s.library.set_games(&s.library.req(), all.clone());
                draw(&mut s, &d, &mut surface, 2);
                tell(&mut s, Msg::Go("t03".into()));
                draw(&mut s, &d, &mut surface, 60);
                s.library.set_games(&s.library.req(), fewer.clone());
                draw(&mut s, &d, &mut surface, frames);
                assert_eq!(on(&s), "t03");
                s.handle_menu(MenuEvent::Move(dir));
                draw(&mut s, &d, &mut surface, 60);
                let to = on(&s);
                let fits = match dir {
                    MenuDir::Up => !to.starts_with('t'),
                    _ => to.starts_with('t') && row(&s, &to) > row(&s, "t03") + 1.0,
                };
                if !fits {
                    lost.push(format!("{size:?}, {dir:?} after {frames} frames: {to}"));
                }
            }
        }
    }
    assert!(lost.is_empty(), "{}", lost.join("\n"));
}

/// Games in each of its states, for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_games() {
    let d = Dump::from_env((1280, 800));
    let rest = |s: &mut Shell| draw(s, &d, &mut d.surface(), 60);
    let save = |s: &mut Shell, name: &str| {
        let mut surface = d.surface();
        draw(s, &d, &mut surface, 90);
        d.save(&mut surface, name);
    };
    let go = |s: &mut Shell, dir| _ = s.handle_menu(MenuEvent::Move(dir));
    let (mut s, _console) = games(&d, 300, "grid");
    rest(&mut s);
    go(&mut s, MenuDir::Right);
    save(&mut s, "games-grid");
    go(&mut s, MenuDir::Up);
    save(&mut s, "games-pill");
    tell(&mut s, Msg::Letter(7));
    save(&mut s, "games-letter");
    tell(&mut s, Msg::Sheet(Choice::Age));
    save(&mut s, "games-age");
    s.handle_menu(MenuEvent::Back);
    tell(&mut s, Msg::Sheet(Choice::All));
    save(&mut s, "games-options");
    s.handle_menu(MenuEvent::Back);
    tell(&mut s, Msg::Search);
    rest(&mut s);
    s.text_input("Har");
    save(&mut s, "games-search");
    s.text_input("zz");
    s.handle_menu(MenuEvent::Back);
    save(&mut s, "games-nothing");
    s.handle_menu(MenuEvent::Back);
    rest(&mut s);
    tell(&mut s, Msg::Narrow(Filter::Collections));
    rest(&mut s);
    let on_tile = |s: &Shell| match s.stack.last() {
        Some(Screen::Library(page)) => {
            (page.peek().focused()).is_some_and(|(on, _)| on.starts_with("\0deck"))
        }
        _ => unreachable!("Games is in front"),
    };
    while !on_tile(&s) {
        go(&mut s, MenuDir::Down);
        rest(&mut s);
    }
    save(&mut s, "games-collections");
    s.handle_menu(MenuEvent::Confirm);
    save(&mut s, "games-collection");

    let (mut s, _console) = games(&d, 300, "shelf");
    rest(&mut s);
    tell(&mut s, Msg::Letter(3));
    go(&mut s, MenuDir::Right);
    save(&mut s, "games-shelf");
    let (list, _) = titles(40);
    let host = s.hosts[0].clone();
    let mut hidden = LibraryScreen::hidden(&host, "kid", "Kid");
    hidden.set_hidden_list(crate::model::HiddenAnswer::Listed(list));
    s.push_screen(Screen::Library(hidden));
    save(&mut s, "games-hidden");

    let (mut s, console) = games(&d, 0, "grid");
    let mut rows = console.hosts_snapshot().0;
    (rows[0].online, rows[0].can_wake) = (false, true);
    console.set_hosts(rows);
    save(&mut s, "games-asleep");
    let (mut s, _console) = games(&d, 0, "grid");
    let req = s.library.req();
    s.library
        .set_phase(&req, crate::library::LibraryPhase::Loading);
    save(&mut s, "games-loading");
}
