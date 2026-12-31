//! The Games page's own tests: what it shows of a library and of a host, how each part is reached and
//! left, and the search, the filters, the sheets and the jump. [`rules`] walks every stop of it, and
//! [`covers`] has the art that a page holds.

use super::*;
use crate::pointer::PointerKind;
use crate::screens::{Nav, ScreenView as _};
use crate::testbed::Testbed;
use crate::view::Drawn as _;
use pf_client_core::library::RunningGame;
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use pf_client_core::profiles::ProfilePick;
use skia_safe::{Point, Rect};
use MenuDir::{Down, Left, Right, Up};
use MenuEvent::{Back, Confirm, PageBack, PageForward, Secondary, Tertiary};

mod covers;
mod rules;

type Bed = Testbed<LibraryScreen>;

const ALL: &str = "\0all";
const COLLECTIONS: &str = "\0collections";
const AGE: &str = "\0age";

impl Bed {
    /// `screen` of [`host`] in a window of 1280 by 800, once `list` stands in it.
    fn of(screen: LibraryScreen, view: LibraryView, list: Vec<LibraryGame>) -> Bed {
        let mut bed = Bed::unseen(screen, view, list);
        bed.settle();
        bed
    }

    /// The same before its first frame.
    fn unseen(screen: LibraryScreen, view: LibraryView, list: Vec<LibraryGame>) -> Bed {
        crate::screens::settings::tests::fake_home();
        let mut bed = Testbed::new(screen, &[host()]);
        bed.settings.library_view = view.id().to_string();
        bed.settings.library_sort = SortKey::Title.id().to_string();
        bed.list(list);
        bed
    }

    fn list(&mut self, list: Vec<LibraryGame>) {
        self.library.set_games(&self.library.req(), list);
    }

    /// An input and a frame after it, and what the page asked the shell for.
    fn press(&mut self, ev: MenuEvent) -> Outbox {
        self.fx = Outbox::default();
        self.pad(ev);
        self.frames(2);
        std::mem::take(&mut self.fx)
    }

    /// Presses `ev` until focus is on what is called `name`.
    fn until(&mut self, dir: MenuDir, name: &str) {
        for _ in 0..40 {
            if self.focus().as_deref() == Some(name) {
                return;
            }
            self.press(MenuEvent::Move(dir));
        }
        panic!("{name} is not that way of {:?}", self.focus());
    }

    /// The pill `name` has focus.
    fn pill(&mut self, name: &str) {
        let over = |on: String| on == SEARCH || on.starts_with('\0') && !on.starts_with("\0deck");
        while !self.focus().is_some_and(over) {
            self.press(MenuEvent::Move(Up));
        }
        self.until(Left, SEARCH);
        self.until(Right, name);
    }

    fn tell(&mut self, msg: Msg) {
        self.with(|s, ctx, fx| s.tell(msg, ctx, fx));
        self.frames(2);
    }

    fn labels(&mut self) -> Vec<(HintKey, String)> {
        let hints = self.with(|s, ctx, _| s.hints(ctx));
        hints.into_iter().map(|h| (h.key, h.label)).collect()
    }

    fn cut(&mut self) -> Rc<Cut> {
        self.with(|s, ctx, _| s.titles(ctx))
    }

    /// Focus goes to what is called `name`, wherever it is.
    fn stand(&mut self, name: &str) {
        self.with(|s, ctx, _| {
            let mut fx = Outbox::default();
            s.state_mut().go_to(name.into(), &mut fx);
            s.follow(ctx, &mut fx);
        });
        self.frames(2);
        assert_eq!(self.focus().as_deref(), Some(name));
    }

    /// The names that the page shows as titles.
    fn names(&mut self) -> Vec<String> {
        let cut = self.cut();
        cut.titles.iter().map(|t| t.name.clone()).collect()
    }

    /// The words of a frame.
    fn words(&mut self) -> Vec<String> {
        crate::textprobe::begin();
        self.frames(1);
        let runs = crate::textprobe::end();
        runs.into_iter().map(|r| r.text).collect()
    }

    /// The middle of what is called `name`.
    fn middle(&mut self, name: &str) -> Point {
        self.place(name).center()
    }
}

fn host() -> HostRow {
    HostRow {
        addr: "10.0.0.5".into(),
        mgmt_port: 9778,
        profile: Some(ProfilePick {
            id: "kid".into(),
            display_name: "Kid".into(),
            remember: true,
            ..Default::default()
        }),
        ..HostRow::fixture("aa", "Desk")
    }
}

fn title(id: &str, name: &str, store: &str) -> LibraryGame {
    LibraryGame {
        id: id.into(),
        title: name.into(),
        store: store.into(),
        ..Default::default()
    }
}

/// Six titles that are not A–Z, so a sort changes the order they show in.
fn six() -> Vec<LibraryGame> {
    let names = ["Zeta", "Alpha", "Nimbus", "Bravo", "Kilo", "Delta"];
    let title = |(i, n): (usize, &&str)| title(&format!("g{i}"), n, "steam");
    names.iter().enumerate().map(title).collect()
}

fn tab(view: LibraryView) -> Bed {
    Bed::of(LibraryScreen::new(&host()), view, six())
}

fn grid(list: Vec<LibraryGame>) -> Bed {
    Bed::of(LibraryScreen::new(&host()), LibraryView::Grid, list)
}

/// `n` titles of three stores that begin with every letter, each as often as the next one.
fn many(n: usize) -> Vec<LibraryGame> {
    const LATER: [&str; 6] = [
        "Harbour", "Orchard", "Meridian", "Parade", "Engine", "Ferry",
    ];
    let name = |i: usize| {
        let first = char::from(b'A' + (i % 26) as u8);
        format!("{first}mber {} {}", LATER[i / 26 % LATER.len()], i / 26 + 1)
    };
    let store =
        |i: usize| ["steam", "gog", "epic"][usize::from(i % 7 == 0) + usize::from(i % 11 == 0)];
    (0..n)
        .map(|i| title(&format!("steam:{i}"), &name(i), store(i)))
        .collect()
}

