//! What a cell shows, which look the map has where, the ways out of it, and what it looks like.

use super::*;
use crate::dump::Dump;
use crate::stream::OpenMap;
use crate::view::kit::tests::pictures;

const LANGUAGES: [&str; 6] = ["en", "de", "es", "fr", "it", "pt-BR"];
/// Wide, a phone held sideways, and one held upright: px and the scale.
const SCREENS: [((i32, i32), f64); 3] = [((1280, 800), 1.0), ((844, 390), 0.9), ((390, 844), 1.0)];

/// A game with a picture that a console has loaded at the scale `k`.
fn with_picture(host: &str, game: &str, seed: usize, k: f64) -> Plays {
    let picture = pictures::picture(seed, (300, 450)).0;
    let id = format!("steam:{seed}");
    crate::art::share_cover("aa", &id, k, &picture, 16);
    Plays {
        host: host.into(),
        game: Some(game.into()),
        app_id: Some(id),
        fp_hex: "aa".into(),
        ..Plays::default()
    }
}

/// Four sides: two games with a picture, a desktop, and the console.
fn full(w: &World, k: f64) -> Split {
    let order: Vec<SideId> = Split::of(&w.four, w.a, |_| None)
        .sides
        .iter()
        .map(|f| f.side)
        .collect();
    Split::of(&w.four, w.a, |side| {
        match order.iter().position(|s| *s == side) {
            Some(0) => Some(with_picture("Living Room PC", "Ember Keep", 1, k)),
            Some(1) => Some(with_picture("Office Tower", "Tidebound", 2, k)),
            Some(2) => Some(Plays {
                host: "Office Tower".into(),
                ..Plays::default()
            }),
            _ => None,
        }
    })
}

/// Draws `map` until it stands still, over a stream or under a console's `top`, and answers with the
/// words of its last frame.
fn rests(map: &mut Map, ((w, h), k): ((i32, i32), f64), top: f32) -> Vec<crate::textprobe::Run> {
    let fonts = crate::theme::test_fonts(&[]);
    let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
    let area = Rect::from_wh(w as f32, h as f32);
    let (ui, pads) = (Frame::default(), pads(9));
    let mut draw = |map: &mut Map| {
        map.draw(surface.canvas(), &ui, &fonts, area, top, &pads, k, 0.05);
    };
    draw(map);
    while map.host.restless() {
        draw(map);
    }
    crate::render::frame_begins();
    crate::textprobe::begin();
    draw(map);
    crate::textprobe::end()
}

/// A cell has the picture of what plays there, its name and its host. A side that shows the console
/// says so, and one whose picture no console has loaded has the two names alone.
#[test]
fn a_cell_shows_what_its_side_shows() {
    let w = world();
    let mut map = Map::open(&w.four, &full(&w, 1.0), Who::Pad(1));
    rests(&mut map, SCREENS[0], 0.0);
    let cells = map.host.shown().as_ref().expect("drawn").cells.clone();
    let says: Vec<_> = cells
        .iter()
        .map(|c| (c.picture.is_some(), c.first.as_str(), c.second.as_deref()))
        .collect();
    assert_eq!(
        says,
        [
            (true, "Ember Keep", Some("Living Room PC")),
            (true, "Tidebound", Some("Office Tower")),
            (false, "Office Tower", None),
            (false, "In the menu", None),
        ]
    );
    let split = Split::of(&w.two, w.a, |_| {
        Some(Plays {
            app_id: Some("steam:9".into()),
            ..game()
        })
    });
    let mut map = Map::open(&w.two, &split, Who::Pad(1));
    let runs = rests(&mut map, SCREENS[0], 0.0);
    let picture = map.host.shown().as_ref().expect("drawn").cells[0]
        .picture
        .clone();
    assert!(picture.is_none(), "nobody has loaded it");
    for name in ["Aurora Drift", "Battlestation"] {
        assert_eq!(runs.iter().filter(|r| r.text == name).count(), 2, "{name}");
    }
}

