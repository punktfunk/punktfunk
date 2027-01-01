//! What comes over a screen or stands in for its content: a sheet, the picker, a notice and its
//! buttons.

use super::*;
use crate::icons;
use crate::render::PLATE_OUTSET;
use crate::theme::{size, Type};
use crate::view::kit::{pill, Menu, Notice, Picker, Pill, Place, Row, Sheet, TileSpec};
use crate::widgets::notice::{self, Lead, Stand};
use crate::widgets::sheet::{Shape, TITLE};
use crate::widgets::{Look, Size, Tag};
use pf_client_core::overlay_actions::{catalogue, CatalogueGroup, OverlayConfig, RingPlatform};
use skia_safe::Contains;

/// What the screen shows.
#[derive(Clone, PartialEq)]
enum Show {
    Rows,
    Picker,
    /// A sheet with two rows on it.
    Sheet {
        title: Option<&'static str>,
        tag: Option<Tag>,
        hints: Vec<Hint>,
        size: (f64, f64),
        shape: Shape,
        video: bool,
    },
    /// A menu with more rows than its screen has room for, over a stream or not.
    Menu(bool),
    /// A sheet with more tiles than that.
    Tiles,
    Notice(Lead, &'static str, &'static str, Vec<&'static str>),
    /// A sheet with nothing on it that has focus, and that a press outside leaves open.
    Stays,
    /// A sheet that keeps clear of the top of the screen, as high as its content is here.
    Clear(f64),
    /// A sheet that comes and goes at once.
    AtOnce,
    /// A sheet with a speed of its own.
    Paced,
    /// A notice alone on a screen, and whether it fades by itself.
    Alone(Lead, &'static str, &'static str, bool),
    Switch(bool),
}

struct Stage {
    show: Show,
    /// Shown once what is over the rows closes.
    then: Show,
    groups: Vec<CatalogueGroup>,
    current: String,
    picked: Vec<String>,
    /// The hints that were pressed.
    pressed: Vec<HintKey>,
    /// The button of a notice that has focus.
    on: Option<usize>,
}

#[derive(Clone)]
enum Did {
    Picked(String),
    Pressed(HintKey),
    On(usize),
    Close,
}

impl ScreenState for Stage {
    type Msg = Did;

    fn step(&mut self, msg: Did, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Did::Picked(what) => self.picked.push(what),
            Did::Pressed(key) => {
                self.pressed.push(key);
                return None;
            }
            Did::On(i) => {
                self.on = Some(i);
                return Some(MenuPulse::Move);
            }
            Did::Close => {}
        }
        self.show = self.then.clone();
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        "Stage".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

#[component]
fn Show_(show: Show, groups: Vec<CatalogueGroup>, current: String) -> Element {
    let none = |_| ();
    let pick = |i: usize| send(Did::Picked(i.to_string()));
    let close = |()| send(Did::Close);
    let on = matches!(show, Show::Notice(..) | Show::Alone(..) | Show::Switch(_));
    let over = match show {
        Show::Rows => None,
        Show::Picker => Some(rsx! {
            Picker { groups, current, onpick: |id| send(Did::Picked(id)), onclose: close }
        }),
        Show::Sheet {
            title,
            tag,
            hints,
            size,
            shape,
            video,
        } => Some(rsx! {
            Sheet {
                title: title.map(String::from),
                tag, hints, shape, video,
                place: if video { Place::Foot } else { Place::Middle },
                width: size.0,
                height: size.1,
                onclose: close,
                onhint: |key| send(Did::Pressed(key)),
                List { rows: values(&["Native", "AV1"]), onpick: pick }
            }
        }),
        Show::Menu(video) => Some(rsx! {
            Menu { place: Place::Middle, video, onclose: close,
                for i in 0..LONG {
                    Row {
                        key: "{i}",
                        id: "entry {i}",
                        low: true,
                        label: format!("Entry number {i}"),
                        onpick: move |()| pick(i),
                    }
                }
            }
        }),
        Show::Tiles => Some(rsx! {
            Sheet {
                title: "Tiles",
                width: size::SHEET_W,
                shape: Shape::Card,
                onclose: close,
                tiles: (0..LONG).map(tile).collect::<Vec<_>>(),
                ontile: pick,
            }
        }),
        Show::Notice(lead, title, line, buttons) => Some(rsx! {
            Notice {
                lead, title, line,
                buttons: buttons.into_iter().map(String::from).collect::<Vec<_>>(),
                autofocus: true,
                onpick: pick,
                onfocus: |i| send(Did::On(i)),
            }
        }),
        Show::Stays => Some(rsx! {
            Sheet { width: 200.0, height: 80.0, shape: Shape::Card, stays: true, onclose: close }
        }),
        Show::Clear(height) => Some(rsx! {
            Sheet {
                title: "Mode",
                width: 200.0,
                height,
                shape: Shape::Card,
                clear: CLEAR,
                onclose: close,
            }
        }),
        Show::AtOnce => Some(rsx! {
            Sheet {
                title: "Screens",
                width: 200.0,
                height: 80.0,
                shape: Shape::Card,
                at_once: true,
                onclose: close,
            }
        }),
        Show::Paced => Some(rsx! {
            Sheet {
                width: 200.0,
                height: 80.0,
                shape: Shape::Card,
                speed: Speed::Eased(PACE),
                onclose: close,
            }
        }),
        Show::Alone(lead, title, line, fades) => Some(rsx! {
            Notice { lead, title, line, fades, stand: Stand::Screen }
        }),
        Show::Switch(on) => Some(rsx! {
            row { center: true,
                Pill {
                    id: "remember",
                    size: Size::Own(44.0),
                    label: "Remember",
                    trail: pill::Trail::Switch(on),
                    onpress: close,
                }
            }
        }),
    };
    let rows = values(&["Native"; 6]).into_iter().map(|r| RowSpec {
        id: r.id.map(|id| format!("under {id}")),
        ..r
    });
    rsx! {
        if !on {
            List { rows: rows.collect::<Vec<_>>(), onpick: none }
        }
        {over}
    }
}

impl Drawn for Stage {
    type Props = Show_Props;
    const COMPONENT: fn(Show_Props) -> Element = Show_;

