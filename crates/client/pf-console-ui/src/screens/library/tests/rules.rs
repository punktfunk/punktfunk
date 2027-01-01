//! What holds in every state of the page: focus shows, B leaves, the legend is true, the titles run
//! under what is pinned, and what moves keeps the rules of motion.

use super::*;
use skia_safe::Contains as _;

/// A page in one of its states, over more titles than fit: a launcher, titles without a picture, a
/// favorite, collections and ratings among them.
type State = (&'static str, fn() -> Bed);

const STATES: [State; 17] = [
    ("grid", || full(LibraryView::Grid)),
    ("shelf", || full(LibraryView::Shelf)),
    ("collections", || with(Msg::Narrow(Filter::Collections))),
    ("favorites", || with(Msg::Narrow(Filter::Favorites))),
    ("sort", || with(Msg::Sheet(Choice::Sort))),
    ("view", || with(Msg::Sheet(Choice::View))),
    ("age", || with(Msg::Sheet(Choice::Age))),
    ("options", || with(Msg::Sheet(Choice::All))),
    ("a title's options", || with(Msg::Options)),
    ("typing", || with(Msg::Search)),
    ("found", || {
        let mut bed = with(Msg::Search);
        bed.text("mber f");
        bed.press(Back);
        bed
    }),
    ("nothing found", || {
        let mut bed = with(Msg::Search);
        bed.text("zzz");
        bed.press(Back);
        bed
    }),
    ("a collection", || {
        let mut page = LibraryScreen::new(&host());
        page.set_filter(GroupKey::Platform("SNES".into()), "SNES".into());
        Bed::of(page, LibraryView::Grid, everything())
    }),
    ("hidden", || {
        let mut page = LibraryScreen::hidden(&host(), "kid", "Kid");
        page.set_hidden_list(HiddenAnswer::Listed(many(60)));
        Bed::of(page, LibraryView::Grid, everything())
    }),
    ("none hidden", || {
        let mut page = LibraryScreen::hidden(&host(), "kid", "Kid");
        page.set_hidden_list(HiddenAnswer::Listed(Vec::new()));
        Bed::of(page, LibraryView::Grid, everything())
    }),
    ("failed", || {
        let mut bed = full(LibraryView::Grid);
        bed.library.set_phase(&bed.library.req(), failed(false));
        bed.frames(3);
        bed
    }),
    ("asleep", || {
        let mut bed = full(LibraryView::Grid);
        bed.hosts[0].online = false;
        bed.hosts[0].can_wake = true;
        bed.frames(3);
        bed
    }),
];

fn everything() -> Vec<LibraryGame> {
    let mut list = many(300);
    list.extend(rated().into_iter().map(|g| LibraryGame {
        id: format!("rated:{}", g.id),
        ..g
    }));
    for (i, g) in list.iter_mut().take(90).enumerate() {
        g.platform = Some(["SNES", "Mega Drive", "PlayStation 3"][i % 3].into());
    }
    list
}

fn full(view: LibraryView) -> Bed {
    let mut bed = Bed::of(LibraryScreen::new(&host()), view, everything());
    for id in ["steam:5", "steam:31", "steam:200"] {
        crate::library::toggle_favorite(&mut bed.settings, "aa", id);
    }
    bed.frames(2);
    bed
}

fn with(msg: Msg) -> Bed {
    let mut bed = full(LibraryView::Grid);
    bed.tell(msg);
    bed.frames(40);
    bed
}

/// The windows: a wide one, a narrow one, and a side of a small screen, dp.
const SIZES: [(f32, f32); 3] = [(1280.0, 800.0), (390.0, 800.0), (800.0, 444.0)];

/// Every state in every window, without what blurs: that moves nothing and takes most of the time.
fn each(act: impl Fn(&str, &mut Bed)) {
    for (name, make) in STATES {
        for size in SIZES {
            crate::textprobe::set_bare(true);
            let mut bed = make();
            // The shell's bar stands over the page.
            bed.rect = Rect::from_xywh(0.0, 60.0, size.0, size.1 - 60.0);
            bed.frames(40);
            act(&format!("{name} at {size:?}"), &mut bed);
            crate::textprobe::set_bare(false);
        }
    }
}

/// The ways that lead over all of a page: up and along its pills, then down its titles.
const WAY: [(MenuDir, usize); 7] = [
    (Up, 3),
    (Left, 8),
    (Right, 14),
    (Down, 5),
    (Left, 2),
    (Right, 9),
    (Up, 1),
];

/// Whatever has focus shows the plate, all of it, over what it stands on.
#[test]
fn every_stop_shows_the_plate() {
    each(|name, bed| {
        let mut stops = Vec::new();
        for (dir, n) in WAY {
            for _ in 0..n {
                bed.go(dir);
                bed.frames(40);
                let Some((on, at)) = bed.screen.tree().focused() else {
                    assert!(name.starts_with("none hidden"), "{name}: nothing has focus");
                    return;
                };
                // A key of the keyboard shows focus by itself.
                if stops.contains(&on) || on.starts_with("key") {
                    continue;
                }
                crate::render::frame_begins();
                bed.frames(1);
                let plates = crate::render::drawn();
                let shows = plates.iter().find(|p| p.shown > 0.99);
                let plate = shows.unwrap_or_else(|| panic!("{name}: {on:?} shows no plate"));
                assert!(!plate.cut(), "{name}: {on:?} has {plate:?}");
                assert!(
                    plate.plate.contains(at.center()),
                    "{name}: {on:?} at {at:?} has {plate:?}"
                );
                stops.push(on);
            }
        }
        assert!(
            name.contains("typing") || !stops.is_empty(),
            "{name}: no stop"
        );
    });
}

/// B on a controller leaves each state, one step at a time, until the page itself goes.
#[test]
fn b_leaves_every_state() {
    each(|name, bed| {
        for _ in 0..4 {
            if matches!(bed.press(Back).nav, Some(Nav::Pop)) {
                return;
            }
        }
        panic!("{name}: B leaves it nowhere");
    });
}

/// The same where a finger or a mouse opened it: a tap comes as a press.
#[test]
fn b_leaves_what_a_finger_opened() {
    let opened = |id: &str| {
        let mut bed = full(LibraryView::Grid);
        let at = bed.middle(id);
        bed.point(at, PointerKind::Press);
        bed.frames(2);
        bed
    };
    let mut bed = opened("\0sort");
    assert!(bed.screen.sheet.is_some());
    bed.press(Back);
    assert!(bed.screen.sheet.is_none());
    let mut bed = opened(SEARCH);
    assert!(bed.screen.editing());
    bed.press(Back);
    assert!(!bed.screen.editing());
    assert!(matches!(bed.press(Back).nav, Some(Nav::Pop)));
}

/// The legend has a key for what is in focus at every stop, none twice, and none that a controller does
/// not send to a page: over the Games tab the shoulders change the tab. It has ⧉ where there is a search
/// to open and the triggers where there are titles to go along.
#[test]
fn the_legend_names_keys_that_work() {
    use HintKey::{Back as B, Confirm as A, Secondary as Y, Tertiary as X};
    each(|name, bed| {
        for (dir, n) in WAY {
            for _ in 0..n {
                bed.go(dir);
                bed.frames(1);
                let keys = bed.hints();
                let none = name.starts_with("none hidden");
                assert!(
                    none || keys[0] == A,
                    "{name} on {:?}: {keys:?}",
                    bed.focus()
                );
                assert!(
                    keys.iter()
                        .all(|k| [A, B, X, Y, HintKey::View, HintKey::Triggers].contains(k)),
                    "{name}: {keys:?}"
                );
                let page = &bed.screen;
                let bare = page.sheet.is_none() && page.typing.is_none() && !page.menu.is_up();
                let finds = page.peek().stands(SEARCH).is_some();
                assert_eq!(keys.contains(&HintKey::View), bare && finds, "{name}");
                let titles = bed.with(|s, ctx, _| match s.page(ctx) {
                    Page::Titles(cut) => !cut.titles.is_empty(),
                    Page::Says(_) => false,
                });
                assert_eq!(keys.contains(&HintKey::Triggers), bare && titles, "{name}");
                let title = bed.focus().is_some_and(|on| bed.cut().place(&on).is_some());
                let titled =
                    title && bed.screen.sheet.is_none() && bed.screen.hidden_of().is_none();
                assert_eq!(
                    keys.contains(&X),
                    titled || name.starts_with("typing"),
                    "{name}"
                );
            }
        }
    });
}

/// The titles run on under the search and the pills to the page's top, and what is pinned stays.
#[test]
fn titles_run_under_the_finder() {
    let mut bed = full(LibraryView::Grid);
    let field = bed.place(SEARCH);
    for _ in 0..6 {
        bed.press(MenuEvent::Move(Down));
    }
    bed.settle();
    assert_eq!(bed.place(SEARCH), field);
    let tree = bed.screen.peek();
    let covers = tree.shows().filter(|id| id.starts_with("steam:"));
    let tops: Vec<f32> = covers
        .filter_map(|id| tree.drawn(id))
        .map(|r| r.top)
        .collect();
    assert!(
        tops.iter().any(|t| *t < field.bottom),
        "{field:?}: {tops:?}"
    );
}

/// The filters stand over a sheet, so its card keeps under them.
#[test]
fn a_sheet_keeps_under_the_filters() {
    for size in &SIZES[..2] {
        let mut bed = full(LibraryView::Grid);
        bed.rect = Rect::from_xywh(0.0, 60.0, size.0, size.1 - 60.0);
        bed.tell(Msg::Sheet(Choice::All));
        bed.settle();
        let foot = bed.screen.peek().stands(ALL).expect("it stands").bottom;
        crate::textprobe::begin();
        bed.frames(1);
        let runs = crate::textprobe::end();
        let title = runs.iter().find(|r| r.text == Choice::All.label());
        assert!(title.expect("its title").y0 > foot, "{size:?}");
    }
}

/// All that moves here keeps the rules of motion, and a plate on its way from a pill to a cover, from a
/// cover into a sheet and back is cut by neither.
#[test]
fn it_moves_by_the_rules() {
    let unseen = |view| {
        let mut bed = Bed::unseen(LibraryScreen::new(&host()), view, many(60));
        // Under Reduce Motion a scroll is at once where it goes.
        bed.jumps = true;
        bed
    };
    let grid = || unseen(LibraryView::Grid);
    let shelf = || unseen(LibraryView::Shelf);
    let acts: [fn(&mut Bed); 8] = [
        |b| _ = b.go(Down),
        |b| _ = b.go(Right),
        |b| _ = b.go(Up),
        |b| _ = b.go(Up),
        |b| _ = b.go(Down),
        |b| send(b, Msg::Jump(1)),
        |b| send(b, Msg::Sheet(Choice::Sort)),
        |b| send(b, Msg::Shut),
    ];
    Testbed::walk(grid, 250, &acts);
    Testbed::walk(shelf, 250, &acts);
    crate::textprobe::set_bare(true);
    for view in [LibraryView::Grid, LibraryView::Shelf] {
        let mut bed = full(view);
        for act in acts {
            act(&mut bed);
            for _ in 0..12 {
                crate::render::frame_begins();
                bed.frames(1);
                let cut = crate::render::drawn();
                assert!(!cut.iter().any(|p| p.cut_on_its_way()), "{cut:?}");
            }
        }
    }
    crate::textprobe::set_bare(false);
}

fn send(bed: &mut Bed, msg: Msg) {
    bed.with(|s, ctx, fx| s.tell(msg, ctx, fx));
}

/// A list that has not come is not empty, and one that is asked for again has not failed.
#[test]
fn nothing_is_said_before_it_is_known() {
    let mut bed = Testbed::new(LibraryScreen::new(&host()), &[host()]);
    bed.frames(3);
    let words = bed.words();
    assert!(words.contains(&c::lib_loading().to_owned()), "{words:?}");
    assert!(!words.contains(&c::lib_empty().to_owned()));
    bed.library.set_phase(&bed.library.req(), failed(false));
    bed.frames(3);
    bed.press(Confirm);
    assert!(bed.words().contains(&c::lib_loading().to_owned()));
}

/// A launcher shows its mark, and a title without a picture shows its name and waits for none.
#[test]
fn titles_without_a_picture_show_what_they_are() {
    for view in [LibraryView::Grid, LibraryView::Shelf] {
        let mut bed = Bed::of(LibraryScreen::new(&host()), view, rated());
        let cut = bed.cut();
        assert_eq!(
            cut.titles[0].mark.as_deref(),
            Some("steam"),
            "a launcher leads"
        );
        assert!(cut.titles.iter().all(|t| !t.pictured));
    }
}

/// A favorite can be dropped from the page that lists it, by the menu of its cover.
#[test]
fn a_favorite_is_dropped_where_it_is_listed() {
    let mut bed = with(Msg::Narrow(Filter::Favorites));
    let names = bed.names();
    assert_eq!(names.len(), 3);
    bed.press(Secondary);
    bed.until(Down, "menu Favorite");
    assert!(bed.words().contains(&c::lib_favorite_remove().to_owned()));
    crate::library::toggle_favorite(&mut bed.settings, "aa", "steam:5");
    bed.press(Back);
    assert_eq!(bed.names().len(), 2);
    assert!(bed.focus().is_some());
}

/// The page takes every motion and every measure from the kit.
#[test]
fn the_page_has_no_motion_of_its_own() {
    let sources = [include_str!("../../library.rs"), include_str!("../view.rs")];
    for own in ["Spring", "anim::", "Duration"] {
        assert!(!sources.iter().any(|s| s.contains(own)), "{own}");
    }
}

/// What a frame of the page costs follows from what shows and not from how much there is: with 3000
/// titles as many are drawn as with 300, in both forms, and the cut is made once and kept.
#[test]
fn three_thousand_titles_cost_what_three_hundred_do() {
    let drawn = |view, n: usize| {
        let mut bed = Bed::of(LibraryScreen::new(&host()), view, many(n));
        bed.stand(&format!("steam:{}", n / 2));
        bed.settle();
        let cut = bed.cut();
        let targets = bed.screen.peek().shows().count();
        bed.press(MenuEvent::Move(Right));
        bed.settle();
        assert!(Rc::ptr_eq(&cut, &bed.cut()), "a step cuts nothing");
        targets
    };
    for view in [LibraryView::Grid, LibraryView::Shelf] {
        let (few, lots) = (drawn(view, 300), drawn(view, 3000));
        assert!(lots <= few + 2, "{view:?}: {few} targets, then {lots}");
        assert!(lots < 80, "{view:?}: {lots}");
    }
}

/// A finger that throws a grid of 3000 titles sees covers all the way, and the one that has focus is
/// there to go back to.
#[test]
fn a_thrown_grid_has_covers_all_the_way() {
    let mut bed = grid(many(3000));
    let on = bed.focus().unwrap();
    let at = bed.rect.center();
    crate::textprobe::set_bare(true);
    bed.point(at, PointerKind::PanStart { horizontal: false });
    bed.point(at, PointerKind::Pan { dx: 0.0, dy: -60.0 });
    bed.point(
        at,
        PointerKind::Fling {
            vx: 0.0,
            vy: -6000.0,
        },
    );
    let mut least = usize::MAX;
    while bed.screen.moves() {
        bed.frames(1);
        let shows = bed
            .screen
            .peek()
            .shows()
            .filter(|id| id.starts_with("steam:"))
            .count();
        least = least.min(shows);
    }
    crate::textprobe::set_bare(false);
    assert!(least >= 14, "{least} covers in the emptiest frame");
    assert!(bed.screen.peek().drawn(&on).is_none(), "it went far");
    bed.press(MenuEvent::Move(Right));
    bed.settle();
    let now = bed.focus().unwrap();
    assert!(
        bed.screen.peek().drawn(&now).is_some(),
        "focus is in view again"
    );
}
