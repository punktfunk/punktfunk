//! Home walked through a script of inputs in steps of a millisecond, against the rules its motion
//! keeps: nothing jumps, the focus plate stays on its card, and what rests stands on whole pixels.

use super::drawn;
use super::*;
use crate::pointer::Touch;
use crate::theme::Frame;
use crate::LibraryGame;
use pf_client_core::console::{PointerButton, PointerInput};
use pf_client_core::trust::Settings;
use std::collections::BTreeMap;

const DT: f64 = 1.0 / 1000.0;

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

/// One thing a frame drew: a name that stays its own between frames, where it is, its opacity.
type Drew = (String, Rect, f32);

trait Walked: ScreenView {
    fn drew(&mut self, hosts: &[HostRow]) -> Vec<Drew>;
    fn on(&mut self, hosts: &[HostRow]) -> Option<Rect>;
    fn place(&mut self, name: &str) -> Option<Rect>;
    fn still(&mut self) -> bool;
}

impl Walked for drawn::HomeScreen {
    fn drew(&mut self, _: &[HostRow]) -> Vec<Drew> {
        let mut all: Vec<Drew> = Vec::new();
        for k in &self.keys {
            if let Some(r) = self.tree.rect(drawn::HomeScreen::tile_id(k)) {
                all.push((k.clone(), r, 1.0));
            }
        }
        let key = self.keys[self.cursor as usize].clone();
        for i in 0..5 {
            if let Some(r) = self.tree.rect(drawn::verb_id(i)) {
                all.push((format!("verb{i} {key}"), r, 1.0));
            }
        }
        all
    }
    fn on(&mut self, _: &[HostRow]) -> Option<Rect> {
        if self.below {
            return None;
        }
        match self.verb {
            Some(i) => self.tree.rect(drawn::verb_id(i)),
            None => (self.tree).rect(drawn::HomeScreen::tile_id(&self.keys[self.cursor as usize])),
        }
    }
    fn place(&mut self, name: &str) -> Option<Rect> {
        match name.strip_prefix("verb") {
            Some(i) => self.tree.rect(drawn::verb_id(i.parse().unwrap())),
            None if name == "games" => Some(self.shelf_rect),
            None => self.tree.rect(drawn::HomeScreen::tile_id(name)),
        }
    }
    fn still(&mut self) -> bool {
        self.anim.pos == f64::from(self.cursor)
            && self.bump.pos == 0.0
            && self.page.vel == 0.0
            && !self.tree.plate_busy()
    }
}

impl Walked for HomeScreen {
    fn drew(&mut self, _: &[HostRow]) -> Vec<Drew> {
        (self.tree().stand().into_iter())
            .map(|(n, called, r, o)| (format!("{n} {}", called.trim_start_matches('\0')), r, o))
            .collect()
    }
    fn on(&mut self, _: &[HostRow]) -> Option<Rect> {
        let name = match self.verb() {
            Some(i) => format!("\0verb{i}"),
            None if self.shelf().is_some() => return None,
            None => self.focused_key()?.to_string(),
        };
        let all = self.tree().stand();
        all.into_iter()
            .filter(|a| a.1 == name)
            .map(|a| a.2)
            .next_back()
    }
    fn place(&mut self, name: &str) -> Option<Rect> {
        if name == "games" {
            return Some(self.shelf_rect());
        }
        let name = match name.strip_prefix("verb") {
            Some(i) => format!("\0verb{i}"),
            None => name.to_string(),
        };
        let all = self.tree().stand();
        all.into_iter()
            .filter(|a| a.1 == name)
            .map(|a| a.2)
            .next_back()
    }
    fn still(&mut self) -> bool {
        !self.tree().animating()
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
        (Pad(Move(Right)), 0.6),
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
        (At("c", PointerKind::Press), 0.4),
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
    ]
}

struct Seen {
    act: usize,
    after: f64,
    what: String,
    by: f32,
}

