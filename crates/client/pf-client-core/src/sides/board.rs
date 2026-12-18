//! One window's [`Sides`] behind one call, [`Window::step_json`]: an event goes in as JSON, the
//! board comes out as JSON. A client with no run loop of its own in Rust (Apple's) holds one per
//! window, as `players::table` holds the numbers per process. The map's answers go in through
//! [`Window::act`], which does what the desktop's run loop does with a [`MapAction`].
//!
//! A controller is named by `pad`, the player rules' handle as a signed 32-bit integer. Events,
//! by `"event"`: `size {w, h}`, `open {pad?}` (no `pad` is the keyboard), `close {side}`,
//! `stack`, `click {side}`, `in_use {pads, held?}`, `place {pad, side}`, `tick`. `held` pairs a
//! controller in use with the side whose host holds the number it took. The answer is [`Board`].

use super::{MapAction, SideId, Sides, Who, SIDE_MIN};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Size {
        w: u32,
        h: u32,
    },
    Open {
        #[serde(default)]
        pad: Option<i32>,
    },
    Close {
        side: SideId,
    },
    Stack,
    Click {
        side: SideId,
    },
    InUse {
        pads: Vec<i32>,
        #[serde(default)]
        held: Vec<(i32, SideId)>,
    },
    Place {
        pad: i32,
        side: SideId,
    },
    Tick,
}

/// One side on the board.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Side {
    pub id: SideId,
    /// Its part of the window: x, y, width, height, in the units `size` named.
    pub rect: [u32; 4],
    /// The controllers on it.
    pub pads: Vec<i32>,
}

/// A side that opened, and who asked: `pad` null is the keyboard.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub side: SideId,
    pub pad: Option<i32>,
}

/// The answer to every event.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    /// In the order the window lays them out.
    pub sides: Vec<Side>,
    /// The side of every controller no side lists. Null during a split: such a controller
    /// steers nothing until it picks a side.
    pub rest: Option<SideId>,
    pub keyboard: SideId,
    /// No new side can open.
    pub full: bool,
    /// Controllers in use with no side: each picks one on the compact map first.
    pub sideless: Vec<i32>,
    /// What this event opened or closed.
    pub opened: Option<Opened>,
    pub closed: Option<SideId>,
    /// The smallest window, width and height, in which every side keeps [`SIDE_MIN`]. Null
    /// with one side, which sets no limit.
    #[serde(default)]
    pub least: Option<(u32, u32)>,
}

/// A window's sides, its size, and the controllers in use.
#[derive(Clone, Debug)]
pub struct Window {
    sides: Sides,
    size: (u32, u32),
    in_use: Vec<u32>,
}

impl Window {
    /// One side; `limit` is how many the device offers.
    pub fn new(limit: usize) -> Window {
        Window {
            sides: Sides::new(limit),
            size: (0, 0),
            in_use: Vec::new(),
        }
    }

    pub fn sides(&self) -> &Sides {
        &self.sides
    }

    /// One event. Bad JSON is only the time passing.
    pub fn step_json(&mut self, event: &str) -> String {
        let ev = serde_json::from_str::<Event>(event).unwrap_or_else(|_| {
            tracing::warn!("sides: event not understood");
            Event::Tick
        });
        let board = self.step(ev);
        serde_json::to_string(&board).unwrap_or_default()
    }

    fn step(&mut self, ev: Event) -> Board {
        match ev {
            Event::Size { w, h } => self.size = (w, h),
            Event::Open { pad } => return self.act(MapAction::Open(who(pad))),
            Event::Close { side } => return self.act(MapAction::Close(side)),
            Event::Stack => self.sides.stack(),
            Event::Click { side } => self.sides.click(side),
            Event::InUse { pads, held } => {
                self.in_use(pads.into_iter().map(|p| p as u32).collect(), &held)
            }
            Event::Place { pad, side } => self.sides.place(pad as u32, side),
            Event::Tick => {}
        }
        self.board()
    }

    /// Carries out what a map asked on the sides. Ending a closed side's stream is the
    /// caller's.
    pub fn act(&mut self, action: MapAction) -> Board {
        let mut opened = None;
        let mut closed = None;
        match action {
            MapAction::Open(asker) => {
                // The first split keeps every controller in use on the side it plays on.
                if self.sides.count() == 1 {
                    for &pad in &self.in_use {
                        self.sides.came_into_use(pad);
                    }
                }
                opened = self.sides.open(asker).map(|side| Opened {
                    side,
                    pad: pad_of(asker),
                });
            }
            MapAction::Move(Who::Pad(pad), side) => self.sides.place(pad, side),
            MapAction::Move(Who::Keyboard, side) => self.sides.click(side),
            MapAction::Close(side) => closed = self.sides.close(side).map(|_| side),
            MapAction::Stack => self.sides.stack(),
            MapAction::Cancel => {}
        }
        Board {
            opened,
            closed,
            ..self.board()
        }
    }

