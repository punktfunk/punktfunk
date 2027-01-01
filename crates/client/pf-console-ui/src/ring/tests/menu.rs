//! The stream's menu: where each action is, the ways into it and out of it, and what it looks like
//! with far more in it than fits.

use super::super::view::TABS;
use super::*;
use crate::dump::Dump;
use crate::theme::space;
use crate::view::kit::tests::pictures;
use pf_client_core::host_actions::ActionInfo;
use pf_client_core::ring::Measured;
use skia_safe::Contains;

/// Wide, a phone held sideways, and one held upright: px and the scale.
const SCREENS: [((i32, i32), f32); 3] = [((1280, 800), 1.0), ((844, 390), 0.9), ((390, 844), 1.0)];
const LANGUAGES: [&str; 6] = ["en", "de", "es", "fr", "it", "pt-BR"];

/// A stream in a window of a console, with a game, a controller, and everything on offer.
fn all() -> RingFacts {
    RingFacts {
        mode: (3840, 2160, 120),
        native_mode: (3840, 2160, 120),
        measured: Measured {
            hdr: true,
            bitrate_kbps: Some(38_240),
            latency_us: Some(6_200),
        },
        streamed_game: Some(("ember".into(), "Ember Keep".into())),
        host_name: "Living Room PC".into(),
        windowed: true,
        pointer_capture: true,
        pointer_granted: true,
        pad_mouse_target: 1,
        overlay_actions: combinations(3),
        ..facts()
    }
}

