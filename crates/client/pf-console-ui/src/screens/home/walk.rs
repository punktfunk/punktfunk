//! Home walked through a script of inputs in steps of a millisecond, against the rules that the
//! motion of every screen keeps ([`crate::motionprobe`]) and two of its own: the page goes with a
//! finger, and focus is where the page comes to rest.

use super::state::verb_id;
use super::view::GAMES;
use super::*;
use crate::motionprobe::{Drew, Rules, DT};
use crate::pointer::{Pointer, PointerKind, Touch};
use crate::screens::library::PAGE;
use crate::screens::{Raw, ScreenView};
use crate::theme::Frame;
use crate::LibraryGame;
use pf_client_core::console::{PointerButton, PointerInput};
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use pf_client_core::trust::Settings;
use skia_safe::Rect;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
enum Act {
    Pad(MenuEvent),
    Hosts(usize),
    /// The pointer on the middle of what is called this.
    At(&'static str, PointerKind),
    /// A finger down on the middle of what is called this, its ways in design units and the
    /// seconds each takes, and then up.
    Finger(&'static str, Vec<(f64, f64, f64)>),
}

impl HomeScreen {
    /// What the frame drew. The verbs are the focused card's: another card's are other ones.
    fn drew(&mut self) -> Vec<Drew> {
        let key = self.key();
        let all = self.tree().stand().into_iter();
        // The room of the games moves up where a tile has no verbs. It has no games either.
        all.filter(|(_, called, ..)| called != GAMES)
            .map(
                |(node, called, rect, opacity)| match called.strip_prefix('\0') {
                    Some(verb) if verb.starts_with("verb") => {
                        (format!("{verb} {key}"), rect, opacity)
                    }
                    _ => (format!("{node} {called}"), rect, opacity),
                },
            )
            .collect()
    }

    /// What the plate goes to: its name and where it is.
    fn on(&mut self) -> Option<(String, Rect)> {
        let key = self.key();
        let (name, at) = self.tree().focused()?;
        Some((format!("{name} {key}"), at))
    }

    fn place(&mut self, name: &str) -> Option<Rect> {
        if name == "games" {
            return Some(self.shelf_rect());
        }
        let name = match name.strip_prefix("verb") {
            Some(i) => verb_id(i.parse().unwrap()),
            None => name.to_string(),
        };
        self.tree().rect(&name)
    }

    fn plate_busy(&mut self) -> bool {
        self.tree().plate_busy()
    }

    fn still(&mut self) -> bool {
        !self.tree().animating()
    }

    fn key(&mut self) -> String {
        self.key.clone().unwrap_or_default()
    }

    /// Where the games start, while they are drawn, and where they do with the page at its start.
    fn games_top(&mut self) -> Option<(Rect, f32)> {
        self.key.as_ref().filter(|key| *key == "b")?;
        let room = self.shelf_rect();
        let by = self.peek().offset(PAGE)?;
        let top = Rect::from_xywh(room.left, room.top, room.width(), 1.0);
        Some((top, room.top + by))
    }
}

fn host(key: &str) -> HostRow {
    HostRow {
        fp_hex: "ab".into(),
        paired: true,
        saved: true,
        online: true,
        ..HostRow::fixture(key, key)
    }
}

fn script() -> Vec<(Act, f64)> {
    use Act::*;
    use MenuDir::{Down, Left, Right, Up};
    use MenuEvent::{Back, JumpBack, JumpForward, Move};
    let hover = PointerKind::Move;
    vec![
        // While the cards arrive: a host, a step, and the verbs.
        (Hosts(0), 0.1),
        (Hosts(1), 0.1),
        (Pad(Move(Right)), 0.1),
        (Pad(Move(Down)), 0.1),
        (Hosts(0), 0.9),
        (Pad(Move(Up)), 0.6),
        (Pad(Move(Right)), 0.05),
        (Pad(Move(Down)), 0.6),
        (Pad(Move(Right)), 0.6),
        (Pad(Move(Up)), 0.6),
        // Down and up again while the page slides.
        (Pad(Move(Down)), 0.05),
        (Pad(Move(Down)), 0.7),
        (Pad(Move(Up)), 0.12),
        (Pad(Move(Down)), 0.12),
        (Pad(Back), 0.7),
        // Quick steps, one back in the middle of them, and a jump to each end.
        (Pad(Move(Right)), 0.05),
        (Pad(Move(Right)), 0.05),
        (Pad(Move(Left)), 0.05),
        (Pad(Move(Right)), 0.7),
        (Pad(JumpForward), 0.7),
        (Pad(JumpForward), 0.7),
        (Pad(Move(Right)), 0.6),
        (Pad(JumpBack), 0.7),
        (Pad(Move(Left)), 0.6),
        (Pad(Move(Right)), 0.7),
        // One comes in front, one goes from there, the one with focus goes, and all come back.
        (Hosts(1), 0.7),
        (Hosts(2), 0.7),
        (Hosts(3), 0.7),
        (Hosts(0), 0.7),
        (Pad(Move(Down)), 0.6),
        (Hosts(1), 0.7),
        (Hosts(0), 0.7),
        (Pad(JumpForward), 0.1),
        (Hosts(1), 0.7),
        (Hosts(0), 0.7),
        (Pad(JumpBack), 0.7),
        (At("c", hover), 0.7),
        (At("d", PointerKind::Press), 0.7),
        (At("d", PointerKind::Scroll { up: true }), 0.05),
        (At("d", PointerKind::Scroll { up: true }), 0.7),
        (At("games", hover), 0.8),
        (Pad(Back), 0.7),
    ]
}

/// What a finger does to the row and to the games.
fn touches() -> Vec<(Act, f64)> {
    use Act::*;
    vec![
        // A slow drag, and one that turns round.
        (Finger("b", vec![(-300.0, 0.0, 0.6), (0.0, 0.0, 0.2)]), 1.0),
        (
            Finger(
                "b",
                vec![(-260.0, 0.0, 0.3), (360.0, 0.0, 0.4), (0.0, 0.0, 0.15)],
            ),
            1.0,
        ),
        // Flings, one of them into the end, and one back.
        (Finger("b", vec![(-120.0, 0.0, 0.1)]), 1.2),
        (Finger("d", vec![(-400.0, 0.0, 0.15)]), 1.2),
        (Finger("e", vec![(-400.0, 0.0, 0.12)]), 1.2),
        (Finger("e", vec![(500.0, 0.0, 0.15)]), 0.12),
        // Caught in flight.
        (Finger("d", vec![(0.0, 0.0, 0.05)]), 1.0),
        // By the verbs under it.
        (Finger("verb0", vec![(-200.0, 0.0, 0.2)]), 0.9),
        // Held while a step still glides.
        (Pad(MenuEvent::Move(MenuDir::Right)), 0.08),
        (Finger("d", vec![(200.0, 0.0, 0.3)]), 1.2),
        (Finger("b", vec![(900.0, 0.0, 0.5)]), 1.2),
        (Pad(MenuEvent::Move(MenuDir::Right)), 0.7),
        // Down to the games, and out of them by a drag past their top.
        (Pad(MenuEvent::Move(MenuDir::Down)), 0.6),
        (Pad(MenuEvent::Move(MenuDir::Down)), 0.8),
        (Finger("games", vec![(0.0, 260.0, 0.3)]), 1.2),
        (Pad(MenuEvent::Move(MenuDir::Right)), 0.7),
        (Pad(MenuEvent::JumpBack), 0.7),
        (Pad(MenuEvent::Move(MenuDir::Right)), 1.0),
        // From the row over the games and back, slowly.
        (
            Finger(
                "b",
                vec![(0.0, -300.0, 0.8), (0.0, 0.0, 0.1), (0.0, 300.0, 0.8)],
            ),
            0.8,
        ),
        // Let go before it turns, and after.
        (Finger("b", vec![(0.0, -30.0, 0.3), (0.0, 0.0, 0.2)]), 0.8),
        (Finger("b", vec![(0.0, -180.0, 0.3), (0.0, 0.0, 0.2)]), 0.8),
        (Pad(MenuEvent::Back), 0.8),
        // By a verb, which keeps focus where the page comes back.
        (Pad(MenuEvent::Move(MenuDir::Down)), 0.6),
        (
            Finger("verb1", vec![(0.0, -90.0, 0.2), (0.0, 60.0, 0.2)]),
            0.8,
        ),
        // Flings up and back to the top, the last one with the row to come.
        (Finger("games", vec![(0.0, -150.0, 0.1)]), 0.3),
        (Finger("games", vec![(0.0, -250.0, 0.12)]), 1.0),
        (Finger("games", vec![(0.0, 250.0, 0.1)]), 0.6),
        (Finger("games", vec![(0.0, 250.0, 0.1)]), 1.2),
        (Finger("games", vec![(0.0, 250.0, 0.1)]), 0.05),
        // Landing on it while it still comes, and once more the other way.
        (Finger("games", vec![(0.0, -200.0, 0.2)]), 0.05),
        (
            Finger("games", vec![(0.0, 90.0, 0.15), (0.0, -60.0, 0.1)]),
            1.0,
        ),
        (Pad(MenuEvent::Back), 0.8),
        // While the page still slides by the pad.
        (Pad(MenuEvent::Move(MenuDir::Down)), 0.1),
        (Pad(MenuEvent::Move(MenuDir::Down)), 0.08),
        (Finger("games", vec![(0.0, 150.0, 0.25)]), 0.8),
        // Along the games, and up from a card with no games under it.
        (Finger("games", vec![(-200.0, 0.0, 0.2)]), 0.8),
        (Pad(MenuEvent::Move(MenuDir::Right)), 0.7),
        (Finger("c", vec![(0.0, -200.0, 0.3)]), 0.8),
    ]
}

/// What the walk calls the games as they were laid out, wherever they are scrolled to.
const GAMES_TOP: &str = "the games";

/// The size of a frame in design units, its scale, and Reduce Motion. `titles` games stand under the
/// hosts, and `jolt` is the most a side changes its speed by ([`Rules`]).
#[derive(Clone, Copy, Debug)]
struct Room {
    size: (f64, f64),
    k: f64,
    reduce: bool,
    titles: usize,
    jolt: f32,
}

/// As a finger moves: it starts and stops at once.
const BY_HAND: Room = Room {
    size: (1280.0, 720.0),
    k: 1.0,
    reduce: false,
    titles: 24,
    jolt: 3.5,
};

/// Which rule was broken: after which act, by what, when, and by how much.
type Broken = Vec<(usize, String, f64, f32)>;

/// The finger's place in each frame of its drag.
fn finger(from: (f32, f32), ways: &[(f64, f64, f64)], k: f64) -> Vec<PointerInput> {
    let ((mut x, mut y), button) = (from, PointerButton::Primary);
    let mut all = vec![PointerInput::Down {
        x,
        y,
        button,
        touch: true,
    }];
    for (dx, dy, over) in ways {
        let steps = (over / DT).round().max(1.0);
        for _ in 0..steps as usize {
            x += (dx * k / steps) as f32;
            y += (dy * k / steps) as f32;
            all.push(PointerInput::Move { x, y });
        }
    }
    all.push(PointerInput::Up { x, y, button });
    all
}

/// Goes through `acts`, each followed by its wait, and lists what breaks a rule.
fn walk(s: &mut HomeScreen, room: Room, acts: &[(Act, f64)]) -> Broken {
    crate::screens::settings::tests::fake_home();
    let fonts = crate::theme::test_fonts(&[]);
    let named = |keys: &[&str]| -> Vec<HostRow> { keys.iter().map(|k| host(k)).collect() };
    let sets = [
        named(&["a", "b", "c", "d", "e", "f"]),
        named(&["x", "a", "b", "c", "d", "e", "f"]),
        named(&["b", "c", "d", "e", "f"]),
        named(&["c", "d", "e", "f"]),
    ];
    let mut settings = Settings::default();
    let library = crate::library::LibraryShared::default();
    let games = (0..room.titles).map(|i| LibraryGame {
        id: format!("{i}"),
        title: format!("Game {i}"),
        store: "steam".into(),
        ..Default::default()
    });
    library.set_games(&library.req(), games.collect());
    let Room {
        size, k, reduce, ..
    } = room;
    let ink = Frame::default().ink;
    let mut ui = Frame::new(ink, reduce, false, 0.0);
    let (w, h) = ((size.0 * k) as f32, (size.1 * k) as f32);
    let rect = Rect::from_ltrb(0.0, (64.0 * k) as f32, w, h - (40.0 * k) as f32);
    let canvas = skia_safe::utils::new_null_canvas();
    let (mut hosts, mut t, mut touch) = (0, 0.0, Touch::default());
    let mut broken = Broken::new();
    let mut rules = Rules::new(k, reduce, room.jolt);
    for (i, (act, wait)) in acts.iter().enumerate() {
        let drag = match act {
            Act::Finger(on, ways) => {
                let mut at = s.place(on).unwrap_or(rect);
                at.bottom = at.bottom.min(rect.bottom).max(at.top);
                let at = at.center();
                let at = (at.x.clamp(40.0, w - 40.0), at.y.clamp(rect.top, h - 60.0));
                finger(at, ways, k)
            }
            _ => Vec::new(),
        };
        let (mut still, key) = (false, s.key());
        let y = |f: usize| match drag.get(f) {
            Some(PointerInput::Down { y, .. } | PointerInput::Move { y, .. }) => Some(*y),
            _ => None,
        };
        for f in 0..drag.len() + (wait / DT) as usize {
            t += DT;
            if let (Act::Hosts(i), 0) = (act, f) {
                hosts = *i;
            }
            let mut ctx = Ctx {
                hosts: &sets[hosts],
                ui: &ui,
                t,
                ..Ctx::test(&mut settings, &library)
            };
            let mut fx = Outbox::default();
            match act {
                Act::Pad(ev) if f == 0 => drop(s.menu(*ev, &mut ctx, &mut fx)),
                Act::At(on, kind) if f == 0 => {
                    let mut at = s.place(on).expect("it was drawn");
                    at.bottom = at.bottom.min(rect.bottom);
                    let at = at.center();
                    let p = Pointer {
                        x: f64::from(at.x.min(w - 4.0)),
                        y: f64::from(at.y),
                        kind: *kind,
                    };
                    s.pointer(p, &mut ctx, &mut fx);
                }
                _ => {}
            }
            if let Some(input) = drag.get(f) {
                touch.feed(*input, k, t, |p| match p.kind {
                    PointerKind::PanStart { .. }
                    | PointerKind::Pan { .. }
                    | PointerKind::Fling { .. } => s.raw(Raw::Finger(p), &mut ctx, &mut fx),
                    _ => s.pointer(p, &mut ctx, &mut fx),
                });
            }
            crate::render::frame_begins();
            s.render(&canvas, rect, k, DT, &fonts, &mut ctx);
            let mut say = |what: String, by: f32| broken.push((i, what, f as f64 * DT, by));
            let mut now = s.drew();
            let games_top = s.games_top();
            now.extend(games_top.map(|(top, _)| (GAMES_TOP.into(), top, 1.0)));
            // The page goes with a finger, as far and that way. Pulled past its top it lags.
            let games = |rules: &Rules| Some(rules.last(GAMES_TOP)?.top);
            let before = games(&rules);
            for (what, by) in rules.frame(now) {
                say(what, by);
            }
            if let (Some((at, home)), Some(before)) = (games_top, before) {
                let top = at.top;
                let finger = (y(f), f.checked_sub(1).and_then(y), y(0));
                if let (Some(to), Some(from), Some(down)) = finger {
                    let (by, went) = (top - before, to - from);
                    let lags = top > home && (0.0..=1.0).contains(&(by / went));
                    let slop = (12.5 * k) as f32;
                    if (from - down).abs() > slop && !lags && (by - went).abs() > 0.02 {
                        say("the page leaves the finger".into(), by - went);
                    }
                }
            }

            // The plate stays on what it came to rest on for as long as that has focus.
            if f == 0 && !matches!(act, Act::Finger(..)) {
                rules.acted();
            }
            if let Some((what, by)) = rules.plate(s.on(), s.plate_busy()) {
                say(what, by);
            }

            still = s.still();
            ui = crate::theme::Frame::new(ink, reduce, false, 0.0);
        }
        // What rests stands on whole pixels.
        if still {
            let own = |n: &str| !n.starts_with("plate") && !n.starts_with("the ");
            for (what, by) in rules.rest(own) {
                broken.push((i, what, *wait, by));
            }
        }
        if drag.len() > 1 && (y(0) != y(drag.len() - 2)) && key != s.key() {
            broken.push((i, "the row went sideways".into(), *wait, 0.0));
        }
        // Focus is where the page came to rest.
        let at = s.on().map(|on| on.1.center_y());
        if let Some(at) = at.filter(|at| still && !(rect.top..=rect.bottom).contains(at)) {
            broken.push((i, "focus is out of view".into(), *wait, at - rect.top));
        }
    }
    broken
}

/// Goes through `acts` in `room`, breaks no rule, and answers with Home as it stands then.
fn by_the_rules(room: Room, acts: &[(Act, f64)]) -> HomeScreen {
    let mut s = HomeScreen::with_games(&host("b"));
    let broken = walk(&mut s, room, acts);
    // The worst frame of each act, by what broke there.
    let mut worst: BTreeMap<(usize, &str), (f32, f64)> = BTreeMap::new();
    for (act, what, at, by) in &broken {
        let w = worst.entry((*act, what)).or_default();
        if by.abs() >= w.0 {
            *w = (by.abs(), *at);
        }
    }
    let told = worst.iter().map(|((act, what), (by, at))| {
        let act = &acts[*act].0;
        format!("{act:?}: {what} by {by:.2} px at {at:.3} s\n")
    });
    assert!(broken.is_empty(), "{room:?}\n{}", told.collect::<String>());
    s
}

fn all_acts() -> Vec<(Act, f64)> {
    [script(), touches()].concat()
}

#[test]
fn home_moves_by_the_rules() {
    by_the_rules(BY_HAND, &all_acts());
}

#[test]
fn home_moves_by_the_rules_at_another_scale() {
    let k = 1.35;
    by_the_rules(Room { k, ..BY_HAND }, &all_acts());
}

#[test]
fn home_moves_by_the_rules_on_a_narrow_screen() {
    let size = (480.0, 760.0);
    by_the_rules(Room { size, ..BY_HAND }, &all_acts());
}

#[test]
fn home_moves_by_the_rules_under_reduce_motion() {
    let reduce = true;
    by_the_rules(Room { reduce, ..BY_HAND }, &all_acts());
}

/// By the pad from a card down to the games' third row and back, with less and more time between the
/// steps: nothing changes its speed at once, however soon the next step comes.
#[test]
fn the_games_come_and_go_softly() {
    use MenuDir::{Down, Right, Up};
    let step = |dir| Act::Pad(MenuEvent::Move(dir));
    // The last one shows all of its games under the hosts.
    let rooms = [
        ((1280.0, 800.0), 1.0, 24),
        ((960.0, 540.0), 1.25, 24),
        ((1280.0, 800.0), 1.5, 5),
    ];
    for (size, k, titles) in rooms {
        let room = Room {
            size,
            k,
            titles,
            jolt: 0.5,
            ..BY_HAND
        };
        for wait in [0.05, 0.1, 0.2, 0.3] {
            let dirs = [Down, Down, Down, Down, Up, Down, Up, Up, Up, Up];
            let mut acts = vec![(Act::Hosts(0), 1.0), (step(Right), 1.0)];
            acts.extend(dirs.map(|dir| (step(dir), wait)));
            acts.push((Act::Hosts(0), 1.0));
            let mut s = by_the_rules(room, &acts);
            assert_eq!(s.peek().offset(PAGE), Some(0.0), "{room:?}");
            assert_eq!(s.on().unwrap().0, "b b");
        }
    }
}

/// A fling out of the games' third row goes on over the hosts as it went over the games, and one that
/// ends between the two leaves focus on something that shows.
#[test]
fn a_fling_crosses_from_the_games_to_the_hosts() {
    use MenuDir::{Down, Right};
    let step = |dir| (Act::Pad(MenuEvent::Move(dir)), 0.8);
    let sizes = [((1280.0, 800.0), 1.0), ((960.0, 540.0), 1.25)];
    for (size, k) in sizes {
        for (way, over) in [(300.0, 0.1), (150.0, 0.12), (120.0, 0.14), (90.0, 0.12)] {
            let mut acts = vec![(Act::Hosts(0), 1.0)];
            acts.extend([Right, Down, Down, Down, Down].map(step));
            acts.push((Act::Finger("games", vec![(0.0, way, over)]), 3.0));
            let mut s = by_the_rules(Room { size, k, ..BY_HAND }, &acts);
            assert!(s.still());
            if way == 300.0 {
                assert_eq!(s.peek().offset(PAGE), Some(0.0));
                assert_eq!(s.on().unwrap().0, "b b");
            }
        }
    }
}