fn walk(s: &mut dyn Walked, k: f64, reduce: bool, acts: &[(Act, f64)]) {
    crate::screens::settings::tests::fake_home();
    let fonts = crate::theme::test_fonts(&[]);
    let named = |keys: &[&str]| -> Vec<HostRow> { keys.iter().map(|k| host(k)).collect() };
    let first = named(&["a", "b", "c", "d", "e", "f"]);
    let mut front = first.clone();
    front.insert(0, host("x"));
    let mut gone = first.clone();
    gone.remove(0);
    let mut left = gone.clone();
    left.remove(0);
    let sets = [first, front, gone, left];
    let mut settings = Settings::default();
    let library = crate::library::LibraryShared::default();
    let games = (0..24).map(|i| LibraryGame {
        id: format!("{i}"),
        title: format!("Game {i}"),
        store: "steam".into(),
        ..Default::default()
    });
    library.set_games(&library.req(), games.collect());
    let ink = Frame::default().ink;
    let mut ui = Frame::new(ink, reduce, false, 0.0);
    let (w, h) = ((1280.0 * k) as f32, (720.0 * k) as f32);
    let rect = Rect::from_ltrb(0.0, (64.0 * k) as f32, w, h - (40.0 * k) as f32);
    let canvas = skia_safe::utils::new_null_canvas();
    let (mut hosts, mut n) = (0, 0u64);
    let mut touch = Touch::default();
    let mut was: Vec<BTreeMap<String, (Rect, f32)>> = Vec::new();
    let mut seen: Vec<Seen> = Vec::new();
    let mut landed = false;
    let mut last_on: Option<Rect> = None;
    let mut rests: Vec<(usize, String)> = Vec::new();
    let mut acts: Vec<(Option<Act>, f64)> =
        acts.iter().cloned().map(|a| (Some(a.0), a.1)).collect();
    acts.insert(0, (None, 1.2));
    let mut settle: Vec<(usize, f64)> = Vec::new();
    for (i, (act, wait)) in acts.iter().enumerate() {
        // The finger's place in each frame, and then nothing for the wait.
        let mut finger: Vec<PointerInput> = Vec::new();
        if let Some(Act::Finger(on, ways)) = act {
            let r = s.place(on).unwrap_or(rect);
            let (mut x, mut y) = (
                r.center_x().clamp(40.0, w - 40.0),
                r.center_y().clamp(rect.top + 10.0, h - 60.0),
            );
            finger.push(PointerInput::Down {
                x,
                y,
                button: PointerButton::Primary,
                touch: true,
            });
            for (dx, dy, over) in ways {
                let steps = (over / DT).round().max(1.0);
                for _ in 0..steps as usize {
                    x += (dx * k / steps) as f32;
                    y += (dy * k / steps) as f32;
                    finger.push(PointerInput::Move { x, y });
                }
            }
            finger.push(PointerInput::Up {
                x,
                y,
                button: PointerButton::Primary,
            });
        }
        let frames = finger.len() + (wait / DT) as usize;
        let mut stilled = None;
        for f in 0..frames {
            n += 1;
            let t = n as f64 * DT;
            let mut ctx = Ctx {
                hosts: &sets[hosts],
                ui: &ui,
                t,
                ..Ctx::test(&mut settings, &library)
            };
            let mut fx = Outbox::default();
            if f == 0 {
                match act {
                    Some(Act::Pad(ev)) => drop(s.menu(*ev, &mut ctx, &mut fx)),
                    Some(Act::Hosts(i)) => {
                        hosts = *i;
                        ctx.hosts = &sets[hosts];
                    }
                    Some(Act::At(on, kind)) => {
                        if let Some(r) = s.place(on) {
                            let (x, y) = (r.center_x().min(w - 4.0), r.center_y());
                            let p = Pointer {
                                x: x.into(),
                                y: y.into(),
                                kind: *kind,
                            };
                            s.pointer(p, &mut ctx, &mut fx);
                            if *kind == PointerKind::Press {
                                s.press();
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let Some(input) = finger.get(f) {
                touch.feed(*input, k, t, |p| match p.kind {
                    PointerKind::PanStart { .. }
                    | PointerKind::Pan { .. }
                    | PointerKind::Fling { .. } => s.pan(p),
                    _ => s.pointer(p, &mut ctx, &mut fx),
                });
            }
            crate::el::frame_begins();
            s.render(&canvas, rect, k, DT, &fonts, &mut ctx);
            let mut now: BTreeMap<String, (Rect, f32)> = s
                .drew(ctx.hosts)
                .into_iter()
                .map(|(n, r, o)| (n, (r, o)))
                .collect();
            let plates = crate::el::drawn();
            for p in &plates {
                now.insert(format!("plate{}", p.id % 2), (p.rect, p.shown));
            }
            // The plate on what has focus.
            let on = s.on(ctx.hosts);
            let gap = |a: Rect, b: Rect| {
                [
                    a.left - b.left,
                    a.top - b.top,
                    a.right - b.right,
                    a.bottom - b.bottom,
                ]
                .map(f32::abs)
                .into_iter()
                .fold(0.0, f32::max)
            };
            if let Some(on) = on {
                let near = plates
                    .iter()
                    .filter(|p| p.shown > 0.0)
                    .map(|p| gap(p.rect, on));
                let near = near.fold(f32::MAX, f32::min);
                if near < 0.01 {
                    landed = true;
                } else if landed && near < 40.0 && f > 0 && last_on.is_some() {
                    seen.push(Seen {
                        act: i,
                        after: f as f64 * DT,
                        what: "plate off its card".into(),
                        by: near,
                    });
                }
            }
            if on.is_none() || f == 0 {
                landed = false;
            }
            last_on = on;
            if let [.., a, b] = &was[..] {
                for (name, (r, o)) in &now {
                    let (Some((ra, _)), Some((rb, ob))) = (a.get(name), b.get(name)) else {
                        if name.starts_with("plate") && *o > 0.1 && b.get(name).is_none() {
                            seen.push(Seen {
                                act: i,
                                after: f as f64 * DT,
                                what: format!("{name} appears at {o}"),
                                by: *o * 100.0,
                            });
                        }
                        continue;
                    };
                    let e = |r: &Rect| [r.left, r.top, r.right, r.bottom];
                    let (x, y, z) = (e(ra), e(rb), e(r));
                    let jolt = (0..4)
                        .map(|i| ((z[i] - y[i]) - (y[i] - x[i])).abs())
                        .fold(0.0, f32::max);
                    if jolt > 2.0 * k as f32 {
                        seen.push(Seen {
                            act: i,
                            after: f as f64 * DT,
                            what: name.clone(),
                            by: jolt,
                        });
                    }
                    if (o - ob).abs() > 0.03 {
                        seen.push(Seen {
                            act: i,
                            after: f as f64 * DT,
                            what: format!("{name} opacity"),
                            by: (o - ob).abs() * 100.0,
                        });
                    }
                }
                for (name, (_, o)) in b {
                    if !now.contains_key(name) && *o > 0.1 && name.starts_with("plate") {
                        seen.push(Seen {
                            act: i,
                            after: f as f64 * DT,
                            what: format!("{name} vanishes at {o}"),
                            by: *o * 100.0,
                        });
                    }
                }
            }
            was.push(now);
            if was.len() > 2 {
                was.remove(0);
            }
            if s.still() {
                stilled.get_or_insert(f);
            } else {
                stilled = None;
            }
            ui = ui.next(ink, reduce, false, 0.0);
        }
        settle.push((i, stilled.map_or(-1.0, |f| f as f64 * DT)));
        if s.still() {
            for (name, (r, _)) in was.last().unwrap() {
                let off = [r.left, r.top, r.right, r.bottom]
                    .map(|v| (v - v.round()).abs())
                    .into_iter()
                    .fold(0.0, f32::max);
                if off > 0.001 {
                    rests.push((i, format!("{name} {r:?}")));
                }
            }
        }
    }
    println!("settles: {settle:?}");
    let mut most: BTreeMap<(usize, String), (f32, f64, usize)> = BTreeMap::new();
    for s in &seen {
        let e = most.entry((s.act, s.what.clone())).or_default();
        e.2 += 1;
        if s.by > e.0 {
            (e.0, e.1) = (s.by, s.after);
        }
    }
    for ((act, what), (by, after, times)) in &most {
        println!(
            "  {act} {:?}: {what} {by:.2} at {after:.3} s, {times} frames",
            acts[*act].0
        );
    }
    println!("not whole at rest: {}", rests.len());
    for (i, r) in rests.iter().take(30) {
        println!("  {i} {r}");
    }
}

fn both(k: f64, reduce: bool, acts: &[(Act, f64)]) {
    let mut old = drawn::HomeScreen::new();
    old.set_shelf(LibraryScreen::embedded(&host("b")));
    println!("=== drawn {k} reduced {reduce}");
    walk(&mut old, k, reduce, acts);
    let mut new = HomeScreen::new();
    new.set_shelf(LibraryScreen::embedded(&host("b")));
    println!("=== component {k} reduced {reduce}");
    walk(&mut new, k, reduce, acts);
}

#[test]
fn walk_pad() {
    both(1.0, false, &script());
}

#[test]
fn walk_finger() {
    both(1.0, false, &touches());
}
