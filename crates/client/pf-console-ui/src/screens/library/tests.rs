//! What another module's test asks the games page, then the page's own tests: its lines and its
//! field under the pad, the wheel, a pointer and a finger, the lists that come and go under a
//! cursor, its covers, and its sizes.

use super::view::{Form, Geom, BAND_HEAD, PAGE};
use super::*;
use crate::anim::EntranceAt;
use crate::art::{
    art_cache_size, art_to_evict, decode_poster, decode_poster_off_thread, ART_CACHE_H,
    ART_CACHE_W, DECODE_QUEUE,
};
use crate::coverflow::{POSTER_W, RECEDE_SCALE};
use crate::glyphs::GlyphStyle;
use crate::grid::{GRID_GAP, GRID_H, GRID_W};
use crate::library::LibraryShared;
use crate::pointer::PointerKind;
use crate::screens::home::HomeScreen;
use crate::screens::{Nav, Screen, ScreenView};
use crate::testbed::Testbed;
use crate::theme::{fill, space, Frame};
use crate::view::Drawn;
use pf_client_core::menu_nav::MenuEvent;
use skia_safe::{Color4f, Image, Point, Rect};
use std::collections::HashMap;
use MenuDir::{Down, Left, Right, Up};
use MenuEvent::{Back, Confirm, Secondary};

/// What the D-pad stands on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    /// A sort or view pill.
    Pill,
    HostPill,
    Customize,
    Band(Section),
    /// The field, on the title with this id.
    Title(String),
    /// Anything else, such as the hidden titles' chip.
    Other,
}

impl LibraryScreen {
    /// The plate's rect and the focused item's, as last painted.
    pub(crate) fn plate_vs_focus(&self) -> Option<(Rect, Rect)> {
        let (plate, _) = self.peek().plate_rect()?;
        Some((plate, self.peek().focused()?.1))
    }

    /// How many titles the field has.
    pub(crate) fn len_for_test(&self) -> usize {
        self.last().map_or(0, |t| t.view.len())
    }

    pub(crate) fn spot_for_test(&self, ctx: &Ctx) -> Spot {
        let s = self.stack(ctx);
        match s.zone {
            Zone::Bar(_) => Spot::Pill,
            Zone::Chip(0) => Spot::HostPill,
            Zone::Chip(1) => Spot::Customize,
            Zone::Band { band, .. } => Spot::Band(s.bands[band].section),
            Zone::Grid => {
                (s.titles.game(self.cursor)).map_or(Spot::Other, |g| Spot::Title(g.id.clone()))
            }
            Zone::Chip(_) | Zone::State => Spot::Other,
        }
    }

    /// A search that found nothing.
    pub(crate) fn no_match(&self) -> bool {
        self.last().is_some_and(|t| self.finds_nothing(&t))
    }

    /// A collection's shelf: the pills and the field, no rows.
    fn plain(mut self) -> LibraryScreen {
        self.state_mut().drilled = true;
        self
    }
}

type Bed = Testbed<LibraryScreen>;

impl Bed {
    /// `screen` in a window 1280 px wide, with the field in this arrangement. Its host's pill names
    /// who plays there, and is the chip nearest to a row's first item.
    fn of(screen: LibraryScreen, view: LibraryView) -> Bed {
        crate::screens::settings::tests::fake_home();
        let mut bed = Testbed::new(screen, &[kids(host())]);
        bed.settings.library_view = view.id().to_string();
        bed
    }

    /// The page once `list` stands in it.
    fn list(mut self, list: Vec<LibraryGame>) -> Bed {
        self.library.set_games(&self.library.req(), list);
        self.frames(60);
        self
    }

    /// In a window with room for three columns of cards.
    fn narrow(mut self) -> Bed {
        self.rect = Rect::from_wh(600.0, 800.0);
        self
    }

    /// An input, and what the page asked the shell for.
    fn press(&mut self, ev: MenuEvent) -> (Option<MenuPulse>, Outbox) {
        self.fx = Outbox::default();
        let pulse = self.pad(ev);
        (pulse, std::mem::take(&mut self.fx))
    }

    /// One notch of the wheel over the page.
    fn wheel(&mut self, up: bool) {
        let at = self.rect.center();
        self.point(at, PointerKind::Scroll { up });
    }

    /// Up to the pills, and on to the first of them.
    fn first_pill(&mut self) {
        let (pulse, _) = self.press(go(Up));
        assert!(matches!(pulse, Some(MenuPulse::Move)));
        assert!(matches!(self.zone(), Zone::Bar(_)), "{:?}", self.zone());
        while self.zone() != Zone::Bar(0) {
            self.press(go(Left));
        }
    }

    fn zone(&mut self) -> Zone {
        self.with(|s, ctx, _| s.stack(ctx).zone)
    }

    /// The zone, and the field's title.
    fn at(&mut self) -> (Zone, usize) {
        (self.zone(), self.screen.cursor)
    }

    /// Focus goes to title `i`, wherever the field has it.
    fn go_to(&mut self, i: usize) {
        self.with(|s, ctx, _| {
            let mut fx = Outbox {
                focus: Some(Focus::On(games::title_id(i))),
                ..Outbox::default()
            };
            (s.state_mut().cursor, s.state_mut().column) = (i, None);
            s.follow(ctx, &mut fx);
        });
        assert_eq!(self.at(), (Zone::Grid, i));
    }

    fn list_now(&mut self) -> Rc<Titles> {
        self.with(|s, ctx, _| s.titles(ctx))
    }

    /// Title `i` of the field.
    fn named(&mut self, i: usize) -> Option<String> {
        self.list_now().game(i).map(|g| g.title.clone())
    }

    /// The title in focus: the field's, else a row's.
    fn focused(&mut self) -> Option<String> {
        let at = self.screen.cursor;
        self.named(at)
    }

    /// Where in the field the title called `name` is.
    fn find(&mut self, name: &str) -> usize {
        let t = self.list_now();
        let at = t.view.iter().position(|&g| t.games[g].title == name);
        at.unwrap_or_else(|| panic!("{name} is not listed"))
    }

    /// The covers the page wants, best first, with the ones it holds left out.
    fn wanted(&mut self) -> Vec<String> {
        let t = self.list_now();
        self.screen.covers.art_wanted(&t.games, &t.view)
    }

    /// The titles whose cards the last frame drew.
    fn cards(&mut self) -> Vec<usize> {
        let tree = self.screen.peek();
        let cards = tree
            .shows()
            .filter_map(|id| id.strip_prefix("title ")?.parse().ok());
        let mut cards: Vec<usize> = cards.collect();
        cards.sort_unstable();
        cards
    }

    /// Where the last frame drew the card of title `i`.
    fn card(&self, i: usize) -> Option<Rect> {
        self.screen.peek().drawn(&games::title_id(i))
    }

    fn scrolled(&self) -> f32 {
        self.screen.peek().offset(PAGE).expect("the page")
    }

    /// The cards came, or are on their way.
    fn arrives(&self) -> bool {
        matches!(self.screen.arrival, Arrival::Began(..))
    }
}

fn go(dir: MenuDir) -> MenuEvent {
    MenuEvent::Move(dir)
}

fn host() -> HostRow {
    HostRow {
        addr: "10.0.0.5".into(),
        mgmt_port: 9778,
        ..HostRow::fixture("aa", "Desk")
    }
}

/// `row`, where Kid plays.
fn kids(row: HostRow) -> HostRow {
    let kid = pf_client_core::profiles::ProfilePick {
        id: "kid".into(),
        display_name: "Kid".into(),
        remember: true,
        ..Default::default()
    };
    HostRow {
        profile: Some(kid),
        ..row
    }
}

/// Platform-less Steam collates as store: `[None, None]` is one collection, `[Some, None]` two.
fn games(spec: &[(&str, Option<&str>)]) -> Vec<LibraryGame> {
    spec.iter()
        .enumerate()
        .map(|(i, (title, platform))| LibraryGame {
            id: format!("g{i}"),
            title: (*title).to_string(),
            store: "steam".into(),
            platform: platform.map(str::to_string),
            ..Default::default()
        })
        .collect()
}

/// Six titles that are not A–Z, so a sort changes the order they show in.
fn six() -> Vec<LibraryGame> {
    games(&["Zeta", "Alpha", "Nimbus", "Bravo", "Kilo", "Delta"].map(|t| (t, None)))
}

/// The tab over [`six`], with three columns where it is a grid.
fn tab(view: LibraryView) -> Bed {
    Bed::of(LibraryScreen::new(&host()), view)
        .narrow()
        .list(six())
}

/// A drilled shelf's coverflow over [`six`]: its pills, then its field.
fn plain_shelf() -> Bed {
    Bed::of(LibraryScreen::new(&host()).plain(), LibraryView::Shelf).list(six())
}

fn many(n: usize) -> Vec<LibraryGame> {
    let titles: Vec<String> = (0..n).map(|i| format!("Title {i:03}")).collect();
    games(
        &titles
            .iter()
            .map(|t| (t.as_str(), None))
            .collect::<Vec<_>>(),
    )
}

/// 200 titles in a drilled shelf's grid, the desktop tile leading them.
fn long_grid() -> Bed {
    Bed::of(LibraryScreen::new(&host()).plain(), LibraryView::Grid).list(many(200))
}

fn failed(body: &str) -> LibraryPhase {
    LibraryPhase::Error {
        title: "Couldn't load the library".into(),
        body: body.into(),
        can_retry: true,
        pair: false,
    }
}

/// This device's own, or another's.
fn running(id: &str, own: bool) -> pf_client_core::library::RunningGame {
    pf_client_core::library::RunningGame {
        app_id: Some(id.into()),
        title: String::new(),
        state: "running".into(),
        awaiting_window: false,
        session_id: None,
        endable: own,
        plane: String::new(),
        outcome: None,
    }
}

/// A picture of one colour.
fn poster() -> Image {
    let mut surface = skia_safe::surfaces::raster_n32_premul((4, 6)).expect("a raster surface");
    surface.image_snapshot()
}

/// Puts `img` with the covers the page holds, as a decode does.
fn hold(bed: &mut Bed, id: &str, img: Image) {
    Rc::make_mut(&mut bed.screen.state_mut().covers.art).insert(id.into(), img);
}

/// A query keeps the titles containing it, any case; one that matches nothing says so
/// on the state line instead of an empty field.
#[test]
fn a_search_keeps_only_the_matching_titles() {
    let search = |query: &str| {
        let mut s = LibraryScreen::new(&host());
        s.set_query(query);
        Bed::of(s, LibraryView::Shelf).list(six())
    };
    let mut bed = search("A");
    let titles: Vec<String> = (0..).map_while(|i| bed.named(i)).collect();
    assert_eq!(titles.len(), 4, "{titles:?}");
    assert!(titles.iter().all(|t| t.to_lowercase().contains('a')));
    assert!(!bed.screen.no_match());

    // A full-width query finds what its ASCII twin finds.
    assert_eq!(search("Ａ").screen.len_for_test(), 4);

    let mut bed = search("xyz");
    assert!(bed.screen.no_match());
    assert!(bed.with(|s, ctx, _| s.stack(ctx).lines.contains(&Line::State)));
}

/// The age filter's place among the pills, where the titles have ratings.
const AGE: Zone = Zone::Bar(9);

fn rating(name: &str) -> AgeRating {
    AgeRating::parse(name).expect("a rating")
}

/// Titles of two platforms with their ratings: a launcher, one without a rating, and one that another
/// board rated.
fn rated() -> Vec<LibraryGame> {
    let mut list = games(&[
        ("Steam", None),
        ("Zeta", None),
        ("Alpha", None),
        ("Nimbus", Some("PS2")),
        ("Bravo", Some("PS2")),
        ("Kilo", None),
    ]);
    list[0].launcher = true;
    for (i, name) in [(1, "PEGI 3"), (2, "PEGI 16"), (3, "PEGI 12"), (4, "ESRB M")] {
        list[i].age_ratings = vec![rating(name)];
    }
    for (i, g) in list.iter_mut().enumerate() {
        g.stats = Some(pf_client_core::library::GameStats {
            last_played_unix_ms: 9 - i as u64,
            ..Default::default()
        });
    }
    list
}

impl Bed {
    /// The field's titles.
    fn titles(&mut self) -> Vec<String> {
        (0..).map_while(|i| self.named(i)).collect()
    }

    /// Up to the pills and on to the age filter's.
    fn reach_age(&mut self) {
        while self.zone() != AGE {
            let on_pills = matches!(self.zone(), Zone::Bar(_));
            let (pulse, _) = self.press(go(if on_pills { Right } else { Up }));
            assert_eq!(pulse, Some(MenuPulse::Move), "at {:?}", self.zone());
        }
    }

