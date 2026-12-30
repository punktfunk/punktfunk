//! A title's page on a testbed: what it shows of what is known, where focus goes, and each way out.

use super::*;
use crate::model::{PresetChip, RequestKey};
use crate::screens::home::tests::gallery;
use crate::screens::{Nav, ScreenView};
use crate::store::PresetEntry;
use crate::testbed::Testbed;
use pf_client_core::library::GameStats;
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use skia_safe::{surfaces, Rect};

type Bed = Testbed<Hosted<TitlePage>>;

const HOUR: u64 = 3_600_000;

fn desk() -> HostRow {
    HostRow::fixture("aa", "Living Room PC")
}

/// Title `i` of the gallery with all that a host can tell of one.
pub(crate) fn told(i: usize) -> LibraryGame {
    let mut game = gallery::games(&[]).remove(i + 1);
    game.developer = Some("Larkspur Works".into());
    game.year = Some(2023);
    game.platform = Some("PC".into());
    game.players = Some(4);
    game.description = Some(
        "A lighthouse keeper sails between islands that were not there the night before. Every lamp \
         that is lit brings one of them back, and somebody on it who knows the way."
            .into(),
    );
    game
}

/// The page of `game`, whose cover is here already.
fn bed_of(game: &LibraryGame) -> Bed {
    crate::screens::settings::tests::fake_home();
    let cover = crate::view::kit::tests::pictures::picture(0, (300, 450)).0;
    let pictures = Pictures {
        cover: Some(Pic(cover)),
        ..Default::default()
    };
    let page = TitlePage::new(&desk(), game, pictures);
    let mut bed = Testbed::new(Hosted::of(page), &[desk()]);
    bed.settle();
    bed
}

fn sized(mut bed: Bed, (w, h): (i32, i32)) -> Bed {
    bed.rect = Rect::from_iwh(w, h);
    bed.surface = surfaces::raster_n32_premul((w, h)).unwrap();
    bed.settle();
    bed
}

fn press(bed: &mut Bed, ev: MenuEvent) -> Outbox {
    bed.pad(ev);
    let fx = std::mem::take(&mut bed.fx);
    bed.settle();
    fx
}

fn on(bed: &mut Bed) -> String {
    bed.focus().expect("focus is somewhere")
}

/// Each place where focus stops on the way `dir` goes, from where it is.
fn stops(bed: &mut Bed, dir: MenuDir) -> Vec<String> {
    let mut all = vec![on(bed)];
    while bed.go(dir) == Some(MenuPulse::Move) {
        bed.settle();
        all.push(on(bed));
    }
    all
}

/// The plate is all there, round what has focus.
fn has_the_plate(bed: &mut Bed) {
    crate::render::frame_begins();
    bed.frames(1);
    let cut = crate::render::cut_plates();
    let tree = bed.screen.tree();
    let (name, at) = tree.focused().expect("focus is somewhere");
    assert!(tree.has_plate(), "{name} shows no focus");
    let plate = tree.plate_rect().expect("a plate").0;
    let off = [
        plate.left - at.left,
        plate.top - at.top,
        plate.right - at.right,
        plate.bottom - at.bottom,
    ];
    assert!(off.iter().all(|d| d.abs() < 1.5), "{name}: {off:?}");
    assert!(cut.is_empty(), "{name}: {cut:?}");
}

/// The page shows what the host told, in the three blocks and in the line under the name.
#[test]
fn the_page_shows_what_is_known() {
    let mut bed = bed_of(&told(0));
    let shown = bed.with(|s, ctx, _| crate::view::Drawn::props(&**s, ctx));
    let known = |label: &str, value: &str| (label.to_owned(), value.to_owned());
    assert_eq!(
        shown.line,
        ["2023", "Action, Roguelike", "Last played 2 h ago"]
    );
    assert_eq!(
        shown.known.details,
        [
            known("Developer", "Larkspur Works"),
            known("Store", "Steam"),
            known("Platform", "PC"),
            known("Players", "Up to 4 players"),
        ]
    );
    assert_eq!(
        shown.known.here,
        (
            "Living Room PC".to_owned(),
            vec![known("Play time", "41 h"), known("Preset", "Default")]
        )
    );
    assert!(shown.known.about.starts_with("A lighthouse keeper"));
    bed.now_ms += 3_600_000;
    let later = bed.with(|s, ctx, _| crate::view::Drawn::props(&**s, ctx));
    assert_eq!(later.line[2], "Last played 3 h ago");
}

