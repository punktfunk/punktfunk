//! Home on a testbed: where focus is, what each key does on each thing, and which page a host's
//! state leads to.

use super::layout::HOME_LAYOUT_KEY;
use super::rows::Holds;
use super::state::{Act, Page, ADD};
use super::tile::host_status;
use super::*;
use crate::art::pictures::Behind;
use crate::glyphs::HintKey;
use crate::library::{LibraryGame, LibraryPhase, DESKTOP_ID};
use crate::model::{AppUpdate, ConsoleCmd, PresetChip, RequestKey, UpdateHow, UpdateOffer};
use crate::platform::Platform;
use crate::pointer::PointerKind;
use crate::screens::{Ctx, Device, Nav, Outbox, Screen, ScreenView};
use crate::testbed::Testbed;
use crate::textprobe::Run;
use crate::theme::space;
use crate::view::{Drawn, Hosted};
use crate::widgets::TRAY_LEAD;
use pf_client_core::host_status::Status;
use pf_client_core::library::RunningGame;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse, PadInfo};
use pf_client_core::trust::Settings;
use skia_safe::{Point, Rect};

pub(crate) mod gallery;
mod offers;
use gallery::id;

type Bed = Testbed<HomeScreen>;

fn host(key: &str, name: &str) -> HostRow {
    HostRow {
        id: Some(format!("id-{key}")),
        ..HostRow::fixture(key, name)
    }
}

fn desk() -> HostRow {
    host("aa", "Living Room PC")
}

/// Hands Home's library the titles of host `fp`.
fn listed(bed: &mut Bed, fp: &str, games: Vec<LibraryGame>) {
    let req = RequestKey::new(fp);
    bed.library.begin_for_test(&req);
    bed.library.set_games(&req, games);
}

/// Home over the titles of [`gallery`].
fn full() -> Bed {
    crate::screens::settings::tests::fake_home();
    let mut bed = Testbed::new(HomeScreen::new(), &[desk()]);
    listed(&mut bed, "aa", gallery::games(&[]));
    bed.frames(3);
    bed
}

/// The name of title `i` in the row called `row`.
fn at(row: &str, i: usize) -> Option<String> {
    Some(format!("{row} {}", id(i)))
}

fn desktop() -> Option<String> {
    Some(format!("continue {DESKTOP_ID}"))
}

/// What a press asked for, taken.
fn press<S: Drawn>(bed: &mut Testbed<Hosted<S>>, ev: MenuEvent) -> Outbox {
    bed.pad(ev);
    std::mem::take(&mut bed.fx)
}

fn pushed(fx: Outbox) -> Screen {
    match fx.nav {
        Some(Nav::Push(screen)) => *screen,
        _ => panic!("nothing opened"),
    }
}

/// Focus starts on the desktop while the titles load and goes to the one played last once they are
/// here. One that a person has moved stays where it is.
#[test]
fn focus_starts_on_what_was_played_last() {
    let mut bed = Testbed::new(HomeScreen::new(), &[desk()]);
    bed.frames(3);
    assert_eq!(bed.focus(), desktop());
    listed(&mut bed, "aa", gallery::games(&[]));
    bed.frames(3);
    assert_eq!(bed.focus(), at("continue", 0));
    bed.go(MenuDir::Right);
    bed.go(MenuDir::Down);
    let on = bed.focus();
    assert!(
        on.as_ref().is_some_and(|on| on.starts_with("not_played ")),
        "{on:?}"
    );
    listed(&mut bed, "aa", gallery::games(&[]));
    bed.frames(3);
    assert_eq!(bed.focus(), on);
}

/// OK starts a title, X opens its page, Y its options over Home. On the desktop X and Y open what the
/// host has of the two.
#[test]
fn each_key_acts_on_what_has_focus() {
    let mut bed = full();
    assert_eq!(
        bed.hints()[..3],
        [HintKey::Confirm, HintKey::Tertiary, HintKey::Secondary]
    );
    let start = press(&mut bed, MenuEvent::Confirm)
        .connect
        .expect("a launch");
    assert_eq!(start.launch, Some(id(0)));
    let page = pushed(press(&mut bed, MenuEvent::Tertiary));
    assert!(matches!(page, Screen::Title(_)));
    assert_eq!(page.view().title(), "Harbour Lights");
    assert!(press(&mut bed, MenuEvent::Secondary).nav.is_none());
    assert_eq!(bed.hints(), [HintKey::Confirm, HintKey::Back]);
    press(&mut bed, MenuEvent::Back);

    bed.go(MenuDir::Left);
    assert_eq!(bed.focus(), desktop());
    let stream = press(&mut bed, MenuEvent::Confirm)
        .connect
        .expect("a connect");
    assert_eq!(
        (stream.launch, stream.title.as_str()),
        (None, "Living Room PC")
    );
    for key in [MenuEvent::Tertiary, MenuEvent::Secondary] {
        let Screen::CardMenu(menu) = pushed(press(&mut bed, key)) else {
            panic!("the desktop is the host");
        };
        assert!(menu.title().starts_with("Living Room PC"));
    }
}

/// The last row with focus opens the list of Home's rows.
fn ends_with_the_rows<S: Drawn>(bed: &mut Testbed<Hosted<S>>, last: &str) -> Outbox {
    bed.frames(1);
    while bed.go(MenuDir::Down) == Some(MenuPulse::Move) {}
    assert_eq!(bed.focus().as_deref(), Some(last));
    press(bed, MenuEvent::Confirm)
}