    /// OK on the age filter's pill: its list.
    fn ages(&mut self) -> Testbed<Hosted<AgeFilter>> {
        assert_eq!(self.zone(), AGE);
        let Some(Nav::Push(screen)) = self.press(Confirm).1.nav else {
            panic!("the pill opens its list");
        };
        let Screen::AgeFilter(list) = *screen else {
            panic!("the age filter's list");
        };
        let mut list = Testbed::new(list, &[]);
        list.settle();
        list
    }

    /// From the age filter's pill through its list to the choice called `label`, and back.
    fn pick_age(&mut self, label: &str) {
        let mut list = self.ages();
        while list.pad(go(Up)) == Some(MenuPulse::Move) {}
        while !list.spoken().is_some_and(|s| s.starts_with(label)) {
            assert_eq!(list.pad(go(Down)), Some(MenuPulse::Move), "no {label}");
        }
        list.pad(Confirm);
        assert!(matches!(list.fx.nav, Some(Nav::Pop)));
        self.frames(1);
    }
}

/// The age filter leaves the titles within its limit in every row and in the collections, and none
/// without a rating. The hosts' row stays, and so does focus on the pill, which names the limit.
#[test]
fn the_age_filter_narrows_every_row() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
    for id in ["g0", "g2", "g3"] {
        crate::library::toggle_favorite(&mut bed.settings, &host().fp_hex, id);
    }
    let mut bed = bed.list(rated());
    let rows = |bed: &mut Bed| {
        let s = bed.with(|s, ctx, _| s.stack(ctx));
        [Section::Recent, Section::Favorites, Section::Launchers]
            .map(|row| held(&s.titles, &s.bands, row).join(" "))
    };
    let decks = |bed: &mut Bed| -> Vec<(String, usize)> {
        let decks = &bed.list_now().collections;
        decks.iter().map(|c| (c.label.clone(), c.count)).collect()
    };
    let all = [
        "Zeta Alpha Nimbus Bravo Kilo",
        "Steam Alpha Nimbus",
        "Steam",
    ];
    assert_eq!(rows(&mut bed), all);
    bed.reach_age();
    assert_eq!(bed.spoken().as_deref(), Some("Age rating, Any rating"));

    bed.pick_age("Up to PEGI 12");
    assert_eq!(bed.titles(), ["Zeta", "Nimbus"]);
    assert_eq!(rows(&mut bed), ["Zeta Nimbus", "Nimbus", ""]);
    assert_eq!(decks(&mut bed), [("PS2".into(), 1), ("Steam".into(), 1)]);
    let s = bed.with(|s, ctx, _| s.stack(ctx));
    assert!(s.bands.iter().any(|b| b.section == Section::Desktops));
    assert_eq!((s.zone, bed.focus().as_deref()), (AGE, Some("pill 9")));
    assert_eq!(bed.spoken().as_deref(), Some("Age rating, Up to PEGI 12"));
    let pills = bar::Choice::all(&bed.list_now());
    assert_eq!(pills[9].label(), "PEGI 12");

    let list = bed.ages().spoken();
    assert_eq!(list.as_deref(), Some("Up to PEGI 12, Current"));
    bed.pick_age("Any rating");
    assert_eq!(rows(&mut bed), all);
}

/// A search's shelf and a collection's take the age filter along, and lift it for the shelf they
/// opened from too.
#[test]
fn the_age_filter_goes_along_into_a_search_and_a_collection() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid).list(rated());
    bed.screen.age.set(Some(rating("PEGI 12")));
    bed.frames(1);
    let opened = |bed: &mut Bed, zone: Zone| {
        bed.screen.state_mut().zone = Some(zone);
        match bed.press(Confirm).1.nav {
            Some(Nav::Push(screen)) => *screen,
            _ => panic!("nothing opened"),
        }
    };
    let Screen::Search(search) = opened(&mut bed, Zone::Bar(8)) else {
        panic!("the search");
    };
    let mut search = Testbed::new(search, &[]);
    search.text("a");
    search.pad(Back);
    search.go(Down);
    search.pad(Confirm);
    let Some(Nav::Replace(screen)) = search.fx.nav else {
        panic!("the results");
    };
    let Screen::Library(found) = *screen else {
        panic!("a shelf");
    };
    let mut found = Bed::of(found, LibraryView::Grid).list(rated());
    assert_eq!(found.titles(), ["Zeta"], "of Zeta, Alpha and Bravo");

    let s = bed.with(|s, ctx, _| s.stack(ctx));
    let decks = |b: &games::Band| b.section == Section::Collections;
    let band = s.bands.iter().position(decks).expect("the collections");
    let Screen::Library(ps2) = opened(&mut bed, Zone::Band { band, item: 0 }) else {
        panic!("a collection");
    };
    let mut ps2 = Bed::of(ps2, LibraryView::Grid).list(rated());
    assert_eq!(ps2.titles(), ["Nimbus"]);
    ps2.screen.state_mut().zone = Some(AGE);
    ps2.pick_age("Any rating");
    assert_eq!(ps2.titles(), ["Nimbus", "Bravo"]);
    assert_eq!(bed.list_now().age, None);
}

/// A filter that leaves nothing says so and keeps its pill in reach, on the tab and on a shelf without
/// rows, with the search's own words where one was typed.
#[test]
fn an_age_filter_that_leaves_nothing_can_be_lifted() {
    let list = || {
        let mut list = six();
        list.iter_mut()
            .for_each(|g| g.age_ratings = vec![rating("PEGI 16")]);
        list
    };
    let mut search = LibraryScreen::new(&host());
    search.set_query("a");
    let of_age = "No game on this host is rated PEGI 12 or lower.";
    let of_search = pf_l10n::client::lib_no_match_body("a");
    for (screen, sections, says, back) in [
        (LibraryScreen::new(&host()), "", of_age, 6),
        (LibraryScreen::new(&host()), "-games,recent", of_age, 0),
        (LibraryScreen::new(&host()).plain(), "", of_age, 7),
        (search, "", &*of_search, 4),
    ] {
        let mut bed = Bed::of(screen, LibraryView::Grid);
        bed.settings.library_sections = sections.into();
        let mut bed = bed.list(list());
        bed.screen.age.set(Some(rating("PEGI 12")));
        bed.frames(1);
        let s = bed.with(|s, ctx, _| s.stack(ctx));
        assert!(s.stops.contains(&Line::Bar) && s.lines.contains(&Line::State));
        let (title, body, loads) = bed.screen.says(&s);
        assert_eq!((&*title, &*body, loads), ("No matches", says, false));
        bed.reach_age();
        bed.pick_age("Any rating");
        assert_eq!(bed.screen.len_for_test(), back);
        assert!(!bed.screen.no_match());
    }
}

/// Without a rating among the titles there is no age filter, and a limit picked before keeps nothing
/// off. Focus on its pill goes to the one beside it, and focus on any other stays when it comes back.
#[test]
fn the_age_filter_goes_with_the_ratings() {
    let shelf = |list| Bed::of(LibraryScreen::new(&host()).plain(), LibraryView::Grid).list(list);
    let mut bed = shelf(six());
    assert_eq!(bar::Choice::all(&bed.list_now()).len(), 9);

    let mut bed = shelf(rated());
    bed.reach_age();
    bed.pick_age("Up to PEGI 12");
    assert_eq!(bed.titles().len(), 2);
    bed.library.set_games(&bed.library.req(), six());
    bed.settle();
    assert_eq!(bed.zone(), Zone::Bar(8));
    assert_eq!(bed.focus().as_deref(), Some("pill 8"));
    assert_eq!(bed.titles().len(), 7, "the desktop and all six");
    assert!(!bed.screen.no_match());

    bed.library.set_games(&bed.library.req(), rated());
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("pill 8"));
    assert_eq!(bed.titles().len(), 2);
}

/// Up from the field reaches the pills like any line. OK on a pill writes the setting
/// and launches nothing; Up past the pills is the edge, Down returns.
#[test]
fn the_pills_are_a_line_above_the_field() {
    let mut bed = plain_shelf();
    bed.press(go(Right));
    bed.first_pill();

    let (pulse, fx) = bed.press(Confirm);
    assert!(
        matches!(pulse, Some(MenuPulse::Boundary)),
        "Default is applied"
    );
    assert!(fx.connect.is_none() && fx.nav.is_none());
    bed.press(go(Right));
    let (_, fx) = bed.press(Confirm);
    assert!(fx.connect.is_none(), "OK on a pill launched a game");
    assert!(fx.nav.is_none(), "and pushed a screen");
    assert_eq!(bed.settings.library_sort, SortKey::Title.id());
    assert_eq!(bed.zone(), Zone::Bar(1), "the pill keeps the pad");

    let (pulse, _) = bed.press(go(Up));
    assert!(
        matches!(pulse, Some(MenuPulse::Boundary)),
        "up past the pills is the edge the shell hands to the tabs"
    );
    bed.press(go(Down));
    assert_eq!(bed.zone(), Zone::Grid);
    assert_eq!(bed.list_now().cut.sort, SortKey::Title);
    assert_eq!(
        bed.named(1).as_deref(),
        Some("Alpha"),
        "the display order follows the sort"
    );
}

/// Walk to the VIEW group: Grid is one press of OK. Search ends the row, and OK there
/// opens the search.
#[test]
fn the_view_pills_swap_the_arrangement() {
    let mut bed = plain_shelf();
    bed.press(go(Up));
    for _ in 0..8 {
        bed.press(go(Right));
    }
    assert_eq!(bed.zone(), Zone::Bar(8));
    let (pulse, _) = bed.press(go(Right));
    assert!(matches!(pulse, Some(MenuPulse::Boundary)), "the last pill");
    let (_, fx) = bed.press(Confirm);
    assert!(
        matches!(&fx.nav, Some(Nav::Push(b)) if matches!(**b, Screen::Search(_))),
        "Search opens its screen"
    );
    bed.press(go(Left));
    assert_eq!(bed.zone(), Zone::Bar(7));
    bed.press(Confirm);
    assert_eq!(bed.settings.library_view, LibraryView::Grid.id());
    assert_eq!(bed.with(|s, ctx, _| s.arrangement(ctx)), LibraryView::Grid);
    bed.frames(1);
    let first = (bed.scrolled(), bed.card(0));
    assert!(first.1.is_some());
    bed.settle();
    assert_eq!(
        (bed.scrolled(), bed.card(0)),
        first,
        "a new arrangement seats rather than glides"
    );
    assert_eq!(bed.with(|s, ctx, _| s.applied(ctx)), [0, 7]);
}

/// A screen reader hears the tile it stepped onto, then the pill and whether it is
/// the one applied.
#[test]
fn the_announcement_names_the_tile_then_the_pill() {
    let mut bed = plain_shelf();
    // The leading tile is the desktop, and it speaks the caption it draws.
    assert_eq!(bed.spoken().as_deref(), Some("Desktop"));
    bed.press(go(Right));
    assert_eq!(bed.spoken().as_deref(), Some("Zeta"));
    bed.first_pill();
    assert_eq!(bed.spoken().as_deref(), Some("Sort Default, selected"));
    bed.press(go(Right));
    assert_eq!(bed.spoken().as_deref(), Some("Sort A–Z"));
}

/// B on a pill leaves the screen, as it does from any other line.
#[test]
fn back_on_a_pill_leaves_like_any_line() {
    let mut bed = plain_shelf();
    bed.press(go(Up));
    let (_, fx) = bed.press(Back);
    assert!(matches!(fx.nav, Some(Nav::Pop)));
}

/// Home over the games of [`host`], in a window with room for three columns, with focus on title 10 in
/// their fourth row.
fn under_hosts() -> Testbed<HomeScreen> {
    crate::screens::settings::tests::fake_home();
    let mut bed = Testbed::new(HomeScreen::with_games(&host()), &[host()]);
    bed.rect = Rect::from_wh(600.0, 800.0);
    bed.library.set_games(&bed.library.req(), many(24));
    bed.frames(60);
    for dir in [Down, Down, Right, Down, Down, Down] {
        bed.pad(go(dir));
    }
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("title 10"));
    bed
}

/// A finger in the middle of the page goes `dy` px down.
fn pull(bed: &mut Testbed<HomeScreen>, dy: f64) {
    let at = bed.rect.center();
    assert!(bed.point(at, PointerKind::PanStart { horizontal: false }));
    assert!(bed.point(at, PointerKind::Pan { dx: 0.0, dy }));
    assert!(bed.point(at, PointerKind::Fling { vx: 0.0, vy: 0.0 }));
}

