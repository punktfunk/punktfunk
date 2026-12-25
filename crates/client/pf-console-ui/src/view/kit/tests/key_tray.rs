//! A tray of named keys over a row that shows what was picked, as the combo editor and a shortcut
//! have it.

use super::*;
use crate::view::kit::{named, KeyTray, Named};
use crate::widgets::TRAY_PAD;
use pf_client_core::overlay_actions::{key_legend, KEY_GRID};
use skia_safe::Contains;

/// A pad's buttons as a shortcut lists them.
const PAD: [&[&str]; 5] = [
    &["a", "b", "x", "y"],
    &["lb", "rb", "ls", "rs"],
    &["up", "down", "left", "right"],
    &["select", "start", "guide", "touchpad"],
    &["misc1", "misc2", "paddle1", "paddle2", "paddle3", "paddle4"],
];

struct Combo {
    keys: Named,
    picked: Vec<&'static str>,
    open: bool,
    at: Option<String>,
}

enum Did {
    Open,
    Picked(&'static str),
    Close,
}

impl ScreenState for Combo {
    type Msg = Did;

    fn step(&mut self, msg: Did, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Did::Open => self.open = true,
            Did::Picked(key) => self.picked.push(key),
            Did::Close => self.open = false,
        }
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        "Combo".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

#[component]
fn Keys(keys: Named, picked: Vec<&'static str>, open: bool, at: Option<String>) -> Element {
    let row = RowSpec::field("Keys", picked.join(" + "), "None");
    rsx! {
        List { rows: vec![row], onpick: |_| send(Did::Open) }
        if open {
            KeyTray {
                keys,
                chosen: picked,
                at,
                onpick: |key| send(Did::Picked(key)),
                onclose: |_| send(Did::Close),
            }
        }
    }
}

impl Drawn for Combo {
    type Props = KeysProps;
    const COMPONENT: fn(KeysProps) -> Element = Keys;