fn rating(name: &str) -> AgeRating {
    AgeRating::parse(name).expect("a rating")
}

/// Titles of two platforms with their ratings: a launcher and one without a rating too.
fn rated() -> Vec<LibraryGame> {
    let mut list = six();
    for (g, name) in list
        .iter_mut()
        .zip(["PEGI 3", "PEGI 12", "PEGI 18", "PEGI 12"])
    {
        g.age_ratings = vec![rating(name)];
        g.platform = Some("SNES".into());
    }
    list.push(LibraryGame {
        launcher: true,
        icon: "steam".into(),
        ..title("launcher:steam", "Steam", "steam")
    });
    list
}

fn running(id: &str, own: bool) -> RunningGame {
    RunningGame {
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

fn failed(pair: bool) -> LibraryPhase {
    LibraryPhase::Error {
        title: "Couldn't load the library".into(),
        body: "No answer from Desk.".into(),
        can_retry: true,
        pair,
    }
}

/// Focus arrives on the first title. The pills say how many each has, the stores with the most first.
#[test]
fn a_library_opens_on_its_first_title_under_the_filters() {
    let mut list = many(60);
    list[3].platform = Some("SNES".into());
    let mut bed = grid(list);
    assert_eq!(bed.names()[0], "Amber Harbour 1");
    assert_eq!(bed.focus().as_deref(), Some("steam:0"));
    let cut = bed.cut();
    let pills: Vec<_> = cut
        .pills
        .iter()
        .map(|p| (p.label.as_str(), p.count))
        .collect();
    let of = |store: usize| {
        let odd = |i: &usize| usize::from(i % 7 == 0) + usize::from(i % 11 == 0) == store;
        (0..60).filter(odd).count()
    };
    let (steam, gog, epic) = (of(0), of(1), of(2));
    let want = [
        ("All", 60),
        ("Collections", 4),
        ("Steam", steam),
        ("GOG", gog),
        ("Epic", epic),
    ];
    assert_eq!(pills, want);
    let words = bed.words();
    for word in ["Search games", "Sort", "A–Z", "View", "Grid"] {
        assert!(words.contains(&word.to_owned()), "{word}: {words:?}");
    }
    assert!(!words.iter().any(|w| w == "Age rating"), "none is rated");
}

/// A store's pill leaves its titles, and focus stays on it. Down goes to the titles, and All has every
/// one again.
#[test]
fn a_pill_narrows_the_page_and_all_brings_it_back() {
    let mut list = six();
    list[1].store = "gog".into();
    list[2].store = "gog".into();
    let mut bed = grid(list);
    bed.pill("\0store GOG");
    bed.press(Confirm);
    assert_eq!(bed.names(), ["Alpha", "Nimbus"]);
    assert_eq!(bed.focus().as_deref(), Some("\0store GOG"), "focus stays");
    bed.press(MenuEvent::Move(Down));
    let on = bed.focus().unwrap();
    assert!(bed.cut().place(&on).is_some(), "{on}");
    bed.pill(ALL);
    bed.press(Confirm);
    assert_eq!(bed.names().len(), 6);
}

/// Favorites come and go with what is marked, and the page with them: with none left it shows all.
#[test]
fn favorites_show_while_there_are_some() {
    let mut bed = grid(six());
    assert!(!bed
        .cut()
        .pills
        .iter()
        .any(|p| p.filter == Filter::Favorites));
    crate::library::toggle_favorite(&mut bed.settings, "aa", "g3");
    bed.frames(2);
    bed.pill("\0favorites");
    bed.press(Confirm);
    assert_eq!(bed.names(), ["Bravo"]);
    crate::library::toggle_favorite(&mut bed.settings, "aa", "g3");
    bed.frames(2);
    assert_eq!(bed.names().len(), 6);
    assert_eq!(
        bed.focus().as_deref(),
        Some("g1"),
        "not on a pill that went"
    );
}

/// Typing filters the grid in place, any case and width of letter. B closes the field and leaves what was
/// found. Once more it brings all back, and then it leaves the page.
#[test]
fn the_search_filters_in_place() {
    let mut bed = grid(six());
    bed.pill(SEARCH);
    bed.press(Confirm);
    assert!(bed.screen.editing());
    bed.text("A");
    bed.frames(2);
    assert_eq!(bed.names(), ["Alpha", "Bravo", "Delta", "Zeta"]);
    assert!(bed.words().contains(&"4 of 6".to_owned()));
    bed.text("ｌ");
    bed.frames(2);
    assert_eq!(
        bed.names(),
        ["Alpha"],
        "a full-width letter finds what its twin finds"
    );
    bed.press(Back);
    assert!(!bed.screen.editing());
    assert_eq!(bed.focus().as_deref(), Some(SEARCH));
    bed.press(MenuEvent::Move(Down));
    assert_eq!(bed.focus().as_deref(), Some("g1"));
    assert_eq!(
        bed.labels().last(),
        Some(&(HintKey::Back, "Clear search".to_owned()))
    );
    let fx = bed.press(Back);
    assert!(fx.nav.is_none(), "it leaves nothing yet");
    assert_eq!(bed.names().len(), 6);
    assert_eq!(bed.focus().as_deref(), Some(SEARCH));
    let fx = bed.press(Back);
    assert!(matches!(fx.nav, Some(Nav::Pop)));
}

/// A search that finds nothing says so with what was typed, and every pill and the field are there still.
#[test]
fn a_search_that_finds_nothing_says_so() {
    let mut bed = grid(six());
    bed.tell(Msg::Search);
    bed.text("xyz");
    bed.frames(2);
    bed.press(Back);
    let words = bed.words().join(" ");
    assert!(words.contains("No matches"), "{words}");
    assert!(
        words.contains("No game on this host matches “xyz”."),
        "{words}"
    );
    assert_eq!(bed.focus().as_deref(), Some(SEARCH));
    bed.press(Back);
    assert_eq!(bed.names().len(), 6);
}

/// The field opens over all titles, whatever filter applied, with what stood in it.
#[test]
fn the_field_opens_over_all_titles_with_its_words() {
    let mut list = six();
    list[1].store = "gog".into();
    let mut bed = grid(list);
    bed.tell(Msg::Search);
    bed.text("a");
    bed.press(Back);
    bed.tell(Msg::Narrow(Filter::Store("GOG".into())));
    assert_eq!(bed.names(), ["Alpha"], "a store narrows what was found");
    bed.tell(Msg::Search);
    assert_eq!(bed.screen.edit_field().unwrap().text, "a");
    assert_eq!(bed.names().len(), 4);
}

/// Where the device has a keyboard of its own the field alone is open. Return and OK go on to the titles,
/// and a press on one closes it.
#[test]
fn a_keyboard_of_the_device_types_into_the_field() {
    let open = || {
        let mut bed = grid(six());
        bed.device.system_keyboard = true;
        bed.tell(Msg::Search);
        assert_eq!(bed.focus().as_deref(), Some(SEARCH));
        bed.text("a");
        bed.frames(2);
        bed
    };
    let mut bed = open();
    bed.key(crate::input::Key::Return);
    bed.frames(2);
    assert!(!bed.screen.editing());
    assert_eq!(bed.focus().as_deref(), Some("g1"));
    let mut bed = open();
    bed.press(Confirm);
    assert!(!bed.screen.editing());
    assert_eq!(bed.focus().as_deref(), Some("g1"));
    let mut bed = open();
    let at = bed.middle("g3");
    bed.point(at, PointerKind::Move);
    bed.frames(2);
    assert!(!bed.screen.editing());
    assert_eq!(bed.names().len(), 4, "what it found stays");
}

/// Collections are tiles, each of which opens its titles as a page of its own: a name, how many, and B
/// back to the tile.
#[test]
fn a_collection_opens_its_titles() {
    let mut bed = grid(rated());
    bed.pill(COLLECTIONS);
    bed.press(Confirm);
    assert!(bed.names().is_empty());
    let decks: Vec<String> = bed.cut().decks.iter().map(|d| d.of.label.clone()).collect();
    assert_eq!(decks, ["SNES", "Steam"]);
    let words = bed.words();
    for word in ["SNES", "4 games", "2 games"] {
        assert!(words.contains(&word.to_owned()), "{word}: {words:?}");
    }
    for deck in &bed.cut().decks {
        let (key, label) = (deck.of.key.clone(), deck.of.label.clone());
        let mut page = LibraryScreen::new(&host());
        page.set_filter(key, label);
        let has = Bed::of(page, LibraryView::Grid, rated()).names().len();
        assert_eq!(has, deck.of.count, "{} has what its tile counts", deck.name);
    }
    bed.press(MenuEvent::Move(Down));
    bed.until(Left, "\0deck SNES");
    assert_eq!(bed.labels()[0], (HintKey::Confirm, "Open".to_owned()));
    let Some(Nav::Push(page)) = bed.press(Confirm).nav else {
        panic!("a tile opens its titles");
    };
    let Screen::Library(page) = *page else {
        panic!("they are titles");
    };
    let mut open = Bed::of(page, LibraryView::Grid, rated());
    assert_eq!(open.names(), ["Alpha", "Bravo", "Nimbus", "Zeta"]);
    assert_eq!(open.screen.title(), "SNES");
    let line = open.with(|s, ctx, _| s.title_line(ctx));
    assert_eq!(line.as_deref(), Some("4 games"));
    assert_eq!(open.focus().as_deref(), Some("g1"));
    assert!(
        open.screen.tree().stands(SEARCH).is_none(),
        "it finds nothing"
    );
    assert_eq!(
        open.labels().last(),
        Some(&(HintKey::Back, "Back".to_owned()))
    );
    assert!(matches!(open.press(Back).nav, Some(Nav::Pop)));
}

/// Each of the three pills opens the sheet of its choices, on the one that applies. A pick applies it and
/// closes, B only closes, and focus is on the pill again.
#[test]
fn the_pills_at_the_right_open_a_sheet_of_their_choices() {
    let mut bed = grid(rated());
    bed.pill("\0sort");
    bed.press(Confirm);
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("\0sort 1"));
    let keys = [
        (HintKey::Confirm, "Select".to_owned()),
        (HintKey::Back, "Close".to_owned()),
    ];
    assert_eq!(bed.labels(), keys);
    assert!(bed.press(Back).nav.is_none());
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("\0sort"));

    bed.pill("\0view");
    bed.press(Confirm);
    bed.settle();
    bed.until(Down, "\0view 1");
    bed.press(Confirm);
    bed.settle();
    assert_eq!(bed.settings.library_view, LibraryView::Shelf.id());
    assert_eq!(bed.focus().as_deref(), Some("\0view"));

    bed.pill(AGE);
    bed.press(Confirm);
    bed.settle();
    let words = bed.words();
    for word in ["Any rating", "Up to PEGI 3", "Up to PEGI 12"] {
        assert!(words.contains(&word.to_owned()), "{word}: {words:?}");
    }
    bed.until(Down, "\0age 1");
    bed.press(Confirm);
    bed.settle();
    assert_eq!(bed.names(), ["Zeta"]);
    assert_eq!(bed.spoken().as_deref(), Some("Age rating, Up to PEGI 3"));
}