/// A wheel turned between the games' covers while focus is on the hosts: its first notch counts from the
/// games' top row, so it scrolls. Up from that row the hosts have focus again, and there it does no
/// more. With one row it brings focus down.
#[test]
fn a_wheel_takes_focus_down_to_the_games_as_it_scrolls() {
    for (titles, first, second) in [(24, "title 4", "title 7"), (2, "title 1", "title 1")] {
        let mut bed = under_hosts();
        bed.rect = Rect::from_wh(600.0, 700.0);
        bed.library.set_games(&bed.library.req(), many(titles));
        bed.pad(MenuEvent::Back);
        bed.settle();
        let offset = |bed: &Testbed<HomeScreen>| bed.screen.peek().offset(PAGE).unwrap();
        assert!(bed.screen.shelf().is_none() && offset(&bed) == 0.0);
        let top = bed.place("title 0");
        let gap = Point::new(top.right + 8.0, top.center_y());
        let mut notch = |up| {
            bed.point(gap, PointerKind::Scroll { up });
            bed.settle();
            (bed.focus().unwrap(), offset(&bed))
        };
        assert_eq!(notch(true).0, "aa", "nothing above");
        let went = notch(false);
        assert_eq!(went.0, first);
        assert_eq!(went.1 > 0.0, titles > 3);
        assert_eq!(notch(false).0, second);
        for _ in 0..3 {
            notch(true);
        }
        assert_eq!(notch(true), ("aa".into(), 0.0));
    }
}

/// A finger takes focus to the hosts from any row of the games under them. The way down leads to
/// their top row then, in the column that focus left.
#[test]
fn games_that_focus_left_wait_on_their_top_row() {
    let mut bed = under_hosts();
    let offset = |bed: &Testbed<HomeScreen>| bed.screen.peek().offset(PAGE).unwrap();
    assert!(offset(&bed) > 0.0);
    pull(&mut bed, 2000.0);
    bed.settle();
    assert!(bed.screen.shelf().is_none(), "focus is on the hosts");
    assert_eq!(offset(&bed), 0.0);
    let games = bed.screen.state_mut().games_mut().expect("the games");
    assert_eq!(games.cursor, 1, "the column stays");
    bed.pad(go(Down));
    bed.pad(go(Down));
    assert_eq!(bed.focus().as_deref(), Some("title 1"));
}

/// Under the Hosts row, a finger that pulls the games down past their top hands focus back
/// to the row. A pull the other way keeps it in the games. A trackpad's cursor resting on the
/// games leaves the row its focus until it moves off them.
#[test]
fn pulling_the_games_past_their_top_brings_the_hosts_row_back() {
    let mut bed = under_hosts();
    pull(&mut bed, -40.0);
    bed.settle();
    assert!(bed.screen.shelf().is_some(), "a pull up stays in the games");
    pull(&mut bed, 2000.0);
    bed.settle();
    assert!(bed.screen.shelf().is_none(), "the row has focus again");

    let on_games = bed.rect.center();
    bed.point(on_games, PointerKind::Move);
    assert!(
        bed.screen.shelf().is_none(),
        "a cursor resting on the games"
    );
    bed.frames(60);
    bed.point(Point::new(200.0, 60.0), PointerKind::Move);
    bed.point(on_games, PointerKind::Move);
    assert!(
        bed.screen.shelf().is_some(),
        "back onto the games from the row"
    );
}

/// A pointer reaches a sort pill short of its edge: the pill is 32 dp high and answers on 44,
/// so a hover 4 dp above it focuses it.
#[test]
fn a_hover_just_above_a_pill_focuses_it() {
    let mut bed = tab(LibraryView::Grid);
    let pill = bed.place("pill 1");
    let hover = Point::new(pill.center_x(), pill.top - 4.0);
    bed.point(hover, PointerKind::Move);
    assert_eq!(bed.zone(), Zone::Bar(1));
}

/// On a plain grid, Up from row 0 reaches the pills; anywhere else it is a row move.
#[test]
fn up_reaches_the_pills_from_the_grids_top_row_only() {
    let page = LibraryScreen::new(&host()).plain();
    let mut bed = Bed::of(page, LibraryView::Grid).narrow().list(six());
    bed.press(go(Down));
    // The desktop tile is a one-tile lead band, so it owns row 0 and the games
    // section restarts at column 0 below it — the same split launchers get.
    assert_eq!(bed.screen.cursor, 1, "down moved a row");
    bed.press(go(Down));
    assert_eq!(
        bed.screen.cursor, 4,
        "and a second row inside the games section"
    );

    bed.press(go(Up));
    let (pulse, _) = bed.press(go(Up));
    assert!(matches!(pulse, Some(MenuPulse::Move)));
    assert_eq!(
        bed.at(),
        (Zone::Grid, 0),
        "up out of the second row is a row move"
    );

    bed.press(go(Up));
    assert!(
        matches!(bed.zone(), Zone::Bar(_)),
        "…and from the top row it reaches the pills"
    );
}

/// The Games tab's lines: the desktop leaves the grid for its band, focus arrives on
/// the band, Down enters the grid's top row, and above the band sit the chips, then
/// the pills, then the edge. Every step is a direction.
#[test]
fn the_games_tab_walks_chips_bands_and_grid_as_lines() {
    let mut bed = tab(LibraryView::Grid);
    bed.press(go(Down));
    assert_eq!(
        bed.zone(),
        Zone::Grid,
        "arrival on the Desktops band, Down into the grid"
    );
    assert_eq!(bed.focused().as_deref(), Some("Zeta"));
    let t = bed.list_now();
    assert!(
        !t.view.iter().any(|&i| t.games[i].id == DESKTOP_ID),
        "the desktop tile left the grid for its band"
    );
    bed.press(go(Down));
    assert_eq!(bed.screen.cursor, 3, "inside the grid, Down is a row");
    bed.press(go(Up));
    bed.press(go(Up));
    assert_eq!(
        bed.zone(),
        Zone::Band { band: 0, item: 0 },
        "the top row hands up"
    );
    let (_, fx) = bed.press(Confirm);
    let desk = fx.connect.expect("OK on a desktop tile streams");
    assert_eq!(desk.launch, None, "and launches nothing");
    bed.press(go(Up));
    assert_eq!(bed.zone(), Zone::Chip(0));
    bed.press(go(Up));
    assert!(
        matches!(bed.zone(), Zone::Bar(_)),
        "Up from the chips reaches the pills"
    );
    let (pulse, _) = bed.press(go(Up));
    assert!(matches!(pulse, Some(MenuPulse::Boundary)), "then the tabs");
    bed.press(go(Down));
    assert_eq!(bed.zone(), Zone::Chip(0), "and Down comes back");
    // The host pill opens Host and profile; Customize sits beside it.
    let (_, fx) = bed.press(Confirm);
    assert!(matches!(
        fx.nav,
        Some(Nav::Push(ref screen)) if matches!(**screen, Screen::Profiles(_))
    ));
    bed.press(go(Right));
    let (_, fx) = bed.press(Confirm);
    assert!(matches!(
        fx.nav,
        Some(Nav::Push(ref screen)) if matches!(**screen, Screen::Customize(_))
    ));
}

/// The wheel goes where Up and Down go: from a band it moves the focus a line, inside the
/// grid a row, and from the grid's top row back up to the band and the lines above it.
#[test]
fn the_wheel_follows_the_focus_across_the_lines() {
    let mut bed = tab(LibraryView::Grid);
    let desktops = Zone::Band { band: 0, item: 0 };
    assert_eq!(bed.zone(), desktops, "focus arrives on the Desktops band");

    bed.wheel(false);
    assert_eq!(bed.at(), (Zone::Grid, 0), "down from the band");
    bed.wheel(false);
    assert_eq!(bed.at(), (Zone::Grid, 3), "down a row");
    bed.wheel(true);
    bed.wheel(true);
    assert_eq!(bed.zone(), desktops, "up from the grid's top row");
    bed.wheel(true);
    assert_eq!(bed.zone(), Zone::Chip(0), "up from the band");
}

/// On the coverflow the wheel walks the covers, one a notch.
#[test]
fn the_wheel_walks_the_shelfs_covers() {
    let mut bed = plain_shelf();
    assert_eq!(bed.at(), (Zone::Grid, 0));
    bed.wheel(false);
    bed.wheel(false);
    bed.wheel(true);
    assert_eq!(bed.at(), (Zone::Grid, 1));
}

/// The shelf is the Games section's other arrangement: the tab keeps its rows, and the
/// coverflow is one line — Left and Right walk it, Up and Down leave it.
#[test]
fn the_shelf_is_one_line_among_the_tabs_rows() {
    let mut bed = tab(LibraryView::Shelf);
    bed.press(go(Down));
    assert_eq!(
        bed.zone(),
        Zone::Grid,
        "Down from the Desktops band enters the shelf"
    );
    bed.press(go(Right));
    assert_eq!(bed.screen.cursor, 1, "Right walks the covers");
    let (pulse, _) = bed.press(go(Down));
    assert!(
        matches!(pulse, Some(MenuPulse::Boundary)),
        "nothing below the shelf"
    );
    bed.press(go(Up));
    assert_eq!(bed.zone(), Zone::Band { band: 0, item: 0 });
    assert_eq!(bed.screen.cursor, 1, "and the shelf keeps its place");
}

/// A failed list keeps the chips and the Desktops row, with Retry where the field was.
/// Focus lands on Retry; Up walks to the tabs. A drilled shelf has only the button.
#[test]
fn a_failed_list_offers_retry_and_a_way_up() {
    let fails = |s: LibraryScreen| {
        let mut bed = Bed::of(s, LibraryView::Grid);
        bed.library
            .set_phase(&bed.library.req(), failed("The host refused."));
        bed.frames(1);
        bed
    };
    let mut bed = fails(LibraryScreen::new(&host()));
    let (pulse, _) = bed.press(go(Right));
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    assert_eq!(bed.zone(), Zone::State, "focus lands on Retry");
    assert!(bed.hints().contains(&HintKey::Confirm));
    bed.press(go(Up));
    assert_eq!(
        bed.zone(),
        Zone::Band { band: 0, item: 0 },
        "the desk still streams"
    );
    bed.press(go(Up));
    assert_eq!(bed.zone(), Zone::Chip(0));
    let (pulse, _) = bed.press(go(Up));
    assert!(
        matches!(pulse, Some(MenuPulse::Boundary)),
        "the tabs are one more Up"
    );
    bed.press(go(Down));
    bed.press(go(Down));
    let (pulse, fx) = bed.press(Confirm);
    assert!(matches!(pulse, Some(MenuPulse::Confirm)));
    assert!(
        matches!(fx.cmds.as_slice(), [ConsoleCmd::FetchLibrary { .. }]),
        "Retry fetches again"
    );

    let mut bed = fails(LibraryScreen::new(&host()).plain());
    let (pulse, _) = bed.press(go(Up));
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    assert_eq!(bed.zone(), Zone::State);
    let (_, fx) = bed.press(Confirm);
    assert!(!fx.cmds.is_empty());
}

/// A host that has to be paired again gets the action its card has, in place of Retry.
#[test]
fn a_list_that_needs_a_pairing_offers_it() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
    let LibraryPhase::Error { title, body, .. } = failed("Pair again with the PIN.") else {
        unreachable!();
    };
    let refused = LibraryPhase::Error {
        title,
        body,
        can_retry: false,
        pair: true,
    };
    bed.library.set_phase(&bed.library.req(), refused);
    bed.frames(1);
    let (pulse, fx) = bed.press(Confirm);
    assert!(matches!(pulse, Some(MenuPulse::Confirm)));
    assert!(fx.cmds.is_empty(), "the host is not asked again");
    assert!(matches!(fx.nav, Some(Nav::Push(s)) if matches!(*s, Screen::Pair(_))));
}

/// A failed list's line that wraps pushes Retry down: between the line's last row and the
/// button stands the same air for a line of two rows as for one, at 1280 and at 710 dp.
#[test]
fn a_wrapped_state_line_keeps_its_air_over_the_button() {
    let short = "The host didn't answer.";
    let long = "The host didn't answer. Check that it is awake, on this network, and that \
                nothing between the two blocks the ports it listens on.";
    // The line's height and the air under it to the button, px.
    let laid = |body: &str, width: f32| -> (f32, f32) {
        let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
        bed.rect = Rect::from_wh(width, 800.0);
        bed.library.set_phase(&bed.library.req(), failed(body));
        bed.frames(60);
        crate::textprobe::begin();
        bed.frames(1);
        let runs = crate::textprobe::end();
        let line = runs
            .iter()
            .find(|r| r.text == body)
            .expect("the line is drawn");
        let button = bed.place("state");
        (line.y1 - line.y0, button.top - line.y1)
    };
    for width in [1280.0, 710.0] {
        let (one, air) = laid(short, width);
        let (two, wrapped_air) = laid(long, width);
        assert!(
            two > 1.5 * one,
            "the long line wraps at {width}: {one} {two}"
        );
        assert!(
            (wrapped_air - air).abs() <= 1.0,
            "at {width} px the button keeps {air} px under a line of one row, {wrapped_air} \
             under two"
        );
    }
}

/// While the list loads the tab's Desktops row holds focus, and Up still leaves.
#[test]
fn a_loading_list_keeps_focus_on_the_desktops_row() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
    bed.frames(1);
    let (pulse, _) = bed.press(go(Down));
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    assert_eq!(bed.zone(), Zone::Band { band: 0, item: 0 });
    bed.press(go(Up));
    let (pulse, _) = bed.press(go(Up));
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    assert_eq!(bed.zone(), Zone::Chip(0));
}