    /// The controllers in use now. With one side each is on it; during a split one that left
    /// use leaves its side, and picks one again when it next comes into use. One back on a
    /// number a side's host holds (`held`) lands on that side unless it has one.
    fn in_use(&mut self, pads: Vec<u32>, held: &[(i32, SideId)]) {
        for &pad in &pads {
            self.sides.came_into_use(pad);
        }
        for &(pad, side) in held {
            if pads.contains(&(pad as u32)) && self.sides.side_of(pad as u32).is_none() {
                self.sides.place(pad as u32, side);
            }
        }
        if self.sides.count() > 1 {
            for &pad in self.in_use.iter().filter(|p| !pads.contains(p)) {
                self.sides.gone(pad);
            }
        }
        self.in_use = pads;
    }

    /// The board as the sides stand.
    pub fn board(&self) -> Board {
        let (w, h) = self.size;
        let sides = (self.sides.rects(w, h))
            .map(|(id, r)| Side {
                id,
                rect: [r.x, r.y, r.w, r.h],
                pads: self.sides.pads(id).map(|p| p as i32).collect(),
            })
            .collect();
        let split = self.sides.count() > 1;
        Board {
            sides,
            rest: (!split).then(|| self.sides.keyboard()),
            keyboard: self.sides.keyboard(),
            full: self.sides.full(),
            sideless: (self.in_use.iter())
                .filter(|p| self.sides.side_of(**p).is_none())
                .map(|p| *p as i32)
                .collect(),
            opened: None,
            closed: None,
            least: self.sides.least(SIDE_MIN.0, SIDE_MIN.1),
        }
    }
}

fn who(pad: Option<i32>) -> Who {
    pad.map_or(Who::Keyboard, |p| Who::Pad(p as u32))
}