/// The overlay's settings with `n` key combinations, each with a name.
fn combinations(n: usize) -> String {
    let one =
        |i| format!(r#"{{"id":"s{i}","label":"Combination {i}","keys":["ctrl","alt","f1"]}}"#);
    let all: Vec<String> = (1..=n).map(one).collect();
    format!(r#"{{"v":2,"shortcuts":[{}]}}"#, all.join(","))
}

pub(super) fn action(id: &str, title: &str, danger: bool) -> ActionInfo {
    ActionInfo {
        id: id.into(),
        title: title.into(),
        group: String::new(),
        danger,
        available: true,
        unavailable_reason: None,
        unavailable_code: None,
        permitted: true,
    }
}

/// The ring over a stream with `facts`, opened in the middle of `screen`.
fn dial(facts: &RingFacts, screen: ((i32, i32), f32)) -> Ring {
    let ((w, h), _) = screen;
    let mut r = Ring::new();
    r.set_facts(facts);
    r.offer_split(true);
    r.state.slots.offered = vec![
        action("power.sleep", "Sleep", false),
        action("power.reboot", "Restart", true),
        action("custom.lights", "Lights off", false),
    ];
    r.input(RingInput::Toggle {
        x: w as f32 / 2.0,
        y: h as f32 / 2.0,
    });
    rests(&mut r, screen);
    r
}

/// Its menu, on its first tile.
fn menu(facts: &RingFacts, screen: ((i32, i32), f32)) -> Ring {
    let mut r = dial(facts, screen);
    r.menu(MenuEvent::Confirm);
    rests(&mut r, screen);
    r
}

/// Draws until nothing moves, and answers with the words of the last frame. The frames before that one
/// are few and far apart, and drawn into a corner alone: only what moves in them counts.
fn rests(r: &mut Ring, (size, scale): ((i32, i32), f32)) -> Vec<crate::textprobe::Run> {
    let mut corner = skia_safe::surfaces::raster_n32_premul((8, 8)).unwrap();
    let (w, h) = (size.0 as u32, size.1 as u32);
    let ui = Frame::default();
    loop {
        FONTS.with(|f| r.render(corner.canvas(), &ui, w, h, scale, f, 0.05));
        if !r.host.restless() {
            break;
        }
    }
    crate::render::frame_begins();
    crate::textprobe::begin();
    draw(r, size, scale, 1);
    crate::textprobe::end()
}

fn says(runs: &[crate::textprobe::Run], text: &str) -> bool {
    runs.iter().any(|run| run.text == text)
}

fn on(r: &mut Ring) -> String {
    r.host.tree().focused().expect("something has focus").0
}

/// What has focus shows the plate, whole, inside the menu and round what has it.
fn shows_plate(r: &mut Ring, at: &str) {
    let tree = r.host.tree();
    let (id, rect) = tree.focused().expect("something has focus");
    let card = tree.modal_rect().expect("the menu");
    let (plate, _) = tree
        .plate_rect()
        .unwrap_or_else(|| panic!("{at}: no plate on {id}"));
    let near = |a: f32, b: f32| (a - b).abs() < 1.5;
    assert!(
        near(plate.left, rect.left) && near(plate.top, rect.top) && near(plate.bottom, rect.bottom),
        "{at}: the plate {plate:?} is not on {id} {rect:?}"
    );
    assert!(card.contains(plate), "{at}: {id} {plate:?} leaves {card:?}");
    let drawn = crate::render::drawn();
    let seen = drawn
        .iter()
        .any(|p| p.shown > 0.99 && near(p.rect.top, rect.top) && !p.cut());
    assert!(seen, "{at}: {id} has no plate in the frame: {drawn:?}");
}

/// Every action of the overlay is on one tab, and on no other. Each tab has its own.
#[test]
fn every_action_has_one_place() {
    let r = menu(
        &RingFacts {
            sending: true,
            ..all()
        },
        SCREENS[0],
    );
    let ids = |items: Vec<Item>| -> Vec<String> { items.iter().map(Item::id).collect() };
    let tabs: Vec<_> = (r.state.tabs().into_iter())
        .map(|(tab, items)| (tab.name(), ids(items)))
        .collect();
    let want: [(&str, &[&str]); 6] = [
        (
            "Stream",
            &[
                "end_stream",
                "end_game",
                "disconnect_linger",
                "split",
                "mic",
                "stream_mute",
                "stop_send",
            ],
        ),
        (
            "View",
            &["resolution", "refresh", "stats", "fullscreen", "minimize"],
        ),
        (
            "Input",
            &[
                "keyboard",
                "touch_mode",
                "scroll_invert",
                "mouse_mode",
                "release_input",
            ],
        ),
        ("Controller", &["guide", "qam", "pad_mouse", "pad_type"]),
        (
            "Host",
            &[
                "host:power.sleep",
                "host:power.reboot",
                "host:custom.lights",
            ],
        ),
        (
            "Key combinations",
            &["shortcut:s1", "shortcut:s2", "shortcut:s3"],
        ),
    ];
    let want: Vec<_> = (want.iter())
        .map(|(name, ids)| (*name, ids.iter().map(|id| id.to_string()).collect()))
        .collect();
    assert_eq!(tabs, want);
}

/// A tab with nothing in it is not there, and the one that shows gives way to the first.
#[test]
fn a_tab_with_nothing_in_it_is_not_there() {
    let mut r = menu(&all(), SCREENS[0]);
    r.menu(MenuEvent::JumpBack);
    assert_eq!(r.state.tab(), Tab::Keys, "round the end");
    r.set_facts(&RingFacts {
        overlay_actions: combinations(0),
        ..all()
    });
    assert_eq!(r.state.tab(), Tab::Stream);
    r.state.slots.offered.clear();
    let runs = rests(&mut r, SCREENS[0]);
    assert!(!says(&runs, "Key combinations") && !says(&runs, "Host"));
    shows_plate(&mut r, "after its tab went");
}

/// A controller gets from the first tile of each tab to every other that can be used and to the tabs,
/// and each stop shows the plate.
#[test]
fn every_stop_shows_the_plate() {
    let step = |_: Msg, _: &mut Outbox| None::<MenuPulse>;
    for screen in SCREENS {
        let mut r = menu(&all(), screen);
        for tab in Tab::ALL {
            assert_eq!(r.state.tab(), tab);
            let mut to_come: Vec<String> = (r.state.items().iter().map(Item::id)).collect();
            to_come.push(TABS.into());
            let mut found = vec![on(&mut r)];
            let mut next = 0;
            while let Some(from) = found.get(next).cloned() {
                next += 1;
                for dir in [MenuDir::Down, MenuDir::Right, MenuDir::Left, MenuDir::Up] {
                    r.host.focus(&from, &mut Outbox::default(), step);
                    rests(&mut r, screen);
                    if to_come.contains(&from) {
                        shows_plate(&mut r, &format!("{tab:?} at {screen:?}"));
                        to_come.retain(|id| *id != from);
                    }
                    if to_come.iter().all(|id| found.contains(id)) || from == TABS {
                        break;
                    }
                    r.menu(MenuEvent::Move(dir));
                    let to = on(&mut r);
                    if !found.contains(&to) {
                        found.push(to);
                    }
                }
            }
            assert!(
                to_come.is_empty(),
                "{tab:?} at {screen:?}: no way to {to_come:?}"
            );
            r.menu(MenuEvent::JumpForward);
            rests(&mut r, screen);
        }
    }
}

/// A remote has arrows, OK and Back: they alone turn every tab and lead into each. On its way between a
/// tab and a tile the plate is whole. The menu over another side of the window stays where it was.
#[test]
fn arrows_alone_reach_every_tab() {
    let screen = SCREENS[0];
    let (mut r, mut other) = (menu(&all(), screen), menu(&all(), screen));
    other.menu(MenuEvent::Move(MenuDir::Right));
    rests(&mut other, screen);
    let there = on(&mut other);
    let step = |r: &mut Ring, dir| {
        r.menu(MenuEvent::Move(dir));
        for _ in 0..12 {
            crate::render::frame_begins();
            draw(r, screen.0, screen.1, 1);
            let drawn = crate::render::drawn();
            assert!(
                !drawn.iter().any(|p| p.cut_on_its_way()),
                "{dir:?}: {drawn:?}"
            );
        }
        rests(r, screen);
    };
    for tab in Tab::ALL {
        assert_eq!(r.state.tab(), tab);
        step(&mut r, MenuDir::Up);
        assert_eq!(on(&mut r), TABS);
        step(&mut r, MenuDir::Down);
        assert_ne!(on(&mut r), TABS, "{tab:?} has a tile under it");
        step(&mut r, MenuDir::Up);
        step(&mut r, MenuDir::Right);
    }
    assert_eq!((other.state.tab(), on(&mut other)), (Tab::Stream, there));
}

/// The tiles of another tab arrive one after the other. Focus stays with the tab that a person turned to.
#[test]
fn the_tiles_of_another_tab_arrive() {
    let screen = SCREENS[0];
    let mut r = menu(&all(), screen);
    r.menu(MenuEvent::Move(MenuDir::Up));
    rests(&mut r, screen);
    r.menu(MenuEvent::Move(MenuDir::Right));
    // How many points of the first tile and of the last one beside it are as bright as a word.
    let words = |r: &mut Ring| {
        let mut shot = draw(r, screen.0, screen.1, 1);
        let map = shot.peek_pixels().unwrap();
        let card = r.host.tree().modal_rect().unwrap();
        let (from, wide) = (card.center_y() as i32 - 40, card.width() as i32 / 4);
        [card.left as i32, card.right as i32 - wide].map(|left| {
            let all = (from..from + 50).flat_map(|y| (left..left + wide).map(move |x| (x, y)));
            all.filter(|at| map.get_color(*at).g() > 200).count()
        })
    };
    let way: Vec<[usize; 2]> = (0..70).map(|_| words(&mut r)).collect();
    let [first, last] = way[69];
    assert!(first > 50 && last > 50, "{way:?}");
    let between = |n: &&[usize; 2]| n[0] > first * 9 / 10 && n[1] == 0;
    assert!(
        way.iter().filter(between).count() >= 2,
        "one after the other: {way:?}"
    );
    assert_eq!(on(&mut r), TABS);
}

/// A controller without a pad's tiles has the tab to stand on.
#[test]
fn a_tab_whose_tiles_are_all_off_has_focus_itself() {
    let mut r = menu(
        &RingFacts {
            pad_mouse_target: 0,
            ..all()
        },
        SCREENS[0],
    );
    for _ in 0..3 {
        r.menu(MenuEvent::JumpForward);
    }
    rests(&mut r, SCREENS[0]);
    assert_eq!(r.state.tab(), Tab::Controller);
    let off = |item: &Item| r.state.tile(item).off;
    if r.state.items().iter().all(off) {
        assert_eq!(on(&mut r), TABS);
    }
    shows_plate(&mut r, "the Controller tab without a controller");
}

/// B on a controller leads out of the choices, out of the menu and out of the ring, whoever opened
/// each: a controller, a key, a mouse or a finger.
#[test]
fn back_leads_out_from_everywhere() {
    let press = |r: &mut Ring, at: Rect| {
        r.pointer(Pointer {
            x: f64::from(at.center_x()),
            y: f64::from(at.center_y()),
            kind: PointerKind::Press,
        });
    };
    type Way<'a> = (&'a str, Box<dyn Fn(&mut Ring)>);
    let menus: [Way; 3] = [
        ("a controller", Box::new(|r| _ = r.menu(MenuEvent::Confirm))),
        ("a key", Box::new(|r| _ = r.key(Key::Return, false))),
        (
            "a press",
            Box::new(move |r| {
                let more = discs(r)[6];
                press(r, more);
            }),
        ),
    ];
    let lists: [Way; 3] = [
        ("a controller", Box::new(|r| _ = r.menu(MenuEvent::Confirm))),
        ("a key", Box::new(|r| _ = r.key(Key::Return, false))),
        (
            "a press",
            Box::new(move |r| {
                let tile = r.host.tree().rect("resolution").expect("the tile");
                press(r, tile);
            }),
        ),
    ];
    let view = MenuEvent::JumpForward;
    for screen in SCREENS {
        for (by, open) in &menus {
            for (then, list) in &lists {
                let at = format!("{by}, then {then}, at {screen:?}");
                let mut r = dial(&all(), screen);
                open(&mut r);
                rests(&mut r, screen);
                assert!(r.state.sheet, "{at}");
                r.menu(view);
                rests(&mut r, screen);
                assert_eq!(on(&mut r), "resolution", "{at}");
                list(&mut r);
                rests(&mut r, screen);
                assert_eq!(r.state.opened, Some(Item::Resolution), "{at}");
                r.menu(MenuEvent::Back);
                rests(&mut r, screen);
                assert_eq!(r.state.opened, None, "{at}");
                assert_eq!(on(&mut r), "resolution", "{at}: back on the tile");
                shows_plate(&mut r, &at);
                r.menu(MenuEvent::Back);
                rests(&mut r, screen);
                assert!(!r.state.sheet && r.open(), "{at}: the ring is under it");
                r.menu(MenuEvent::Back);
                assert!(!r.open(), "{at}");
            }
        }
    }
}

/// A press beside the choices closes them, one beside the menu closes that, and a press on the key at
/// its foot is that key.
#[test]
fn a_finger_leaves_as_it_came() {
    let mut r = menu(&all(), SCREENS[0]);
    let at = |x: f32, y: f32| Pointer {
        x: f64::from(x),
        y: f64::from(y),
        kind: PointerKind::Press,
    };
    let lets_go = Pointer {
        x: 0.0,
        y: 0.0,
        kind: PointerKind::Release,
    };
    r.menu(MenuEvent::JumpForward);
    r.menu(MenuEvent::Confirm);
    rests(&mut r, SCREENS[0]);
    assert!(r.state.opened.is_some());
    r.pointer(at(4.0, 4.0));
    let runs = rests(&mut r, SCREENS[0]);
    assert!(r.state.opened.is_none() && r.state.sheet);
    let close = runs
        .iter()
        .find(|run| run.text == "Close")
        .expect("the key");
    r.pointer(at((close.x0 + close.x1) / 2.0, (close.y0 + close.y1) / 2.0));
    assert_eq!((r.state.sheet, r.open()), (false, true));
    r.pointer(lets_go);
    r.menu(MenuEvent::Confirm);
    rests(&mut r, SCREENS[0]);
    assert!(r.state.sheet);
    r.pointer(at(4.0, 4.0));
    assert_eq!((r.state.sheet, r.open()), (false, true));
}

/// The keys at the foot are those that act where focus is.
#[test]
fn the_foot_names_the_keys_that_act() {
    let foot = ["Select", "Tabs", "Close", "Back"];
    let named = |runs: &[crate::textprobe::Run]| foot.map(|key| says(runs, key));
    let mut r = menu(&all(), SCREENS[0]);
    let runs = rests(&mut r, SCREENS[0]);
    assert_eq!(named(&runs), [true, true, true, false]);
    r.menu(MenuEvent::JumpForward);
    assert_eq!(r.state.tab(), Tab::View);
    r.menu(MenuEvent::Confirm);
    let runs = rests(&mut r, SCREENS[0]);
    assert_eq!(named(&runs), [true, false, false, true], "the choices");
    r.menu(MenuEvent::JumpForward);
    assert_eq!(
        r.state.tab(),
        Tab::View,
        "a shoulder button does nothing here"
    );
    assert!(r.state.opened.is_some());
}

/// A mode the host turns down shows on the tile that asked, until the next press. A mode the host
/// took leaves the tile to later refusals of somebody else's request.
#[test]
fn a_refused_mode_says_so_on_its_tile() {
    let value = |r: &Ring, item| r.state.tile(&item).value;
    let ask = || {
        let mut r = menu(&all(), SCREENS[0]);
        r.menu(MenuEvent::JumpForward);
        rests(&mut r, SCREENS[0]);
        r.menu(MenuEvent::Confirm);
        rests(&mut r, SCREENS[0]);
        r.menu(MenuEvent::Move(MenuDir::Down));
        r.menu(MenuEvent::Confirm);
        assert!(r.take_command().is_some(), "the request goes out");
        r
    };
    let refused = RingFacts {
        mode_refusals: 1,
        ..all()
    };

    let mut r = ask();
    let (size, rate) = (value(&r, Item::Resolution), value(&r, Item::Refresh));
    r.set_facts(&refused);
    let said = value(&r, Item::Resolution);
    assert_eq!(said.as_deref(), Some("The host didn't change the picture"));
    assert_eq!(value(&r, Item::Refresh), rate, "only the tile that asked");
    r.menu(MenuEvent::Confirm);
    assert_eq!(value(&r, Item::Resolution), size, "a press takes it back");

    let mut r = ask();
    let taken = RingFacts {
        mode: (2560, 1440, 120),
        ..all()
    };
    r.set_facts(&taken);
    r.set_facts(&RingFacts {
        mode_refusals: 1,
        ..taken
    });
    assert_eq!(value(&r, Item::Resolution).as_deref(), Some("1440p"));
}

/// A tile that acts at once says so in place, one that ends something asks again, and one that opens
/// has its choices beside it with the current one in focus.
#[test]
fn a_tile_says_what_it_does() {
    let mut r = menu(&all(), SCREENS[0]);
    r.menu(MenuEvent::Confirm);
    let runs = rests(&mut r, SCREENS[0]);
    assert!(says(&runs, "Press again"), "End stream asks again");
    assert_eq!(r.take_command(), None);
    r.menu(MenuEvent::JumpForward);
    r.menu(MenuEvent::JumpBack);
    r.menu(MenuEvent::Confirm);
    assert_eq!(r.take_command(), None, "another tab took it back");
    r.menu(MenuEvent::Confirm);
    assert_eq!(r.take_command(), Some(RingCommand::EndStream));

    let mut r = menu(&all(), SCREENS[0]);
    r.menu(MenuEvent::JumpForward);
    rests(&mut r, SCREENS[0]);
    let tile = r.host.tree().rect("resolution").expect("the tile");
    r.menu(MenuEvent::Confirm);
    rests(&mut r, SCREENS[0]);
    let tree = r.host.tree();
    let list = tree.modal_rect().expect("its choices");
    assert!(
        list.left >= tile.right && list.left < tile.right + 20.0,
        "{list:?} by {tile:?}"
    );
    let row = tree.focused().expect("a choice").1;
    assert!(
        list.contains(row) && row.top < list.top + 20.0,
        "the current one is the first"
    );
    drop(tree);
    r.menu(MenuEvent::Move(MenuDir::Down));
    r.menu(MenuEvent::Confirm);
    assert_eq!(
        r.take_command(),
        Some(RingCommand::RequestMode {
            width: 2560,
            height: 1440,
            refresh_hz: 120
        })
    );
    assert!(r.state.sheet && r.state.opened.is_none(), "the menu stays");
    r.menu(MenuEvent::JumpBack);
    r.menu(MenuEvent::JumpBack);
    let runs = rests(&mut r, SCREENS[0]);
    let named = says(&runs, "Combination 1") && says(&runs, "Ctrl+Alt+F1");
    assert!(named, "a combination has its name and its keys: {runs:?}");
}

/// The menu is as high on each tab, also with forty key combinations. Those scroll under the tabs, and
/// the one in focus is in sight.
#[test]
fn more_than_fits_scrolls() {
    let many = RingFacts {
        overlay_actions: combinations(40),
        ..all()
    };
    for screen in SCREENS {
        let mut r = menu(&many, screen);
        let card = r.host.tree().modal_rect().unwrap();
        r.menu(MenuEvent::JumpBack);
        rests(&mut r, screen);
        for i in 0..40 {
            let tree = r.host.tree();
            assert_eq!(tree.modal_rect(), Some(card), "{screen:?}, {i}");
            let (tabs, at) = (tree.rect(TABS).unwrap(), tree.focused().unwrap().1);
            assert!(
                at.top >= tabs.bottom && at.bottom <= card.bottom,
                "{screen:?}, {i}: {at:?}"
            );
            drop(tree);
            shows_plate(&mut r, &format!("combination {i} at {screen:?}"));
            r.menu(MenuEvent::Move(MenuDir::Down));
            rests(&mut r, screen);
        }
        assert_eq!(
            on(&mut r).trim_start_matches("shortcut:s").parse(),
            Ok(match screen.0 .0 {
                390 => 39,
                844 => 40,
                _ => 37,
            })
        );
    }
}

/// The picture, the tabs and the tiles are one inset in from the menu's top and sides, and its legend
/// stands on the inset of words. A list of choices holds its rows as far in on every side.
#[test]
fn the_menu_holds_what_is_on_it_as_far_in_on_every_side() {
    for screen in [SCREENS[0], SCREENS[2]] {
        let mut r = menu(&all(), screen);
        r.set_plays(None, Some(pictures::picture(3, (300, 450))));
        let look = |r: &mut Ring, [side, top, foot]: [f64; 3]| {
            rests(r, screen);
            let mut surface = draw(r, screen.0, screen.1, 1);
            let (card, on) = {
                let tree = r.host.tree();
                (tree.modal_rect().expect("the menu"), tree.reached())
            };
            let found = crate::testbed::insets(&mut surface, card, &on, 3.0);
            for (v, to) in found.into_iter().zip([side, top, side, foot]) {
                assert!((v - to as f32).abs() <= 1.0, "{screen:?}: {found:?}");
            }
        };
        look(
            &mut r,
            [space::SHEET_INSET, space::SHEET_INSET, space::CARD_INSET],
        );
        r.menu(MenuEvent::JumpForward);
        r.menu(MenuEvent::Confirm);
        look(&mut r, [space::LIST_INSET; 3]);
    }
}

/// Each of forty key combinations is as sharp in focus as with no trays drawn, on the way down and on the
/// way back up.
#[test]
fn a_combination_in_focus_is_clear_of_the_trays() {
    let many = RingFacts {
        overlay_actions: combinations(40),
        ..all()
    };
    // Reduced, so that nothing but the trays blurs.
    let ui = Frame::new(Frame::default().ink, true, true, 0.0);
    let half = ((710, 800), 1.0);
    for screen in SCREENS.into_iter().chain([half]) {
        let mut r = menu(&many, screen);
        r.menu(MenuEvent::JumpBack);
        for way in [[MenuDir::Down; 40], [MenuDir::Up; 40]].as_flattened() {
            rests(&mut r, screen);
            let at = r.host.tree().focused().expect("a tile has focus").1;
            let mut shot = |bare| {
                crate::textprobe::set_bare(bare);
                let mut drawn = draw_as(&mut r, screen.0, screen.1, 1, &ui);
                crate::textprobe::set_bare(false);
                let part = drawn.image_snapshot_with_bounds(at.round()).unwrap();
                part.encode(None, skia_safe::EncodedImageFormat::PNG, 100)
            };
            let (with, without) = (shot(false).unwrap(), shot(true).unwrap());
            assert!(*with == *without, "{screen:?}, {way:?}: {at:?} is blurred");
            r.menu(MenuEvent::Move(*way));
        }
    }
}

/// No word of the menu is cut, in any language: not a tab, not what a tile is called, not what it is
/// set to or why it is off.
#[test]
fn no_word_is_cut_in_any_language() {
    let off = RingFacts {
        overlay_actions: combinations(1),
        mic_available: false,
        ..facts()
    };
    let mut all_cut = Vec::new();
    for lang in LANGUAGES {
        pf_l10n::with_language(lang, || {
            for facts in [&all(), &off] {
                for screen in SCREENS {
                    let mut r = menu(facts, screen);
                    for _ in 0..r.state.tabs().len() {
                        let runs = rests(&mut r, screen);
                        for run in runs.iter().filter(|run| run.cut) {
                            all_cut.push(format!("{lang} at {screen:?}: {}", run.text));
                        }
                        r.menu(MenuEvent::JumpForward);
                    }
                }
            }
        });
    }
    all_cut.dedup();
    assert!(all_cut.is_empty(), "{all_cut:#?}");
}

/// The top of the menu has what plays, its host and what is known of the picture. Before the stream
/// has said its size there is none, and no tile names one.
#[test]
fn the_head_says_what_is_known() {
    let mut r = menu(&all(), SCREENS[0]);
    let runs = rests(&mut r, SCREENS[0]);
    let known = ["Ember Keep", "Living Room PC", "4K", "120 Hz"];
    for words in known.into_iter().chain(["HDR", "38 Mbit/s", "6 ms"]) {
        assert!(says(&runs, words), "{words}: {runs:?}");
    }
    let new = RingFacts {
        mode: (0, 0, 0),
        native_mode: (0, 0, 0),
        measured: Measured::default(),
        ..all()
    };
    let mut r = menu(&new, SCREENS[0]);
    r.menu(MenuEvent::JumpForward);
    let runs = rests(&mut r, SCREENS[0]);
    let size = runs
        .iter()
        .find(|run| run.text.contains('×') || run.text.contains("Hz"));
    assert!(size.is_none(), "{size:?}");
    let early = |run: &crate::textprobe::Run| {
        run.text == "HDR" || run.text.contains("bit/s") || run.text.ends_with(" ms")
    };
    assert!(!runs.iter().any(early), "not measured yet: {runs:?}");
    // The side's own console knows the host by the name that its person gave it.
    let plays = Plays {
        host: "Office Tower".into(),
        game: Some("Tidebound".into()),
        ..Plays::default()
    };
    let mut other = menu(&facts(), SCREENS[0]);
    other.set_plays(Some(&plays), None);
    let runs = rests(&mut other, SCREENS[0]);
    assert!(says(&runs, "Office Tower") && says(&runs, "Tidebound"));
    let runs = rests(&mut r, SCREENS[0]);
    assert!(says(&runs, "Living Room PC"), "another side has its own");
}

/// A desktop that stands still sends next to nothing, and a host beside this device answers within
/// a millisecond: small is not zero.
#[test]
fn a_small_value_is_not_zero() {
    let head = |bitrate_kbps, latency_us| {
        let measured = Measured {
            hdr: false,
            bitrate_kbps: Some(bitrate_kbps),
            latency_us: Some(latency_us),
        };
        let r = menu(&RingFacts { measured, ..all() }, SCREENS[0]);
        r.state.picture().split_off(2)
    };
    assert_eq!(head(12, 200), ["0.1 Mbit/s", "1 ms"]);
    assert_eq!(head(4_260, 1_499), ["4.3 Mbit/s", "1 ms"]);
    assert_eq!(head(1_200_400, 23_500), ["1.2 Gbit/s", "24 ms"]);
}

/// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_stream_menu`. The menu over
/// a picture: each tab, its choices, a press that asks again, all off, and forty key combinations.
#[test]
#[ignore]
fn dump_stream_menu() {
    let d = Dump::from_env((1280, 800));
    let screen = ((d.w, d.h), d.k() as f32);
    let ground = crate::palette::palette(d.ground_id("violet"));
    let ui = Frame::new(crate::theme::Ink::of(ground), false, false, 0.0);
    let picture = pictures::picture(3, (d.w, d.h));
    let shot = |mut r: Ring, name: &str| {
        r.set_plays(None, Some(pictures::picture(3, (300, 450))));
        rests(&mut r, screen);
        // The console's own surface has none of the stream's picture.
        let (mut over, mut whole) = (d.surface(), d.surface());
        over.canvas().clear(skia_safe::Color::TRANSPARENT);
        let (w, h) = (d.w as u32, d.h as u32);
        FONTS.with(|f| r.render(over.canvas(), &ui, w, h, screen.1, f, 1.0 / 60.0));
        whole.canvas().draw_image(&picture.0, (0, 0), None);
        let drawn = over.image_snapshot();
        whole.canvas().draw_image(&drawn, (0, 0), None);
        d.save(&mut whole, name);
    };
    let turned = |facts: &RingFacts, n: usize| {
        let mut r = menu(facts, screen);
        (0..n).for_each(|_| _ = r.menu(MenuEvent::JumpForward));
        rests(&mut r, screen);
        r
    };
    for (i, name) in ["stream", "view", "input", "controller", "host", "keys"]
        .iter()
        .enumerate()
    {
        shot(turned(&all(), i), &format!("menu-{name}"));
    }
    for (name, down) in [("menu-resolution", false), ("menu-refresh", true)] {
        let mut r = turned(&all(), 1);
        if down {
            r.menu(MenuEvent::Move(MenuDir::Right));
        }
        r.menu(MenuEvent::Confirm);
        shot(r, name);
    }
    let mut r = turned(&all(), 0);
    r.menu(MenuEvent::Confirm);
    shot(r, "menu-press-again");
    let off = RingFacts {
        mic_available: false,
        ..facts()
    };
    shot(turned(&off, 0), "menu-off");
    shot(turned(&off, 3), "menu-off-controller");
    let mut r = turned(
        &RingFacts {
            overlay_actions: combinations(40),
            ..all()
        },
        5,
    );
    for _ in 0..4 {
        r.menu(MenuEvent::Move(MenuDir::Down));
        rests(&mut r, screen);
    }
    shot(r, "menu-forty-combinations");
    shot(dial(&all(), screen), "dial");
}