    fn props(&self, _: &Ctx) -> Show_Props {
        Show_Props {
            show: self.show.clone(),
            groups: self.groups.clone(),
            current: self.current.clone(),
        }
    }
}

/// How many rows a [`Show::Menu`] has, and how many tiles a [`Show::Tiles`].
const LONG: usize = 24;

fn tile(i: usize) -> TileSpec {
    TileSpec {
        id: Some(format!("entry {i}")),
        ..TileSpec::new(icons::by_name("monitor").unwrap(), format!("Tile {i}"))
    }
}

type Stage_ = Testbed<Hosted<Stage>>;

/// The screen at rest on its third row, in a window of this size.
fn stage(size: (i32, i32), k: f64) -> Stage_ {
    let groups = catalogue(
        &OverlayConfig::platform_default(RingPlatform::Desktop),
        RingPlatform::Desktop,
    );
    let current = groups[1].entries[1].id.clone();
    let stage = Stage {
        show: Show::Rows,
        then: Show::Rows,
        groups,
        current,
        picked: Vec::new(),
        pressed: Vec::new(),
        on: None,
    };
    let mut bed = Testbed::new(Hosted::of(stage), &[]);
    bed.surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
    (bed.rect, bed.k) = (Rect::from_wh(size.0 as f32, size.1 as f32), k);
    bed.settle();
    bed.go(Down);
    bed.go(Down);
    bed.settle();
    bed
}

/// Shows `what` and lets it come to rest.
fn show(bed: &mut Stage_, what: Show) {
    bed.screen.state_mut().show = what;
    bed.settle();
}

fn sheet(shape: Shape, video: bool) -> Show {
    Show::Sheet {
        title: Some("Mouse mode"),
        tag: Some(Tag::player(2)),
        hints: vec![Hint::new(HintKey::Back, "Cancel")],
        size: (400.0, 120.0),
        shape,
        video,
    }
}

/// The picker opens on the entry in use, which it marks. OK picks the entry that focus is on, and
/// Back and a press outside of the card close it. Focus is back on the row it came from, and the
/// rows under it meet neither pointer nor step.
#[test]
fn a_picker_opens_on_what_is_in_use() {
    let mut bed = stage((1280, 800), 1.0);
    show(&mut bed, Show::Picker);
    let ids: Vec<_> = (bed.screen.groups.iter())
        .flat_map(|g| g.entries.iter().map(|e| e.id.clone()))
        .collect();
    let at = ids.iter().position(|id| *id == bed.screen.current).unwrap();
    let said = bed.spoken().unwrap();
    let now = pf_l10n::console::console_ring_picker_current();
    assert!(at > 0 && said.contains(now), "{said}");
    let row = bed.screen.tree().focused().unwrap().1;
    assert!(!bed.point(Point::new(300.0, row.center_y()), PointerKind::Move));
    bed.go(Down);
    bed.pad(MenuEvent::Confirm);
    assert_eq!(bed.screen.picked, [ids[at + 1].clone()]);
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some("under row 2"));
    for outside in [false, true] {
        show(&mut bed, Show::Picker);
        match outside {
            true => _ = bed.point(Point::new(20.0, 20.0), PointerKind::Press),
            false => _ = bed.pad(MenuEvent::Back),
        }
        bed.settle();
        assert_eq!(bed.focus().as_deref(), Some("under row 2"));
        assert!(bed.screen.show == Show::Rows && bed.screen.picked.len() == 1);
    }
}

/// How far down the band of [`Show::Clear`] reaches.
const CLEAR: f64 = 88.0;

/// [`Speed::Eased`] of [`Show::Paced`], seconds.
const PACE: f64 = 0.05;

/// A sheet stands in the middle of the screen. Where it would come into the band over it there, it
/// stands in the middle under that, and is no higher than its share of what is left.
#[test]
fn a_sheet_keeps_clear_of_a_band_at_the_top() {
    for (size, k) in [((900, 700), 1.0), ((900, 700), 1.25), ((1800, 1400), 2.0)] {
        let mut bed = stage(size, k);
        let (high, band) = (bed.rect.height(), (CLEAR * k) as f32);
        let mut stood = Vec::new();
        for height in (1..12).map(|i| f64::from(i) * 60.0) {
            show(&mut bed, Show::Rows);
            bed.screen.state_mut().show = Show::Clear(height);
            // From its first frame on.
            bed.frames(1);
            let card = card(&mut bed);
            // What is over and under the content: the title and the air at both ends.
            let ends = ((crate::widgets::sheet::top(Shape::Card, 1, false)) * k) as f32
                + crate::widgets::sheet::foot(Shape::Card, 0.0, k) as f32;
            let wants = (height * k) as f32 + ends;
            let under = (high - wants.min(high * 0.9)) / 2.0 < band;
            let from = if under { band } else { 0.0 };
            let (mid, tall) = ((from + high) / 2.0, wants.min((high - from) * 0.9));
            let off = [card.center_y() - mid, card.height() - tall];
            assert!(
                off.iter().all(|by| by.abs() <= 1.0),
                "{height} at {k}: {off:?}"
            );
            stood.push(under);
        }
        assert!(!stood[0] && stood[10], "both ways: {stood:?}");
    }
}

/// Every way that a body scrolls in a sheet: what has focus rests whole between the trays, which the
/// other rows go under.
#[test]
fn what_has_focus_in_a_long_sheet_is_clear_of_the_trays() {
    for (what, name) in [
        (Show::Menu(false), "menu"),
        (Show::Menu(true), "menu over a stream"),
        (Show::Tiles, "tiles"),
        (Show::Picker, "picker"),
    ] {
        let mut bed = stage((1280, 500), 1.0);
        // No motion to wait for, and no frost: nothing but the trays blurs.
        bed.ui = Frame::new(bed.ui.ink, true, true, 0.0);
        show(&mut bed, what);
        let mut blurred = 0;
        for way in [[Down; LONG], [Up; LONG]].as_flattened() {
            bed.go(*way);
            bed.settle();
            let on = bed.screen.tree().focused().expect("a row has focus").1;
            let with = Shot::of(&mut bed);
            assert_eq!(crate::render::cut_plates(), [], "{name}");
            crate::textprobe::set_bare(true);
            let without = Shot::of(&mut bed);
            crate::textprobe::set_bare(false);
            assert!(with.same(&without, on), "{name}: {on:?} is blurred");
            blurred += usize::from(!with.same(&without, bed.rect));
        }
        assert!(blurred > LONG, "{name}: trays in {blurred} steps");
    }
}

/// A card over a stream lets as much of it through where a tray lies as beside it.
#[test]
fn a_tray_over_a_stream_is_as_open_as_its_card() {
    let mut bed = stage((1280, 800), 1.0);
    show(&mut bed, Show::Menu(true));
    (0..LONG / 2).for_each(|_| _ = bed.go(Down));
    bed.settle();
    let card = card(&mut bed);
    let shot = Shot::of(&mut bed);
    // Past the end of the rows' words, and past the card's own edge.
    let x = card.right - 40.0;
    let open = |y: f32| shot.at(x, y)[3];
    let own = open(card.top + 90.0);
    assert!((200..=208).contains(&own), "the card is open: {own}");
    for d in 3..60 {
        let d = d as f32;
        for y in [card.top + d, card.bottom - d] {
            assert!(open(y) <= own + 1, "{} at {y}, the card {own}", open(y));
        }
    }
}

/// A menu with more rows than its screen holds, half way down. Variables as
/// [`Dump`](crate::dump::Dump) reads them.
#[test]
#[ignore]
fn dump_long_menu() {
    let d = crate::dump::Dump::from_env((1280, 800));
    let palette = crate::palette::palette(d.ground_id("violet"));
    for (what, name) in [
        (Show::Menu(false), "menu"),
        (Show::Menu(true), "menu-video"),
        (Show::Tiles, "tiles"),
    ] {
        let video = matches!(what, Show::Menu(true));
        let mut bed = stage((1280, 800), 1.0);
        bed.ui = Frame::new(crate::theme::Ink::of(palette), false, false, 0.0);
        show(&mut bed, what);
        (0..LONG / 2).for_each(|_| _ = bed.go(Down));
        bed.settle();
        let ground = match video {
            true => Color4f::new(0.0, 0.0, 0.0, 0.0),
            false => bed.ui.card_face(1.0),
        };
        bed.surface.canvas().clear(ground);
        bed.frames(1);
        d.save(&mut bed.surface.clone(), &format!("sheet-{name}-half"));
    }
}

/// One that stays has Back for its only way out.
#[test]
fn a_press_outside_leaves_a_sheet_that_stays() {
    let mut bed = stage((1280, 800), 1.0);
    show(&mut bed, Show::Stays);
    assert!(bed.point(Point::new(20.0, 20.0), PointerKind::Press));
    assert!(bed.screen.show == Show::Stays);
    bed.pad(MenuEvent::Back);
    assert!(bed.screen.show == Show::Rows);
}

/// One that comes at once stands in full in its first frame, with the scrim, and the frame after its
/// last one has nothing of it.
#[test]
fn a_sheet_can_come_and_go_at_once() {
    let mut bed = stage((900, 700), 1.0);
    bed.screen.state_mut().show = Show::AtOnce;
    let first = Shot::of(&mut bed);
    bed.settle();
    let (rest, card) = (Shot::of(&mut bed), card(&mut bed));
    assert!(first.lines(card).eq(rest.lines(card)));
    assert!(first.at(2.0, 2.0) == rest.at(2.0, 2.0) && rest.at(2.0, 2.0)[3] > 0);
    bed.screen.state_mut().show = Show::Rows;
    assert_eq!(Shot::of(&mut bed).at(2.0, 2.0)[3], 0);
}

/// One with a speed of its own comes and leaves by that: its scrim says how far it is.
#[test]
fn a_sheet_goes_at_the_speed_it_is_given() {
    let mut bed = stage((900, 700), 1.0);
    bed.screen.state_mut().show = Show::Paced;
    let scrim = |bed: &mut _| f64::from(Shot::of(bed).at(2.0, 2.0)[3]);
    let first = scrim(&mut bed);
    bed.settle();
    let whole = scrim(&mut bed);
    let left = (-bed.dt / PACE).exp();
    assert!((first - whole * (1.0 - left)).abs() < 1.5, "{first}");
    bed.screen.state_mut().show = Show::Rows;
    let last = scrim(&mut bed);
    assert!((last - whole * left).abs() < 1.5, "{last} of {whole}");
}

/// Each row of a sheet lies far enough in for its focus plate, at the sides and at an end without
/// words, on a screen that is lower than the sheet too. The sheet keeps to its share of that.
#[test]
fn a_sheet_holds_the_plate_of_its_rows() {
    for (size, k) in [((900, 700), 0.75), ((900, 700), 1.35), ((390, 300), 1.0)] {
        let mut bed = stage(size, k);
        show(&mut bed, Show::Picker);
        let card = card(&mut bed);
        let tall = card.height() / bed.rect.height();
        assert!(tall < 0.901 && card.width() <= bed.rect.width(), "{card:?}");
        for dir in [Up, Down] {
            while is_move(bed.go(dir)) {}
            bed.settle();
            let plate = bed.screen.tree().plate_rect().unwrap().0;
            let out = PLATE_OUTSET * k as f32;
            let plate = plate.with_outset((out, out));
            assert!(card.contains(plate), "{plate:?} in {card:?} at {k}");
        }
    }
}

/// The rows of a sheet lie flush with its content's edges, in each shape, with a title and hints and
/// with neither. The plate is whole on the card in every frame of a step from one to the other, and an
/// untitled card keeps the rows' air above and below it.
#[test]
fn a_sheet_never_cuts_the_plate_of_its_content() {
    for (i, shape) in [Shape::Rows, Shape::Card]
        .into_iter()
        .cycle()
        .take(8)
        .enumerate()
    {
        let (k, bare) = ([0.75, 1.35][i / 2 % 2], i >= 4);
        let what = Show::Sheet {
            title: (!bare).then_some("Mouse mode"),
            tag: None,
            hints: match bare {
                true => Vec::new(),
                false => vec![Hint::new(HintKey::Back, "Cancel")],
            },
            size: (400.0, 120.0),
            shape,
            video: false,
        };
        let mut bed = stage((900, 700), k);
        show(&mut bed, what);
        let card = card(&mut bed);
        for dir in [Down, Up] {
            assert!(is_move(bed.go(dir)));
            for frame in 0..40 {
                crate::render::frame_begins();
                bed.frames(1);
                let cut = crate::render::cut_plates();
                assert!(cut.is_empty(), "{shape:?} at {k}, frame {frame}: {cut:?}");
            }
            let plate = crate::render::drawn()[0].plate;
            // A dp of slack for the half of its rim that the plate holds, and half a pixel for the
            // whole ones it stands on.
            let air = (Shape::Rows.inset() - f64::from(PLATE_OUTSET) - 1.0) * k - 0.5;
            let ends = [plate.top - card.top, card.bottom - plate.bottom].map(f64::from);
            assert!(
                !bare || ends.iter().all(|e| *e >= air),
                "{plate:?} in {card:?}"
            );
        }
    }
}

/// The shadow of the focus plate falls on the sheet alone: under its foot the screen looks the same
/// with the focus on any row.
#[test]
fn a_sheet_keeps_the_shadow_of_the_plate() {
    let mut bed = stage((390, 300), 1.0);
    show(&mut bed, Show::Picker);
    let card = card(&mut bed);
    let under = Rect::from_ltrb(card.left, card.bottom + 1.0, card.right, card.bottom + 9.0);
    while is_move(bed.go(Up)) {}
    bed.settle();
    let first = Shot::of(&mut bed);
    while is_move(bed.go(Down)) {}
    bed.settle();
    let last = Shot::of(&mut bed);
    assert!(first.brightest(under) > 0);
    assert!(first.lines(under).eq(last.lines(under)));
}

/// The card on top.
fn card(bed: &mut Stage_) -> Rect {
    bed.screen.tree().modal_rect().expect("a card")
}

/// A title wider than the card widens it as far as the screen's margins, and then wraps. Hints that
/// are too wide wrap too. The rows stand between them.
#[test]
fn a_sheets_words_never_leave_it() {
    let long = "A title far wider than any card this narrow screen could give it";
    let hint = "Press again to end";
    let shown = |size, title, hints: Vec<Hint>| {
        let mut bed = stage(size, 1.0);
        let what = Show::Sheet {
            title: Some(title),
            tag: Some(Tag::player(3)),
            hints,
            size: (200.0, 80.0),
            shape: Shape::Card,
            video: false,
        };
        show(&mut bed, what);
        crate::textprobe::begin();
        bed.frames(1);
        let runs = crate::textprobe::end();
        let under = |r: &&Run| r.text.starts_with("Press") || r.text == "Back";
        let mut hints: Vec<_> = runs
            .iter()
            .filter(under)
            .map(|r| Rect::from_ltrb(r.x0, r.y0, r.x1, r.y1))
            .collect();
        hints.sort_by(|a, b| a.top.total_cmp(&b.top));
        let rows = ["row 0", "row 1"].map(|id| bed.place(id));
        (card(&mut bed), TITLE.with_borrow(Clone::clone), hints, rows)
    };
    let hints = || {
        vec![
            Hint::new(HintKey::Confirm, hint),
            Hint::new(HintKey::Back, "Back"),
        ]
    };
    let (card, title, keys, rows) = shown((400, 500), long, hints());
    let lines: Vec<&str> = title.iter().map(|(l, _)| l.as_str()).collect();
    assert!(lines.len() > 1 && lines.join(" ") == long, "{lines:?}");
    for (_, r) in &title {
        assert!(card.contains(*r) && r.bottom <= rows[0].top, "{r:?}");
    }
    assert!(keys
        .iter()
        .all(|r| card.contains(*r) && r.top >= rows[1].top));
    let (one, title, _, _) = shown((900, 500), long, hints());
    assert!(title.len() == 1 && one.width() > card.width());
    let (narrow, _, keys, rows) = shown((900, 500), "Mode", hints());
    assert_eq!(narrow.width(), 200.0);
    assert!(
        keys[1].top > keys[0].bottom && keys[0].top >= rows[1].top,
        "{keys:?}"
    );
}

/// A press on a hint is one of its key, in each row of them. Beside a hint it is for nothing.
#[test]
fn a_press_on_a_hint_is_its_key() {
    for (size, k) in [((400, 500), 1.0), ((800, 1000), 2.0)] {
        let mut bed = stage(size, k);
        let hints = [
            (HintKey::Confirm, "Press again to end"),
            (HintKey::Tertiary, "Close"),
            (HintKey::Back, "Back"),
        ];
        let what = Show::Sheet {
            title: Some("Mode"),
            tag: None,
            hints: hints.map(|(key, label)| Hint::new(key, label)).to_vec(),
            size: (240.0, 80.0),
            shape: Shape::Card,
            video: false,
        };
        show(&mut bed, what);
        crate::textprobe::begin();
        bed.frames(1);
        let runs = crate::textprobe::end();
        let mut lines = Vec::new();
        for (key, label) in hints {
            let r = runs.iter().find(|r| r.text == label).expect("the hint");
            let mid = Point::new((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0);
            lines.push(mid.y);
            assert!(bed.point(mid, PointerKind::Press));
            assert_eq!(bed.screen.state_mut().pressed.pop(), Some(key));
            bed.point(mid, PointerKind::Release);
        }
        assert!(lines[0] < lines[2], "two rows: {lines:?}");
        // A target is higher than its row, so between two rows the lower one's lies over the other's.
        let back = runs.iter().find(|r| r.text == "Back").expect("the hint");
        let between = Point::new((back.x0 + back.x1) / 2.0, (lines[0] + lines[2]) / 2.0);
        bed.point(between, PointerKind::Press);
        assert_eq!(bed.screen.state_mut().pressed.pop(), Some(HintKey::Back));
        bed.point(between, PointerKind::Release);
        let card = card(&mut bed);
        let beside = Point::new(card.right - 4.0, lines[2]);
        assert!(bed.point(beside, PointerKind::Press));
        assert!(bed.screen.pressed.is_empty() && bed.screen.show != Show::Rows);
    }
}

/// A sheet dims what it lies over, on the whole surface, and is dark on a pale palette with light
/// words. Over video it dims nothing and stands at the foot.
#[test]
fn a_sheet_lies_over_all() {
    let mut bed = stage((900, 700), 1.0);
    let paper = crate::theme::Ink::of(crate::palette::palette("paper"));
    bed.ui = Frame::new(paper, false, false, 0.0);
    bed.rect = Rect::from_ltrb(40.0, 60.0, 860.0, 640.0);
    show(&mut bed, sheet(Shape::Card, false));
    let on = card(&mut bed);
    let shot = Shot::of(&mut bed);
    assert_eq!(shot.at(2.0, 2.0)[3], 153, "the veil: 0.60");
    let face = shot.at(on.left + 4.0, on.center_y());
    assert!(face[3] > 235 && face[1] < 60, "{face:?}");
    let title = TITLE.with_borrow(|t| t[0].1);
    assert!(shot.brightest(title) > 230);
    bed.pad(MenuEvent::Back);
    bed.frames(4);
    let left = Shot::of(&mut bed).at(2.0, 2.0)[3];
    assert!(left > 5 && left < 150, "{left}: it fades out");
    bed.settle();
    show(&mut bed, sheet(Shape::Rows, true));
    assert_eq!(Shot::of(&mut bed).at(2.0, 2.0)[3], 0);
    let on = card(&mut bed);
    assert_eq!(bed.rect.bottom - on.bottom, 16.0);
}

/// A sheet comes and goes by the rules, however it stands and wherever it is in that. So does the
/// plate, which passes from the row it was on to the sheet's and back.
#[test]
fn a_sheet_comes_and_goes_by_the_rules() {
    for (k, reduced) in [(1.35, false), (1.0, true)] {
        let mut bed = stage((1200, 800), k);
        bed.dt = DT;
        bed.ui = Frame::new(bed.ui.ink, reduced, false, 0.0);
        bed.settle();
        let mut rules = Rules::new(k, reduced, 0.5);
        crate::textprobe::set_bare(true);
        let mut walk = |bed: &mut Stage_, to: Show, ms: usize| {
            rules.acted();
            bed.screen.state_mut().show = to;
            (0..ms).for_each(|_| bed.frame_by(&mut rules));
        };
        let all = [
            Show::Picker,
            sheet(Shape::Card, false),
            sheet(Shape::Rows, true),
        ];
        for over in all {
            walk(&mut bed, over.clone(), 700);
            walk(&mut bed, Show::Rows, 90);
            walk(&mut bed, over, 60);
            walk(&mut bed, Show::Rows, 900);
        }
        crate::textprobe::set_bare(false);
        assert!(!bed.screen.tree().animating());
    }
}

/// A notice says its words, in the middle of the screen, and its buttons are what focus is on. A
/// line that wraps moves them down.
#[test]
fn a_notice_offers_its_buttons() {
    let long = "The host didn't answer. Check that it is awake, on this network, and that \
                nothing between the two blocks the ports it listens on.";
    let mut tops = Vec::new();
    for line in ["The host didn't answer.", long] {
        let mut bed = stage((400, 600), 1.0);
        let buttons = vec!["Retry", "Cancel"];
        let mark = Lead::Mark(icons::CHEVRON_DOWN);
        let what = Show::Notice(mark, "Couldn't load the library", line, buttons);
        bed.screen.state_mut().then = what.clone();
        show(&mut bed, what);
        assert_eq!(bed.spoken().as_deref(), Some("Retry"));
        let retry = bed.screen.tree().focused().unwrap().1;
        assert_eq!(retry.height(), 38.0);
        assert!(is_move(bed.go(Right)) && refused(bed.go(Right)) && refused(bed.go(Down)));
        bed.pad(MenuEvent::Confirm);
        bed.point(retry.center(), PointerKind::Press);
        assert_eq!(bed.screen.picked, ["1", "0"]);
        tops.push(retry.top);
        crate::textprobe::begin();
        bed.settle();
        bed.frames(1);
        let runs = crate::textprobe::end();
        assert!(!runs.is_empty());
    }
    // The block grows by a line or more, half of it above the middle.
    assert!(
        tops[1] - tops[0] >= Type::BODY.size as f32 / 2.0,
        "{tops:?}"
    );
}

/// A spinner whose words have no room stands alone. With room its line stands under it.
#[test]
fn a_spinner_short_of_room_stands_alone() {
    let words = |high: i32| {
        let mut bed = stage((400, high), 1.0);
        let what = Show::Notice(Lead::Spinner, "", "Loading library…", Vec::new());
        bed.screen.state_mut().show = what;
        bed.frames(60);
        assert!(bed.screen.moves(), "it spins");
        crate::textprobe::begin();
        bed.frames(1);
        crate::textprobe::end().len()
    };
    assert_eq!((words(64), words(120)), (0, 1));
}

/// Alone on a screen a notice stands as the shell's takeover does.
#[test]
fn a_notice_alone_on_a_screen_stands_as_a_takeover() {
    let line = "Waiting for the host to answer.";
    for (lead, title) in [
        (Lead::None, ""),
        (Lead::None, "Waking Desk"),
        (Lead::Spinner, "Waking Desk"),
    ] {
        let mut bed = stage((900, 600), 1.25);
        bed.screen.state_mut().show = Show::Alone(lead, title, line, true);
        bed.frames(60);
        let new = Shot::of(&mut bed);
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 600)).unwrap();
        let n = notice::Notice {
            lead,
            title,
            line,
            buttons: &[],
        };
        let (fonts, area) = (crate::theme::test_fonts(&[]), Rect::from_wh(900.0, 600.0));
        let canvas = surface.canvas();
        notice::draw(
            canvas,
            &bed.ui,
            &fonts,
            &n,
            Stand::Screen,
            area,
            bed.k,
            bed.t,
        );
        assert_eq!(new.off(&Shot::read(&mut surface), area), 0, "{title:?}");
        assert!(new.brightest(area) > 100);
    }
}