/// What a row holds of the list, by title.
fn held(titles: &Titles, bands: &[games::Band], section: Section) -> Vec<String> {
    let items = bands.iter().filter(|b| b.section == section);
    let named = items.flat_map(|b| b.items.iter()).map(|it| match it {
        games::Item::Game(i) => titles.games[*i].title.clone(),
        games::Item::Desktop(h) => h.name.clone(),
        games::Item::Collection(c) => titles.collections[*c].label.clone(),
    });
    named.collect()
}

#[derive(Debug)]
enum Ask {
    Band(Section),
    Search(&'static str),
}

/// Recently played, Favorites and a search on one shelf, by title: a launcher played last,
/// one never played, favourites among games and launchers, a title in katakana.
/// `pf_client_core::library_rows` keeps the same table for the desktop shells.
#[test]
fn each_band_holds_what_the_table_says() {
    let mut list = games(&[
        ("Steam", None),
        ("Heroic", None),
        ("Zed", None),
        ("ゼルダの伝説", None),
        ("Mid", None),
        ("Alpha", None),
    ]);
    list[0].launcher = true;
    list[1].launcher = true;
    for (i, at) in [(0, 50), (3, 20), (4, 40), (5, 30)] {
        list[i].stats = Some(pf_client_core::library::GameStats {
            last_played_unix_ms: at,
            ..Default::default()
        });
    }
    // The sort, the Games row on, what is asked, the titles it holds.
    let table: [(&str, bool, Ask, &[&str]); 7] = [
        (
            "host",
            true,
            Ask::Band(Section::Recent),
            &["Mid", "Alpha", "ゼルダの伝説"],
        ),
        (
            "title",
            true,
            Ask::Band(Section::Favorites),
            &["Steam", "Heroic", "Alpha", "Zed"],
        ),
        (
            "title",
            false,
            Ask::Band(Section::Favorites),
            &["Steam", "Heroic", "Alpha", "Zed"],
        ),
        (
            "host",
            true,
            Ask::Band(Section::Favorites),
            &["Steam", "Heroic", "Zed", "Alpha"],
        ),
        ("host", true, Ask::Search("ぜるだ"), &["ゼルダの伝説"]),
        ("host", true, Ask::Search("ｚｅｄ"), &["Zed"]),
        ("host", true, Ask::Search("ZED"), &["Zed"]),
    ];
    for (sort, games_on, ask, want) in table {
        let mut s = LibraryScreen::new(&host());
        if let Ask::Search(q) = ask {
            s.set_query(q);
        }
        let mut bed = Bed::of(s, LibraryView::Grid);
        bed.library.set_games(&bed.library.req(), list.clone());
        bed.settings.library_sort = sort.into();
        bed.settings.library_sections = if games_on { "" } else { "-games" }.into();
        for id in ["g0", "g1", "g2", "g5"] {
            crate::library::toggle_favorite(&mut bed.settings, &host().fp_hex, id);
        }
        let s = bed.with(|s, ctx, _| s.stack(ctx));
        let got: Vec<String> = match ask {
            Ask::Band(section) => held(&s.titles, &s.bands, section),
            Ask::Search(_) => {
                let at = s.titles.view.iter();
                at.map(|&i| s.titles.games[i].title.clone()).collect()
            }
        };
        assert_eq!(got, want, "{sort}, Games row {games_on}, {ask:?}");
    }
}

/// A band holds its titles out of the grid only while it shows; Recently played is
/// newest first and skips what was never played.
#[test]
fn a_band_holds_its_titles_out_of_the_grid_only_while_it_shows() {
    let mut list = games(&[
        ("Steam", None),
        ("Old", None),
        ("New", None),
        ("Never", None),
    ]);
    list[0].launcher = true;
    let played = |at| {
        Some(pf_client_core::library::GameStats {
            last_played_unix_ms: at,
            ..Default::default()
        })
    };
    list[1].stats = played(5);
    list[2].stats = played(9);
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
    bed.library.set_games(&bed.library.req(), list);
    let s = bed.with(|s, ctx, _| s.stack(ctx));
    let above = s.lines.iter().take_while(|l| **l != Line::Grid);
    let above: Vec<Section> = above
        .filter_map(|l| match l {
            Line::Band(b) => Some(s.bands[*b].section),
            _ => None,
        })
        .collect();
    assert_eq!(
        above,
        [Section::Desktops, Section::Recent, Section::Launchers],
        "all three sit above the grid, favorites hidden empty"
    );
    assert_eq!(s.bands.len(), 3);
    assert_eq!(held(&s.titles, &s.bands, Section::Recent), ["New", "Old"]);
    let leads = |t: &Titles| t.view.iter().any(|&i| t.games[i].leads());
    assert!(!leads(&s.titles));

    bed.settings.library_sections = "-launchers,-desktops".into();
    let s = bed.with(|s, ctx, _| s.stack(ctx));
    let off = |b: &games::Band| matches!(b.section, Section::Launchers | Section::Desktops);
    assert!(!s.bands.iter().any(off));
    assert!(
        !leads(&s.titles),
        "switched off, the launchers and the desktop stay off"
    );
    assert!(!s.titles.view.is_empty(), "the titles still fill the grid");
}

/// The Running row leads every stored order with this device's own games. It comes in above
/// the focus without taking it, and hands the focus down when its game ends.
#[test]
fn the_running_row_leads_and_leaves_the_focus_where_it_is() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
    bed.settings.library_sections = "games,desktops".into();
    let mut bed = bed.list(games(&[("Own", None), ("Other", None)]));
    let up = |bed: &mut Bed, up: &[_]| {
        bed.library.set_running(up);
        bed.frames(1);
        let s = bed.with(|s, ctx, _| s.stack(ctx));
        let on = match s.zone {
            Zone::Band { band, .. } => Some(s.bands[band].section),
            _ => None,
        };
        let sections: Vec<_> = s.bands.iter().map(|b| b.section).collect();
        (sections, held(&s.titles, &s.bands, Section::Running), on)
    };
    let (sections, ..) = up(&mut bed, &[running("g1", false)]);
    assert_eq!(sections, [Section::Desktops], "another device's game");

    bed.press(go(Down));
    let own = [running("g0", true), running("g1", false)];
    let (sections, leads, on) = up(&mut bed, &own);
    assert_eq!(sections, [Section::Running, Section::Desktops]);
    assert_eq!(on, Some(Section::Desktops), "the focus stays on its row");
    assert_eq!(leads, ["Own"]);

    bed.press(go(Up));
    bed.press(go(Up));
    assert_eq!(bed.zone(), Zone::Band { band: 0, item: 0 });
    let (sections, _, on) = up(&mut bed, &[]);
    assert_eq!(sections, [Section::Desktops]);
    assert_eq!(on, None, "the grid stood under it");
}

#[test]
fn the_legend_swaps_with_the_focus() {
    let mut bed = plain_shelf();
    let field = bed.hints();
    assert!(field.contains(&HintKey::Confirm) && field.contains(&HintKey::Secondary));
    assert!(
        !field.contains(&HintKey::Up),
        "the pills are in sight, not a hint"
    );

    bed.press(go(Up));
    let pills = bed.hints();
    assert!(pills.contains(&HintKey::Confirm) && pills.contains(&HintKey::Back));
    assert!(
        !pills.contains(&HintKey::Secondary),
        "the pills' legend still offered the field's options"
    );
    assert!(
        pills.len() <= 4,
        "the legend is read from a sofa: {} entries",
        pills.len()
    );
}

/// A drilled shelf over [`six`] at 10 s, without art, its clock standing between frames.
fn waiting_shelf() -> Bed {
    let mut bed = Bed::of(LibraryScreen::new(&host()).plain(), LibraryView::Shelf);
    bed.library.set_games(&bed.library.req(), six());
    (bed.t, bed.dt) = (10.0, 0.0);
    bed.frames(1);
    bed
}

/// A plain shelf in its art wait draws a spinner, so it offers no pills to walk onto. OK plays the
/// title it opens on.
#[test]
fn a_plain_shelf_offers_no_pills_until_its_field_shows() {
    let mut bed = waiting_shelf();
    let (pulse, _) = bed.press(go(Up));
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    assert_eq!(bed.zone(), Zone::Grid);
    let (_, fx) = bed.press(Confirm);
    assert!(fx.connect.is_some());
}

/// No card shows before the arrival begins, and in its first frame each is still unseen. Without
/// art that is 400 ms after the list came.
#[test]
fn a_shelf_is_hidden_until_its_entrance_begins_not_settled() {
    let mut bed = waiting_shelf();
    let shown = |bed: &mut Bed, steps: usize| {
        let cards = bed.with(|s, ctx, _| s.props(ctx).cards);
        cards.arrived(steps, bed.t)
    };
    assert!(!bed.arrives(), "armed with nothing to show");
    for steps in 0..bed.screen.len_for_test() {
        let at = shown(&mut bed, steps);
        assert_eq!(
            (at.travel, at.fade),
            (0.0, 0.0),
            "card {steps} was drawn before the entrance began"
        );
    }
    bed.t = 10.39;
    bed.frames(1);
    assert!(!bed.arrives(), "the deadline is 400 ms");

    bed.t = 10.4;
    bed.frames(1);
    assert!(bed.arrives());
    assert_eq!(shown(&mut bed, 0).fade, 0.0, "the shelf flashed");

    bed.t = 99.0;
    assert_eq!(shown(&mut bed, 3), EntranceAt::SETTLED);
}

#[test]
fn decoded_art_arms_the_entrance_without_waiting_out_the_deadline() {
    let mut bed = waiting_shelf();
    assert!(!bed.arrives());
    hold(&mut bed, "g1", poster());
    bed.t = 10.05;
    bed.frames(1);
    assert!(bed.arrives(), "a decoded poster is the whole point");
}

#[test]
fn a_cover_already_at_cache_size_decodes_here_with_mips() {
    let mut surface = skia_safe::surfaces::raster_n32_premul((60, 90)).unwrap();
    surface
        .canvas()
        .clear(skia_safe::Color::from_rgb(200, 40, 40));
    let png = surface
        .image_snapshot()
        .encode(None, skia_safe::EncodedImageFormat::PNG, 100)
        .unwrap();
    let img = decode_poster(png.as_bytes(), 1.0).expect("decodes");
    assert_eq!((img.width(), img.height()), (60, 90));
    assert!(!img.is_lazy_generated());
    assert!(img.has_mipmaps());
}

/// Stamp after draw. Arrival-order LRU drops the neighbourhood the cursor is in.
#[test]
fn eviction_drops_the_coldest_and_keeps_the_focused_neighbourhood() {
    let live: Vec<String> = (0..ArtBudget::DESKTOP.held + 40)
        .map(|i| format!("g{i}"))
        .collect();
    let mut seen = HashMap::new();
    for id in &live {
        seen.insert(id.clone(), 10u64);
    }
    let hot: Vec<String> = (100..112).map(|i| format!("g{i}")).collect();
    for id in &hot {
        seen.insert(id.clone(), 9_000);
    }
    let dropped = art_to_evict(&live, &seen, ArtBudget::DESKTOP.held);
    assert_eq!(dropped.len(), 40, "trimmed back to exactly the budget");
    for id in &hot {
        assert!(!dropped.contains(id), "{id} was on screen and got evicted");
    }
}

#[test]
fn eviction_does_nothing_under_the_budget() {
    let live: Vec<String> = (0..ArtBudget::DESKTOP.held)
        .map(|i| format!("g{i}"))
        .collect();
    assert!(art_to_evict(&live, &HashMap::new(), ArtBudget::DESKTOP.held).is_empty());
}

/// Cache ≥ focused shelf card, ≤ source, source aspect. Smaller magnifies; larger wastes GPU.
#[test]
fn a_cached_poster_is_bounded_by_the_size_it_is_drawn_at() {
    for k in [0.75, 1.0, 1.25, 1.5, 1.8, 2.7, 3.0] {
        for src in [(600, 900), (1000, 1500), (460, 215), (300, 450), (64, 64)] {
            let (w, h) = art_cache_size(src, k);
            assert!(
                w <= src.0 && h <= src.1,
                "{src:?} at k={k} was enlarged to {w}×{h}"
            );
            let drawn = (POSTER_W * k).min(f64::from(src.0));
            assert!(
                f64::from(w) >= drawn - 1.0,
                "{src:?} at k={k} cached {w} px wide, under the {drawn:.0} px drawn"
            );
            assert!(
                f64::from(w) <= ART_CACHE_W * k + 1.0 && f64::from(h) <= ART_CACHE_H * k + 1.0,
                "{src:?} at k={k} cached {w}×{h}, outside the cache box"
            );
            let (want, got) = (
                f64::from(src.0) / f64::from(src.1),
                f64::from(w) / f64::from(h),
            );
            assert!(
                (want - got).abs() < 0.02,
                "{src:?} at k={k} came back {w}×{h} — aspect {got:.3} for a {want:.3} source"
            );
        }
    }
}