/// The pill of the order says a word that stands before a value. The sheet that it opens, and the sheet of
/// all choices, have the title of a list of orders. French has two words for these.
#[test]
fn the_pill_of_the_order_has_a_word_of_its_own() {
    pf_l10n::with_language("fr", || {
        let (pill, title) = (c::lib_sort_chip().to_owned(), c::lib_sort().to_owned());
        let mut bed = tab(LibraryView::Grid);
        let words = bed.words();
        assert!(
            words.contains(&pill) && !words.contains(&title),
            "{words:?}"
        );
        bed.pill("\0sort");
        let spoken = bed.spoken().expect("it has focus");
        assert!(spoken.starts_with(&format!("{pill}, ")), "{spoken}");
        for choice in [Choice::Sort, Choice::All] {
            bed.tell(Msg::Sheet(choice));
            bed.settle();
            assert!(
                bed.words().contains(&title),
                "{choice:?}: {:?}",
                bed.words()
            );
            bed.tell(Msg::Shut);
            bed.settle();
        }
    });
}

/// The age limit goes along into a collection, and over all filters. One that leaves nothing says which,
/// and can be lifted from its pill. Without a rated title there is no pill, and no limit applies.
#[test]
fn the_age_limit_holds_for_every_filter_and_can_be_lifted() {
    let mut list = rated();
    list[0].age_ratings.clear();
    list[4].age_ratings = vec![rating("PEGI 12")];
    let mut bed = grid(list);
    bed.tell(Msg::Pick(Pick::Age(Some(rating("PEGI 12")))));
    assert_eq!(bed.names(), ["Alpha", "Bravo", "Kilo"]);
    bed.tell(Msg::Narrow(Filter::Collections));
    assert_eq!(bed.cut().decks[0].of.count, 2);
    bed.stand("\0deck SNES");
    let Some(Nav::Push(page)) = bed.press(Confirm).nav else {
        panic!("a tile opens its titles");
    };
    let Screen::Library(page) = *page else {
        panic!("they are titles");
    };
    assert_eq!(page.age, Some(rating("PEGI 12")));

    bed.tell(Msg::Narrow(Filter::All));
    bed.tell(Msg::Search);
    bed.text("Nimbus");
    bed.press(Back);
    assert!(bed.names().is_empty());
    bed.press(Back);
    bed.tell(Msg::Pick(Pick::Age(None)));
    assert_eq!(bed.names().len(), 7);

    bed.tell(Msg::Pick(Pick::Age(Some(rating("PEGI 12")))));
    bed.list(six());
    bed.frames(2);
    assert_eq!(bed.names().len(), 6);
    assert!(bed.screen.tree().stands(AGE).is_none());
}