/// The options of a cover, and those of the desktop, end with the list of Home's rows.
#[test]
fn the_options_lead_to_the_rows_of_home() {
    let mut bed = full();
    press(&mut bed, MenuEvent::Secondary);
    let rows = pushed(ends_with_the_rows(&mut bed, "menu HomeRows"));
    assert!(matches!(rows, Screen::Customize(_)));
    bed.frames(1);
    bed.go(MenuDir::Left);
    assert_eq!(bed.focus(), desktop());
    let Screen::CardMenu(menu) = pushed(press(&mut bed, MenuEvent::Secondary)) else {
        panic!("the desktop is the host");
    };
    let mut menu = Testbed::new(menu, &[desk()]);
    let Some(Nav::Replace(rows)) = ends_with_the_rows(&mut menu, "HomeRows").nav else {
        panic!("nothing opened");
    };
    assert!(matches!(*rows, Screen::Customize(_)));
}

/// The options stand beside the cover that they are of, a plate's width over its top, and stay there
/// while a person goes through them.
#[test]
fn the_options_stand_beside_their_cover() {
    let mut bed = full();
    let cover = bed.place(&at("continue", 0).unwrap());
    press(&mut bed, MenuEvent::Secondary);
    bed.settle();
    let first = bed.place("menu PlayWith");
    assert!(
        (20.0..40.0).contains(&(first.left - cover.right)),
        "{first:?} {cover:?}"
    );
    assert!((first.top - cover.top).abs() < 12.0, "{first:?} {cover:?}");
    bed.go(MenuDir::Down);
    bed.settle();
    assert_eq!(bed.place("menu PlayWith"), first);
}

/// A collection opens the titles in it.
#[test]
fn a_collection_opens_its_titles() {
    let mut bed = full();
    let mut games = gallery::games(&[]);
    for (i, g) in games.iter_mut().enumerate() {
        g.platform = Some(if i % 2 == 0 { "PC" } else { "PS2" }.into());
    }
    listed(&mut bed, "aa", games);
    bed.frames(3);
    while !bed.focus().unwrap().starts_with("collections ") {
        assert_eq!(bed.go(MenuDir::Down), Some(MenuPulse::Move));
        bed.frames(2);
    }
    assert!(matches!(
        pushed(press(&mut bed, MenuEvent::Confirm)),
        Screen::Library(_)
    ));
    assert_eq!(bed.pad(MenuEvent::Tertiary), Some(MenuPulse::Boundary));
}

/// A collection's tile has the covers of its first titles, up to three, also where no other row shows
/// them. It says how many titles there are.
#[test]
fn a_collection_shows_its_covers() {
    let mut bed = full();
    let others = "-together,-favorites,-not_played,-play_again,-launchers,-genres";
    bed.settings.library_sections = format!("collections,{others}");
    let mut games = gallery::games(&[]);
    games.iter_mut().for_each(|g| g.stats = None);
    listed(&mut bed, "aa", games);
    gallery::fetched(&bed.library);
    served(&mut bed);
    let decks = bed.with(|s, _, _| {
        let (cut, shown) = (s.last().unwrap(), s.shown());
        let row = &cut.rows[cut.row("collections").unwrap()];
        let Holds::Collections(all) = &row.holds else {
            panic!("no collections");
        };
        let here = |c| cut.deck(c, &shown).iter().flatten().count();
        all.iter().map(|c| (c.count, here(c))).collect::<Vec<_>>()
    });
    assert_eq!(decks, [(4, 3), (4, 3), (1, 1), (3, 3), (2, 2), (4, 3)]);
    bed.go(MenuDir::Down);
    assert_eq!(bed.spoken().as_deref(), Some("GOG, 4 games"));
}

/// A launcher shows its mark, also where its host names a picture that never comes. A title of the same
/// store has none.
#[test]
fn a_launcher_shows_its_mark() {
    let mut bed = full();
    let mut games = gallery::games(&[]);
    let launcher = games.iter_mut().find(|g| g.launcher).unwrap();
    launcher.art.portrait = Some("/never".into());
    listed(&mut bed, "aa", games);
    bed.frames(3);
    let marks = |bed: &mut Bed, row: &str| {
        bed.with(|s, _, _| {
            let cut = s.last().unwrap();
            let titles = &cut.titles[cut.row(row).unwrap()];
            titles.iter().map(|t| t.mark.clone()).collect::<Vec<_>>()
        })
    };
    assert_eq!(marks(&mut bed, "launchers"), [Some("steam".into())]);
    assert!(marks(&mut bed, "continue").iter().all(Option::is_none));
}

/// A title that is played from a row further down is the first of Continue afterwards, and focus is
/// on it there. Where a title is gone, the one that took its place has focus.
#[test]
fn focus_follows_a_title_and_never_an_empty_place() {
    let mut bed = full();
    bed.go(MenuDir::Down);
    let on = bed.focus().unwrap();
    let mut games = gallery::games(&[]);
    let played = games.iter().position(|g| on.ends_with(&g.id)).unwrap();
    games[played].stats = games[1].stats.map(|mut s| {
        s.last_played_unix_ms += 1;
        s
    });
    let which = games[played].id.clone();
    listed(&mut bed, "aa", games.clone());
    bed.frames(3);
    assert_eq!(bed.focus(), Some(format!("continue {which}")));

    bed.go(MenuDir::Right);
    assert_eq!(bed.focus(), at("continue", 0));
    games.retain(|g| g.id != id(0));
    listed(&mut bed, "aa", games);
    bed.frames(3);
    assert_eq!(bed.focus(), at("continue", 1));
}

/// Coming back to Home, from another tab or a page over it, focus is on the cover it was left on.
#[test]
fn focus_is_remembered() {
    let mut bed = full();
    for dir in [MenuDir::Down, MenuDir::Right, MenuDir::Right] {
        bed.go(dir);
        bed.frames(3);
    }
    let on = bed.focus();
    bed.frames(2);
    assert_eq!(bed.with(|s, ctx, _| s.at(ctx)), on);
    // The next first frame, as after a tab that was away.
    bed.settle();
    assert_eq!(bed.focus(), on);
}

