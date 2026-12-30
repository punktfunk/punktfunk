use super::*;
use crate::theme::space;
use MenuDir::{Down, Right, Up};

/// `inner` lies in `outer`, give or take the half pixel a fractional scale rounds an edge by.
fn within(outer: Rect, inner: Rect) -> bool {
    inner.left >= outer.left - 0.5
        && inner.top >= outer.top - 0.5
        && inner.right <= outer.right + 0.5
        && inner.bottom <= outer.bottom + 0.5
}

/// Where the cell of `side`, or the row under the screen, was last drawn, px.
fn spot(map: &mut Map, spot: Spot) -> Option<Rect> {
    map.host.tree().rect(&view::id(spot))
}

/// Each cell as last drawn, px, and where its parts stood.
fn laid(map: &mut Map, fonts: &Fonts, k: f64) -> Vec<(Rect, view::Laid)> {
    let cells = map.host.shown().as_ref().expect("drawn").cells.clone();
    let sides: Vec<SideId> = map.facts.cells.iter().map(|c| c.facts.side).collect();
    (cells.iter().zip(sides))
        .map(|(cell, side)| {
            let r = spot(map, Spot::Side(side)).expect("a cell");
            (r, cell.lay(fonts, r, k))
        })
        .collect()
}

/// A side that plays a game, as the run loop reports it.
fn game() -> Plays {
    Plays {
        host: "Battlestation".into(),
        game: Some("Aurora Drift".into()),
        profile: Some("Anna".into()),
        ..Plays::default()
    }
}

/// `sides` with every side in `playing` streaming a game, seen by `who`.
fn facts(sides: &Sides, playing: &[SideId], who: Who, compact: bool) -> Facts {
    let split = Split::of(sides, sides.keyboard(), |s| playing.contains(&s).then(game));
    Facts::of(sides, &split, who, compact)
}

/// The sides of each row: one side with pad 1 on it; two sides with pad 1 on the first and
/// pad 2 on the second; three; four at the limit; a device that plays one stream.
struct World {
    one: Sides,
    two: Sides,
    three: Sides,
    four: Sides,
    tv: Sides,
    a: SideId,
    b: SideId,
}

fn world() -> World {
    let mut one = Sides::new(4);
    one.came_into_use(1);
    let a = one.keyboard();
    let mut two = Sides::new(4);
    two.came_into_use(1);
    let b = two.open(Who::Pad(2)).unwrap();
    let mut three = Sides::new(4);
    three.came_into_use(1);
    three.open(Who::Pad(2)).unwrap();
    three.open(Who::Pad(3)).unwrap();
    let mut four = Sides::new(4);
    four.came_into_use(1);
    for pad in 2..=4 {
        four.open(Who::Pad(pad)).unwrap();
    }
    let mut tv = Sides::new(1);
    tv.came_into_use(1);
    World {
        one,
        two,
        three,
        four,
        tv,
        a,
        b,
    }
}

/// Controllers 1 to `n`, each a player of its own number.
fn pads(n: u8) -> Vec<PadInfo> {
    (1..=n)
        .map(|n| PadInfo {
            name: format!("Pad {n}"),
            id: n.to_string(),
            number: Some(n),
            ..Default::default()
        })
        .collect()
}