/// Under a sort by name L2 and R2 go to the last letter and the next, first to the start of its own, and
/// the letter shows large until focus moves on. Launchers have no letter. A tap on a letter goes to it.
#[test]
fn a_jump_goes_by_letters() {
    let mut bed = grid(many(104));
    let large = |bed: &mut Bed| bed.with(|s, ctx, _| s.props(ctx).index.unwrap().jumps);
    assert!(!large(&mut bed));
    let at = |bed: &mut Bed| {
        bed.cut().titles[bed.screen.stands(&bed.screen.last().unwrap())]
            .name
            .clone()
    };
    bed.tell(Msg::Jump(1));
    assert_eq!(at(&mut bed), "Bmber Harbour 1");
    assert!(large(&mut bed));
    bed.press(MenuEvent::Move(Right));
    assert!(!large(&mut bed), "focus moved on");
    bed.tell(Msg::Jump(-1));
    assert_eq!(
        at(&mut bed),
        "Bmber Harbour 1",
        "the start of its own letter"
    );
    bed.tell(Msg::Jump(-1));
    assert_eq!(at(&mut bed), "Amber Harbour 1");
    bed.tell(Msg::Jump(-1));
    assert_eq!(at(&mut bed), "Amber Harbour 1", "none before it");
    bed.tell(Msg::Letter(25));
    assert_eq!(at(&mut bed), "Zmber Harbour 1");
    bed.settle();
    let on = bed.focus().unwrap();
    assert!(bed.screen.tree().drawn(&on).is_some(), "it scrolled there");
}

/// Where no letters lead the titles L2 and R2 go by screenfuls: over whole rows of the grid, or along the
/// line of covers. They pass over no title that has not shown, and stop at both ends.
#[test]
fn without_letters_a_jump_goes_by_screenfuls() {
    for view in [LibraryView::Grid, LibraryView::Shelf] {
        let make = || {
            let mut bed = Bed::unseen(LibraryScreen::new(&host()), view, many(200));
            bed.settings.library_sort = SortKey::Platform.id().to_string();
            // Under Reduce Motion a scroll is at once where it goes.
            bed.jumps = true;
            bed
        };
        let mut bed = make();
        bed.press(MenuEvent::Move(Right));
        bed.settle();
        let shown = |bed: &mut Bed| -> Vec<usize> {
            let (cut, tree) = (bed.cut(), bed.screen.peek());
            tree.shows().filter_map(|name| cut.place(name)).collect()
        };
        let stands = |bed: &mut Bed| {
            let on = bed.focus().unwrap();
            (bed.cut().place(&on).unwrap(), bed.place(&on).left)
        };
        let ((from, left), before) = (stands(&mut bed), shown(&mut bed));
        bed.press(PageForward);
        bed.settle();
        let ((to, now), after) = (stands(&mut bed), shown(&mut bed));
        assert!(to > from + 2, "{view:?}: {from} to {to}");
        assert!(after.iter().min() <= before.iter().max().map(|i| i + 1).as_ref());
        assert!((now - left).abs() < 1.0, "{view:?}: the same column");
        for _ in 0..2 {
            bed.press(PageBack);
            bed.settle();
        }
        assert_eq!(stands(&mut bed).0, 0);
        assert_eq!(bed.pad(PageBack), Some(MenuPulse::Boundary));
        let last = bed.cut().titles.last().unwrap().id.clone();
        bed.stand(&last);
        assert_eq!(bed.pad(PageForward), Some(MenuPulse::Boundary));
        let acts: [fn(&mut Bed); 3] = [
            |b| _ = b.pad(PageForward),
            |b| _ = b.pad(PageBack),
            |b| _ = b.pad(PageForward),
        ];
        // Along the line of covers a second pull on the way goes further than the rules of motion judge
        // a plate.
        let ms = if view == LibraryView::Shelf { 700 } else { 250 };
        Testbed::walk(make, ms, &acts);
    }
}