/// A fact that the host does not send leaves no word on the page, and a block without one no
/// heading. This device's own host streams nothing, so it names no preset.
#[test]
fn what_is_not_known_leaves_nothing_behind() {
    let bare = LibraryGame {
        id: "steam:77".into(),
        title: "Quiet Rivers".into(),
        ..Default::default()
    };
    let mut bed = bed_of(&bare);
    let shown = |bed: &mut Bed| bed.with(|s, ctx, _| crate::view::Drawn::props(&**s, ctx));
    let props = shown(&mut bed);
    assert!(props.line.is_empty());
    let named = |props: &view::ViewProps| -> Vec<String> {
        let blocks = props.known.blocks();
        blocks.into_iter().map(|(name, _)| name).collect()
    };
    assert_eq!(named(&props), ["On Living Room PC"]);
    bed.hosts[0].local = true;
    bed.frames(2);
    let props = shown(&mut bed);
    assert!(named(&props).is_empty());
    let acts: Vec<Action> = props.acts.iter().map(|act| act.action).collect();
    assert_eq!(acts, [Action::Play, Action::Favorite, Action::CopyLink]);
}

/// The preset on the page is the one that Play streams with: the title's own before the host's, and
/// a pinned card's before both.
#[test]
fn the_preset_is_the_one_that_play_takes() {
    let mut bed = bed_of(&told(0));
    let preset = |bed: &mut Bed| {
        bed.frames(1);
        let props = bed.with(|s, ctx, _| crate::view::Drawn::props(&**s, ctx));
        let mut here = props.known.here.1.into_iter();
        here.find(|(label, _)| label == "Preset").unwrap().1
    };
    let chip = |name: &str| {
        Some(PresetChip {
            id: name.into(),
            name: name.into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        })
    };
    bed.store
        .set_presets(vec![PresetEntry::named("p1", "Couch")]);
    bed.hosts[0].bound_preset = chip("Desk");
    assert_eq!(preset(&mut bed), "Desk");
    bed.hosts[0]
        .game_presets
        .insert(gallery::id(0), "p1".into());
    assert_eq!(preset(&mut bed), "Couch");
    bed.hosts[0].pin = chip("Pinned");
    assert_eq!(preset(&mut bed), "Pinned");
}

/// What the host sets for the title stands on the page. One that it sets nothing for has no such row.
#[test]
fn the_page_names_what_the_host_sets() {
    let mut game = told(0);
    let row = |game: &LibraryGame| {
        let mut bed = bed_of(game);
        let props = bed.with(|s, ctx, _| crate::view::Drawn::props(&**s, ctx));
        let mut here = props.known.here.1.into_iter();
        here.find(|(label, _)| label == "Set by the host")
            .map(|(_, value)| value)
    };
    assert_eq!(row(&game), None);
    game.overrides = Some(pf_client_core::library::GameOverrides {
        lines: Some(1080),
        hz: Some(60),
        ..Default::default()
    });
    assert_eq!(row(&game).as_deref(), Some("1080p, 60 Hz"));
}

/// A title played less than an hour says so, and one never played says nothing of it.
#[test]
fn a_short_play_time_is_said_as_one() {
    let mut game = told(0);
    let time = |game: &LibraryGame| game.stats.as_ref().and_then(view::play_time);
    game.stats = Some(GameStats {
        play_time_ms: HOUR / 2,
        ..Default::default()
    });
    assert_eq!(time(&game).as_deref(), Some("Under an hour"));
    game.stats = Some(GameStats::default());
    assert_eq!(time(&game), None);
}