/// Without a fade of its own a notice is whole in the frame it comes, for a card that fades as one.
#[test]
fn a_notice_can_come_whole() {
    let whole = [true, false].map(|fades| {
        let mut bed = stage((900, 600), 1.25);
        bed.screen.state_mut().show = Show::Alone(Lead::None, "Waking Desk", "", fades);
        bed.frames(1);
        let title = Rect::from_ltrb(300.0, 200.0, 600.0, 400.0);
        let first = Shot::of(&mut bed).brightest(title);
        bed.frames(60);
        first == Shot::of(&mut bed).brightest(title)
    });
    assert_eq!(whole, [false, true]);
}

/// A notice fades in and out by the rules, and a pill's switch glides with its plate standing.
#[test]
fn a_notice_and_a_switch_move_by_the_rules() {
    let mut bed = stage((1200, 800), 1.35);
    bed.dt = DT;
    let mut rules = Rules::new(1.35, false, 0.5);
    let notice = Show::Notice(Lead::None, "No games", "Add one", vec!["Add"]);
    crate::textprobe::set_bare(true);
    let steps = [
        (notice.clone(), 600),
        (Show::Rows, 80),
        (notice, 600),
        (Show::Switch(false), 700),
        (Show::Switch(true), 60),
        (Show::Switch(false), 500),
    ];
    for (to, ms) in steps {
        rules.acted();
        bed.screen.state_mut().show = to;
        (0..ms).for_each(|_| bed.frame_by(&mut rules));
    }
    crate::textprobe::set_bare(false);
}