/// The cover in focus opens wide once its picture is here, one that focus left closes, and the line
/// under it says when it was played. A cover further down opens for nobody.
#[test]
fn the_cover_in_focus_opens() {
    let mut bed = full();
    let mut pictures = gallery::Pictures::default();
    let mut wait = |bed: &mut Bed| {
        for _ in 0..200 {
            pictures.serve(&bed.library);
            bed.frames(1);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    wait(&mut bed);
    let wide = |bed: &mut Bed, on: Option<String>| {
        let r = bed.place(&on.unwrap());
        f64::from(r.width() / r.height())
    };
    assert!(wide(&mut bed, at("continue", 0)) > 1.7);
    bed.go(MenuDir::Right);
    wait(&mut bed);
    assert!(wide(&mut bed, at("continue", 0)) < 0.7);
    assert!(wide(&mut bed, at("continue", 1)) > 1.7);
    let spoken = bed.spoken().unwrap();
    assert!(spoken.starts_with("Northwind Trader, "), "{spoken}");
    bed.go(MenuDir::Down);
    wait(&mut bed);
    let on = bed.focus();
    assert!(wide(&mut bed, on) < 0.7);
}

/// Home in [`Layout::Picture`], over the titles of [`gallery`] of which `bare` have a cover alone.
fn picture(size: (u32, u32), bare: &[usize]) -> Bed {
    let mut bed = full();
    bed.rect = skia_safe::Rect::from_wh(size.0 as f32, size.1 as f32);
    let layout = serde_json::Value::from("picture");
    bed.settings.extra.insert(HOME_LAYOUT_KEY.into(), layout);
    listed(&mut bed, "aa", gallery::games(bare));
    gallery::covers(&bed.library);
    served(&mut bed);
    bed
}

/// Frames until every picture that was asked for is here.
fn served(bed: &mut Bed) {
    let mut pictures = gallery::Pictures::default();
    for _ in 0..200 {
        pictures.serve(&bed.library);
        bed.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// A minute later Home is the same to the last pixel, in both layouts, and is not made again. When an
/// hour has passed it says so.
#[test]
fn a_minute_later_home_is_the_same_picture() {
    for layout in ["rows", "picture"] {
        let mut bed = picture((1280, 800), &[]);
        let layout = serde_json::Value::from(layout);
        bed.settings.extra.insert(HOME_LAYOUT_KEY.into(), layout);
        served(&mut bed);
        bed.settle();
        let frame = |bed: &mut Bed, ms: u64| {
            bed.now_ms += ms;
            bed.surface.canvas().clear(skia_safe::Color::BLACK);
            bed.frames(1);
            let cut = bed.with(|s, _, _| s.last().unwrap());
            let pixels = bed.surface.peek_pixels().unwrap();
            (cut, pixels.bytes().unwrap().to_vec())
        };
        let (had, first) = frame(&mut bed, 0);
        let (same, later) = frame(&mut bed, 60_000);
        assert!(std::rc::Rc::ptr_eq(&had, &same) && first == later);
        let (next, later) = frame(&mut bed, 60 * 60_000);
        assert!(!std::rc::Rc::ptr_eq(&had, &next) && first != later);
        let facts = [&had, &next].map(|cut| cut.titles[0][0].facts[0].clone());
        assert_eq!(facts, ["Last played 2 h ago", "Last played 3 h ago"]);
    }
}

/// The page is about the title in focus: its picture lies behind, with its logo on it. One that has a
/// cover alone has that, blurred, and its name in type. Under the desktop the console's own background
/// shows.
#[test]
fn the_picture_in_focus_fills_the_page() {
    let mut bed = picture((1280, 604), &[1]);
    let head = |bed: &mut Bed| bed.with(|s, ctx, _| s.head(&s.last().unwrap(), ctx));
    let first = head(&mut bed);
    assert!(matches!(first.behind, Behind::Picture(..)));
    assert_eq!(first.name, "Harbour Lights");
    assert!(first.logo.is_some() && !first.below);

    bed.go(MenuDir::Right);
    served(&mut bed);
    let bare = head(&mut bed);
    assert!(matches!(bare.behind, Behind::Blurred(_)));
    assert_eq!(bare.name, "Northwind Trader");
    assert!(bare.logo.is_none());

    bed.go(MenuDir::Left);
    bed.go(MenuDir::Left);
    bed.settle();
    let desktop = head(&mut bed);
    assert!(desktop.behind == Behind::Nothing && desktop.logo.is_none());
    assert_eq!(desktop.name, "Desktop");
    assert_eq!(desktop.facts, ["Living Room PC"]);
}

/// Down brings the further rows up over the picture of the title that focus left, which stays, and Up
/// goes back to it.
#[test]
fn further_rows_come_up_over_the_picture() {
    let mut bed = picture((1280, 604), &[]);
    let head = |bed: &mut Bed| bed.with(|s, ctx, _| s.head(&s.last().unwrap(), ctx));
    let was = head(&mut bed);
    bed.go(MenuDir::Down);
    bed.settle();
    let on = bed.focus().unwrap();
    assert!(on.starts_with("not_played "), "{on}");
    let now = head(&mut bed);
    assert!(now.below && now.behind == was.behind && now.name == was.name);
    assert!(bed.place(&on).top < 90.0, "the row stands at the top");
    bed.go(MenuDir::Up);
    bed.settle();
    assert_eq!(bed.focus(), at("continue", 0));
    assert!(!head(&mut bed).below);
}

/// On a screen taller than it is wide the cover is the picture.
#[test]
fn a_tall_screen_has_the_cover_for_its_picture() {
    let mut bed = picture((390, 700), &[0]);
    let behind = bed.with(|s, _, _| s.room.clone());
    assert!(matches!(behind, Behind::Picture(..)));
}

/// The titles of a host are fetched once while they are not here, and not again for a fetch that
/// another page made. A sleeping host is asked nothing: that would wake it. Another person on the
/// host has another library.
#[test]
fn titles_are_fetched_for_a_host_that_is_awake() {
    let mut bed = Testbed::new(HomeScreen::new(), &[desk()]);
    let fetched = |bed: &mut Bed| {
        bed.with(|s, ctx, fx| s.tell(Msg::Fetch, ctx, fx));
        let cmds = std::mem::take(&mut bed.fx).cmds;
        matches!(&cmds[..], [ConsoleCmd::FetchLibrary { .. }])
    };
    bed.frames(1);
    assert!(fetched(&mut bed));
    listed(&mut bed, "aa", Vec::new());
    bed.frames(1);
    assert!(!fetched(&mut bed));
    let kid = pf_client_core::profiles::ProfilePick {
        id: "kid".into(),
        display_name: "Kid".into(),
        remember: true,
        ..Default::default()
    };
    bed.hosts[0].profile = Some(kid);
    bed.frames(1);
    assert!(fetched(&mut bed), "the Kid's library");
    listed(&mut bed, "bb", Vec::new());
    assert!(fetched(&mut bed), "the list is another host's now");
    bed.hosts[0].online = false;
    assert!(!fetched(&mut bed));
}

/// What Home says in place of its rows.
fn says(bed: &mut Bed) -> Option<(String, Vec<Act>)> {
    bed.with(|s, ctx, _| match s.page(ctx) {
        Page::Says(says) => Some((says.sentence, says.acts)),
        _ => None,
    })
}

/// Each state comes with its cause and leaves with it, and the rows are back.
#[test]
fn a_state_comes_and_goes_with_its_cause() {
    let mut bed = full();
    assert_eq!(says(&mut bed), None);

    (bed.hosts[0].online, bed.hosts[0].can_wake) = (false, true);
    bed.frames(2);
    let (sentence, acts) = says(&mut bed).unwrap();
    assert_eq!(
        sentence,
        "Living Room PC is asleep. Wake it to see its games."
    );
    assert_eq!(acts, [Act::Wake, Act::Details]);
    assert_eq!(bed.focus().as_deref(), Some(Act::Wake.id()));
    let woken = press(&mut bed, MenuEvent::Confirm);
    assert!(matches!(
        &woken.cmds[..],
        [ConsoleCmd::Wake {
            then_connect: false,
            ..
        }]
    ));
    bed.go(MenuDir::Right);
    let details = pushed(press(&mut bed, MenuEvent::Confirm));
    assert!(matches!(&details, Screen::CardMenu(_)));
    assert!(details.view().title().starts_with("Living Room PC"));

    bed.hosts[0].can_wake = false;
    bed.frames(2);
    assert_eq!(says(&mut bed).unwrap().1, [Act::Connect, Act::Details]);

    bed.hosts[0].online = true;
    bed.frames(2);
    assert_eq!(says(&mut bed), None);
    assert_eq!(bed.focus(), at("continue", 0));

    let failed = |pair: bool| LibraryPhase::Error {
        title: "Couldn't load the library".into(),
        body: "The host did not answer.".into(),
        can_retry: !pair,
        pair,
    };
    let req = bed.library.req();
    bed.library.set_phase(&req, failed(true));
    bed.frames(2);
    let (_, acts) = says(&mut bed).unwrap();
    assert_eq!(acts, [Act::PairAgain, Act::Desktop, Act::Details]);
    assert!(matches!(
        pushed(press(&mut bed, MenuEvent::Confirm)),
        Screen::Pair(_)
    ));
    bed.library.set_phase(&req, failed(false));
    bed.frames(2);
    assert_eq!(says(&mut bed).unwrap().1[0], Act::Retry);
    let again = press(&mut bed, MenuEvent::Confirm);
    assert!(matches!(&again.cmds[..], [ConsoleCmd::FetchLibrary { .. }]));
    bed.frames(2);
    assert_eq!(says(&mut bed), None, "it loads");
    listed(&mut bed, "aa", gallery::games(&[]));
    bed.frames(2);
    assert_eq!(says(&mut bed), None);
}

/// Until the host in use has said whether it is up, Home shows the titles this device kept of it, or
/// that they load, and OK connects with no wake. A list that failed by then is asked for once more when
/// the host is up. Only a real no reads as asleep.
#[test]
fn a_host_that_nobody_has_asked_is_not_called_asleep() {
    crate::screens::settings::tests::fake_home();
    let unasked = HostRow {
        online: false,
        unasked: true,
        can_wake: true,
        ..desk()
    };
    let mut bed = Testbed::new(HomeScreen::new(), std::slice::from_ref(&unasked));
    let fetched = |bed: &mut Bed| {
        bed.with(|s, ctx, fx| s.tell(Msg::Fetch, ctx, fx));
        let cmds = std::mem::take(&mut bed.fx).cmds;
        matches!(&cmds[..], [ConsoleCmd::FetchLibrary { .. }])
    };
    bed.frames(2);
    assert_eq!((says(&mut bed), bed.focus()), (None, desktop()));
    assert!(fetched(&mut bed));

    let req = RequestKey::new("aa");
    bed.library.begin_for_test(&req);
    bed.library.set_games_cached(&req, gallery::games(&[]));
    bed.frames(3);
    assert_eq!((says(&mut bed), bed.focus()), (None, at("continue", 0)));
    let ok = press(&mut bed, MenuEvent::Confirm);
    assert!(ok.connect.is_some() && ok.cmds.is_empty());
    assert!(!unasked.wakes_on_ok());
    bed.library.set_stale(crate::library::Stale::Offline);
    bed.frames(2);
    assert_eq!(says(&mut bed), None);
    assert!(!fetched(&mut bed), "nobody has answered yet");

    bed.hosts[0] = desk();
    assert!(
        fetched(&mut bed),
        "the host is up, and the list is not from it"
    );
    bed.frames(2);
    assert_eq!(says(&mut bed), None);

    bed.hosts[0] = unasked.clone();
    let failed = LibraryPhase::Error {
        title: "Couldn't load the library".into(),
        body: "The host did not answer.".into(),
        can_retry: true,
        pair: false,
    };
    bed.library.begin_for_test(&req);
    bed.library.set_phase(&req, failed);
    bed.frames(2);
    assert_eq!(says(&mut bed), None, "it may still answer");
    bed.hosts[0].unasked = false;
    bed.frames(2);
    assert_eq!(says(&mut bed).unwrap().1, [Act::Wake, Act::Details]);
}

/// A host with no title is its desktop alone, which streams. This device's own host streams nothing,
/// so there it is a sentence.
#[test]
fn a_host_without_titles_is_its_desktop() {
    let mut bed = full();
    listed(&mut bed, "aa", Vec::new());
    bed.library
        .set_phase(&bed.library.req(), LibraryPhase::Empty);
    bed.frames(3);
    assert_eq!(bed.focus(), desktop());
    assert!(press(&mut bed, MenuEvent::Confirm).connect.is_some());
    bed.hosts[0].local = true;
    bed.frames(3);
    assert_eq!(says(&mut bed).unwrap().1, [Act::Details]);
}

/// Before a host is paired Home shows those that are there: OK pairs, X looks for more, Y and the last
/// card add one by its address. A host that has to be paired again is among them.
#[test]
fn the_first_start_finds_a_host() {
    let found = HostRow {
        saved: false,
        paired: false,
        ..host("bb", "steambox")
    };
    let again = HostRow {
        paired: false,
        ..host("cc", "Office Tower")
    };
    let mut bed = Testbed::new(HomeScreen::new(), &[found, again]);
    bed.frames(3);
    for key in ["bb", "cc"] {
        assert_eq!(bed.focus().as_deref(), Some(key));
        assert!(matches!(
            pushed(press(&mut bed, MenuEvent::Confirm)),
            Screen::Pair(_)
        ));
        bed.go(MenuDir::Right);
    }
    assert_eq!(bed.focus().as_deref(), Some(ADD));
    assert!(matches!(
        pushed(press(&mut bed, MenuEvent::Confirm)),
        Screen::AddHost(_)
    ));
    assert!(matches!(
        pushed(press(&mut bed, MenuEvent::Secondary)),
        Screen::AddHost(_)
    ));
    let scan = press(&mut bed, MenuEvent::Tertiary);
    assert_eq!(scan.cmds, [ConsoleCmd::Probe]);
    assert!(scan.toast.is_some());

    bed.hosts[1].paired = true;
    bed.frames(3);
    assert_eq!(bed.focus(), desktop(), "it is the host in use now");
}

/// With no host at all the one card adds one.
#[test]
fn with_no_host_the_card_that_adds_one_has_focus() {
    let mut bed = Testbed::new(HomeScreen::new(), &[]);
    bed.frames(3);
    assert_eq!(bed.focus().as_deref(), Some(ADD));
}

/// The host in use is the stored one, and Home is on another as soon as that is stored.
#[test]
fn home_shows_the_host_in_use() {
    let mut bed = full();
    bed.hosts.push(host("bb", "Office Tower"));
    bed.frames(2);
    let used = |bed: &mut Bed| {
        bed.with(|_, ctx, _| in_use(ctx.hosts, ctx.settings, ctx.split).map(|h| h.name.clone()))
    };
    assert_eq!(used(&mut bed).as_deref(), Some("Living Room PC"));
    bed.settings.default_host = Some("id-bb".into());
    bed.frames(2);
    assert_eq!(used(&mut bed).as_deref(), Some("Office Tower"));
    assert_eq!(bed.focus(), desktop(), "its titles are not here yet");
    bed.settings.default_host = Some("id-gone".into());
    assert_eq!(used(&mut bed).as_deref(), Some("Living Room PC"));
}

/// The card of a preset called `name` that is pinned to [`desk`].
fn pinned(name: &str) -> HostRow {
    let pin = PresetChip {
        id: "p1".into(),
        name: name.into(),
        accent: None,
        bitrate_kbps: None,
        host_screen: None,
    };
    HostRow {
        key: "aa\0p1".into(),
        pin: Some(pin),
        ..desk()
    }
}

/// A preset that is pinned to the host is a tile after the desktop, and connects with that.
#[test]
fn a_pinned_preset_is_a_tile_of_its_own() {
    let mut bed = full();
    bed.hosts.push(pinned("4K"));
    bed.frames(3);
    assert_eq!(bed.focus(), at("continue", 0));
    bed.go(MenuDir::Left);
    let start = press(&mut bed, MenuEvent::Confirm).connect.unwrap();
    assert_eq!(start.preset.as_deref(), Some("p1"));
    bed.go(MenuDir::Left);
    assert_eq!(bed.focus(), desktop());
    assert_eq!(
        press(&mut bed, MenuEvent::Confirm).connect.unwrap().preset,
        None
    );
}

/// Two people on one box: each finds in Continue and Play again what they played themselves, and what
/// only the other one did under what is not played yet. A device that acts as nobody has it all.
#[test]
fn each_person_continues_what_they_played() {
    use gallery::{shared_box, JONAS, JONAS_PLAYED, MARA, MARA_PLAYED};
    let mut all = [&JONAS_PLAYED[..], &MARA_PLAYED].concat();
    all.sort_unstable();
    for (person, played, again) in [
        (Some(MARA), &MARA_PLAYED[..], &[8][..]),
        (Some(JONAS), &JONAS_PLAYED, &[9]),
        (None, &all, &[8, 9]),
    ] {
        let mut bed = Testbed::new(HomeScreen::new(), &[desk()]);
        listed(&mut bed, "aa", shared_box(person));
        bed.frames(3);
        let cut = bed.with(|s, _, _| s.last().unwrap());
        let row = |name: &str| -> Vec<String> {
            let titles = &cut.titles[cut.row(name).unwrap()];
            titles.iter().map(|t| t.id.clone()).collect()
        };
        let ids = |of: &[usize]| -> Vec<String> { of.iter().map(|i| id(*i)).collect() };
        assert_eq!(row("continue"), ids(played), "{person:?}");
        assert_eq!(row("play_again"), ids(again), "{person:?}");
        let rest: Vec<_> = (0..12).filter(|i| !played.contains(i)).collect();
        assert_eq!(row("not_played"), ids(&rest), "{person:?}");
    }
}

fn update() -> AppUpdate {
    AppUpdate {
        offer: Some(UpdateOffer {
            version: "1.2.0".into(),
            notes: Vec::new(),
            how: UpdateHow::Install,
            restarts_host: false,
        }),
        notice: true,
        ..AppUpdate::default()
    }
}

/// A version on offer is a tile after those of the host, whose OK opens the update screen. Later and
/// a running stream take the tile away.
#[test]
fn an_update_on_offer_is_the_last_tile() {
    let update = update();
    let mut bed = full();
    bed.device.update = Some(update.clone());
    bed.frames(3);
    bed.go(MenuDir::Left);
    assert!(matches!(
        pushed(press(&mut bed, MenuEvent::Confirm)),
        Screen::Update(_)
    ));
    bed.device.update = Some(AppUpdate {
        notice: false,
        ..update
    });
    bed.frames(3);
    assert_eq!(bed.focus(), at("continue", 0), "back where Home starts");
}

fn laid_out(bed: &mut Bed, layout: &str) {
    let layout = serde_json::Value::from(layout);
    bed.settings.extra.insert(HOME_LAYOUT_KEY.into(), layout);
}

/// The words of the tile called `id`, and where the tile is.
fn on_tile(bed: &mut Bed, id: &str) -> (Vec<Run>, Rect) {
    crate::textprobe::begin();
    bed.frames(1);
    let mut said = crate::textprobe::end();
    let tile = bed.place(&format!("continue {id}"));
    said.retain(|r| tile.left < r.x1 && r.x0 < tile.right && tile.top < r.y1 && r.y0 < tile.bottom);
    (said, tile)
}

/// The page of the picture layout says the name and the line of what has focus, so a tile there is its
/// icon alone, but for its name where another tile has the same icon. Where focus is changes nothing,
/// and every tile is as high as the covers. In the rows each tile says its own.
#[test]
fn a_tile_says_only_what_the_page_does_not() {
    const TILES: [&str; 3] = [DESKTOP_ID, "aa\0p1", "\0update"];
    let none = [&[][..]; 3];
    let names = [&["Desktop"][..], &["4K"], &[]];
    let all = [&["Desktop"][..], &["4K"], &["Show update", "1.2.0"]];
    for (layout, width, presets, says) in [
        ("rows", 1280.0, 1, all),
        ("picture", 1280.0, 1, names),
        ("picture", 1280.0, 0, none),
        ("picture", 390.0, 1, none),
    ] {
        let mut bed = full();
        bed.rect = Rect::from_wh(width, 800.0);
        laid_out(&mut bed, layout);
        bed.hosts.extend((0..presets).map(|_| pinned("4K")));
        bed.device.update = Some(update());
        bed.frames(3);
        for on in [at("continue", 0), desktop()] {
            while bed.focus() != on {
                assert_eq!(bed.go(MenuDir::Left), Some(MenuPulse::Move));
            }
            bed.settle();
            let high = bed.place(&at("continue", 1).unwrap()).height();
            let there = |(id, _): &(&str, _)| presets > 0 || *id != TILES[1];
            for (id, words) in TILES.into_iter().zip(says).filter(there) {
                let (said, tile) = on_tile(&mut bed, id);
                let said: Vec<_> = said.iter().map(|r| r.text.as_str()).collect();
                assert_eq!(said, words, "{layout} {width} {presets} {on:?}");
                assert_eq!(tile.height(), high, "{layout} {width}");
            }
        }
    }
}

/// A name that two lines do not hold is cut on one, and the line under it on its second, both with air to
/// the tile's sides, on a phone too. The picture layout has the name alone.
#[test]
fn a_tile_cuts_words_that_are_too_long() {
    use pf_client_core::display_targets::{DisplayTarget, Target, Targets};
    let mut long = pinned("Bedroom projector at 4K with HDR and 5.1");
    assert_eq!(long.pin.as_ref().unwrap().name.len(), 40);
    long.screens = Some(Targets {
        yours: Some(DisplayTarget::Monitor("HDMI-A-1".into())),
        targets: vec![Target {
            id: "HDMI-A-1".into(),
            label: "Projector on the ceiling of the bedroom upstairs".into(),
            ..Target::default()
        }],
        ..Targets::default()
    });
    for (layout, width, cuts) in [
        ("rows", 1280.0, &[true, false, true][..]),
        ("rows", 390.0, &[true, false, true]),
        ("picture", 1280.0, &[true]),
    ] {
        let mut bed = full();
        bed.rect = Rect::from_wh(width, 800.0);
        laid_out(&mut bed, layout);
        bed.hosts.push(long.clone());
        bed.frames(3);
        bed.go(MenuDir::Left);
        bed.settle();
        let (said, tile) = on_tile(&mut bed, "aa\0p1");
        let cut: Vec<_> = said.iter().map(|r| r.cut).collect();
        assert_eq!(cut, cuts, "{said:?}");
        let inner = tile.with_inset((space::COVER_NAME as f32 - 0.5, 0.0));
        for r in &said {
            assert!(r.x0 >= inner.left && r.x1 <= inner.right, "{r:?} {tile:?}");
        }
    }
}

/// A title that runs is the first of Continue in both layouts, whether it was never played or longer
/// ago than others. It has its badge, and OK resumes it.
#[test]
fn a_title_that_runs_leads_continue() {
    for layout in ["rows", "picture"] {
        for i in [13, 6] {
            let mut bed = full();
            laid_out(&mut bed, layout);
            bed.library.set_running(&[RunningGame {
                app_id: Some(id(i)),
                state: "running".into(),
                endable: true,
                ..serde_json::from_str("{}").unwrap()
            }]);
            bed.frames(3);
            assert_eq!(bed.focus(), at("continue", i), "{layout}");
            let badge = bed.with(|s, _, _| s.last().unwrap().titles[0][0].badge.clone());
            assert!(badge.is_some_and(|b| b.runs));
            let start = press(&mut bed, MenuEvent::Confirm).connect.unwrap();
            assert_eq!(start.launch, Some(id(i)));
        }
    }
}

/// Two controllers that are on bring the titles for two, and say so.
#[test]
fn a_second_controller_brings_the_titles_for_two() {
    let mut bed = full();
    let rows = |bed: &mut Bed| {
        bed.with(|s, ctx, _| match s.page(ctx) {
            Page::Rows(cut) => cut.rows.iter().map(|r| r.key.id()).collect::<Vec<_>>(),
            _ => Vec::new(),
        })
    };
    assert!(!rows(&mut bed).contains(&"together".to_owned()));
    bed.pads = vec![PadInfo::default(), PadInfo::default()];
    assert_eq!(rows(&mut bed)[..2], ["continue", "together"]);
}

/// A row far from what shows keeps its place and builds no cover, and focus reaches the last title of
/// the last row all the same.
#[test]
fn only_the_rows_near_what_shows_are_built() {
    let mut bed = full();
    let mut games = gallery::games(&[]);
    for (i, g) in games.iter_mut().enumerate() {
        g.genres = vec![format!("Genre {i}")];
    }
    listed(&mut bed, "aa", games);
    bed.frames(3);
    let built = |bed: &mut Bed, on: &str| bed.screen.tree().rect(on).is_some();
    let last = "genre:genre_9 steam:8";
    assert!(built(&mut bed, "not_played steam:12") && !built(&mut bed, last));
    let page = bed.place("continue steam:0");
    for step in 0..40 {
        bed.go(MenuDir::Down);
        bed.frames(2);
        if step == 6 {
            bed.settle();
            let on = bed.focus().unwrap();
            let top = bed.place(&on).top;
            // At the top, or as far under it as the bar's tray reaches.
            assert!(
                (-1.0..=TRAY_LEAD as f32 + 1.0).contains(&(top - page.top)),
                "the row with focus is at the top: {top}"
            );
        }
    }
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some(last));
    assert!(!built(&mut bed, "continue steam:0"));
}

/// A finger that throws a row of 300 titles twice, as fast as a hard flick, sees covers all the way and
/// where the row stops, and the cover that has focus is still there to go back to.
#[test]
fn a_thrown_row_has_covers_all_the_way() {
    let mut games = gallery::games(&[]);
    games.extend((18..318).map(|i| LibraryGame {
        id: id(i),
        title: format!("Title {i}"),
        store: "gog".into(),
        ..Default::default()
    }));
    let mut bed = full();
    listed(&mut bed, "aa", games);
    bed.go(MenuDir::Down);
    bed.settle();
    let on = bed.focus().unwrap();
    let from = Point::new(1000.0, bed.place(&on).center_y());
    let covers = |bed: &Bed| -> Vec<String> {
        let tree = bed.screen.peek();
        let here = tree.shows().filter(|n| n.starts_with("not_played "));
        here.map(str::to_owned).collect()
    };
    let mut stopped = Vec::new();
    for _ in 0..2 {
        for kind in [
            PointerKind::PanStart { horizontal: true },
            PointerKind::Pan {
                dx: -300.0,
                dy: 0.0,
            },
            PointerKind::Fling {
                vx: -8_000.0,
                vy: 0.0,
            },
        ] {
            bed.point(from, kind);
        }
        for _ in 0..240 {
            bed.frames(1);
            assert!(covers(&bed).len() > 5, "{:?}", covers(&bed));
        }
        assert!(!stopped.contains(&covers(&bed)[0]), "the row went on");
        stopped = covers(&bed);
    }
    assert!(!stopped.contains(&on), "the row went on past focus");
    bed.go(MenuDir::Right);
    bed.settle();
    let next = bed.focus().unwrap();
    assert!(next != on && covers(&bed).contains(&next), "{next}");
}

/// Back offers Quit only where the app can close itself.
#[test]
fn quit_is_hinted_only_where_the_app_can_quit() {
    let mut settings = Settings::default();
    let library = crate::library::LibraryShared::default();
    for (platform, tv, quits) in [
        (Platform::Android, false, true),
        (Platform::Apple, false, true),
        (Platform::Apple, true, false),
    ] {
        let device = Device {
            platform,
            tv,
            ..Device::test()
        };
        let ctx = Ctx {
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        let hints = HomeScreen::new().hints(&ctx);
        let back = hints.iter().any(|h| h.key == HintKey::Back);
        assert_eq!(back, quits, "{platform:?} tv={tv}");
    }
}

/// Everything on Home that moves keeps the rules of motion: rows that come up, a cover that opens, a
/// state that takes their place.
#[test]
fn home_moves_by_the_rules() {
    Testbed::walk(
        || {
            let mut bed = full();
            bed.jumps = true;
            bed
        },
        260,
        &[
            |bed| _ = bed.go(MenuDir::Right),
            |bed| _ = bed.go(MenuDir::Down),
            |bed| _ = bed.go(MenuDir::Down),
            |bed| _ = bed.go(MenuDir::Up),
        ],
    );
}

/// The order of the hosts follows Settings: a sort inside bands, Online before Offline, presets by
/// name with "No preset" last, and a host never connected to last under Last connected. Ties keep the
/// order that the host sent.
#[test]
fn the_hosts_follow_the_order_settings() {
    use pf_client_core::host_order::group_of;
    let chip = |name: &str| PresetChip {
        id: name.into(),
        name: name.into(),
        accent: None,
        bitrate_kbps: None,
        host_screen: None,
    };
    let row = || {
        let mut c = HostRow {
            online: false,
            ..host("charlie", "charlie")
        };
        c.last_used = Some(30);
        c.bound_preset = Some(chip("Travel"));
        let mut a = host("alpha", "alpha");
        a.last_used = Some(10);
        vec![c, a, host("Bravo", "Bravo")]
    };
    let order = |sort: &str, grouping: &str| -> Vec<String> {
        let mut s = Settings::default();
        s.extra.insert(HOST_SORT_KEY.into(), sort.into());
        s.extra.insert(HOST_GROUPING_KEY.into(), grouping.into());
        let mut hosts = row();
        arrange(&mut hosts, &s);
        hosts.into_iter().map(|h| h.key).collect()
    };
    assert_eq!(order("added", "none"), ["charlie", "alpha", "Bravo"]);
    assert_eq!(order("name", "none"), ["alpha", "Bravo", "charlie"]);
    assert_eq!(
        order("lastConnected", "none"),
        ["charlie", "alpha", "Bravo"]
    );
    assert_eq!(order("name", "status"), ["alpha", "Bravo", "charlie"]);
    assert_eq!(order("added", "status"), ["alpha", "Bravo", "charlie"]);
    assert_eq!(order("name", "preset"), ["charlie", "alpha", "Bravo"]);
    // Apple's older spelling of the preset grouping still groups.
    assert_eq!(order("name", "profile"), ["charlie", "alpha", "Bravo"]);
    let travel = row().remove(0);
    assert_eq!(group_of(&travel, "preset").as_deref(), Some("Travel"));
    assert_eq!(group_of(&travel, "status").as_deref(), Some("Offline"));
    assert_eq!(group_of(&travel, "none"), None);
}

/// What a saved card reads for each set of flags its row carries. A card that is not
/// paired reads Not paired whatever its pin: the console has no first-use trust, so OK on
/// it pairs.
#[test]
fn a_saved_cards_status_follows_its_row() {
    let online = HostRow::fixture("aa", "Tower");
    let asleep = HostRow {
        online: false,
        ..online.clone()
    };
    let wakes = HostRow {
        can_wake: true,
        ..asleep.clone()
    };
    let unpaired = HostRow {
        paired: false,
        ..online.clone()
    };
    let up = |h: &HostRow| HostRow {
        running: "Hades".into(),
        ..h.clone()
    };
    let here = |h: &HostRow| HostRow {
        local: true,
        ..h.clone()
    };
    let unpinned = |h: &HostRow| HostRow {
        fp_hex: String::new(),
        ..h.clone()
    };
    let hades = || Status::Playing("Hades".into());
    let rows = [
        ("asleep", asleep.clone(), Status::Offline),
        ("asleep with a MAC", wakes.clone(), Status::OfflineWakes),
        (
            "asleep, Auto-wake off",
            HostRow {
                auto_wake_off: true,
                ..wakes.clone()
            },
            Status::Offline,
        ),
        ("asleep, this device's own", here(&wakes), Status::Offline),
        (
            "asleep beats not paired",
            HostRow {
                paired: false,
                ..unpinned(&up(&wakes))
            },
            Status::OfflineWakes,
        ),
        ("not paired", unpinned(&unpaired), Status::NotPaired),
        (
            "not paired, with a pin",
            here(&up(&unpaired)),
            Status::NotPaired,
        ),
        ("paired, without a pin", unpinned(&online), Status::Online),
        ("a game up", up(&online), hades()),
        (
            "a game up on this device's own",
            here(&up(&online)),
            hades(),
        ),
        ("this device's own", here(&online), Status::Here),
        (
            "online with a MAC",
            HostRow {
                can_wake: true,
                ..online.clone()
            },
            Status::Online,
        ),
    ];
    for (why, h, want) in rows {
        assert_eq!(host_status(&h), want, "{why}");
    }
}

/// The desktop's tile names a monitor this device streams, or its role when that is not the only
/// screen; the default adds nothing, as a host without the route adds nothing. No tile says how the host
/// is, or what runs there.
#[test]
fn the_desktop_says_which_screen_it_streams() {
    use pf_client_core::display_targets::{DisplayTarget, Role, RoleInfo, Target, Targets};
    let mut settings = Settings::default();
    let library = crate::library::LibraryShared::default();
    let mut line = |h: &HostRow| {
        let pin = HostRow {
            screens: h.screens.clone(),
            running: h.running.clone(),
            ..pinned("4K")
        };
        let hosts = [h.clone(), pin];
        let ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let [desktop, preset] = &super::state::leads(&ctx)[..] else {
            panic!("the desktop and the preset");
        };
        assert_eq!(desktop.facts, preset.facts);
        desktop.facts.join(", ")
    };
    let plain = desk();
    assert_eq!(line(&plain), "");
    let plain = HostRow {
        running: "Hades".into(),
        ..plain
    };
    assert_eq!(line(&plain), "");
    let tv = Target {
        id: "HDMI-A-1".into(),
        label: "LG TV".into(),
        ..Target::default()
    };
    let mut screened = HostRow {
        screens: Some(Targets {
            yours: Some(DisplayTarget::Monitor("HDMI-A-1".into())),
            targets: vec![tv],
            ..Targets::default()
        }),
        ..plain
    };
    assert_eq!(line(&screened), "Streams LG TV");
    screened.screens.as_mut().unwrap().yours = None;
    assert_eq!(line(&screened), "");
    let role = |yours| RoleInfo {
        yours,
        host_default: Role::Only,
        offered: Role::ALL.to_vec(),
    };
    screened.screens.as_mut().unwrap().role = Some(role(Some(Role::Second)));
    assert_eq!(line(&screened), "Second screen");
    screened.screens.as_mut().unwrap().role = Some(role(None));
    assert_eq!(line(&screened), "");
}