/// Over a stream the map takes no colour of the console. The compact one stands in a side that shows
/// the console, and dims that side alone. With streams on every side, or a side too small for it, it
/// stands at the foot of the window.
#[test]
fn the_map_looks_like_what_is_under_it() {
    let w = world();
    let video = |map: &Map| map.host.shown().as_ref().expect("drawn").video;
    let mut map = Map::open(&w.two, &Split::of(&w.two, w.a, |_| None), Who::Pad(1));
    rests(&mut map, SCREENS[0], 0.0);
    assert!(video(&map), "over a stream");
    rests(&mut map, SCREENS[0], 80.0);
    assert!(!video(&map), "over a console");

    let window = Rect::from_wh(1280.0, 720.0);
    let mut compact = Map::compact(&w.two, 3, |s| (s == w.b).then(game));
    let left = compact.stands(window, 1.0);
    assert_eq!((left.left, left.right), (0.0, 640.0));
    rests(&mut compact, ((640, 796), 1.0), 0.0);
    assert!(!video(&compact), "over a console");
    let ui = Frame::default();
    let fonts = crate::theme::test_fonts(&[]);
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    surface.canvas().clear(skia_safe::Color::WHITE);
    OpenMap {
        map: &mut compact,
        ui: &ui,
        area: window,
        k: 1.0,
        pads: &pads(3),
    }
    .draw(surface.canvas(), &fonts, 0.05);
    let px = surface.peek_pixels().unwrap();
    assert_ne!(px.get_color((20, 20)), skia_safe::Color::WHITE, "dimmed");
    assert_eq!(px.get_color((660, 20)), skia_safe::Color::WHITE, "it plays");

    let mut all = Map::compact(&w.two, 3, |_| Some(game()));
    assert_eq!(all.stands(window, 1.0), window);
    rests(&mut all, SCREENS[0], 0.0);
    assert!(video(&all));
    let mut small = Map::compact(&w.four, 5, |s| (s == w.a).then(game));
    assert_eq!(
        small.stands(Rect::from_wh(640.0, 330.0), 0.75),
        Rect::from_wh(640.0, 330.0)
    );
}

/// Focus goes to every cell and to "New side" with a controller, and each stop shows a line round what
/// has it, whole and inside the card.
#[test]
fn every_stop_shows_its_focus() {
    let w = world();
    for screen in SCREENS {
        for (sides, spots) in [(&w.one, 2), (&w.two, 3), (&w.three, 4), (&w.four, 4)] {
            let split = Split::of(sides, w.a, |s| (s == w.a).then(game));
            let mut map = Map::open(sides, &split, Who::Pad(1));
            let mut seen = std::collections::HashSet::new();
            let walk = [
                Up,
                Up,
                Right,
                Down,
                Down,
                MenuDir::Left,
                Up,
                Up,
                Down,
                Down,
                Down,
            ];
            for dir in walk {
                rests(&mut map, screen, 0.0);
                let State::At(at) = map.state else {
                    panic!("nothing is armed");
                };
                seen.insert(format!("{at:?}"));
                let (card, rect) = (map.card(), spot(&mut map, at).expect("the stop"));
                let near = |a: f32, b: f32| (a - b).abs() < 1.5;
                let drawn = crate::render::drawn();
                let on = drawn.iter().any(|p| {
                    p.shown > 0.99 && near(p.rect.left, rect.left) && near(p.rect.top, rect.top)
                });
                assert!(on, "{at:?} of {spots} at {screen:?}: {drawn:?}");
                assert!(within(card, rect), "{at:?} at {screen:?} leaves the card");
                map.menu(MenuEvent::Move(dir));
            }
            assert_eq!(seen.len(), spots, "{screen:?}: {seen:?}");
        }
    }
}

/// The plate lies over no spot but its own, and ends over the keys at the sheet's foot.
#[test]
fn the_plate_keeps_to_its_spot() {
    let w = world();
    for screen in SCREENS {
        for sides in [&w.one, &w.two, &w.three, &w.four] {
            let split = Split::of(sides, w.a, |s| (s == w.a).then(game));
            let mut map = Map::open(sides, &split, Who::Pad(1));
            let cells = map.facts.cells.iter().map(|c| Spot::Side(c.facts.side));
            let new = map.facts.offers_new().then_some(Spot::New);
            let spots: Vec<Spot> = cells.chain(new).collect();
            for &on in &spots {
                map.input(Input::On(on));
                let runs = rests(&mut map, screen, 0.0);
                let plate = crate::render::drawn()[0].plate;
                let at = format!("{on:?} at {screen:?}");
                for other in spots.iter().filter(|s| **s != on) {
                    let r = spot(&mut map, *other).expect("a spot");
                    assert!(!Rect::intersects(&plate, r), "{at}: over {other:?}");
                }
                for hint in map.hint_row() {
                    let words = runs.iter().rfind(|r| r.text == hint.label);
                    let words = words.unwrap_or_else(|| panic!("{at}: no {}", hint.label));
                    assert!(words.y0 > plate.bottom + 8.0, "{at}: {words:?} {plate:?}");
                }
            }
        }
    }
}