/// A screen hears which button of a notice has focus.
#[test]
fn a_notice_tells_which_button_has_focus() {
    let mut bed = stage((600, 300), 1.0);
    let buttons = vec!["Add", "Close"];
    show(&mut bed, Show::Notice(Lead::None, "No games", "", buttons));
    assert_eq!(bed.screen.on, Some(0));
    bed.go(Right);
    assert_eq!(bed.screen.on, Some(1));
}

/// A pill takes what its painter measures and has a plate of its own shape. OK, a click or a tap
/// presses it, and the switch in it glides to the other side.
#[test]
fn a_pill_is_pressed_and_its_switch_glides() {
    let mut bed = stage((600, 300), 1.0);
    bed.screen.state_mut().then = Show::Switch(true);
    show(&mut bed, Show::Switch(false));
    let on = bed.place("remember");
    let old = crate::widgets::Pill::new(Size::Own(44.0), Look::Quiet, "Remember")
        .trail(crate::widgets::Trail::Switch(0.0));
    let wide = old.measure(&crate::theme::test_fonts(&[]), 1.0) as f32;
    assert!((on.width() - wide).abs() < 1.0, "{on:?} for {wide}");
    assert_eq!(on.height(), 44.0);
    let plate = bed.screen.tree().plate_rect().unwrap();
    assert_eq!((plate.0, plate.1), (on, 22.0));
    let off = Shot::of(&mut bed);
    bed.pad(MenuEvent::Confirm);
    bed.settle();
    let switched = Shot::of(&mut bed);
    bed.screen.state_mut().show = Show::Switch(false);
    bed.frames(3);
    let half = Shot::of(&mut bed);
    let knob = Rect::from_ltrb(on.right - 60.0, on.top, on.right, on.bottom);
    assert!(!half.same(&off, knob) && !half.same(&switched, knob));
    bed.settle();
    assert!(Shot::of(&mut bed).same(&off, knob));
    bed.point(on.center(), PointerKind::Press);
    assert!(bed.screen.show == Show::Switch(true));
}