fn pad_of(who: Who) -> Option<i32> {
    match who {
        Who::Pad(p) => Some(p as i32),
        Who::Keyboard => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn send(w: &mut Window, ev: serde_json::Value) -> Board {
        serde_json::from_str(&w.step_json(&ev.to_string())).unwrap()
    }

    fn ids(b: &Board) -> Vec<u32> {
        b.sides.iter().map(|s| s.id.0).collect()
    }

    /// Each row: a script of events on a 1920×1080 window of four sides, then what the last
    /// board says.
    #[test]
    fn every_event_answers_the_board() {
        struct Row {
            name: &'static str,
            script: Vec<serde_json::Value>,
            sides: &'static [u32],
            rest: Option<u32>,
            keyboard: u32,
            sideless: &'static [i32],
            opened: Option<(u32, Option<i32>)>,
            closed: Option<u32>,
        }
        let size = json!({"event": "size", "w": 1920, "h": 1080});
        let in_use = |pads: &[i32]| json!({"event": "in_use", "pads": pads});
        let rows = [
            Row {
                name: "one side is the whole window, and every controller is on it",
                script: vec![size.clone(), in_use(&[1, -3])],
                sides: &[0],
                rest: Some(0),
                keyboard: 0,
                sideless: &[],
                opened: None,
                closed: None,
            },
            Row {
                name: "a controller opens a side and plays there; the others stay",
                script: vec![
                    size.clone(),
                    in_use(&[1, 2]),
                    json!({"event": "open", "pad": 2}),
                ],
                sides: &[0, 1],
                rest: None,
                keyboard: 0,
                sideless: &[],
                opened: Some((1, Some(2))),
                closed: None,
            },
            Row {
                name: "the keyboard opens a side and types there",
                script: vec![size.clone(), json!({"event": "open"})],
                sides: &[0, 1],
                rest: None,
                keyboard: 1,
                sideless: &[],
                opened: Some((1, None)),
                closed: None,
            },
            Row {
                name: "a controller that comes into use during a split has no side",
                script: vec![
                    size.clone(),
                    in_use(&[1]),
                    json!({"event": "open", "pad": 1}),
                    in_use(&[1, 5]),
                ],
                sides: &[0, 1],
                rest: None,
                keyboard: 0,
                sideless: &[5],
                opened: None,
                closed: None,
            },
            Row {
                name: "a controller that picks a side has one",
                script: vec![
                    size.clone(),
                    in_use(&[1]),
                    json!({"event": "open", "pad": 1}),
                    in_use(&[1, 5]),
                    json!({"event": "place", "pad": 5, "side": 0}),
                ],
                sides: &[0, 1],
                rest: None,
                keyboard: 0,
                sideless: &[],
                opened: None,
                closed: None,
            },
            Row {
                name: "a controller that leaves use during a split picks again when it returns",
                script: vec![
                    size.clone(),
                    in_use(&[1, 2]),
                    json!({"event": "open", "pad": 1}),
                    in_use(&[1]),
                    in_use(&[1, 2]),
                ],
                sides: &[0, 1],
                rest: None,
                keyboard: 0,
                sideless: &[2],
                opened: None,
                closed: None,
            },
            Row {
                name: "closing a side gives its room back and says which closed",
                script: vec![
                    size.clone(),
                    json!({"event": "open"}),
                    json!({"event": "close", "side": 1}),
                ],
                sides: &[0],
                rest: Some(0),
                keyboard: 0,
                sideless: &[],
                opened: None,
                closed: Some(1),
            },
            Row {
                name: "the last side never closes",
                script: vec![size.clone(), json!({"event": "close", "side": 0})],
                sides: &[0],
                rest: Some(0),
                keyboard: 0,
                sideless: &[],
                opened: None,
                closed: None,
            },
            Row {
                name: "a click moves the keyboard",
                script: vec![
                    size.clone(),
                    json!({"event": "open"}),
                    json!({"event": "click", "side": 0}),
                ],
                sides: &[0, 1],
                rest: None,
                keyboard: 0,
                sideless: &[],
                opened: None,
                closed: None,
            },
            Row {
                name: "bad JSON is the time passing",
                script: vec![size.clone(), json!("nope")],
                sides: &[0],
                rest: Some(0),
                keyboard: 0,
                sideless: &[],
                opened: None,
                closed: None,
            },
        ];
        for row in rows {
            let mut w = Window::new(4);
            let mut b = w.board();
            for ev in row.script {
                b = send(&mut w, ev);
            }
            assert_eq!(ids(&b), row.sides, "{}", row.name);
            assert_eq!(b.rest.map(|s| s.0), row.rest, "{}: rest", row.name);
            assert_eq!(b.keyboard.0, row.keyboard, "{}: keyboard", row.name);
            assert_eq!(b.sideless, row.sideless, "{}: sideless", row.name);
            let opened = b.opened.as_ref().map(|o| (o.side.0, o.pad));
            assert_eq!(opened, row.opened, "{}: opened", row.name);
            assert_eq!(b.closed.map(|s| s.0), row.closed, "{}: closed", row.name);
        }
    }

    /// The board carries the rectangles for the window's size, the controllers on each side,
    /// the limit and the smallest window.
    #[test]
    fn the_board_lays_out_the_window() {
        let mut w = Window::new(2);
        let one = send(&mut w, json!({"event": "size", "w": 1000, "h": 600}));
        assert_eq!(one.least, None, "one side sets no limit");
        send(&mut w, json!({"event": "in_use", "pads": [7]}));
        let b = send(&mut w, json!({"event": "open"}));
        assert_eq!(b.sides[0].rect, [0, 0, 500, 600]);
        assert_eq!(b.sides[1].rect, [500, 0, 500, 600]);
        assert_eq!(b.sides[0].pads, [7]);
        assert!(b.full);
        assert_eq!(b.least, Some((2 * SIDE_MIN.0, SIDE_MIN.1)));
        let stacked = send(&mut w, json!({"event": "stack"}));
        assert_eq!(stacked.sides[1].rect, [0, 300, 1000, 300]);
        assert_eq!(stacked.least, Some((SIDE_MIN.0, 2 * SIDE_MIN.1)));
        let more = send(&mut w, json!({"event": "open"}));
        assert_eq!((more.sides.len(), more.opened), (2, None));
    }

    /// A controller back on a number a side's host holds lands on that side before it could
    /// pick one. A hold never moves a controller that has a side, nor one not in use.
    #[test]
    fn a_controller_back_on_a_held_number_lands_on_its_side() {
        let mut w = Window::new(4);
        send(&mut w, json!({"event": "in_use", "pads": [1, 2]}));
        send(&mut w, json!({"event": "open", "pad": 2}));
        send(&mut w, json!({"event": "in_use", "pads": [1]}));
        let back = json!({"event": "in_use", "pads": [1, 7], "held": [[7, 1], [1, 1], [9, 1]]});
        let b = send(&mut w, back);
        assert_eq!(
            (b.sides[0].pads.as_slice(), b.sides[1].pads.as_slice()),
            (&[1][..], &[7][..])
        );
        assert!(b.sideless.is_empty());
    }

    /// A map's answers do what the run loop does with them.
    #[test]
    fn a_map_action_acts_on_the_sides() {
        let mut w = Window::new(4);
        w.step_json(r#"{"event": "in_use", "pads": [1, 2]}"#);
        let opened = w.act(MapAction::Open(Who::Pad(1)));
        let new = opened.opened.expect("a side opened").side;
        assert_eq!(
            w.act(MapAction::Move(Who::Pad(2), new)).sides[1].pads,
            [1, 2]
        );
        assert_eq!(w.act(MapAction::Move(Who::Keyboard, new)).keyboard, new);
        assert_eq!(w.act(MapAction::Cancel).sides.len(), 2);
        let closed = w.act(MapAction::Close(new));
        assert_eq!((closed.closed, closed.sides.len()), (Some(new), 1));
    }
}