/// ⧉ opens the search over all titles from wherever focus is. While the field is open ⧉ and the triggers do
/// nothing, whichever keyboard types.
#[test]
fn view_opens_the_search_from_anywhere() {
    for system in [false, true] {
        for from in ["steam:40", "\0sort", COLLECTIONS] {
            let mut bed = grid(many(104));
            bed.device.system_keyboard = system;
            bed.stand(from);
            if from == COLLECTIONS {
                bed.press(Confirm);
                bed.press(MenuEvent::Move(Down));
                assert!(bed.names().is_empty(), "the tiles");
            }
            bed.press(MenuEvent::View);
            assert!(bed.screen.editing(), "{from:?}");
            assert_eq!(bed.names().len(), 104);
            bed.text("b");
            bed.frames(2);
            let was = (bed.focus(), bed.names());
            for ev in [MenuEvent::View, PageBack, PageForward] {
                bed.press(ev);
                assert!(bed.screen.editing(), "{ev:?}");
                assert_eq!((bed.focus(), bed.names()), was, "{ev:?}");
            }
            bed.press(Back);
            assert!(!bed.screen.editing());
            assert_eq!(bed.focus().as_deref(), Some(SEARCH));
        }
    }
}

/// A collection has no search, and its titles have the jump. What stands over the page has neither.
#[test]
fn view_and_the_triggers_do_nothing_where_the_legend_has_none() {
    let mut page = LibraryScreen::new(&host());
    page.set_filter(GroupKey::Platform("SNES".into()), "SNES".into());
    let mut list = many(104);
    for g in &mut list {
        g.platform = Some("SNES".into());
    }
    let mut bed = Bed::of(page, LibraryView::Grid, list);
    let keys = bed.hints();
    assert!(!keys.contains(&HintKey::View) && keys.contains(&HintKey::Triggers));
    assert_eq!(bed.pad(MenuEvent::View), Some(MenuPulse::Boundary));
    let first = bed.focus();
    bed.press(PageForward);
    assert_ne!(bed.focus(), first);
    for over in [Msg::Options, Msg::Sheet(Choice::Sort)] {
        let mut bed = tab(LibraryView::Grid);
        bed.tell(over);
        bed.settle();
        assert_eq!(bed.hints(), [HintKey::Confirm, HintKey::Back]);
        let on = bed.focus();
        for ev in [MenuEvent::View, PageBack, PageForward] {
            assert!(bed.press(ev).nav.is_none());
            assert!(!bed.screen.editing());
        }
        assert_eq!(bed.focus(), on);
    }
}

/// A key that the device does not hand on is named neither in the legend nor in the search.
#[test]
fn a_key_the_device_keeps_is_not_named() {
    use crate::platform::{Platform, PlatformFacts};
    static NEITHER: PlatformFacts = PlatformFacts {
        pad_view: false,
        pad_triggers: false,
        ..*Platform::Desktop.facts()
    };
    for (platform, facts, view, triggers) in [
        (Platform::Desktop, None, true, true),
        (Platform::Ps5, None, false, true),
        (Platform::WebOS, None, true, true),
        (Platform::Web, None, true, true),
        (Platform::Tizen, None, true, true),
        (Platform::Desktop, Some(&NEITHER), false, false),
    ] {
        let mut bed = tab(LibraryView::Grid);
        bed.device.platform = platform;
        bed.device.facts = facts;
        let keys = bed.hints();
        let named = [HintKey::View, HintKey::Triggers].map(|key| keys.contains(&key));
        assert_eq!(named, [view, triggers], "{platform:?}");
        let field = bed.with(|s, ctx, _| s.props(ctx).find.unwrap().key);
        assert_eq!(field, view.then_some(HintKey::View), "{platform:?}");
    }
}

/// `#` stands before A for what begins with a digit or a sign, one mark after Z for all other writing,
/// and a launcher counts for no letter.
#[test]
fn titles_of_any_writing_have_a_letter() {
    let mut list = vec![
        title("a", "The Amber", "steam"),
        title("n", "7 Bridges", "steam"),
        title("k", "ホシ", "steam"),
        title("z", "Zeta", "steam"),
    ];
    list.push(LibraryGame {
        launcher: true,
        ..title("l", "Launcher", "steam")
    });
    let mut bed = grid(list);
    let cut = bed.cut();
    assert_eq!(cut.letters[..], ["#", "A", "Z", "…"].map(String::from));
    assert_eq!(cut.starts, [1, 2, 3, 4]);
}

/// Up and Down leave the line of covers, and Down comes back to the cover it left.
#[test]
fn the_shelf_is_one_line_under_the_filters() {
    let mut bed = tab(LibraryView::Shelf);
    bed.until(Right, "g4");
    bed.press(MenuEvent::Move(Up));
    let over = bed.focus().unwrap();
    assert!(over == SEARCH || over.starts_with('\0'), "{over}");
    bed.press(MenuEvent::Move(Down));
    assert_eq!(bed.focus().as_deref(), Some("g4"));
    bed.pill("\0view");
    bed.press(MenuEvent::Move(Down));
    assert_eq!(bed.focus().as_deref(), Some("g4"), "from the far end too");
}

/// A narrow page has the filters in a row of their own, under the search field. Up and Down stop at both,
/// also where no filter stands over the cover in focus.
#[test]
fn a_narrow_page_stops_at_each_row() {
    for view in [LibraryView::Shelf, LibraryView::Grid] {
        let list = vec![title("g1", "Amber Harbour", "steam")];
        let mut bed = Bed::unseen(LibraryScreen::new(&host()), view, list);
        bed.rect = Rect::from_xywh(0.0, 60.0, 590.0, 640.0);
        bed.settle();
        assert_eq!(bed.focus().as_deref(), Some("g1"));
        for (way, name) in [(Up, ALL), (Up, SEARCH), (Down, ALL), (Down, "g1")] {
            bed.press(MenuEvent::Move(way));
            assert_eq!(bed.focus().as_deref(), Some(name), "{way:?} in {view:?}");
        }
    }
}