/// 8 columns at 16:9 × ~3 visible rows; 6 is generous. `k` is height/800, so the row count
/// is stable.
const SCREENFUL: usize = 8 * 6;

/// What one screen of covers plus the render targets holds at `k`, bytes.
fn screenful_bytes(src: (i32, i32), k: f64) -> usize {
    // RGBA + 1/3 for the mip chain `decode_poster` bakes.
    let bytes = |(w, h): (i32, i32)| (w as usize) * (h as usize) * 4 * 4 / 3;
    bytes(art_cache_size(src, k)) * SCREENFUL + 2 * (1280.0 * k) as usize * (800.0 * k) as usize * 4
}

/// Over budget, Skia purges and the next frame re-decodes JPEG on the render thread.
#[test]
fn a_screenful_of_covers_fits_the_gpu_budget() {
    // Through 1440p. 4K + 1000×1500 art is outside `DEFAULT_GPU_CACHE_BYTES`.
    for k in [0.75, 1.0, 1.35, 1.8] {
        for src in [(600, 900), (1000, 1500)] {
            let need = screenful_bytes(src, k);
            let budget = crate::shell::DEFAULT_GPU_CACHE_BYTES;
            assert!(
                need < budget,
                "{src:?} art at k={k}: {} MB needed over a {} MB budget",
                need >> 20,
                budget >> 20
            );
        }
    }
}

/// The desktop overlay keeps its slots out of the budget and grows it with the surface: a 4K
/// screenful of the largest art fits, and 1080p keeps the budget it had.
#[test]
fn a_4k_screenful_of_covers_fits_the_grown_budget() {
    use crate::shell::{gpu_cache_budget, DEFAULT_GPU_CACHE_BYTES as BASE};
    let k = 2160.0 / 800.0;
    let (w, h) = art_cache_size((1000, 1500), k);
    let covers = w as usize * h as usize * 4 * 4 / 3 * SCREENFUL;
    let budget = gpu_cache_budget(BASE, [k]);
    assert!(
        covers < budget,
        "{} MB of covers over {} MB",
        covers >> 20,
        budget >> 20
    );
    assert_eq!(gpu_cache_budget(BASE, [1.35]), BASE);
    assert_eq!(gpu_cache_budget(BASE, [0.75]), BASE);
    assert_eq!(gpu_cache_budget(BASE, [3.0]), 4 * BASE);
}

/// The floor a memory-tight host may pass, pinned to what 1080p actually needs.
///
/// A television is `k` 1.35. A TV client should copy this number, not a fraction of the
/// desktop default: a cache under the working set re-decodes covers on the render thread
/// every frame.
#[test]
fn the_gpu_budget_floor_covers_a_1080p_screenful() {
    for src in [(600, 900), (1000, 1500)] {
        let need = screenful_bytes(src, 1.35);
        let floor = crate::shell::MIN_GPU_CACHE_BYTES;
        assert!(
            need < floor,
            "{src:?} art at 1080p: {} MB needed under a {} MB floor",
            need >> 20,
            floor >> 20
        );
    }
}

#[test]
fn never_drawn_posters_are_evicted_before_merely_old_ones() {
    let live: Vec<String> = (0..ArtBudget::DESKTOP.held + 2)
        .map(|i| format!("g{i}"))
        .collect();
    let mut seen: HashMap<String, u64> = live.iter().map(|id| (id.clone(), 5)).collect();
    seen.remove("g7");
    seen.remove("g9");
    let dropped = art_to_evict(&live, &seen, ArtBudget::DESKTOP.held);
    assert_eq!(dropped.len(), 2);
    assert!(dropped.contains(&"g7".to_string()));
    assert!(dropped.contains(&"g9".to_string()));
}

#[test]
fn a_long_grid_draws_only_the_rows_in_view() {
    let mut bed = long_grid();
    let drawn = bed.cards();
    assert_eq!(drawn.first(), Some(&0), "the desktop tile");
    assert!(drawn.len() < 40, "a screenful, not the library: {drawn:?}");
    assert!(!drawn.contains(&200));

    bed.go_to(57);
    bed.settle();
    let drawn = bed.cards();
    assert!(drawn.contains(&57) && !drawn.contains(&0), "{drawn:?}");

    bed.go_to(200);
    bed.settle();
    let drawn = bed.cards();
    assert_eq!(drawn.last(), Some(&200), "the last title in view");
    assert!(drawn.len() < 40, "{drawn:?}");
}

/// Where nothing blurs what lies under the tabs, the page stops at its top: a card cut there takes
/// the pointer on its drawn part alone.
#[test]
fn a_card_cut_by_the_grid_top_takes_no_pointer_above_it() {
    crate::blur::set_style_override(Some(crate::blur::Style::Off));
    let mut bed = long_grid();
    bed.rect = Rect::from_xywh(0.0, 300.0, 1280.0, 500.0);
    bed.go_to(57);
    bed.settle();
    // Scroll the top row of whole cards half out over the page's top.
    let cards = bed.cards().into_iter().map(|i| (i, bed.card(i).unwrap()));
    let whole = cards.filter(|(_, r)| r.top >= bed.rect.top);
    let (i, card) = whole
        .min_by(|a, b| a.1.top.total_cmp(&b.1.top))
        .expect("a whole card");
    let by = card.top - bed.rect.top + card.height() / 2.0;
    let at = bed.rect.center();
    bed.point(at, PointerKind::PanStart { horizontal: false });
    let dy = -f64::from(by);
    bed.point(at, PointerKind::Pan { dx: 0.0, dy });
    bed.point(at, PointerKind::Fling { vx: 0.0, vy: 0.0 });
    bed.frames(1);
    crate::blur::set_style_override(None);
    let cut = bed.card(i).expect("half of it shows");
    assert!(cut.top < 300.0 && cut.bottom > 300.0, "{cut:?}");
    for kind in [PointerKind::Move, PointerKind::Press] {
        let above = Point::new(cut.center_x(), 296.0);
        assert!(!bed.point(above, kind), "{kind:?}");
    }
    assert_eq!(bed.screen.cursor, 57);
}

/// The covers asked for from the frames' stamps are the ones a look at every title finds.
#[test]
fn the_stamps_ask_for_what_every_title_would() {
    fn agrees(bed: &mut Bed, when: &str) -> Vec<String> {
        let stamped = bed.wanted();
        let from = |bed: &mut Bed, at| {
            let covers = &mut bed.screen.state_mut().covers;
            std::mem::replace(&mut covers.stamps_from, at)
        };
        let had = from(bed, u64::MAX);
        assert_eq!(stamped, bed.wanted(), "{when}");
        from(bed, had);
        stamped
    }
    let mut bed = long_grid();
    bed.go_to(120);
    bed.frames(2);
    bed.screen.state_mut().keep_cover("g7");
    let stamped = agrees(&mut bed, "on the way");
    assert!(stamped.contains(&"g7".to_string()), "{stamped:?}");

    // A title that starts leads the list, so every index moves. The frames after the re-sort
    // ask for the same covers as the full look, the ones with stamps from before it included.
    let had = bed.screen.covers.stamps_from;
    bed.library.set_running(&[running("g150", false)]);
    for after in 1..=4 {
        bed.frames(1);
        agrees(&mut bed, &format!("frame {after} after the re-sort"));
    }
    assert!(
        bed.screen.covers.stamps_from > had,
        "the re-sort restarted the stamps"
    );
}

/// Under Reduce Motion a jump lands at once, and the row it lands on is drawn in that frame.
#[test]
fn a_landing_jump_draws_its_row_in_the_same_frame() {
    let mut bed = long_grid();
    bed.ui = Frame {
        reduce_motion: true,
        ..Default::default()
    };
    bed.frames(30);
    assert!(bed.card(200).is_none(), "the last row starts out of view");
    bed.go_to(200);
    bed.frames(1);
    assert!(bed.card(200).is_some(), "drawn in the frame it lands");
    assert!(bed.card(0).is_none(), "and the top is left behind");
}

/// A finger drags the grid one to one and a flick carries on; the pad's next move
/// brings the focus row back into view.
#[test]
fn a_finger_pans_the_grid_until_the_pad_moves_focus() {
    let mut bed = long_grid();
    // Title 3 sits in the grid's second row, on screen.
    let card = bed.card(3).expect("on screen");
    let at = card.center();
    assert!(bed.point(at, PointerKind::PanStart { horizontal: false }));
    assert!(bed.point(
        at,
        PointerKind::Pan {
            dx: 0.0,
            dy: -120.0
        }
    ));
    bed.frames(1);
    assert_eq!(bed.scrolled(), 120.0);
    let top = bed.card(3).expect("still on screen").top;
    assert_eq!(top, card.top - 120.0, "the cards follow the finger");

    let up = PointerKind::Fling {
        vx: 0.0,
        vy: -1500.0,
    };
    assert!(bed.point(at, up));
    bed.frames(120);
    let offset = bed.scrolled();
    assert!(offset > 500.0, "the flick carried on: {offset}");
    assert!(bed.card(0).is_none(), "the focus row is left behind");

    bed.press(go(Down));
    bed.frames(120);
    let focus = bed.screen.cursor;
    assert!(bed.card(focus).is_some(), "focus {focus} back in view");
}

/// A title hidden in place is no new list: the next title takes its cell, no entrance replays,
/// and one shown again leaves focus where it is.
#[test]
fn a_hidden_title_hands_focus_to_its_neighbour() {
    let mut bed = tab(LibraryView::Grid);
    bed.press(go(Down));
    bed.press(go(Right));
    assert_eq!(bed.focused().as_deref(), Some("Alpha"));
    let host = bed.library.req().host;
    let alpha = bed.library.drop_title(&host, "g1").expect("on the shelf");
    bed.frames(1);
    assert_eq!(bed.at(), (Zone::Grid, 1));
    assert_eq!(bed.focused().as_deref(), Some("Nimbus"));
    assert!(bed.arrives(), "the shelf does not arrive again");
    assert!(bed.card(1).is_some());

    bed.library.put_title(&host, alpha);
    bed.frames(1);
    assert_eq!(bed.focused().as_deref(), Some("Nimbus"));
    let on = games::title_id(bed.screen.cursor);
    assert_eq!(bed.focus(), Some(on));
}

/// A band its last title leaves hands focus to the line that takes its place, not the top.
#[test]
fn an_emptied_band_hands_focus_down_not_up() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid).narrow();
    crate::library::toggle_favorite(&mut bed.settings, &host().fp_hex, "g2");
    let mut bed = bed.list(six());
    bed.press(go(Down));
    let Zone::Band { band, .. } = bed.zone() else {
        panic!("Down from Desktops reaches Favorites: {:?}", bed.zone());
    };
    let section = bed.with(|s, ctx, _| s.stack(ctx).bands[band].section);
    assert_eq!(section, Section::Favorites);
    // A frame places the moved focus, as one always does before the host answers.
    bed.frames(1);

    bed.library.drop_title(&bed.library.req().host, "g2");
    bed.frames(1);
    assert_eq!(bed.zone(), Zone::Grid, "the grid took the band's place");
}

/// A hidden shelf lists the host's answer; OK asks once to show the focused title, and once
/// the host takes it the next one slides into its place.
#[test]
fn a_hidden_shelf_shows_a_title_again() {
    let page = LibraryScreen::hidden(&host(), "kid", "Kid");
    let mut bed = Bed::of(page, LibraryView::Shelf);
    bed.frames(1);
    assert!(matches!(
        bed.screen.fetch_hidden(),
        Some(ConsoleCmd::FetchHidden { ref profile, .. }) if profile == "kid"
    ));
    let list = games(&[("Alpha", None), ("Bravo", None), ("Charlie", None)]);
    bed.screen.set_hidden_list(HiddenAnswer::Listed(list));
    bed.frames(60);
    bed.press(go(Right));
    assert_eq!(bed.focused().as_deref(), Some("Bravo"));
    let hints = bed.with(|s, ctx, _| s.hints(ctx));
    assert_eq!(hints[0].label, "Show for Kid");

    let (_, fx) = bed.press(Confirm);
    match fx.cmds.as_slice() {
        [ConsoleCmd::SetHidden {
            profile,
            app_id,
            hidden: false,
            ..
        }] => assert_eq!((profile.as_str(), app_id.as_str()), ("kid", "g1")),
        other => panic!("one show, got {other:?}"),
    }
    let (pulse, fx) = bed.press(Confirm);
    assert!(fx.cmds.is_empty(), "asked once until the host answers");
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));

    let back = bed.screen.drop_hidden("g1").expect("listed");
    assert_eq!(back.title, "Bravo");
    bed.frames(1);
    assert_eq!(bed.focused().as_deref(), Some("Charlie"));
    let (_, fx) = bed.press(Secondary);
    assert!(
        matches!(fx.cmds.as_slice(), [ConsoleCmd::SetHidden { app_id, .. }] if app_id == "g2"),
        "Y, as the legend says, shows the focused title too"
    );
    bed.screen.drop_hidden("g0");
    bed.screen.drop_hidden("g2");
    let s = bed.with(|s, ctx, _| s.stack(ctx));
    assert!(matches!(s.phase, LibraryPhase::Empty));
    assert_eq!(
        s.action, None,
        "nothing to stream from an empty hidden shelf"
    );
}