/// A long description ends on a whole word with an ellipsis, also in a script of wide letters.
#[test]
fn a_long_description_ends_on_a_word() {
    let long = view::shortened(&"lantern ".repeat(200));
    assert!(
        long.ends_with("lantern\u{2026}") && long.chars().count() < 402,
        "{long}"
    );
    let wide = view::shortened(&"\u{706f}".repeat(900));
    assert!(wide.ends_with('\u{2026}') && wide.chars().count() == 401);
    assert_eq!(view::shortened("A short one."), "A short one.");
}

/// The page takes over what the host says of its title while it is up, and keeps the title that the
/// host no longer lists.
#[test]
fn the_page_follows_the_hosts_list() {
    let mut bed = bed_of(&told(0));
    let req = RequestKey::new("aa");
    bed.library.begin_for_test(&req);
    let mut running = told(0);
    (running.running, running.endable, running.resumable) = (true, true, true);
    running.title = "Harbour Lights II".into();
    bed.library.set_games(&req, vec![running]);
    bed.frames(2);
    let title = |bed: &mut Bed| bed.with(|s, _, _| s.title());
    assert_eq!(title(&mut bed), "Harbour Lights II");
    bed.library.set_games(&req, vec![told(3)]);
    bed.frames(2);
    assert_eq!(title(&mut bed), "Harbour Lights II");
}

/// Every place where focus stops shows it, on a wide screen, on a phone and in a low window, on the
/// page and in its options.
#[test]
fn every_stop_shows_the_plate() {
    for size in [(1280, 800), (390, 844), (640, 400)] {
        let mut bed = sized(bed_of(&told(0)), size);
        let (over, along) = (MenuDir::Down, MenuDir::Right);
        let mut seen = std::collections::BTreeSet::new();
        for dir in [along, over, MenuDir::Left, over, MenuDir::Up] {
            loop {
                has_the_plate(&mut bed);
                seen.insert(on(&mut bed));
                if bed.go(dir) != Some(MenuPulse::Move) {
                    break;
                }
                bed.settle();
            }
        }
        for button in BUTTONS {
            assert!(seen.contains(&format!("{button:?}")), "{size:?}: {seen:?}");
        }
        assert_eq!(seen.contains("facts"), size != (1280, 800), "{size:?}");
        press(&mut bed, MenuEvent::Secondary);
        for _ in 0..2 {
            has_the_plate(&mut bed);
            bed.go(over);
            bed.settle();
        }
    }
}

/// On a phone and in a low window the name and the buttons stand on the lower part of the picture, which
/// is dark. The facts are under all that, on a phone with their first heading in view, and focus brings
/// them up whole.
#[test]
fn the_facts_wait_under_a_page_that_is_too_low() {
    for size in [(390, 844), (640, 400)] {
        let mut bed = sized(bed_of(&told(0)), size);
        let high = size.1 as f32;
        let at = |bed: &mut Bed, id: &str| bed.screen.tree().room_from(id).expect(id);
        let (name, facts) = (at(&mut bed, "name"), at(&mut bed, "facts"));
        assert!(name.top > high * 0.4, "{size:?}: {name:?}");
        let shows = if size.0 < 600 { 40.0..60.0 } else { -high..0.5 };
        assert!(shows.contains(&(high - facts.top)), "{size:?}: {facts:?}");
        while on(&mut bed) != "facts" {
            assert_eq!(bed.go(MenuDir::Down), Some(MenuPulse::Move));
            bed.settle();
        }
        let facts = at(&mut bed, "facts");
        assert!(
            facts.top >= 0.0 && facts.bottom <= high,
            "{size:?}: {facts:?}"
        );
        while bed.go(MenuDir::Up) == Some(MenuPulse::Move) {
            bed.settle();
        }
        assert_eq!(at(&mut bed, "name"), name, "{size:?}: back up");
    }
}