/// The wheel goes cover by cover in the shelf, and stops at either end.
#[test]
fn the_wheel_walks_the_shelfs_covers() {
    let mut bed = tab(LibraryView::Shelf);
    let at = bed.rect.center();
    let mut order = Vec::new();
    for _ in 0..7 {
        order.push(bed.focus().unwrap());
        bed.point(at, PointerKind::Scroll { up: false });
        bed.frames(2);
    }
    assert_eq!(order, ["g1", "g3", "g5", "g4", "g2", "g0", "g0"]);
}

/// OK on a title this device left running launches it by id, which the host answers with the running
/// copy. Another device's title would start a second copy, so OK streams the desktop. This device's own
/// host streams nothing, so OK starts the title there either way.
#[test]
fn ok_on_a_title_that_is_up_resumes_only_this_devices_own() {
    for (local, own) in [(false, true), (false, false), (true, false)] {
        let page = LibraryScreen::new(&HostRow { local, ..host() });
        let mut bed = Bed::of(page, LibraryView::Shelf, six());
        bed.library.set_running(&[running("g2", own)]);
        bed.frames(2);
        let mut ok_on = |id: &str| {
            bed.stand(id);
            let ok = bed.labels().remove(0);
            let go = bed.press(Confirm).connect.expect("a connect");
            assert_eq!(ok.0, HintKey::Confirm);
            (ok.1, go.launch, go.title)
        };
        let want = match local || own {
            true => ("Resume".into(), Some("g2".into()), "Nimbus".into()),
            false => ("Stream".into(), None, "Desk".into()),
        };
        assert_eq!(ok_on("g2"), want, "local {local}, own {own}");
        let play = ("Play".into(), Some("g1".into()), "Alpha".into());
        assert_eq!(ok_on("g1"), play, "local {local}");
    }
}

/// X opens a title's page and Y its options over this one, whose keys then go to them. On a pill neither
/// does anything.
#[test]
fn x_and_y_open_what_the_legend_says() {
    let mut bed = tab(LibraryView::Grid);
    let every = [HintKey::View, HintKey::Triggers];
    let title = [HintKey::Confirm, HintKey::Tertiary, HintKey::Secondary];
    let keys = [&title[..], &every].concat();
    assert_eq!(bed.hints(), keys);
    let title = bed.focus();
    let page = bed.press(Tertiary).nav;
    assert!(matches!(page, Some(Nav::Push(p)) if matches!(*p, Screen::Title(_))));
    assert!(bed.press(Secondary).nav.is_none());
    assert!(bed.screen.menu.is_up());
    assert_eq!(bed.hints(), [HintKey::Confirm, HintKey::Back]);
    let on = bed.focus();
    for ev in [Tertiary, MenuEvent::JumpBack, MenuEvent::JumpForward] {
        assert!(bed.press(ev).nav.is_none());
    }
    assert_eq!(bed.focus(), on, "the page has none of them");
    assert!(bed.press(Back).nav.is_none(), "it closes the options");
    assert_eq!((bed.focus(), bed.hints()), (title, keys));
    bed.pill("\0sort");
    assert_eq!(bed.hints(), [&[HintKey::Confirm], &every[..]].concat());
    assert!(bed.press(Tertiary).nav.is_none());
    assert!(bed.press(Secondary).nav.is_none());
}

/// A launch from here goes with the preset that this page's host has pinned.
#[test]
fn a_launch_carries_the_pinned_preset() {
    let pinned = HostRow {
        pin: Some(crate::model::PresetChip {
            id: "p1".into(),
            name: "Couch".into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        }),
        ..host()
    };
    let mut bed = Bed::of(LibraryScreen::new(&pinned), LibraryView::Grid, six());
    let go = bed.press(Confirm).connect.expect("a connect");
    assert_eq!(go.preset.as_deref(), Some("p1"));
}

/// A host that sleeps, one that is away and one whose list failed, is empty or is on its way: the page
/// says so in the words Home has for it, and its first action has focus and does what it says.
#[test]
fn a_host_without_titles_says_why_and_what_to_do() {
    let asleep = HostRow {
        online: false,
        can_wake: true,
        ..host()
    };
    let away = HostRow {
        online: false,
        can_wake: false,
        ..host()
    };
    let on = |row: &HostRow| {
        let mut bed = Bed::of(LibraryScreen::new(row), LibraryView::Grid, Vec::new());
        bed.hosts = vec![row.clone()];
        bed
    };
    let says = |bed: &mut Bed, sentence: &str, act: &str| {
        bed.frames(3);
        let words = bed.words().join(" ");
        assert!(words.contains(sentence), "{sentence}: {words}");
        assert_eq!(bed.labels()[0], (HintKey::Confirm, act.to_owned()));
        bed.press(Confirm)
    };
    let mut bed = on(&asleep);
    let fx = says(&mut bed, &m::console_home_asleep_body("Desk"), "Wake");
    assert!(matches!(
        fx.cmds[..],
        [ConsoleCmd::Wake { ref key, then_connect: false, .. }] if key == "aa"
    ));
    let mut bed = on(&away);
    let fx = says(&mut bed, &m::console_home_offline_body("Desk"), "Connect");
    assert!(fx.connect.is_some());

    let mut bed = on(&host());
    let fx = says(&mut bed, c::lib_empty(), "Stream desktop");
    assert_eq!(fx.connect.expect("the desktop").launch, None);
    bed.library.set_phase(&bed.library.req(), failed(false));
    let fx = says(&mut bed, "Couldn't load the library", "Retry");
    assert!(matches!(fx.cmds[..], [ConsoleCmd::FetchLibrary { .. }]));
    assert!(
        bed.words().contains(&c::lib_loading().to_owned()),
        "it loads"
    );
    bed.library.set_phase(&bed.library.req(), failed(true));
    let fx = says(&mut bed, "No answer from Desk.", "Pair again…");
    assert!(matches!(fx.nav, Some(Nav::Push(s)) if matches!(*s, Screen::Pair(_))));
}