/// Covers already held do not push the decode-ahead further down the library.
#[test]
fn decode_ahead_is_a_window_of_places() {
    let mut bed = Bed::of(LibraryScreen::new(&host()).plain(), LibraryView::Shelf);
    bed.library.set_games(&bed.library.req(), many(300));
    bed.frames(1);
    let titles = bed.list_now();
    for &g in titles.view.iter().take(48) {
        hold(&mut bed, &titles.games[g].id, poster());
    }
    assert_eq!(bed.wanted(), Vec::<String>::new());
    // A launch hold's cover is wanted wherever its tile sits.
    let far = &titles.game(299).expect("listed").id;
    bed.screen.state_mut().keep_cover(far);
    assert_eq!(bed.wanted().first(), Some(far));
}

/// The first list finds the covers another screen handed over, and a list from another host does
/// not.
#[test]
fn handed_over_posters_survive_the_first_list_and_only_that_one() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
    let covers = HashMap::from([("g0".to_string(), poster())]);
    bed.screen.adopt_art(covers);
    bed.frames(1);
    let list = games(&[("Ico", Some("PS2")), ("Journey", None)]);
    bed.library.set_games(&bed.library.req(), list);
    bed.frames(1);
    let art = &bed.screen.covers.art;
    assert_eq!(art.len(), 1, "the hand-over was wiped by the first list");

    bed.library.begin(&crate::model::RequestKey::new("bb"));
    let list = games(&[("Rez", Some("PS2"))]);
    bed.library.set_games(&bed.library.req(), list);
    bed.frames(1);
    assert!(
        bed.screen.covers.art.is_empty(),
        "another host's library kept the old covers"
    );
    let at = bed.screen.cursor;
    assert_eq!(at, 0, "another host's library starts at the front");
}

/// `spec`'s titles, each with its id.
fn listed(spec: &[(&str, &str)]) -> Vec<LibraryGame> {
    let named: Vec<_> = spec.iter().map(|(_, title)| (*title, None)).collect();
    let mut list = games(&named);
    for (g, (id, _)) in list.iter_mut().zip(spec) {
        g.id = (*id).into();
    }
    list
}

/// The same host's list again, with titles added and gone, is no new list: the focused title
/// keeps the focus, its cover stays, and the shelf does not arrive again.
#[test]
fn a_refreshed_list_keeps_the_focused_title_and_the_covers() {
    let mut bed = plain_shelf();
    let bravo = bed.find("Bravo");
    bed.go_to(bravo);
    hold(&mut bed, "g3", poster());

    // Zeta (g0) leaves, Echo joins ahead of Bravo in every order.
    let list = listed(&[
        ("g1", "Alpha"),
        ("g2", "Nimbus"),
        ("g3", "Bravo"),
        ("g4", "Kilo"),
        ("g5", "Delta"),
        ("g6", "Echo"),
    ]);
    bed.library.set_games(&bed.library.req(), list);
    bed.frames(1);

    assert_eq!(bed.focused().as_deref(), Some("Bravo"));
    assert!(
        bed.screen.covers.art.contains_key("g3"),
        "the focused title's cover was dropped"
    );
    assert!(bed.arrives(), "the shelf arrived again");
}

/// A refresh that drops the focused title hands the focus to the title now in its place.
#[test]
fn a_title_gone_from_a_refresh_hands_focus_to_its_neighbour() {
    let mut bed = plain_shelf();
    let at = bed.find("Nimbus");
    bed.go_to(at);

    let list = listed(&[
        ("g0", "Zeta"),
        ("g1", "Alpha"),
        ("g3", "Bravo"),
        ("g4", "Kilo"),
        ("g5", "Delta"),
    ]);
    bed.library.set_games(&bed.library.req(), list);
    bed.frames(1);

    assert_eq!(bed.screen.cursor, at, "the focus left its place");
    assert!(bed.focused().is_some_and(|t| t != "Nimbus"));
}

/// The tile is the host, not a title: Confirm streams it with no launch id, and Y
/// opens the HOST's options — a title menu here would offer a per-title preset
/// binding for a title that does not exist.
#[test]
fn confirm_on_the_desktop_tile_launches_nothing() {
    let mut bed = plain_shelf();
    let first = bed.list_now().game(0).map(|g| g.id.clone());
    let at = (bed.screen.cursor, first.as_deref());
    assert_eq!(
        at,
        (0, Some(DESKTOP_ID)),
        "the tile is where the cursor starts"
    );

    let (_, fx) = bed.press(Confirm);
    let intent = fx.connect.expect("a connect intent");
    assert_eq!(intent.launch, None, "the desktop tile launched a title");
    assert_eq!(intent.title, "Desk", "the takeover names the host");

    let (_, fx) = bed.press(Secondary);
    assert!(
        matches!(fx.nav, Some(Nav::Push(_))),
        "Y on the tile opens the host's options"
    );
}

/// A host with no plugins is still one press from its desk. The catalog's verdict
/// stands — the empty copy is what explains the missing shelf.
#[test]
fn an_empty_library_still_streams_the_desktop() {
    let page = LibraryScreen::new(&host());
    let mut bed = Bed::of(page, LibraryView::Shelf).list(Vec::new());
    let phase = bed.with(|s, ctx, _| s.stack(ctx).phase);
    assert!(matches!(phase, LibraryPhase::Empty));

    let (pulse, fx) = bed.press(Confirm);
    assert!(matches!(pulse, Some(MenuPulse::Confirm)));
    let intent = fx.connect.expect("a connect intent");
    assert_eq!(intent.launch, None);
    assert_eq!(intent.addr, "10.0.0.5");
    assert!(
        bed.hints().contains(&HintKey::Confirm),
        "the legend must offer the press that works"
    );
}

/// The desktop tile opens the desktop and says so, whatever game the host has up.
#[test]
fn the_desktop_tile_streams_the_desktop_while_a_game_runs() {
    let busy = HostRow {
        running: "Elden Ring".into(),
        ..host()
    };
    let page = LibraryScreen::new(&busy).plain();
    let mut bed = Bed::of(page, LibraryView::Shelf).list(six());
    let hints = bed.with(|s, ctx, _| s.hints(ctx));
    assert_eq!(hints[0].label, "Stream");
    let (_, fx) = bed.press(Confirm);
    let intent = fx.connect.expect("a connect");
    assert_eq!((intent.launch, intent.title.as_str()), (None, "Desk"));
}

/// OK on a title this device left running launches it by id, which the host answers with the
/// running copy. Another device's title would start a second copy, so OK streams the desktop.
/// This device's own host streams nothing, so OK starts the title there either way.
#[test]
fn ok_on_a_title_that_is_up_resumes_only_this_devices_own() {
    for (local, own) in [(false, true), (false, false), (true, false)] {
        let page = LibraryScreen::new(&HostRow { local, ..host() }).plain();
        let mut bed = Bed::of(page, LibraryView::Shelf).list(six());
        bed.library.set_running(&[running("g2", own)]);
        bed.frames(1);
        let mut ok_on = |title: &str| {
            let at = bed.find(title);
            bed.go_to(at);
            let hints = bed.with(|s, ctx, _| s.hints(ctx));
            let ok = hints.into_iter().find(|h| h.key == HintKey::Confirm);
            let (_, fx) = bed.press(Confirm);
            let intent = fx.connect.expect("a connect");
            let label = ok.map(|h| h.label).unwrap_or_default();
            (label, intent.launch, intent.title)
        };
        let up = ok_on("Nimbus");
        let idle = ok_on("Alpha");
        let want = match local || own {
            true => ("Resume".into(), Some("g2".into()), "Nimbus".into()),
            false => ("Stream".into(), None, "Desk".into()),
        };
        assert_eq!(up, want, "local {local}, own {own}");
        let launch = Some("g1".to_string());
        assert_eq!(
            idle,
            ("Play".into(), launch, "Alpha".into()),
            "local {local}"
        );
    }
}

/// Two pages of one host over one library of one title.
fn two_pages() -> [Bed; 2] {
    let library = LibraryShared::default();
    library.set_games(&library.req(), games(&[("Alpha", None)]));
    [(); 2].map(|()| {
        let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
        bed.library = library.clone();
        bed
    })
}

/// A cover one screen took off the decoded queue still reaches a second screen: its bytes
/// stay in the model, and the second screen decodes them for itself.
#[test]
fn a_cover_one_screen_took_reaches_another() {
    let [mut first, mut second] = two_pages();
    let (library, bytes) = (first.library.clone(), poster_png(1));
    library.push_art("g0".into(), bytes.clone());
    library.push_decoded("g0".into(), decode_poster_off_thread(&bytes, 1.0).unwrap());
    first.frames(1);
    assert!(
        first.screen.covers.art.contains_key("g0"),
        "the first takes the decoded cover"
    );
    second.frames(2);
    assert!(
        second.screen.covers.art.contains_key("g0"),
        "the second decodes the bytes"
    );
}

/// Two screens on one host share a cover: the second takes the first's image, with no
/// bytes to decode from and nothing sent to its decoder.
#[test]
fn screens_on_one_host_share_a_cover() {
    let [mut first, mut second] = two_pages();
    let poster = decode_poster_off_thread(&poster_png(2), 1.0).unwrap();
    first.library.push_decoded("g0".into(), poster);
    first.frames(1);
    second.frames(1);
    let covers = &second.screen.covers;
    assert!(covers.art.contains_key("g0"), "shared, not decoded");
    assert!(!covers.decoder.pending("g0"));
}

/// The coverflow says what the grid says about a title's files: a title that is not
/// installed wears the files badge on its cover, and one that is installed wears none.
#[test]
fn the_shelf_badges_a_title_that_is_not_installed() {
    let missing = pf_client_core::library::TitleInstall {
        state: "missing".into(),
        size_bytes: Some(26_000_000_000),
        free_bytes: None,
    };
    let mut list = games(&[("Alpha", None), ("Bravo", None)]);
    list[1].install = Some(missing.clone().into());
    let page = LibraryScreen::new(&host()).plain();
    let mut bed = Bed::of(page, LibraryView::Shelf).list(list);
    crate::textprobe::begin();
    bed.frames(1);
    let runs = crate::textprobe::end();
    let mark = crate::library::initials("Bravo");
    assert!(runs.iter().any(|r| r.text == mark), "the shelf drew Bravo");
    let badge = pf_client_core::library::TileBadge::for_title(Some(&missing), None);
    let badge = badge.expect("a title not installed has a badge").text;
    let drawn = runs.iter().filter(|r| r.text == badge).count();
    assert_eq!(drawn, 1, "the files badge of the one that is not installed");
}

/// The decoder has room for [`DECODE_QUEUE`] covers and then none until some finish, so a
/// scroll's covers wait behind a bounded queue and not behind every cover it passed.
#[test]
fn the_decoder_queue_is_bounded() {
    let mut decoder = crate::art::ArtDecoder::default();
    let bytes: std::sync::Arc<[u8]> = poster_png(0).into();
    assert_eq!(decoder.room(), DECODE_QUEUE);
    for i in 0..DECODE_QUEUE {
        decoder.want(format!("g{i}"), bytes.clone(), 1.0);
    }
    assert_eq!(decoder.room(), 0, "full");
    decoder.want("over".into(), bytes, 1.0);
    assert_eq!(decoder.room(), 0, "never negative");
    assert_eq!(decoder.finished().len(), DECODE_QUEUE + 1);
    assert_eq!(
        decoder.room(),
        DECODE_QUEUE,
        "finished covers free their places"
    );
}