/// B leaves from every state: the presets for the options, the options for the page, the page for
/// what is under it.
#[test]
fn back_leaves_from_every_state() {
    let mut bed = bed_of(&told(0));
    press(&mut bed, MenuEvent::Move(MenuDir::Right));
    let before = on(&mut bed);
    press(&mut bed, MenuEvent::Secondary);
    assert_eq!(on(&mut bed), "menu PlayWith");
    press(&mut bed, MenuEvent::Confirm);
    assert_eq!(on(&mut bed), "menu Preset(None)");
    assert!(press(&mut bed, MenuEvent::Back).nav.is_none());
    assert_eq!(
        on(&mut bed),
        "menu PlayWith",
        "back to the row that led there"
    );
    assert!(press(&mut bed, MenuEvent::Back).nav.is_none());
    assert_eq!(on(&mut bed), before, "focus is where it was");
    assert!(matches!(
        press(&mut bed, MenuEvent::Back).nav,
        Some(Nav::Pop)
    ));
}

/// The legend names what OK does on the thing in focus, and in the options the keys of the options.
#[test]
fn the_legend_is_of_what_has_focus() {
    use HintKey::{Back, Confirm, Secondary};
    let mut bed = sized(bed_of(&told(0)), (390, 844));
    let words = |bed: &mut Bed| {
        let hints = bed.with(|s, ctx, _| s.hints(ctx));
        let words = hints.into_iter().map(|h| (h.key, h.label.to_string()));
        words.collect::<Vec<_>>()
    };
    let is = |key, word: &str| (key, word.to_owned());
    let rest = [is(Secondary, "Options"), is(Back, "Back")];
    assert_eq!(words(&mut bed)[0], is(Confirm, "Play"));
    assert_eq!(words(&mut bed)[1..], rest);
    press(&mut bed, MenuEvent::Move(MenuDir::Right));
    assert_eq!(words(&mut bed)[0], is(Confirm, "Select"));
    while on(&mut bed) != "facts" {
        assert_eq!(bed.go(MenuDir::Down), Some(MenuPulse::Move));
        bed.settle();
    }
    assert_eq!(words(&mut bed), rest);
    press(&mut bed, MenuEvent::Secondary);
    let own = [is(Confirm, "Select"), is(Back, "Close")];
    assert_eq!(words(&mut bed), own);
}

/// What was marked as a favorite is unmarked in the same place, by the button and by the options.
#[test]
fn what_is_added_can_be_removed_there() {
    let mut bed = bed_of(&told(0));
    let label = |bed: &mut Bed| {
        let props = bed.with(|s, ctx, _| crate::view::Drawn::props(&**s, ctx));
        props.acts[1].label.clone()
    };
    press(&mut bed, MenuEvent::Move(MenuDir::Right));
    assert_eq!(label(&mut bed), "Add to favorites");
    press(&mut bed, MenuEvent::Confirm);
    assert_eq!(label(&mut bed), "Remove from favorites");
    assert_eq!(on(&mut bed), "Favorite", "focus stays on the button");
    press(&mut bed, MenuEvent::Secondary);
    press(&mut bed, MenuEvent::Move(MenuDir::Down));
    assert_eq!(on(&mut bed), "menu Favorite");
    press(&mut bed, MenuEvent::Confirm);
    assert_eq!(label(&mut bed), "Add to favorites");
}

/// Until the title's pictures are here the page says nothing of them: the logo's place is empty,
/// and a cover on its way is not a name. A title that has no picture stands under its name.
#[test]
fn a_picture_on_its_way_is_not_said_to_be_missing() {
    use crate::widgets::framed::Front;
    let shown = |bed: &mut Bed| bed.with(|s, ctx, _| crate::view::Drawn::props(&**s, ctx));
    let page = |game: &LibraryGame| {
        let page = TitlePage::new(&desk(), game, Pictures::default());
        let mut bed = Testbed::new(Hosted::of(page), &[desk()]);
        bed.frames(2);
        bed
    };
    let mut bed = page(&told(0));
    let first = shown(&mut bed);
    assert!(first.face.name.is_empty() && first.face.logo.is_none() && first.face.cover.is_none());
    let mut pictures = gallery::Pictures::default();
    for _ in 0..200 {
        pictures.serve(&bed.library);
        bed.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
        if shown(&mut bed).face.logo.is_some() {
            break;
        }
    }
    let then = shown(&mut bed);
    assert!(then.face.logo.is_some() && then.face.name == "Harbour Lights");

    let bare = gallery::games(&[2]).remove(3);
    assert!(shown(&mut page(&bare)).face.cover == Some(Front::Waits));
    let mut none = bare.clone();
    none.art = Default::default();
    let none = shown(&mut page(&none));
    assert!(none.face.cover == Some(Front::Name) && none.face.name == "Glass Orchard");
}