/// Until the host has said whether it is up, the page shows that its titles load, or those this device kept
/// of it, and OK connects with no wake. A list that failed by then can still come. Only a real no reads as
/// asleep.
#[test]
fn a_host_that_nobody_has_asked_is_not_called_asleep() {
    let unasked = HostRow {
        online: false,
        unasked: true,
        can_wake: true,
        ..host()
    };
    let mut bed = Testbed::new(LibraryScreen::new(&unasked), std::slice::from_ref(&unasked));
    let loads = |bed: &mut Bed| {
        bed.frames(3);
        bed.words().contains(&c::lib_loading().to_owned())
    };
    assert!(loads(&mut bed));
    bed.library.set_phase(&bed.library.req(), failed(false));
    assert!(loads(&mut bed), "it may still answer");
    bed.library.set_games_cached(&bed.library.req(), six());
    bed.frames(3);
    assert_eq!(bed.names().len(), 6);
    let ok = bed.press(Confirm);
    assert!(ok.connect.is_some() && ok.cmds.is_empty());
    bed.hosts[0].unasked = false;
    bed.frames(3);
    assert_eq!(bed.labels()[0], (HintKey::Confirm, "Wake".to_owned()));
}

/// The host goes while a sheet or the search field is open: that goes with the titles it was over, so
/// what the page says has focus, and nothing is left to close when they are back.
#[test]
fn what_is_open_goes_with_the_titles() {
    for open in [Msg::Sheet(Choice::Sort), Msg::Search] {
        let mut bed = grid(six());
        bed.tell(open);
        bed.settle();
        bed.hosts[0].online = false;
        bed.hosts[0].can_wake = true;
        bed.frames(3);
        assert!(!bed.screen.editing());
        assert_eq!(bed.labels(), [(HintKey::Confirm, "Wake".to_owned())]);
        assert_eq!(bed.focus().as_deref(), Some("wake"));
        bed.hosts[0].online = true;
        bed.frames(3);
        assert_eq!(bed.focus().as_deref(), Some("g1"));
        assert_eq!(bed.labels()[0], (HintKey::Confirm, "Play".to_owned()));
    }
}

/// The host answers while its page is up: the titles take the place of the sentence and have focus.
#[test]
fn titles_take_focus_once_they_come() {
    let page = LibraryScreen::new(&host());
    let mut bed = Testbed::new(page, &[host()]);
    bed.settings.library_sort = SortKey::Title.id().to_string();
    bed.library
        .set_phase(&bed.library.req(), LibraryPhase::Loading);
    bed.frames(3);
    assert_eq!(bed.focus().as_deref(), Some("details"));
    crate::textprobe::begin();
    bed.frames(1);
    let runs = crate::textprobe::end();
    let line = runs.iter().find(|r| r.text == c::lib_loading());
    let middle = line.map(|r| (r.x0 + r.x1) / 2.0).expect("it loads");
    assert!(
        (middle - 640.0).abs() < 20.0,
        "beside its spinner in the middle: {middle}"
    );
    bed.list(six());
    bed.frames(3);
    assert_eq!(bed.focus().as_deref(), Some("g1"));
}

/// Recent and Most played go by what the person at this device played, not by what others on the box did.
#[test]
fn the_sorts_go_by_the_persons_own_play() {
    use crate::screens::home::tests::gallery::{id, shared_box, JONAS, MARA};
    for (person, sort, first) in [
        (MARA, SortKey::Recent, &[1, 4, 8, 0][..]),
        (MARA, SortKey::PlayTime, &[8, 1, 4, 0]),
        (JONAS, SortKey::Recent, &[0, 2, 3, 5, 9, 1]),
        (JONAS, SortKey::PlayTime, &[3, 0, 9, 5, 2, 1]),
    ] {
        let page = LibraryScreen::new(&host());
        let mut bed = Bed::unseen(page, LibraryView::Grid, shared_box(Some(person)));
        bed.settings.library_sort = sort.id().to_string();
        bed.settle();
        let cut = bed.cut();
        let titles = cut.titles.iter().map(|t| t.id.clone());
        let titles: Vec<_> = titles.filter(|id| !id.starts_with('\0')).collect();
        let first: Vec<_> = first.iter().map(|i| id(*i)).collect();
        assert_eq!(titles[..first.len()], first, "{person} {sort:?}");
    }
}

/// The same host's list again, with titles added and gone: what has focus keeps it, and where its title
/// went the one in its place has it.
#[test]
fn a_refreshed_list_keeps_focus() {
    for view in [LibraryView::Grid, LibraryView::Shelf] {
        let mut bed = tab(view);
        bed.stand("g4");
        let mut list = six();
        list.remove(0);
        list.push(title("g6", "Echo", "steam"));
        bed.list(list.clone());
        bed.frames(2);
        assert_eq!(bed.focus().as_deref(), Some("g4"));
        list.retain(|g| g.id != "g4");
        bed.list(list);
        bed.frames(2);
        assert_eq!(bed.focus().as_deref(), Some("g2"), "Nimbus came after Kilo");
    }
}

/// A title hidden in place hands focus to the one that slides in, and one shown again takes none.
#[test]
fn a_hidden_title_hands_focus_to_its_neighbour() {
    let mut bed = tab(LibraryView::Grid);
    bed.stand("g3");
    let gone = bed
        .library
        .drop_title(&bed.library.req().host, "g3")
        .unwrap();
    bed.frames(2);
    assert_eq!(bed.focus().as_deref(), Some("g5"));
    bed.library.put_title(&bed.library.req().host, gone);
    bed.frames(2);
    assert_eq!(bed.focus().as_deref(), Some("g5"));
}