/// A 2:3 poster, PNG-encoded: a two-hue gradient with a pale disc, colour from `seed`.
fn poster_png(seed: usize) -> Vec<u8> {
    let hues = [
        (0.85, 0.30, 0.35),
        (0.25, 0.50, 0.85),
        (0.30, 0.72, 0.45),
        (0.88, 0.62, 0.22),
        (0.55, 0.30, 0.80),
        (0.20, 0.70, 0.75),
    ];
    let (a, b) = (hues[seed % hues.len()], hues[(seed + 2) % hues.len()]);
    let mut surface = skia_safe::surfaces::raster_n32_premul((300, 450)).unwrap();
    let canvas = surface.canvas();
    let mut p = crate::theme::shaded();
    p.set_shader(skia_safe::gradient::shaders::linear_gradient(
        (Point::new(0.0, 0.0), Point::new(300.0, 450.0)),
        &skia_safe::gradient::Gradient::new(
            skia_safe::gradient::Colors::new_evenly_spaced(
                &[
                    Color4f::new(a.0, a.1, a.2, 1.0),
                    Color4f::new(b.0 * 0.4, b.1 * 0.4, b.2 * 0.4, 1.0),
                ],
                skia_safe::TileMode::Clamp,
                None,
            ),
            skia_safe::gradient::Interpolation::default(),
        ),
        None,
    ));
    canvas.draw_rect(Rect::from_wh(300.0, 450.0), &p);
    let disc = Color4f::new(1.0, 1.0, 1.0, 0.35);
    canvas.draw_circle((150.0, 170.0 + (seed % 3) as f32 * 30.0), 80.0, &fill(disc));
    surface
        .image_snapshot()
        .encode(None, skia_safe::EncodedImageFormat::PNG, 100)
        .unwrap()
        .as_bytes()
        .to_vec()
}

/// Ignored eyeball dump of the Games tab, `PF_CONSOLE_DUMP=<dir> cargo test -p
/// pf-console-ui --release --lib -- --ignored dump_library`: the rows, the pills, the
/// shelf, the three list states, the Collections row, and a phone. All but the phone frames
/// take `PF_DUMP_SIZE` (1280x800 when unset) and `PF_DUMP_SCALE`; the phone keeps its landscape
/// geometry, its subject.
#[test]
#[ignore]
fn dump_library() {
    use crate::shell::{ConsoleOptions, Shell};
    let d = crate::dump::Dump::from_env((1280, 800));
    crate::screens::settings::tests::fake_home();
    let fonts = crate::theme::build_fonts().unwrap();
    let hosts = || {
        let one = HostRow {
            key: "aa11".into(),
            name: "Living Room PC".into(),
            fp_hex: "aa11".into(),
            os: "windows".into(),
            ..host()
        };
        let two = HostRow {
            key: "bb22".into(),
            name: "Office Tower".into(),
            fp_hex: "bb22".into(),
            os: "fedora".into(),
            online: false,
            running: "Hades II".into(),
            ..host()
        };
        vec![one, two]
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let titles = [
        "Steam",
        "Hades II",
        "Elden Ring",
        "Hollow Knight",
        "Celeste",
        "Tunic",
        "Baldur's Gate 3",
        "Deep Rock Galactic",
        "Portal 2",
        "Outer Wilds",
        "Disco Elysium",
        "Stardew Valley",
        "Cyberpunk 2077",
        "Inside",
    ];
    let list = || -> Vec<LibraryGame> {
        let mut list: Vec<LibraryGame> = (titles.iter().enumerate())
            .map(|(i, t)| LibraryGame {
                id: format!("steam:{i}"),
                title: (*t).to_string(),
                store: if i % 5 == 3 { "epic" } else { "steam" }.into(),
                launcher: i == 0,
                icon: if i == 0 {
                    "steam".into()
                } else {
                    String::new()
                },
                platform: (i % 4 == 2).then(|| "PC".to_string()),
                running: i == 1,
                ..Default::default()
            })
            .collect();
        for (i, hours) in [(2, 2), (3, 30), (5, 80)] {
            list[i].stats = Some(pf_client_core::library::GameStats {
                last_played_unix_ms: now - hours * 3_600_000,
                play_time_ms: hours * 1_900_000,
                ..Default::default()
            });
        }
        list
    };
    let shell = |settings: pf_client_core::trust::Settings, library: &LibraryShared, stack| {
        let console = crate::model::ConsoleShared::default();
        console.set_hosts(hosts());
        let mut opts = ConsoleOptions::desktop("deck".into(), false);
        opts.store = Some(std::sync::Arc::new(crate::store::SnapshotStore::new(
            settings,
            Vec::new(),
        )));
        let bus = crate::model::ConsoleBus::default();
        let mut s = Shell::new(console, library.clone(), bus, opts, stack).unwrap();
        s.fake_clock = Some((0.0, 1.0 / 60.0));
        s
    };
    let dump = |s: &mut Shell, frames: usize, name: &str| {
        let mut surface = d.surface();
        for _ in 0..frames {
            s.render_in(
                surface.canvas(),
                &d.viewport(),
                &fonts,
                Some("Xbox Wireless Controller"),
                Some(punktfunk_core::config::GamepadPref::Xbox360),
                &[],
            );
        }
        d.save(&mut surface, name);
    };
    let tab = |view: LibraryView, sort: &str, palette: &str, library: &LibraryShared| {
        let mut settings = pf_client_core::trust::Settings {
            library_view: view.id().to_string(),
            library_sort: sort.to_string(),
            ui_palette: palette.to_string(),
            ..Default::default()
        };
        crate::library::toggle_favorite(&mut settings, "aa11", "steam:4");
        let root = Screen::Library(LibraryScreen::new(&hosts()[0]));
        shell(settings, library, vec![root])
    };
    let games_tab = |view: LibraryView, library: &LibraryShared| tab(view, "", "violet", library);
    let full = || {
        let library = LibraryShared::default();
        library.set_games(&library.req(), list());
        for i in 1..titles.len() {
            if i != 6 {
                library.push_art(format!("steam:{i}"), poster_png(i));
            }
        }
        library
    };
    let menu = |s: &mut Shell, evs: &[MenuEvent]| {
        for ev in evs {
            s.handle_menu(*ev);
        }
    };

    let library = full();
    let mut s = games_tab(LibraryView::Grid, &library);
    dump(&mut s, 90, "L1-games-arrival");
    menu(&mut s, &[go(Down), go(Down), go(Down)]);
    dump(&mut s, 50, "L2-games-favorites");
    menu(&mut s, &[go(Down), go(Down), go(Right)]);
    dump(&mut s, 50, "L3-games-grid");
    // Under the Recent sort each card captions when it was played; a pale palette.
    let mut s = tab(LibraryView::Grid, "recent", "sky", &full());
    dump(&mut s, 60, "_settle");
    menu(&mut s, &[go(Down), go(Down), go(Down), go(Down)]);
    dump(&mut s, 50, "L3b-games-recent-mint");
    let mut s = games_tab(LibraryView::Grid, &full());
    dump(&mut s, 60, "_settle");
    menu(&mut s, &[go(Up), go(Up), go(Right)]);
    dump(&mut s, 12, "L4-games-pills-travel");
    dump(&mut s, 50, "L4-games-pills");

    let mut s = games_tab(LibraryView::Shelf, &full());
    dump(&mut s, 60, "_settle");
    menu(
        &mut s,
        &[go(Down), go(Down), go(Down), go(Down), go(Right), go(Right)],
    );
    dump(&mut s, 60, "L5-games-shelf");

    for (name, phase) in [
        (
            "L6-games-error",
            Some(LibraryPhase::Error {
                title: "Couldn't load the library".into(),
                body: "The host didn't answer. Check that it is awake and on this network.".into(),
                can_retry: true,
                pair: false,
            }),
        ),
        ("L7-games-loading", None),
        ("L8-games-empty", Some(LibraryPhase::Empty)),
    ] {
        let library = LibraryShared::default();
        match phase {
            Some(LibraryPhase::Empty) => library.set_games(&library.req(), Vec::new()),
            Some(p) => library.set_phase(&library.req(), p),
            None => {}
        }
        let mut s = games_tab(LibraryView::Grid, &library);
        dump(&mut s, 60, name);
    }

    // Drilled: the pills and a coverflow of the whole library.
    let settings = pf_client_core::trust::Settings {
        library_view: LibraryView::Shelf.id().to_string(),
        ..Default::default()
    };
    let drilled = LibraryScreen::new(&hosts()[0]).plain();
    let root = Screen::Library(LibraryScreen::new(&hosts()[0]));
    let mut s = shell(settings, &full(), vec![root, Screen::Library(drilled)]);
    dump(&mut s, 60, "_settle");
    menu(&mut s, &[go(Right), go(Right), go(Right)]);
    dump(&mut s, 60, "L9-shelf-drilled");

    let mixed = LibraryShared::default();
    let mut games = list();
    for (i, g) in games.iter_mut().enumerate() {
        g.platform = Some(["PC", "PS2", "SNES"][i % 3].into());
    }
    mixed.set_games(&mixed.req(), games);
    for i in 1..titles.len() {
        mixed.push_art(format!("steam:{i}"), poster_png(i));
    }
    let mut s = games_tab(LibraryView::Grid, &mixed);
    dump(&mut s, 60, "LA-collections-row");

    // A phone in landscape, as the shell's own phone dump sizes it.
    let phone_size = crate::dump::Dump::fixed((2868, 1320));
    let viewport = crate::console::Viewport {
        width: phone_size.w as u32,
        height: phone_size.h as u32,
        insets: crate::console::Insets {
            left: 186.0,
            top: 0.0,
            right: 186.0,
            bottom: 63.0,
        },
        scale: Some(2.25),
    };
    let mut s = games_tab(LibraryView::Grid, &full());
    s.device.platform = crate::platform::Platform::Apple;
    let phone = |s: &mut Shell, frames: usize, name: &str| {
        let mut surface = phone_size.surface();
        for _ in 0..frames {
            s.render_in(surface.canvas(), &viewport, &fonts, None, None, &[]);
        }
        phone_size.save(&mut surface, name);
    };
    phone(&mut s, 90, "LP1-phone-games");
    menu(&mut s, &[go(Down), go(Down), go(Down), go(Down)]);
    phone(&mut s, 60, "LP2-phone-grid");
}

/// Twelve paired hosts still make two chips: the host pill, naming the shelf's host and
/// who plays there, then Customize. The hosts themselves wait behind the pill.
#[test]
fn many_hosts_wait_behind_one_host_pill() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
    let named = |i| HostRow::fixture(&format!("h{i}"), &format!("Living room host {i}"));
    bed.hosts = (0..12).map(named).collect();
    bed.hosts[0] = kids(host());
    let mut bed = bed.narrow().list(six());
    bed.press(go(Up));
    assert_eq!(bed.zone(), Zone::Chip(0), "Up from the Desktops band");
    let title = bed.with(|s, ctx, _| s.zone_title(&s.stack(ctx), ctx));
    assert_eq!(title.as_deref(), Some("Desk \u{b7} Kid"));
    bed.press(go(Right));
    let (pulse, _) = bed.press(go(Right));
    assert_eq!(bed.zone(), Zone::Chip(1));
    assert!(
        matches!(pulse, Some(MenuPulse::Boundary)),
        "Customize ends it"
    );
}

/// A band wider than its line follows the focus: six covers overflow a 400 px page, and the way to
/// the last one brings that into view. The plate's outset shows above the cover: a plate cut at the
/// tile's edge reads as a second tile.
#[test]
fn a_wide_band_scrolls_its_focused_item_into_view() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
    bed.rect = Rect::from_wh(400.0, 800.0);
    for i in 0..6 {
        crate::library::toggle_favorite(&mut bed.settings, &host().fp_hex, &format!("g{i}"));
    }
    let mut bed = bed.list(six());
    bed.press(go(Down));
    let last = "favorites 5";
    assert!(bed.place(last).left > 400.0, "six covers overflow the page");
    for _ in 0..5 {
        bed.press(go(Right));
        bed.frames(1);
    }
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some(last));
    let at = bed.screen.peek().drawn(last).expect("and painted");
    assert!(at.left >= -1.0 && at.right <= 401.0, "{at:?}");

    let over = |bed: &mut Bed| {
        let shot = bed.surface.image_snapshot();
        let pixels = shot.peek_pixels().expect("a raster");
        pixels.get_color((at.center_x() as i32, at.top as i32 - 4))
    };
    let on = over(&mut bed);
    bed.press(go(Up));
    bed.settle();
    assert_eq!(bed.screen.peek().drawn(last), Some(at), "the row stays");
    assert_ne!(on, over(&mut bed), "the plate's outset is clipped");
}

/// The plate lands on the band item it rests on: same rect, scroll offsets and all. A band
/// is a scroll inside the screen's scroll, and a plate in the wrong space sits a shift off.
#[test]
fn the_plate_lands_on_a_band_item() {
    let mut bed = tab(LibraryView::Grid);
    let first = Zone::Band { band: 0, item: 0 };
    assert_eq!(bed.zone(), first, "arrival on Desktops");
    bed.frames(180);
    let (plate, item) = bed.screen.plate_vs_focus().expect("the plate shows");
    let off = [
        plate.left - item.left,
        plate.top - item.top,
        plate.right - item.right,
        plate.bottom - item.bottom,
    ];
    assert!(
        off.iter().all(|by| by.abs() < 1.0),
        "plate {plate:?} vs tile {item:?}: off by {off:?}"
    );
}