/// One row per rule of §8.4 and §8.6 the map enforces: where it opens, then what one press
/// does from a state.
#[test]
fn the_map_follows_the_rules_of_the_split() {
    let w = world();
    let (a, b) = (w.a, w.b);
    let p1 = Who::Pad(1);
    let third = w.three.side_of(3).unwrap();
    // Where the map opens: the likeliest move.
    let opens: [(&str, Facts, Spot); 6] = [
        (
            "one side: on New side",
            facts(&w.one, &[], p1, false),
            Spot::New,
        ),
        (
            "two sides: on the other",
            facts(&w.two, &[], p1, false),
            Spot::Side(b),
        ),
        (
            "three: on your own",
            facts(&w.three, &[], Who::Pad(3), false),
            Spot::Side(third),
        ),
        (
            "plays one stream: on your own",
            facts(&w.tv, &[], p1, false),
            Spot::Side(a),
        ),
        (
            "the keyboard, one side",
            facts(&w.one, &[], Who::Keyboard, false),
            Spot::New,
        ),
        (
            "compact: on the first side",
            facts(&w.two, &[], Who::Pad(9), true),
            Spot::Side(a),
        ),
    ];
    for (name, f, spot) in opens {
        assert_eq!(f.likeliest(), spot, "{name}");
    }
    let at = |s: SideId| State::At(Spot::Side(s));
    // A side on the foot of the full screen.
    let low = (Split::of(&w.four, a, |_| None).sides.iter())
        .find(|f| f.part.y > 0)
        .unwrap()
        .side;
    let new = State::At(Spot::New);
    let console_two = facts(&w.two, &[], p1, false);
    let playing_two = facts(&w.two, &[a, b], p1, false);
    let empty_b = {
        let mut sides = Sides::new(4);
        sides.came_into_use(1);
        let b = sides.open(Who::Keyboard).unwrap();
        (facts(&sides, &[b], p1, false), b)
    };
    type Row = (&'static str, Facts, State, Input, State, Option<MapAction>);
    let rows: Vec<Row> = vec![
        // Getting there and moving.
        (
            "☰ then OK splits",
            facts(&w.one, &[], p1, false),
            new,
            Input::Ok,
            new,
            Some(MapAction::Open(p1)),
        ),
        (
            "☰ then OK hops",
            console_two.clone(),
            at(b),
            Input::Ok,
            at(b),
            Some(MapAction::Move(p1, b)),
        ),
        (
            "OK on your own side changes nothing",
            console_two.clone(),
            at(a),
            Input::Ok,
            at(a),
            Some(MapAction::Cancel),
        ),
        (
            "a click picks a side",
            console_two.clone(),
            at(a),
            Input::Pick(Spot::Side(b)),
            at(b),
            Some(MapAction::Move(p1, b)),
        ),
        (
            "the stick crosses to the other side",
            console_two.clone(),
            at(a),
            Input::Move(Right),
            at(b),
            None,
        ),
        (
            "down from the screen is New side",
            console_two.clone(),
            at(a),
            Input::Move(Down),
            new,
            None,
        ),
        (
            "up from New side is the screen",
            console_two.clone(),
            new,
            Input::Move(Up),
            at(a),
            None,
        ),
        (
            "at the limit no New side",
            facts(&w.four, &[], p1, false),
            at(low),
            Input::Move(Down),
            at(low),
            None,
        ),
        (
            "plays one stream: OK on the row does nothing",
            facts(&w.tv, &[], p1, false),
            new,
            Input::Ok,
            new,
            None,
        ),
        (
            "Back closes the map",
            console_two.clone(),
            at(b),
            Input::Back,
            at(b),
            Some(MapAction::Cancel),
        ),
        // Closing.
        (
            "your console side closes at once",
            console_two.clone(),
            at(a),
            Input::Close,
            at(a),
            Some(MapAction::Close(a)),
        ),
        (
            "your playing side arms first",
            playing_two.clone(),
            at(a),
            Input::Close,
            State::Armed(a),
            None,
        ),
        (
            "the second press closes it",
            playing_two.clone(),
            State::Armed(a),
            Input::Close,
            State::Armed(a),
            Some(MapAction::Close(a)),
        ),
        (
            "a move disarms",
            playing_two.clone(),
            State::Armed(a),
            Input::Move(Right),
            at(b),
            None,
        ),
        (
            "another player's side stays",
            playing_two.clone(),
            at(b),
            Input::Close,
            at(b),
            None,
        ),
        (
            "an empty side anyone closes",
            empty_b.0.clone(),
            at(empty_b.1),
            Input::Close,
            State::Armed(empty_b.1),
            None,
        ),
        (
            "New side closes nothing",
            console_two.clone(),
            new,
            Input::Close,
            new,
            None,
        ),
        (
            "the last side stays",
            facts(&w.one, &[], p1, false),
            at(a),
            Input::Close,
            at(a),
            None,
        ),
        // Stacking.
        (
            "two sides stack, the map stays",
            console_two.clone(),
            at(b),
            Input::Stack,
            at(b),
            Some(MapAction::Stack),
        ),
        (
            "three sides do not stack",
            facts(&w.three, &[], p1, false),
            at(a),
            Input::Stack,
            at(a),
            None,
        ),
        // The compact map.
        (
            "compact: OK places the controller",
            facts(&w.two, &[], Who::Pad(9), true),
            at(b),
            Input::Ok,
            at(b),
            Some(MapAction::Move(Who::Pad(9), b)),
        ),
        (
            "compact: Back waits for an answer",
            facts(&w.two, &[], Who::Pad(9), true),
            at(a),
            Input::Back,
            at(a),
            None,
        ),
        (
            "compact: closes nothing",
            facts(&w.two, &[a], Who::Pad(9), true),
            at(a),
            Input::Close,
            at(a),
            None,
        ),
        (
            "compact: stacks nothing",
            facts(&w.two, &[], Who::Pad(9), true),
            at(a),
            Input::Stack,
            at(a),
            None,
        ),
        (
            "compact: no New side",
            facts(&w.two, &[], Who::Pad(9), true),
            at(a),
            Input::Move(Down),
            at(a),
            None,
        ),
    ];
    for (name, f, from, input, to, action) in rows {
        assert_eq!(step(from, input, &f), (to, action), "{name}");
    }
}

/// Opened by the keyboard, the map closes the side it types in; the keyboard counts as on it.
#[test]
fn the_keyboard_closes_the_side_it_types_in() {
    let w = world();
    let f = facts(&w.two, &[], Who::Keyboard, false);
    let a = w.a;
    assert_eq!(f.yours, Some(a));
    let at = State::At(Spot::Side(a));
    assert_eq!(step(at, Input::Close, &f), (at, Some(MapAction::Close(a))));
}

/// The sides change while the map is open: focus stays on a side still there, and leaves one
/// that closed for the likeliest move.
#[test]
fn an_open_map_follows_the_sides() {
    let mut w = world();
    let split = |s: &Sides| Split::of(s, s.keyboard(), |_| None);
    let mut map = Map::open(&w.two, &split(&w.two), Who::Pad(1));
    assert_eq!(map.state, State::At(Spot::Side(w.b)));
    w.two.stack();
    map.update(&w.two, &split(&w.two));
    assert_eq!(map.state, State::At(Spot::Side(w.b)), "a stack keeps focus");
    w.two.close(w.b);
    map.update(&w.two, &split(&w.two));
    assert_eq!(map.state, State::At(Spot::New), "one side again: New side");
}

/// Each side is named by where it lies.
#[test]
fn a_side_is_named_by_where_it_lies() {
    let w = world();
    let names = |s: &Sides| -> Vec<Option<&str>> {
        Split::of(s, s.keyboard(), |_| None)
            .sides
            .iter()
            .map(|f| side_name(f.part))
            .collect()
    };
    assert_eq!(names(&w.one), [None]);
    assert_eq!(names(&w.two), [Some("Left side"), Some("Right side")]);
    let four: Vec<_> = names(&w.four).into_iter().flatten().collect();
    assert_eq!(
        four,
        [
            "Top left side",
            "Bottom left side",
            "Top right side",
            "Bottom right side"
        ]
    );
}

/// The map at the console's five sizes and the Deck's quarter, open on two sides and on four,
/// and the compact map: every word and the card inside the window, the cells inside the card,
/// a modal card under the console's title band.
#[test]
fn the_map_lays_out_at_every_size() {
    let w = world();
    let fonts = crate::theme::build_fonts().unwrap();
    let pads = pads(4);
    let sizes = [
        (1280, 800, None),
        (710, 800, None),
        (960, 540, Some(0.9)),
        (640, 400, Some(0.9)),
        (780, 1688, Some(2.0)),
        (2130, 2400, Some(3.0)),
    ];
    for (sw, sh, scale) in sizes {
        let k = scale.unwrap_or_else(|| crate::theme::scale_for(f64::from(sh)));
        let area = Rect::from_wh(sw as f32, sh as f32);
        let all = [w.a, w.b];
        let maps = [
            (
                "one",
                Map::open(&w.one, &Split::of(&w.one, w.a, |_| None), Who::Pad(1)),
            ),
            (
                "two",
                Map::open(
                    &w.two,
                    &Split::of(&w.two, w.a, |s| all.contains(&s).then(game)),
                    Who::Pad(1),
                ),
            ),
            (
                "four",
                Map::open(
                    &w.four,
                    &Split::of(&w.four, w.a, |_| Some(game())),
                    Who::Pad(1),
                ),
            ),
            (
                "tv",
                Map::open(&w.tv, &Split::of(&w.tv, w.a, |_| None), Who::Pad(1)),
            ),
            ("compact", Map::compact(&w.two, 3, |_| None)),
        ];
        for (name, mut map) in maps {
            let mut surface = skia_safe::surfaces::raster_n32_premul((sw, sh)).unwrap();
            let ui = Frame::default();
            let top = (crate::shell::TOP_BAND * k) as f32;
            let mut draw = |map: &mut Map| {
                let canvas = surface.canvas();
                map.draw(canvas, &ui, &fonts, area, top, &pads, k, 1.0 / 60.0);
            };
            // The compact map rises into place.
            for _ in 0..30 {
                draw(&mut map);
            }
            crate::textprobe::begin();
            draw(&mut map);
            let runs = crate::textprobe::end();
            let at = format!("{name} at {sw}x{sh}");
            let card = map.card();
            assert!(within(area, card), "{at}: the card {card:?}");
            if name != "compact" {
                assert!(card.top >= top, "{at}: the card covers the tabs");
            }
            assert!(!runs.is_empty(), "{at}: words are drawn");
            for r in &runs {
                let inside = r.x0 >= card.left - 0.5
                    && r.x1 <= card.right + 0.5
                    && r.y0 >= card.top - 0.5
                    && r.y1 <= card.bottom + 0.5;
                assert!(inside, "{at}: {r:?} leaves the card {card:?}");
            }
            for (r, _) in laid(&mut map, &fonts, k) {
                assert!(within(card, r), "{at}: a cell leaves the card");
                assert!(r.height() > 20.0 * k as f32, "{at}: a cell has room: {r:?}");
            }
            if name == "one" {
                let r = spot(&mut map, Spot::New).expect("New side");
                assert!(within(card, r), "{at}: New side leaves the card");
                assert!(runs.iter().any(|r| r.text == "New side"), "{at}");
            }
            if name == "tv" {
                let says = c::console_map_one_stream();
                assert!(runs.iter().any(|r| r.text == says), "{at}: {runs:?}");
            }
            if name == "compact" {
                assert!(runs.iter().any(|r| r.text == "Pad 3 is Player 3"), "{at}");
            }
        }
    }
}

/// A press on a cell picks it, a press outside the card is Back.
#[test]
fn a_press_picks_a_side_or_leaves() {
    let w = world();
    let fonts = crate::theme::build_fonts().unwrap();
    let split = Split::of(&w.two, w.a, |_| None);
    let mut map = Map::open(&w.two, &split, Who::Pad(1));
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let area = Rect::from_wh(1280.0, 800.0);
    map.draw(
        surface.canvas(),
        &Frame::default(),
        &fonts,
        area,
        0.0,
        &[],
        1.0,
        0.0,
    );
    let r = spot(&mut map, Spot::Side(w.b)).unwrap();
    let press = |x: f32, y: f32| Pointer {
        x: f64::from(x),
        y: f64::from(y),
        kind: PointerKind::Press,
    };
    let picked = map.point(press(r.center_x(), r.center_y()));
    assert_eq!(picked, Some(MapAction::Move(Who::Pad(1), w.b)));
    assert_eq!(map.point(press(2.0, 2.0)), Some(MapAction::Cancel));
}

/// A press on a hint is its button. A mouse that rests on the side armed to close is no input, and
/// its wheel takes no step.
#[test]
fn a_press_on_a_hint_is_its_button() {
    let w = world();
    let fonts = crate::theme::build_fonts().unwrap();
    let split = Split::of(&w.two, w.a, |_| Some(game()));
    let mut map = Map::open(&w.two, &split, Who::Pad(1));
    map.menu(MenuEvent::Move(MenuDir::Left));
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    let area = Rect::from_wh(1280.0, 800.0);
    let ui = Frame::default();
    // Draws it, then the mouse does `kind` on the hint `label`, or on the side in focus.
    let mut at = |map: &mut Map, label: Option<&str>, kind| {
        crate::textprobe::begin();
        map.draw(surface.canvas(), &ui, &fonts, area, 0.0, &pads(4), 1.0, 0.1);
        let runs = crate::textprobe::end();
        let on = match label {
            Some(label) => {
                let r = runs
                    .iter()
                    .find(|r| r.text == label)
                    .unwrap_or_else(|| panic!("no {label}: {runs:?}"));
                Rect::from_ltrb(r.x0, r.y0, r.x1, r.y1)
            }
            None => spot(map, Spot::Side(w.a)).expect("the cell"),
        };
        let (x, y) = (f64::from(on.center_x()), f64::from(on.center_y()));
        map.point(Pointer { x, y, kind })
    };
    let press = PointerKind::Press;
    assert_eq!(
        at(&mut map, Some(c::console_map_stack()), press),
        Some(MapAction::Stack)
    );
    assert_eq!(at(&mut map, Some(c::console_map_close_side()), press), None);
    assert_eq!(map.state, State::Armed(w.a));
    let wheel = [false, true].map(|up| PointerKind::Scroll { up });
    for kind in [PointerKind::Move; 2].into_iter().chain(wheel) {
        assert_eq!(at(&mut map, None, kind), None);
        assert_eq!(map.state, State::Armed(w.a), "{kind:?}");
    }
    let end = c::console_map_end_armed("Aurora Drift");
    assert_eq!(at(&mut map, Some(&end), press), Some(MapAction::Close(w.a)));
    let back = pf_l10n::common::common_back();
    assert_eq!(at(&mut map, Some(back), press), Some(MapAction::Cancel));
}

/// The first frame of an opened map has its plate on the focused cell, with and without
/// Reduce Motion.
#[test]
fn an_opened_map_shows_its_focus_at_once() {
    let w = world();
    let fonts = crate::theme::build_fonts().unwrap();
    let pads = pads(4);
    for reduce in [false, true] {
        let split = Split::of(&w.two, w.a, |_| None);
        let mut map = Map::open(&w.two, &split, Who::Pad(1));
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let ui = Frame {
            reduce_motion: reduce,
            ..Frame::default()
        };
        crate::render::frame_begins();
        let area = Rect::from_wh(1280.0, 800.0);
        map.draw(
            surface.canvas(),
            &ui,
            &fonts,
            area,
            0.0,
            &pads,
            1.0,
            1.0 / 60.0,
        );
        let State::At(focus @ Spot::Side(_)) = map.state else {
            panic!("the map opens on a cell: {:?}", map.state);
        };
        let cell = spot(&mut map, focus).expect("the focused cell");
        let drawn = crate::render::drawn();
        let on = drawn
            .iter()
            .any(|d| (d.rect.left - cell.left).abs() < 1.0 && (d.rect.top - cell.top).abs() < 1.0);
        assert!(on, "reduce {reduce}: {drawn:?} has no plate on {cell:?}");
    }
}

/// The ten sizes a side is judged at, px, and the scale a short side takes.
const SIDE_SIZES: [(i32, i32, Option<f64>); 10] = [
    (1280, 800, None),
    (640, 800, None),
    (1280, 400, Some(0.9)),
    (640, 400, Some(0.9)),
    (1920, 1080, None),
    (960, 1080, None),
    (1920, 540, Some(0.9)),
    (960, 540, Some(0.9)),
    (534, 450, None),
    (534, 450, Some(0.9)),
];

/// Every map the guards draw: one side to four, a side with eight people on it, and the
/// compact map over two sides and three.
fn every_map(w: &World) -> Vec<(&'static str, Map)> {
    let mut many = Sides::new(4);
    for pad in 1..=8 {
        many.came_into_use(pad);
    }
    many.open(Who::Pad(8)).unwrap();
    let open = |sides: &Sides, plays: bool| {
        let split = Split::of(sides, sides.keyboard(), |_| plays.then(game));
        Map::open(sides, &split, Who::Pad(1))
    };
    let mut many_map = {
        let split = Split::of(&many, many.keyboard(), |_| None);
        Map::open(&many, &split, Who::Pad(8))
    };
    many_map.menu(MenuEvent::Move(MenuDir::Left));
    vec![
        ("one", open(&w.one, false)),
        ("two", open(&w.two, false)),
        ("two playing", open(&w.two, true)),
        ("three", open(&w.three, false)),
        ("four", open(&w.four, false)),
        ("many", many_map),
        (
            "compact two",
            Map::compact(&w.two, 9, |s| (s == w.a).then(game)),
        ),
        (
            "compact three",
            Map::compact(&w.three, 9, |s| (s == w.a).then(game)),
        ),
    ]
}

/// Draws each of [`every_map`] at each of [`SIDE_SIZES`] until it has settled, then hands it
/// to `check` with the place it is named by and what [`laid`] says of it.
fn at_every_size(check: impl Fn(&str, &Map, Vec<(Rect, view::Laid)>)) {
    let w = world();
    let fonts = crate::theme::build_fonts().unwrap();
    let pads = pads(9);
    for (sw, sh, scale) in SIDE_SIZES {
        let k = scale.unwrap_or_else(|| crate::theme::scale_for(f64::from(sh)));
        let area = Rect::from_wh(sw as f32, sh as f32);
        let top = (crate::shell::TOP_BAND * k) as f32;
        for (name, mut map) in every_map(&w) {
            let mut surface = skia_safe::surfaces::raster_n32_premul((sw, sh)).unwrap();
            let ui = Frame::default();
            for _ in 0..30 {
                map.draw(
                    surface.canvas(),
                    &ui,
                    &fonts,
                    area,
                    top,
                    &pads,
                    k,
                    1.0 / 60.0,
                );
            }
            let laid = laid(&mut map, &fonts, k);
            check(&format!("{name} at {sw}x{sh} k {k}"), &map, laid);
        }
    }
}

/// The people on `cell` as the model holds them: its pads and the keyboard, and the opener
/// where the focus stands or where it plays.
fn people_on(map: &Map, cell: &Cell) -> usize {
    let side = cell.facts.side;
    let opener = map.facts.who;
    let here = (cell.facts.pads.iter())
        .filter(|&&p| Who::Pad(p) != opener)
        .count()
        + usize::from(cell.facts.keyboard && opener != Who::Keyboard);
    let focused = matches!(map.state, State::At(Spot::Side(s)) | State::Armed(s) if s == side);
    here + usize::from(focused || map.facts.yours == Some(side))
}

/// Every person on a side has a tag inside its cell; the tags and the words never meet and
/// both lie inside the cell.
#[test]
fn every_person_on_a_side_shows_and_nothing_overlaps() {
    at_every_size(|at, map, laid| {
        assert_eq!(laid.len(), map.facts.cells.len(), "{at}");
        for (cell, (r, laid)) in map.facts.cells.iter().zip(&laid) {
            assert_eq!(
                laid.tags.len(),
                people_on(map, cell),
                "{at}: {:?}",
                cell.facts
            );
            for t in &laid.tags {
                assert!(within(*r, *t), "{at}: a tag {t:?} leaves {r:?}");
            }
            assert!(
                within(*r, laid.words),
                "{at}: words {:?} leave {r:?}",
                laid.words
            );
            let mut tags = Rect::new_empty();
            for t in &laid.tags {
                tags.join(t);
            }
            let meet = !tags.is_empty() && Rect::intersects(&tags, laid.words);
            assert!(!meet, "{at}: tags {tags:?} meet words {:?}", laid.words);
        }
    });
}

/// The focus plate lies over no other cell and not over "New side", and the keys at the sheet's foot
/// stand a control's gap under it, wherever focus is.
#[test]
fn the_plate_keeps_clear_of_the_keys_and_the_cells() {
    let w = world();
    let fonts = crate::theme::build_fonts().unwrap();
    let pads = pads(9);
    for (sw, sh, scale) in SIDE_SIZES {
        let k = scale.unwrap_or_else(|| crate::theme::scale_for(f64::from(sh)));
        let area = Rect::from_wh(sw as f32, sh as f32);
        let mut surface = skia_safe::surfaces::null((sw, sh)).unwrap();
        for (name, mut map) in every_map(&w) {
            let sides = map.facts.cells.iter().map(|c| Spot::Side(c.facts.side));
            let new = map.facts.offers_new().then_some(Spot::New);
            let spots: Vec<Spot> = sides.chain(new).collect();
            for &on in &spots {
                map.input(Input::On(on));
                for _ in 0..40 {
                    crate::render::frame_begins();
                    crate::textprobe::begin();
                    let (canvas, ui) = (surface.canvas(), Frame::default());
                    map.draw(canvas, &ui, &fonts, area, 0.0, &pads, k, 1.0 / 60.0);
                }
                let at = format!("{name} at {sw}x{sh} k {k}, {on:?}");
                let runs = crate::textprobe::end();
                let plate = crate::render::drawn()[0].plate;
                for &other in spots.iter().filter(|s| **s != on) {
                    let r = spot(&mut map, other).expect("a spot");
                    assert!(!Rect::intersects(&plate, r), "{at}: over {other:?}");
                }
                for hint in map.hint_row() {
                    let words = runs.iter().rfind(|r| r.text == hint.label);
                    let words = words.unwrap_or_else(|| panic!("{at}: no {}", hint.label));
                    let key =
                        f64::from(words.y0 + words.y1) / 2.0 - crate::glyphs::BADGE_D * k / 2.0;
                    let gap = (key - f64::from(plate.bottom)) / k;
                    assert!(gap > space::CONTROL_GAP - 1.5, "{at}: {gap} over the keys");
                }
            }
        }
    }
}

/// Console cells of one size in one map all draw the console small or none does, each the
/// same distance under its cell's top.
#[test]
fn console_cells_of_one_size_draw_alike() {
    at_every_size(|at, map, laid| {
        let console: Vec<_> = (map.facts.cells.iter().zip(&laid))
            .filter(|(c, _)| c.facts.plays.is_none())
            .map(|(_, l)| l)
            .collect();
        for (a, la) in &console {
            for (b, lb) in &console {
                let alike =
                    (a.width() - b.width()).abs() < 1.0 && (a.height() - b.height()).abs() < 1.0;
                if !alike {
                    continue;
                }
                match (la.wire, lb.wire) {
                    (Some(x), Some(y)) => {
                        let (dx, dy) = (x.top - a.top, y.top - b.top);
                        assert!((dx - dy).abs() <= 1.0, "{at}: {dx} against {dy}");
                    }
                    (None, None) => {}
                    _ => panic!("{at}: one cell of a size draws the console, another not"),
                }
            }
        }
    });
}

/// The compact map's title is never cut: with the fixtures' longest controller name and a long
/// one, in English, German and French at every size, each drawn line of the title lies in the
/// card and the lines together read the whole message.
#[test]
fn the_compact_title_is_never_cut() {
    let w = world();
    let fonts = crate::theme::build_fonts().unwrap();
    for lang in ["en", "de", "fr"] {
        pf_l10n::with_language(lang, || {
            for name in ["Stadia Controller", "DualSense Wireless Controller"] {
                let mut pads = pads(2);
                pads.push(PadInfo {
                    name: name.into(),
                    id: "9".into(),
                    number: Some(3),
                    ..Default::default()
                });
                let want = c::console_pad_joined(name, 3);
                for (sw, sh, scale) in SIDE_SIZES {
                    let k = scale.unwrap_or_else(|| crate::theme::scale_for(f64::from(sh)));
                    let area = Rect::from_wh(sw as f32, sh as f32);
                    let mut map = Map::compact(&w.two, 9, |s| (s == w.a).then(game));
                    let mut surface = skia_safe::surfaces::raster_n32_premul((sw, sh)).unwrap();
                    let ui = Frame::default();
                    for _ in 0..30 {
                        map.draw(
                            surface.canvas(),
                            &ui,
                            &fonts,
                            area,
                            0.0,
                            &pads,
                            k,
                            1.0 / 60.0,
                        );
                    }
                    let at = format!("{lang} {name} at {sw}x{sh} k {k}");
                    let drawn = crate::widgets::sheet::TITLE.with_borrow(Clone::clone);
                    let lines: Vec<&str> = drawn.iter().map(|(l, _)| l.as_str()).collect();
                    assert_eq!(lines.join(" "), want, "{at}");
                    for (line, r) in &drawn {
                        let card = map.card();
                        assert!(within(card, *r), "{at}: {line:?} {r:?} leaves {card:?}");
                    }
                }
            }
        });
    }
}

/// The map comes, and focus goes from spot to spot on it, by the rules of motion, with every wait
/// between two inputs. A side that comes or goes takes the focus plate to where focus is then.
#[test]
fn the_map_moves_by_the_rules() {
    use crate::motionprobe::{Rules, DT};
    let w = world();
    let fonts = crate::theme::build_fonts().unwrap();
    let pads = pads(9);
    crate::textprobe::set_bare(true);
    for wait in [50, 100, 200, 300] {
        for (k, reduced, compact) in [(1.35, false, false), (1.0, true, false), (2.0, false, true)]
        {
            let ink = Frame::default().ink;
            let ui = Frame::new(ink, reduced, false, 0.0);
            let area = Rect::from_wh((1280.0 * k) as f32, (800.0 * k) as f32);
            let top = if compact { 0.0 } else { (88.0 * k) as f32 };
            let px = (area.width() as i32, area.height() as i32);
            let mut surface = skia_safe::surfaces::null(px).unwrap();
            let playing = |s: SideId| (s == w.a).then(game);
            let split = |sides: &Sides| Split::of(sides, sides.keyboard(), playing);
            let mut map = match compact {
                true => Map::compact(&w.two, 9, playing),
                false => Map::open(&w.two, &split(&w.two), Who::Pad(1)),
            };
            let mut rules = Rules::new(k, reduced, 0.5);
            let mut go = |map: &mut Map, rules: &mut Rules, ms: usize| {
                rules.acted();
                for i in 0..ms {
                    crate::render::frame_begins();
                    map.draw(surface.canvas(), &ui, &fonts, area, top, &pads, k, DT);
                    let tree = map.host.tree();
                    let named = |(node, id, rect, shown)| (format!("{id} {node}"), rect, shown);
                    let mut broken = rules.frame(tree.stand().into_iter().map(named));
                    let on = tree.focused();
                    broken.extend(rules.plate(on, tree.plate_busy()));
                    assert!(broken.is_empty(), "{broken:?} at {k}, {wait}, {i} ms");
                }
            };
            go(&mut map, &mut rules, wait);
            for dir in [
                Up,
                MenuDir::Left,
                Right,
                Down,
                Down,
                Up,
                Right,
                MenuDir::Left,
            ] {
                map.menu(MenuEvent::Move(dir));
                go(&mut map, &mut rules, wait);
            }
            map.menu(MenuEvent::Tertiary);
            assert!(compact || map.state == State::Armed(w.a));
            go(&mut map, &mut rules, wait);
            for sides in [&w.three, &w.one, &w.four, &w.two] {
                // The cells stand elsewhere at once.
                rules = Rules::new(k, reduced, 0.5);
                map.update(sides, &split(sides));
                go(&mut map, &mut rules, wait);
            }
            go(&mut map, &mut rules, 1500);
            let broken = rules.rest(|n| !n.starts_with("plate"));
            assert!(broken.is_empty(), "{broken:?} at {k}");
        }
    }
    crate::textprobe::set_bare(false);
}
