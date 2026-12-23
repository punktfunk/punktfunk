//! Home walked through a script of inputs in steps of a millisecond, against the rules that the
//! motion of every screen keeps ([`crate::motionprobe`]) and two of its own: the page goes with a
//! finger, and focus is where the page comes to rest.

use super::state::verb_id;
use super::view::GAMES;
use super::*;
use crate::el::Id;
use crate::motionprobe::{Drew, Rules, DT};
use crate::pointer::Touch;
use crate::screens::library::GRID;
use crate::screens::Raw;
use crate::theme::Frame;
use crate::LibraryGame;
use pf_client_core::console::{PointerButton, PointerInput};
use pf_client_core::trust::Settings;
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
        let key = self.focused_key().unwrap_or_default().to_string();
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
        let key = self.focused_key()?.to_string();
        let name = match self.verb() {
            _ if self.shelf().is_some() => return None,
            Some(i) => format!("verb{i}"),
            None => key.clone(),
        };
        Some((format!("{name} {key}"), self.place(&name)?))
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
        self.focused_key().unwrap_or_default().to_string()
    }

    /// The games, while they are drawn.
    fn titles(&mut self) -> Option<&LibraryScreen> {
        let on = self.focused_key() == Some("b");
        self.shelf_mut().filter(|_| on).map(|s| &*s)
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

/// The size of a frame in design units, its scale, and Reduce Motion.
#[derive(Clone, Copy, Debug)]
struct Room {
    size: (f64, f64),
    k: f64,
    reduce: bool,
}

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
    let games = (0..24).map(|i| LibraryGame {
        id: format!("{i}"),
        title: format!("Game {i}"),
        store: "steam".into(),
        ..Default::default()
    });
    library.set_games(&library.req(), games.collect());
    let Room { size, k, reduce } = room;
    let ink = Frame::default().ink;
    let mut ui = Frame::new(ink, reduce, false, 0.0);
    let (w, h) = ((size.0 * k) as f32, (size.1 * k) as f32);
    let rect = Rect::from_ltrb(0.0, (64.0 * k) as f32, w, h - (40.0 * k) as f32);
    let canvas = skia_safe::utils::new_null_canvas();
    let (mut hosts, mut t, mut touch) = (0, 0.0, Touch::default());
    let mut broken = Broken::new();
    let mut rules = Rules::new(k, reduce, 3.5);
    // Where the games are with the row over them.
    let mut home = None;
    for (i, (act, wait)) in acts.iter().enumerate() {
        let drag = match act {
            Act::Finger(on, ways) => {
                let at = s.place(on).unwrap_or(rect).center();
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
                    let at = s.place(on).expect("it was drawn").center();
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
            crate::el::frame_begins();
            s.render(&canvas, rect, k, DT, &fonts, &mut ctx);
            let mut say = |what: String, by: f32| broken.push((i, what, f as f64 * DT, by));
            let mut now = s.drew();
            if let (Some(room), Some(games)) = (s.place("games"), s.titles()) {
                let by = games.grid.borrow().offset(Id::new(GRID, 0));
                let top = Rect::from_xywh(room.left, room.top - by, room.width(), 1.0);
                now.push((GAMES_TOP.into(), top, 1.0));
                if let Some((_, on)) = games.plate_vs_focus() {
                    now.push(("the focused game".into(), on, 1.0));
                }
            }
            // The page goes with a finger, as far and that way. Pulled past its top it lags.
            let games = |rules: &Rules| Some(rules.last(GAMES_TOP)?.top);
            let before = games(&rules);
            for (what, by) in rules.frame(now) {
                say(what, by);
            }
            if let (Some(top), Some(before)) = (games(&rules), before) {
                if s.still() && s.on().is_some() {
                    home = Some(top);
                }
                let finger = (y(f), f.checked_sub(1).and_then(y), y(0));
                if let (Some(to), Some(from), Some(down)) = finger {
                    let (by, went) = (top - before, to - from);
                    let lags = home.is_some_and(|h| top > h) && (0.0..=1.0).contains(&(by / went));
                    let slop = (12.5 * k) as f32;
                    if (from - down).abs() > slop && !lags && (by - went).abs() > 0.02 {
                        say("the page leaves the finger".into(), by - went);
                    }
                }
            }

            // The plate stays on what it came to rest on for as long as that has focus.
            let busy = |s: &LibraryScreen| s.grid.borrow().plate_busy();
            let on = s.on().or_else(|| {
                let (_, on) = s.titles()?.plate_vs_focus()?;
                Some(("game".to_owned(), on))
            });
            if f == 0 && !matches!(act, Act::Finger(..)) {
                rules.acted();
            }
            let busy = s.plate_busy() || s.titles().is_some_and(busy);
            if let Some((what, by)) = rules.plate(on, busy) {
                say(what, by);
            }

            still = s.still();
            ui = ui.next(ink, reduce, false, 0.0);
        }
        // What rests stands on whole pixels. The games round nothing.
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
        let top = rules.last(GAMES_TOP).map(|g| g.top);
        if let (true, Some(top), Some(home)) = (still, top, home) {
            if (top < home - 100.0) != s.on().is_none() {
                broken.push((i, "focus is out of view".into(), *wait, home - top));
            }
        }
    }
    broken
}

fn by_the_rules(size: (f64, f64), k: f64, reduce: bool) {
    let acts = [script(), touches()].concat();
    let mut s = HomeScreen::with_games(&host("b"));
    let broken = walk(&mut s, Room { size, k, reduce }, &acts);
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
    assert!(broken.is_empty(), "{}", told.collect::<String>());
}

#[test]
fn home_moves_by_the_rules() {
    by_the_rules((1280.0, 720.0), 1.0, false);
}

#[test]
fn home_moves_by_the_rules_at_another_scale() {
    by_the_rules((1280.0, 720.0), 1.35, false);
}

#[test]
fn home_moves_by_the_rules_on_a_narrow_screen() {
    by_the_rules((480.0, 760.0), 1.0, false);
}

#[test]
fn home_moves_by_the_rules_under_reduce_motion() {
    by_the_rules((1280.0, 720.0), 1.0, true);
}