/// Once a move's glide lands, the grid rests: the offset and the focused card hold still.
#[test]
fn a_landed_grid_rests() {
    let mut bed = long_grid();
    for step in 0..6 {
        bed.press(go(Down));
        bed.frames(120);
        let mut at = || {
            bed.frames(1);
            (bed.scrolled(), bed.card(bed.screen.cursor))
        };
        let first = at();
        assert!(first.1.is_some());
        let rests = (0..30).all(|_| at() == first);
        assert!(rests, "move {step} still moving after 2 s: {first:?}");
    }
}

/// The titles of a page `w` by `h` px of its own at scale `k`, and how those stand in it.
fn geom((w, h): (f64, f64), k: f64, of: Form) -> Geom {
    let edge = Frame::default().edge(k);
    let titles = Form { len: 6, ..of };
    Geom::new(((w - 2.0 * edge) / k, h / k), titles)
}

/// Under the hosts the covers keep their size where the row and its captions fit above
/// the hint bar. At 600 dp (a quarter of a 1080p TV) they shrink, never under three
/// quarters, keeping the whole cards' captions, and the captions end above the bar. At 444
/// and 500 dp the row is short by more: the covers keep their size and the captions fall past
/// the screen's foot. A phone 587 dp high keeps the grid's columns.
#[test]
fn the_hosts_row_covers_end_above_the_bar() {
    use GlyphStyle::{Letters, Remote};
    // (k, page top, bar top, screen foot, shrinks, glyphs), dp. A remote's phone shows
    // no bar.
    for (k, top, bar, foot, shrinks, glyphs) in [
        (0.9, 274.0, 358.4, 445.6, false, Letters),
        (0.9, 274.0, 414.0, 501.1, false, Letters),
        (0.9, 274.0, 514.0, 601.1, true, Letters),
        (1.0, 288.0, 714.0, 800.0, false, Letters),
        (2.25, 274.0, 472.7, 587.1, false, Letters),
        (2.25, 274.0, 518.7, 587.1, false, Remote),
    ] {
        let of = Form {
            embedded: true,
            barred: glyphs != Remote,
            ..Form::default()
        };
        let g = geom((2868.0, (bar - top) * k), k, of);
        let cover = g.cover.1;
        assert!(cover >= 0.75 * GRID_H - 0.01, "{bar}: {cover} dp covers");
        assert_eq!(cover < GRID_H - 0.01, shrinks, "{bar}: {cover} dp covers");
        let (caption, end) = (top + g.heading_h + cover, g.card_h - cover);
        let whole = caption + end <= bar + 0.01;
        assert!(
            whole || caption >= foot - 0.01 || k > 2.0,
            "{bar}: a caption in view"
        );
        let caption_w = g.caption_w.max(g.cover.0);
        assert!(
            caption_w >= GRID_W - 0.01,
            "{bar}: captions {caption_w} dp wide"
        );
        if k > 2.0 {
            assert!(
                (g.pitch - g.cover.0 - GRID_GAP).abs() < 0.01,
                "the phone's columns"
            );
        }
    }
}

/// With no room for the title band the focused row has the field to itself: its cards shrink
/// only by what the row, its heading and the plate's air still miss, and smaller cards fill the
/// width with more columns. At the Steam Deck's whole height nothing shrinks.
#[test]
fn a_short_field_shrinks_cards_only_by_what_the_row_misses() {
    let of = Form {
        sectioned: true,
        ..Form::default()
    };
    // The Deck's quartered side, 444 dp high at 0.9, and the least quartered, 500 dp.
    for (w, h, k) in [(640.0, 400.0, 0.9), (534.0, 450.0, 0.9)] {
        let high = h - (86.0 + 88.0) * k;
        let g = geom((w, high), k, of);
        assert!(g.short, "{h}: no band room");
        let want = high / k - BAND_HEAD - card::text_h() - 2.0 * space::ROW_GAP;
        let cover = g.cover.1;
        assert!(
            (cover - want.min(GRID_H)).abs() < 0.01,
            "{h}: {cover} dp, want {want}"
        );
        let cols = g.shape.cols;
        let more = (cols + 1) as f64 * g.pitch - (g.pitch - g.cover.0);
        assert!(more > g.avail, "{h}: {cols} columns leave a column's room");
    }
    let g = geom((1280.0, 626.0), 1.0, of);
    assert!(
        !g.short && (g.cover.1 - GRID_H).abs() < 0.01,
        "a whole Deck keeps its cards"
    );
    // The shelf's rows keep their cards whole in a short side: a caption cut there was whole.
    let of = Form { shelf: true, ..of };
    let g = geom((640.0, 400.0 - (86.0 + 88.0) * 0.9), 0.9, of);
    assert!(
        g.short && (g.cover.1 - GRID_H).abs() < 0.01,
        "the shelf keeps its cards"
    );
}

/// Every poster band stands as tall as a grid card, Recently played's figure included.
#[test]
fn a_poster_band_is_one_card_tall() {
    let g = geom((1280.0, 626.0), 1.0, Form::default());
    for s in [Section::Recent, Section::Favorites, Section::Launchers] {
        assert_eq!(g.item(s), (g.cover.0, GRID_H + card::text_h()), "{s:?}");
    }
}

/// SORT leads at the margin behind its mark; Search ends on the trailing edge, VIEW before it, with
/// the age filter between them; no pill overlaps another, in a page the row fits and in one it
/// scrolls in.
#[test]
fn the_bars_groups_sit_on_both_edges_without_touching() {
    let bar = |wide: f32| -> Vec<Rect> {
        let mut bed = Bed::of(LibraryScreen::new(&host()).plain(), LibraryView::Grid);
        bed.rect = Rect::from_wh(wide, 800.0);
        let mut bed = bed.list(rated());
        let order = (0..8).chain([9, 8]);
        let pills: Vec<Rect> = order.map(|i| bed.place(&format!("pill {i}"))).collect();
        assert!(pills.windows(2).all(|w| w[0].right < w[1].left));
        pills
    };
    let margin = Frame::default().edge(1.0) as f32;
    let pills = bar(1280.0);
    assert_eq!(pills[0].left, margin + 28.0, "after the mark");
    assert_eq!(pills[9].right, 1280.0 - margin);
    bar(400.0);
}

/// A row that scrolled sideways is cut a little past the margins, wherever it stands: the item that
/// passes there shows up to that line and no further.
#[test]
fn a_scrolled_row_is_cut_in_the_margin() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
    bed.rect = Rect::from_wh(588.0, 800.0);
    for i in 0..6 {
        crate::library::toggle_favorite(&mut bed.settings, &host().fp_hex, &format!("g{i}"));
    }
    let mut bed = bed.list(six());
    bed.press(go(Down));
    bed.settle();
    let y = bed.place("favorites 0").center_y() as i32;
    let at = |bed: &mut Bed, x: i32| {
        let shot = bed.surface.image_snapshot();
        shot.peek_pixels().expect("a raster").get_color((x, y))
    };
    let (past, short) = (at(&mut bed, 4), at(&mut bed, 12));
    for _ in 0..5 {
        bed.press(go(Right));
    }
    bed.settle();
    let card = bed.screen.peek().drawn("favorites 2").expect("in part");
    assert!(card.left < 0.0 && card.right > 20.0, "{card:?}");
    assert_ne!(at(&mut bed, 12), short, "it shows short of the line");
    assert_eq!(at(&mut bed, 4), past, "and past it is only the page");
}

/// What a failed list says stands in the middle of what shows of its room, also while a finger has
/// the page: where the page takes some of that room off the screen, the notice goes half as far.
#[test]
fn a_notice_stays_in_the_middle_of_what_shows() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Grid);
    bed.rect = Rect::from_wh(1280.0, 480.0);
    bed.library
        .set_phase(&bed.library.req(), failed("The host refused."));
    bed.settle();
    let at = bed.rect.center();
    bed.point(at, PointerKind::PanStart { horizontal: false });
    // The first step takes the room's air off the screen, the next one part of the room.
    let went = [0.0, 0.0].map(|_| {
        let was = (bed.place("state").top, bed.scrolled());
        bed.point(at, PointerKind::Pan { dx: 0.0, dy: 20.0 });
        bed.frames(1);
        assert_eq!(bed.scrolled(), was.1 - 20.0);
        bed.place("state").top - was.0
    });
    let by = went[1];
    assert!((by - 10.0).abs() <= 1.0, "the notice went {by} px");
}

/// A press on the shelf goes to the cover as it is drawn: one that is turned away stands taller than
/// it would if it faced the screen.
#[test]
fn a_press_hits_a_turned_cover_where_it_is_drawn() {
    let mut bed = plain_shelf();
    bed.settle();
    let [faces, turned] = [0, 1].map(|i| bed.card(i).expect("on screen"));
    let unturned = faces.height() * (1.0 - RECEDE_SCALE as f32);
    assert!(turned.height() > 1.1 * unturned, "{turned:?}");
    for (y, on) in [(turned.top - 4.0, 0), (turned.top + 4.0, 1)] {
        bed.point(Point::new(turned.center_x(), y), PointerKind::Press);
        assert_eq!(bed.screen.cursor, on, "a press at {y}");
    }
}

/// Under Reduce Motion the shelf still goes from cover to cover on its way: a jump would not say
/// which way it went.
#[test]
fn a_shelf_glides_under_reduce_motion() {
    let mut bed = plain_shelf();
    bed.ui = Frame {
        reduce_motion: true,
        ..Default::default()
    };
    bed.settle();
    let at = |bed: &Bed| bed.card(1).expect("on screen").center_x();
    let from = at(&bed);
    bed.press(go(Right));
    bed.frames(2);
    let way = at(&bed);
    bed.settle();
    let to = at(&bed);
    assert!(to < way && way < from, "{from} {way} {to}");
}

/// Draws `bed` on a clear surface and answers with the pixels.
fn pixels<S: Drawn>(bed: &mut Testbed<Hosted<S>>) -> Vec<u8> {
    bed.surface.canvas().clear(Color4f::new(0.0, 0.0, 0.0, 1.0));
    bed.frames(1);
    let shot = bed.surface.image_snapshot();
    let shot = shot.peek_pixels().expect("a raster");
    shot.bytes().expect("its pixels").to_vec()
}

/// Down on the last row is refused. In the tab and in a drilled shelf the grid holds still, and a page
/// that a finger had scrolled shows focus again.
#[test]
fn the_last_row_refuses_down() {
    let mut bed = Bed::of(LibraryScreen::new(&host()).plain(), LibraryView::Grid).list(many(60));
    let last = bed.list_now().view.len() - 1;
    bed.go_to(last);
    bed.settle();
    let (rests, drew) = (bed.card(last), pixels(&mut bed));
    let (pulse, _) = bed.press(go(Down));
    assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    bed.frames(2);
    assert!(pixels(&mut bed) == drew, "it holds still");
    bed.settle();

    let at = bed.rect.center();
    bed.point(at, PointerKind::PanStart { horizontal: false });
    bed.point(at, PointerKind::Pan { dx: 0.0, dy: 900.0 });
    bed.point(at, PointerKind::Fling { vx: 0.0, vy: 0.0 });
    bed.settle();
    assert_eq!(bed.card(last), None, "out of view");
    bed.press(go(Down));
    bed.settle();
    assert_eq!(bed.card(last), rests, "and back");
}

/// Under the hosts the grid recoils from it, and focus goes along with a finger instead.
#[test]
fn the_last_row_under_the_hosts_recoils() {
    let mut bed = under_hosts();
    while !matches!(bed.pad(go(Down)), Some(MenuPulse::Boundary)) {}
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("title 22"));
    let drew = pixels(&mut bed);
    bed.pad(go(Down));
    bed.frames(2);
    assert!(pixels(&mut bed) != drew, "it recoils");
    bed.settle();
    assert!(pixels(&mut bed) == drew, "and comes back");
    pull(&mut bed, 900.0);
    bed.settle();
    let (on, at) = bed.screen.tree().focused().unwrap();
    assert!(on != "title 22" && at.top >= bed.rect.top, "{on} at {at:?}");
}

/// Up from the shelf to a row that a finger scrolled out of view goes to the row's first item: none
/// of them was drawn, so none is nearest across, and the shelf's own place says nothing there.
#[test]
fn up_from_the_shelf_to_a_row_out_of_view_goes_to_its_start() {
    let mut bed = Bed::of(LibraryScreen::new(&host()), LibraryView::Shelf);
    bed.rect = Rect::from_wh(1280.0, 540.0);
    for i in 0..4 {
        crate::library::toggle_favorite(&mut bed.settings, &host().fp_hex, &format!("g{i}"));
    }
    let mut bed = bed.list(many(12));
    bed.go_to(5);
    bed.settle();
    let at = bed.rect.center();
    bed.point(at, PointerKind::PanStart { horizontal: false });
    let dy = -400.0;
    bed.point(at, PointerKind::Pan { dx: 0.0, dy });
    bed.point(at, PointerKind::Fling { vx: 0.0, vy: 0.0 });
    bed.settle();
    assert_eq!(bed.screen.peek().drawn("favorites 0"), None);
    bed.press(go(Up));
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("favorites 0"));
}