/// In each state the foot names the keys that do something there and no other. B leaves from all of
/// them, whoever opened the map. The compact map asks a controller that has no side, so it names the
/// one key that answers.
#[test]
fn the_foot_names_the_keys_that_act() {
    let w = world();
    let keys = [
        (HintKey::Confirm, Input::Ok),
        (HintKey::Tertiary, Input::Close),
        (HintKey::Secondary, Input::Stack),
        (HintKey::Back, Input::Back),
    ];
    for who in [Who::Pad(1), Who::Pad(2), Who::Keyboard] {
        for sides in [&w.one, &w.two, &w.three, &w.four, &w.tv] {
            let split = Split::of(sides, w.a, |s| (s == w.a).then(game));
            let mut map = Map::open(sides, &split, who);
            let cells: Vec<_> = map.facts.cells.iter().map(|c| c.facts.side).collect();
            let armed = cells.iter().filter(|s| {
                let cell = map.facts.cell(**s).expect("a side");
                cell.closable && cell.facts.plays.is_some()
            });
            let mut states: Vec<State> = armed.map(|s| State::Armed(*s)).collect();
            states.extend(cells.iter().map(|s| State::At(Spot::Side(*s))));
            if map.facts.offers_new() {
                states.push(State::At(Spot::New));
            }
            for state in states {
                map.state = state;
                let named: Vec<HintKey> = map.hint_row().iter().map(|h| h.key).collect();
                for (key, input) in keys {
                    let (to, action) = step(state, input, &map.facts);
                    // OK on the opener's own side is Back, which has its own key.
                    let back = key == HintKey::Confirm && action == Some(MapAction::Cancel);
                    let acts = !back && (action.is_some() || matches!(to, State::Armed(_)));
                    assert_eq!(named.contains(&key), acts, "{who:?} {state:?} {key:?}");
                }
                let (_, action) = step(state, Input::Back, &map.facts);
                assert_eq!(action, Some(MapAction::Cancel), "{who:?} {state:?}");
            }
        }
    }
    let compact = Map::compact(&w.two, 3, |_| None);
    let named: Vec<HintKey> = compact.hint_row().iter().map(|h| h.key).collect();
    assert_eq!(named, [HintKey::Confirm]);
}

/// No word of the map's own is cut in any language: only a game's or a host's long name is.
#[test]
fn no_word_is_cut_in_any_language() {
    let w = world();
    let long = "A Very Long Name That No Shop Would Print On One Line";
    for lang in LANGUAGES {
        pf_l10n::with_language(lang, || {
            for screen in SCREENS {
                let plays = |s: SideId| {
                    (s == w.a).then(|| Plays {
                        game: Some(long.into()),
                        ..game()
                    })
                };
                let one = Map::open(&w.one, &Split::of(&w.one, w.a, |_| None), Who::Pad(1));
                let two = Map::open(&w.two, &Split::of(&w.two, w.a, plays), Who::Pad(1));
                let mut armed = Map::open(&w.two, &Split::of(&w.two, w.a, plays), Who::Pad(1));
                armed.menu(MenuEvent::Move(MenuDir::Left));
                armed.menu(MenuEvent::Tertiary);
                let compact = Map::compact(&w.two, 3, plays);
                for (name, mut map) in [
                    ("one", one),
                    ("two", two),
                    ("armed", armed),
                    ("compact", compact),
                ] {
                    let runs = rests(&mut map, screen, 0.0);
                    let ours = |r: &&crate::textprobe::Run| r.cut && !r.text.starts_with("A Very");
                    let cut: Vec<_> = runs.iter().filter(ours).collect();
                    assert!(cut.is_empty(), "{lang}, {name} at {screen:?}: {cut:?}");
                }
            }
        });
    }
}

/// The cells are one inset in from the map's sides, and its title is as far under its top as its legend is
/// over its foot.
#[test]
fn the_map_holds_what_is_on_it_as_far_in_on_every_side() {
    use crate::theme::space::{CARD_INSET, SHEET_INSET};
    let (w, fonts, ui) = (world(), crate::theme::test_fonts(&[]), Frame::default());
    for ((width, height), k) in [SCREENS[0], SCREENS[2]] {
        let split = Split::of(&w.four, w.a, |_| None);
        let mut map = Map::open(&w.four, &split, Who::Keyboard);
        rests(&mut map, ((width, height), k), 0.0);
        let mut surface = skia_safe::surfaces::raster_n32_premul((width, height)).unwrap();
        let area = Rect::from_wh(width as f32, height as f32);
        map.draw(surface.canvas(), &ui, &fonts, area, 0.0, &pads(9), k, 0.05);
        let (card, cells) = {
            let tree = map.host.tree();
            (tree.modal_rect().expect("the map"), tree.reached())
        };
        let found = crate::testbed::insets(&mut surface, card, &cells, 3.0);
        let want = [SHEET_INSET, CARD_INSET, SHEET_INSET, CARD_INSET];
        for (v, to) in found.into_iter().zip(want) {
            assert!((v - to as f32).abs() <= 1.0, "{width}: {found:?}");
        }
    }
}