    fn props(&self, _: &Ctx) -> KeysProps {
        KeysProps {
            keys: self.keys.clone(),
            picked: self.picked.clone(),
            open: self.open,
            at: self.at.clone(),
        }
    }
}

/// The screen `wide` dp wide with its tray up, focus on the key called `at`.
fn tray(keys: Named, at: Option<&str>, wide: i32, k: i32) -> Testbed<Hosted<Combo>> {
    let combo = Combo {
        keys,
        picked: Vec::new(),
        open: false,
        at: at.map(String::from),
    };
    let mut bed = Testbed::new(Hosted::of(combo), &[]);
    let size = (wide * k, 800 * k);
    bed.surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
    (bed.rect, bed.k) = (Rect::from_wh(size.0 as f32, size.1 as f32), k.into());
    bed.ui = violet();
    bed.settle();
    bed.pad(MenuEvent::Confirm);
    bed.settle();
    bed
}

/// Left and Right go to the key beside, Up and Down to the nearest one in the row above or below, and
/// past an edge a step is refused. Every key is on the plate, also on a screen narrower than a row.
#[test]
fn it_walks_as_a_keyboard() {
    let all = [
        (named(&KEY_GRID, key_legend), &KEY_GRID[..], 1280, 1),
        (named(&KEY_GRID, key_legend), &KEY_GRID, 390, 2),
        (named(&PAD, str::to_uppercase), &PAD, 1280, 1),
    ];
    for (keys, grid, wide, k) in all {
        let mut bed = tray(keys, None, wide, k);
        let pad = (TRAY_PAD * f64::from(k)) as f32 - 1.0;
        let plate = bed.screen.tree().modal_rect().unwrap();
        let mut row = |row: &&[&str]| -> Vec<Rect> {
            (row.iter().map(|key| bed.place(&format!("key {key}")))).collect()
        };
        let places: Vec<_> = grid.iter().map(&mut row).collect();
        let keys = (0..grid.len()).flat_map(|r| (0..grid[r].len()).map(move |c| (r, c)));
        for ((r, c), dir) in keys.flat_map(|key| [Up, Down, Left, Right].map(|dir| (key, dir))) {
            let (name, at) = (grid[r][c], places[r][c]);
            assert!(plate.with_inset((pad, pad)).contains(at), "{name}: {at:?}");
            let off = |key: &Rect| (key.center_x() - at.center_x()).abs();
            let near = |r: usize| {
                let row = places.get(r)?.iter();
                row.min_by(|a, b| off(a).total_cmp(&off(b))).copied()
            };
            let to = match dir {
                Up => r.checked_sub(1).and_then(near),
                Down => near(r + 1),
                Left => c.checked_sub(1).map(|c| places[r][c]),
                Right => places[r].get(c + 1).copied(),
            };
            let id = format!("key {name}");
            assert!(bed.screen.tree().focus_on(&id, &mut |_, _| false));
            assert_eq!(is_move(bed.go(dir)), to.is_some(), "{dir:?} from {name}");
            let on = bed.focus().unwrap();
            let (on, to) = (bed.place(&on), to.unwrap_or(at));
            // Right between two keys it may go to either.
            let tie = matches!(dir, Up | Down) && (off(&on) - off(&to)).abs() <= k as f32;
            assert!(on == to || on.top == to.top && tie, "{dir:?} from {name}");
        }
    }
}

/// It opens on the key that is in use, else on the first. OK, a click or a tap picks a key, which
/// flashes, and a key in use is washed in the accent. Y, Back and a press outside of it close it, and
/// focus goes back to the row.
#[test]
fn a_key_is_picked_and_the_tray_closes() {
    let keys = || named(&KEY_GRID, key_legend);
    let mut bed = tray(keys(), Some("a"), 1280, 1);
    assert_eq!(bed.focus().as_deref(), Some("key a"));
    assert!(
        bed.screen.tree().plate_rect().is_none(),
        "its face shows it"
    );
    let at = |bed: &mut Testbed<Hosted<Combo>>, name: &str| {
        let r = bed.place(&format!("key {name}"));
        (r.left + 5.0, r.center_y())
    };
    let (a, s, d) = (at(&mut bed, "a"), at(&mut bed, "s"), at(&mut bed, "d"));
    bed.pad(MenuEvent::Confirm);
    let flash = Shot::of(&mut bed);
    bed.settle();
    let shot = Shot::of(&mut bed);
    let red = |shot: &Shot, at: (f32, f32)| shot.at(at.0, at.1)[2];
    assert!(red(&flash, a) > red(&shot, a) + 10, "a press flashes");
    bed.go(Right);
    bed.pad(MenuEvent::Confirm);
    let key = bed.place("key d").center();
    bed.point(key, PointerKind::Press);
    bed.settle();
    assert_eq!(bed.screen.picked, ["a", "s", "d"]);

    let shot = Shot::of(&mut bed);
    let f = at(&mut bed, "f");
    let [a, s, d, f] = [a, s, d, f].map(|(x, y)| shot.at(x, y));
    assert!(
        a == s && s != d && d != f && f != s,
        "{a:?} {s:?} {d:?} {f:?}"
    );

    for closes in [Some(MenuEvent::Secondary), Some(MenuEvent::Back), None] {
        match closes {
            Some(ev) => _ = bed.pad(ev),
            None => _ = bed.point(Point::new(640.0, 300.0), PointerKind::Press),
        }
        assert!(!bed.screen.open, "{closes:?}");
        bed.settle();
        assert_eq!(bed.focus().as_deref(), Some("#0"));
        bed.pad(MenuEvent::Confirm);
        bed.settle();
        assert!(bed.screen.open && bed.pad(MenuEvent::Tertiary).is_none());
    }
    let mut bed = tray(keys(), Some("not a key"), 1280, 1);
    assert_eq!(bed.focus().as_deref(), Some("key escape"));
}

/// A press on the tray that is on no key closes it. A hover and a wheel do nothing
/// there, on a key or beside it.
#[test]
fn a_press_between_two_keys_closes_the_tray() {
    let mut bed = tray(named(&PAD, str::to_uppercase), None, 1280, 1);
    let (a, b) = (bed.place("key a"), bed.place("key b"));
    let plate = bed.screen.tree().modal_rect().unwrap();
    let between = Point::new((a.right + b.left) / 2.0, a.center_y());
    let corner = Point::new(plate.left + 6.0, plate.bottom - 6.0);
    let wheel = PointerKind::Scroll { up: false };
    for (at, kind) in [b.center(), between, corner]
        .into_iter()
        .flat_map(|at| [(at, PointerKind::Move), (at, wheel)])
    {
        assert!(bed.point(at, kind), "it is on the tray");
        assert!(bed.screen.open && bed.screen.picked.is_empty(), "{kind:?}");
        assert_eq!(bed.focus().as_deref(), Some("key a"));
    }
    for at in [between, corner] {
        assert!(bed.point(at, PointerKind::Press));
        assert!(!bed.screen.open && bed.screen.picked.is_empty(), "{at:?}");
        bed.settle();
        assert_eq!(bed.focus().as_deref(), Some("#0"));
        bed.pad(MenuEvent::Confirm);
        bed.settle();
    }
}