/// The pages of a title share its pictures: one that opens from another has the same picture and the same
/// logo in its first frame, before it has a size. A title without a wide picture shows its cover on a tall
/// screen, with the logo on it, and that cover blurred on a wide one.
#[test]
fn a_page_opens_with_what_the_last_one_showed() {
    let mut game = told(0);
    game.art.hero = None;
    for (size, tall) in [((390.0, 844.0), true), ((1280.0, 800.0), false)] {
        let (art, library) = (SharedArt::default(), LibraryShared::default());
        gallery::fetched(&library);
        let mut pictures = gallery::Pictures::default();
        let ask = || pictures_of(&mut art.borrow_mut(), &game, Some((size, 1.0)));
        for _ in 0..100 {
            ask();
            art.borrow_mut().sync(&library, ArtBudget::DESKTOP, 0.0);
            pictures.serve(&library);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let (behind, logo) = ask();
        assert_eq!(matches!(behind, Behind::Picture(..)), tall);
        assert_eq!(matches!(logo, Some(Some(_))), tall);
        let opens = Large::new(art.clone(), &game);
        assert!(opens.room == behind, "{size:?}");
        assert!(opens.line == NameLine::new(logo), "{size:?}: another line");
    }
}

/// The presets are more than the sheet has room for, and each is reached and starts the stream.
#[test]
fn every_preset_is_reached() {
    let mut bed = bed_of(&told(0));
    let named = |i| PresetEntry::named(&format!("p{i}"), &format!("Preset number {i}"));
    bed.store.set_presets((0..40).map(named).collect());
    press(&mut bed, MenuEvent::Secondary);
    press(&mut bed, MenuEvent::Confirm);
    assert_eq!(stops(&mut bed, MenuDir::Down).len(), 41);
    has_the_plate(&mut bed);
    let start = press(&mut bed, MenuEvent::Confirm).connect.unwrap();
    assert_eq!(start.preset.as_deref(), Some("p39"));
    assert_eq!(start.launch, Some(gallery::id(0)));
    assert_eq!(
        on(&mut bed),
        "Play",
        "the page is up again under the stream"
    );
}

/// Each button of the page acts: a stream, a mark, a page of its own, a link.
#[test]
fn every_button_acts() {
    let mut bed = bed_of(&told(0));
    let start = press(&mut bed, MenuEvent::Confirm).connect.unwrap();
    assert_eq!(start.launch, Some(gallery::id(0)));
    press(&mut bed, MenuEvent::Move(MenuDir::Right));
    assert!(press(&mut bed, MenuEvent::Confirm).toast.is_some());
    press(&mut bed, MenuEvent::Move(MenuDir::Right));
    let Some(Nav::Push(opened)) = press(&mut bed, MenuEvent::Confirm).nav else {
        panic!("nothing opened");
    };
    assert!(matches!(*opened, Screen::BindPreset(_)));
    press(&mut bed, MenuEvent::Move(MenuDir::Right));
    assert!(press(&mut bed, MenuEvent::Confirm).toast.is_some());
}

/// The page, its options and its presets come, go and turn by the rules of motion. A pad's OK dips
/// the plate at once, so what it does is told here.
#[test]
fn the_page_moves_by_the_rules() {
    let turn = |b: &mut Bed| {
        let msg = Msg::Menu(title_menu::Msg::Choose(0));
        b.with(|s, ctx, fx| _ = s.tell(msg, ctx, fx));
    };
    let steps: [fn(&mut Bed); 6] = [
        |b| _ = b.go(MenuDir::Right),
        |b| _ = b.go(MenuDir::Right),
        |b| _ = b.pad(MenuEvent::Secondary),
        turn,
        |b| _ = b.pad(MenuEvent::Back),
        |b| _ = b.pad(MenuEvent::Back),
    ];
    Testbed::walk(|| bed_of(&told(0)), 300, &steps);
}