/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_map_look`. The map over a
/// console and over a stream, a side armed to close, the compact one in both places, a side with eight
/// players, and one side alone.
#[test]
#[ignore]
fn dump_map_look() {
    let d = Dump::from_env((1280, 800));
    let k = d.k();
    let w = world();
    let fonts = crate::theme::build_fonts().unwrap();
    let palette = crate::palette::palette(d.ground_id("violet"));
    let ui = Frame::new(crate::theme::Ink::of(palette), false, false, 0.0);
    let (sw, sh) = (d.w as f32, d.h as f32);
    let picture = pictures::picture(3, (d.w, d.h));
    let (r, g, b) = palette.ground;
    let page = skia_safe::Color4f::new(r as f32, g as f32, b as f32, 1.0);
    let mut players = pads(8);
    players.push(PadInfo {
        name: "Wireless Controller".into(),
        id: "9".into(),
        number: Some(3),
        ..Default::default()
    });
    let shot = |mut map: Map, console: bool, name: &str| {
        // The console's own surface has none of the stream's picture.
        let mut surface = d.surface();
        for _ in 0..40 {
            let canvas = surface.canvas();
            canvas.clear(skia_safe::Color::TRANSPARENT);
            // A console is on the left of the window where the compact map stands in one.
            if console {
                let wide = if map.facts.compact { sw / 2.0 } else { sw };
                canvas.draw_rect(Rect::from_wh(wide, sh), &crate::theme::fill(page));
                let tile = Rect::from_xywh(wide * 0.1, sh * 0.3, wide * 0.8, sh * 0.4);
                canvas.draw_rect(tile, &crate::theme::fill(ui.accent(0.6)));
            }
            if map.facts.compact {
                let area = Rect::from_wh(sw, sh - (BOTTOM_BAND * k) as f32);
                let (ui, pads) = (&ui, &players);
                let map = &mut map;
                OpenMap {
                    map,
                    ui,
                    area,
                    k,
                    pads,
                }
                .draw(canvas, &fonts, 1.0 / 60.0);
            } else {
                let top = if console {
                    (crate::shell::TOP_BAND * k) as f32
                } else {
                    0.0
                };
                let area = Rect::from_wh(sw, sh);
                map.draw(canvas, &ui, &fonts, area, top, &players, k, 1.0 / 60.0);
            }
        }
        let mut whole = d.surface();
        whole.canvas().draw_image(&picture.0, (0, 0), None);
        let over = surface.image_snapshot();
        whole.canvas().draw_image(&over, (0, 0), None);
        d.save(&mut whole, name);
    };
    let game = |seed: usize, name: &str| with_picture("Living Room PC", name, seed, k);
    let two = Split::of(&w.two, w.a, |s| (s == w.b).then(|| game(1, "Ember Keep")));
    shot(Map::open(&w.two, &two, Who::Pad(1)), true, "map-two");
    shot(
        Map::open(&w.two, &two, Who::Pad(1)),
        false,
        "map-two-stream",
    );
    let own = Split::of(&w.one, w.a, |_| None);
    shot(Map::open(&w.one, &own, Who::Pad(1)), true, "map-one");
    let four = full(&w, k);
    shot(Map::open(&w.four, &four, Who::Pad(1)), false, "map-four");
    let mut armed = Map::open(&w.four, &four, Who::Pad(1));
    armed.menu(MenuEvent::Move(MenuDir::Left));
    armed.menu(MenuEvent::Move(MenuDir::Up));
    armed.menu(MenuEvent::Tertiary);
    shot(armed, false, "map-four-armed");
    let left = |s: SideId| (s == w.b).then(|| game(1, "Ember Keep"));
    shot(Map::compact(&w.two, 9, left), true, "map-joins");
    let both = |s: SideId| {
        Some(if s == w.a {
            game(2, "Tidebound")
        } else {
            game(1, "Ember Keep")
        })
    };
    shot(Map::compact(&w.two, 9, both), false, "map-joins-streams");
    let mut many = Sides::new(4);
    for pad in 1..=8 {
        many.came_into_use(pad);
    }
    many.open(Who::Pad(8)).unwrap();
    let long = "A Very Long Name That No Shop Would Print On One Line";
    let split = Split::of(&many, many.keyboard(), |s| {
        Some(match s == many.keyboard() {
            true => Plays {
                host: "The Host With The Longest Name In The House".into(),
                game: Some(long.into()),
                ..Plays::default()
            },
            false => game(4, "Quiet Rivers"),
        })
    });
    shot(Map::open(&many, &split, Who::Pad(8)), true, "map-eight");
}