/// What is hidden for a profile is the grid alone, under who it is hidden for. OK and Y each ask once to
/// show a title again, and once the host took it the next one slides into its place.
#[test]
fn what_is_hidden_for_a_profile_can_be_shown_again() {
    let page = LibraryScreen::hidden(&host(), "kid", "Kid");
    let mut bed = Testbed::new(page, &[host()]);
    bed.settings.library_sort = SortKey::Title.id().to_string();
    bed.frames(2);
    assert!(matches!(
        bed.screen.fetch_hidden(),
        Some(ConsoleCmd::FetchHidden { ref profile, .. }) if profile == "kid"
    ));
    assert!(bed.words().contains(&c::lib_loading().to_owned()));
    let list = six().into_iter().take(3).collect();
    bed.screen.set_hidden_list(HiddenAnswer::Listed(list));
    bed.frames(3);
    assert_eq!(bed.screen.title(), "Hidden for Kid");
    assert_eq!(
        bed.with(|s, ctx, _| s.title_line(ctx)).as_deref(),
        Some("3 games")
    );
    bed.press(MenuEvent::Move(Right));
    assert_eq!(bed.focus().as_deref(), Some("g2"));
    assert_eq!(bed.labels()[0].1, "Show for Kid");
    let fx = bed.press(Confirm);
    assert!(matches!(
        fx.cmds[..],
        [ConsoleCmd::SetHidden { ref app_id, hidden: false, .. }] if app_id == "g2"
    ));
    assert!(
        bed.press(Confirm).cmds.is_empty(),
        "asked once until it answers"
    );
    assert_eq!(
        bed.screen.drop_hidden("g2").expect("listed").title,
        "Nimbus"
    );
    bed.frames(2);
    assert_eq!(bed.focus().as_deref(), Some("g0"));
    let fx = bed.press(Secondary);
    assert!(matches!(fx.cmds[..], [ConsoleCmd::SetHidden { ref app_id, .. }] if app_id == "g0"));
    bed.screen.keep_hidden("g0");
    assert_eq!(bed.press(Confirm).cmds.len(), 1, "it asks again");
    bed.screen.drop_hidden("g0");
    bed.screen.drop_hidden("g1");
    bed.frames(3);
    assert!(bed.words().contains(&c::lib_hidden_none("Kid")));
    assert_eq!(bed.hints(), [HintKey::Back]);
    assert!(matches!(bed.press(Back).nav, Some(Nav::Pop)));
}

/// The pill of what is hidden stands after the filters where the host lets this device hide titles.
#[test]
fn the_pill_of_hidden_titles_opens_them() {
    use pf_client_core::profiles::ListedProfile;
    let mut bed = grid(six());
    assert!(bed.screen.tree().stands(HIDDEN).is_none());
    let person = |id: &str, name: &str| ListedProfile {
        id: id.into(),
        display_name: name.into(),
        owner: id == "own",
        person: id != "own",
        ..Default::default()
    };
    bed.device.hides = true;
    let listed = vec![person("own", "Mara"), person("kid", "Kid")];
    bed.profiles = crate::screens::profiles::ProfileBook::with("aa", listed);
    bed.frames(2);
    bed.pill(HIDDEN);
    assert_eq!(bed.labels()[0], (HintKey::Confirm, "Open".to_owned()));
    let fx = bed.press(Confirm);
    assert!(matches!(fx.cmds[..], [ConsoleCmd::FetchHidden { .. }]));
    assert!(matches!(fx.nav, Some(Nav::Push(_))));
}

/// Titles that the device kept from the last visit show at once, and the line at the foot says so.
#[test]
fn titles_of_the_last_visit_say_that_they_are() {
    use crate::library::Stale;
    let mut bed = grid(Vec::new());
    let foot = |bed: &mut Bed| bed.with(|s, ctx, _| s.foot(ctx).map(|f| f.into_owned()));
    bed.library.set_games_cached(&bed.library.req(), six());
    bed.frames(2);
    assert_eq!(bed.names().len(), 6);
    assert_eq!(foot(&mut bed).as_deref(), Stale::Checking.note());
    bed.list(six());
    bed.frames(2);
    assert_eq!(foot(&mut bed), None);
}

/// Sort, view, and Home rows rebase before they save: a value another writer stored after the
/// console's last load survives each of them.
#[test]
fn library_writes_keep_another_writers_save() {
    let library = crate::library::LibraryShared::default();
    let store = crate::store::file_store();
    let mut settings = pf_client_core::trust::Settings::default();
    let mut ctx = Ctx {
        store,
        ..Ctx::test(&mut settings, &library)
    };
    let writes: [fn(&mut Ctx); 3] = [
        |c| store_sort(SortKey::Title, c),
        |c| store_view(LibraryView::Shelf, c),
        |c| {
            let mut s = Hosted::of(Customize::default());
            s.tell(customize::Msg::Set(false), c, &mut Outbox::default());
        },
    ];
    for (i, write) in writes.into_iter().enumerate() {
        let mut other = store.load();
        other.bitrate_kbps = 7_000 + i as u32;
        store.save(&other);
        write(&mut ctx);
        assert_eq!(store.load().bitrate_kbps, 7_000 + i as u32, "write {i}");
    }
    let saved = store.load();
    assert_eq!(saved.library_sort, "title");
    assert_eq!(saved.library_view, "shelf");
    assert!(saved.library_sections.contains("-together"));
}

/// The covers of the page a collection was opened from are there at once.
#[test]
fn a_page_takes_along_the_covers_it_was_opened_with() {
    let mut page = LibraryScreen::new(&host());
    let mut surface = skia_safe::surfaces::raster_n32_premul((4, 6)).unwrap();
    let covers = Decoded::from([("g0".to_string(), surface.image_snapshot())]);
    page.adopt_art(covers);
    let bed = Bed::of(page, LibraryView::Grid, six());
    assert!(bed.screen.covers.poster("g0").is_some());
}
