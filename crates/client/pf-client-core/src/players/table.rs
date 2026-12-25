//! The player-number rules for a pad stack that has no pad worker: Android's and Apple's. One
//! [`Players`] per process behind one call, [`step_json`]: an event goes in as JSON, the board
//! comes out as JSON. The Android JNI and the Apple C export both call it, and neither needs a
//! console, because a touch interface has none.
//!
//! The native side names a controller by `pad`, its own handle for a connected controller (a
//! signed 32-bit integer). A serial it reads goes in with `connected` and becomes a
//! [`super::PadId`] here: the board never carries it out. `open` names the directory the order
//! is kept in; until then nothing is saved. `tick` is the time passing, once a second.
//!
//! Events, by `"event"`: `open {dir, stream_first?}`,
//! `connected {pad, serial?, key, name, at_start, steam, link?}`, `gone {pad}`,
//! `pressed {pad, in_game?}`, `playing {on}`, `hold_ends {number}`, `split {on}`,
//! `step {pad, to}`, `forget {pad}`, `place {pad}`, `order {ask: start|done|back}`, `tick`. The
//! answer is [`Board`]. Android sends neither `hold_ends` nor `split`. `link` is `PadLink` as
//! text; without it a connection never joins another of the same serial, and neither Android
//! nor Apple sends it.

use super::{colour, held_line, load_at, save_at, Ask, Event, Players, FILE};
use crate::menu_nav::PadLink;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum In {
    Open {
        dir: PathBuf,
        /// The app's first screen is a stream ([`Players::stream_first`]).
        #[serde(default)]
        stream_first: bool,
    },
    Connected {
        pad: i32,
        #[serde(default)]
        serial: Option<String>,
        key: String,
        name: String,
        #[serde(default)]
        at_start: bool,
        #[serde(default)]
        steam: bool,
        #[serde(default)]
        link: PadLink,
    },
    Gone {
        pad: i32,
    },
    Pressed {
        pad: i32,
        /// Absent: the press reached the game whenever one runs.
        #[serde(default)]
        in_game: Option<bool>,
    },
    Playing {
        on: bool,
    },
    HoldEnds {
        number: u8,
    },
    Split {
        on: bool,
    },
    Step {
        pad: i32,
        to: u8,
    },
    Forget {
        pad: i32,
    },
    Place {
        pad: i32,
    },
    Order {
        ask: OrderAsk,
    },
    Tick,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum OrderAsk {
    Start,
    Done,
    Back,
}

/// One card of the board: a connected controller, or a held number with `pad` null.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub pad: Option<i32>,
    /// `PadInfo::id`: the pad as text, or `held:{number}`.
    pub id: String,
    pub name: String,
    /// `None` while it rests.
    pub number: Option<u8>,
    pub placed: bool,
    /// Seconds a held number still waits.
    pub held: Option<u32>,
    /// A held number's line, with its time left: the note over the stream says it.
    #[serde(default)]
    pub held_line: Option<String>,
    /// It pressed something last.
    pub acting: bool,
    /// Change order runs and this controller has not pressed in it yet: its next press belongs
    /// to Change order, not to the console's menu.
    pub awaits: bool,
    /// The number's colour, for the controller's light bar.
    pub colour: Option<[u8; 3]>,
    /// In use in a running game with no number: every wire pad is taken.
    #[serde(default)]
    pub left_out: bool,
    /// It has no serial and another controller, connected or held, shares its key: a held
    /// place it takes back may be its twin's.
    #[serde(default)]
    pub twin: bool,
    /// A person pressed it since it connected: its pad belongs on the host as a stream starts.
    #[serde(default)]
    pub pressed: bool,
}

/// The answer to every event.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    /// In board order: numbers first.
    pub controllers: Vec<Card>,
    /// Numbers whose wire pad goes from the host now. A drop in a game that is not listed here
    /// is held: its wire pad stays.
    pub removed: Vec<u8>,
    /// The number Change order waits on, while it runs.
    pub waits_on: Option<u8>,
    /// Something a card shows moved: publish the board.
    pub board: bool,
}

/// The rules, where their order is kept, and who acted last.
#[derive(Default)]
pub struct Table {
    players: Players,
    dir: Option<PathBuf>,
    acting: Option<u32>,
}

impl Table {
    /// One event at `now`. Bad JSON is only the time passing.
    pub fn step_json(&mut self, event: &str, now: Instant) -> String {
        let ev = serde_json::from_str::<In>(event).unwrap_or_else(|_| {
            // The text may hold a serial, so the line names nothing in it.
            tracing::warn!("players: event not understood");
            In::Tick
        });
        let board = self.step(ev, now);
        serde_json::to_string(&board).unwrap_or_default()
    }

    fn step(&mut self, ev: In, now: Instant) -> Board {
        let waits_on = self.players.waits_on();
        let acting = self.acting;
        let ev = match ev {
            In::Open { dir, stream_first } => {
                self.open(dir);
                if stream_first {
                    self.players = std::mem::take(&mut self.players).stream_first();
                }
                Event::Tick
            }
            In::Connected {
                pad,
                serial,
                key,
                name,
                at_start,
                steam,
                link,
            } => Event::Connected {
                pad: pad as u32,
                id: self.players.id_for(serial.as_deref(), &key, link),
                name,
                at_start,
                steam,
                link,
            },
            In::Gone { pad } => Event::Gone { pad: pad as u32 },
            In::Pressed { pad, in_game } => {
                if self.players.controller(pad as u32).is_some() {
                    self.acting = Some(pad as u32);
                }
                Event::Pressed {
                    pad: pad as u32,
                    in_game: in_game.unwrap_or(true),
                }
            }
            In::Playing { on } => Event::Playing(on),
            In::HoldEnds { number } => Event::HoldEnds { number },
            In::Split { on } => Event::Split(on),
            In::Step { pad, to } => Event::Step {
                pad: pad as u32,
                to,
            },
            In::Forget { pad } => Event::Forget { pad: pad as u32 },
            In::Place { pad } => Event::Place { pad: pad as u32 },
            In::Order { ask } => Event::Order(match ask {
                OrderAsk::Start => Ask::Start,
                OrderAsk::Done => Ask::Done,
                OrderAsk::Back => Ask::Back,
            }),
            In::Tick => Event::Tick,
        };
        let changed = self.players.step(ev, now);
        if changed.order {
            self.save();
        }
        if let Some(&(_, to)) = (changed.handed.iter()).find(|h| Some(h.0) == self.acting) {
            self.acting = Some(to);
        }
        if self
            .acting
            .is_some_and(|p| self.players.controller(p).is_none())
        {
            self.acting = None;
        }
        let held = self.players.controllers().iter().any(|c| c.held.is_some());
        let board =
            changed.board || held || acting != self.acting || waits_on != self.players.waits_on();
        self.board(changed.removed, board, now)
    }

    /// The first `open` names the directory and reads the order kept there. When controllers
    /// came before it, they keep their numbers and the stored order is not read.
    fn open(&mut self, dir: PathBuf) {
        if self.dir.is_some() {
            return;
        }
        if self.players.controllers().is_empty() {
            self.players = Players::new(load_at(&dir.join(FILE)));
        }
        self.dir = Some(dir);
    }

    fn save(&self) {
        let Some(dir) = &self.dir else { return };
        if let Err(e) = save_at(&dir.join(FILE), self.players.order()) {
            tracing::warn!(error = %e, "players: order not saved");
        }
    }

    fn board(&self, removed: Vec<u8>, board: bool, now: Instant) -> Board {
        let held = |c: &super::Controller| {
            (c.hold_left(now)).map(|d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX))
        };
        let controllers = (self.players.controllers().iter())
            .map(|c| Card {
                pad: c.pad.map(|p| p as i32),
                id: match (c.pad, c.number) {
                    (Some(p), _) => (p as i32).to_string(),
                    (None, n) => format!("held:{}", n.unwrap_or(0)),
                },
                name: c.name.clone(),
                number: c.number,
                placed: c.placed,
                held: held(c),
                held_line: held(c).map(held_line),
                acting: c.pad.is_some() && c.pad == self.acting,
                awaits: c.pad.is_some_and(|p| self.players.awaits(p)),
                colour: c.number.map(colour),
                left_out: c.pad.is_some_and(|p| self.players.left_out(p)),
                twin: self.players.twin(c),
                pressed: c.has_pressed(),
            })
            .collect();
        Board {
            controllers,
            removed,
            waits_on: self.players.waits_on(),
            board,
        }
    }
}

/// The process's one table.
static TABLE: Mutex<Option<Table>> = Mutex::new(None);

/// One event into the process's table, now; the board as JSON.
pub fn step_json(event: &str) -> String {
    let mut table = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    table
        .get_or_insert_with(Table::default)
        .step_json(event, Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::players::{HOLD_FOR, REST_AFTER};
    use serde_json::json;
    use std::time::Duration;

    /// Not shaped like an address, and found by a plain search.
    const SERIAL: &str = "SERIAL-NOT-REAL-1";

    fn send(t: &mut Table, ev: serde_json::Value, now: Instant) -> Board {
        serde_json::from_str(&t.step_json(&ev.to_string(), now)).unwrap()
    }

    fn connect(pad: i32, name: &str, serial: Option<&str>) -> serde_json::Value {
        json!({"event": "connected", "pad": pad, "serial": serial, "key": format!("1356:3302:{name}"), "name": name})
    }

    fn numbers(b: &Board) -> Vec<(Option<i32>, Option<u8>)> {
        b.controllers.iter().map(|c| (c.pad, c.number)).collect()
    }

    /// Events in, the board out: numbers, the acting mark, Change order's wait, and a lone
    /// controller as Player 1.
    #[test]
    fn events_in_give_the_board_out() {
        let t0 = Instant::now();
        let mut t = Table::default();
        let b = send(&mut t, connect(11, "A", None), t0);
        assert_eq!(numbers(&b), [(Some(11), Some(1))]);
        assert!(b.board && b.removed.is_empty() && b.waits_on.is_none());
        assert_eq!(b.controllers[0].id, "11");
        assert_eq!(b.controllers[0].colour, Some(crate::players::COLOURS[0]));

        let b = send(&mut t, connect(-1003, "B", None), t0);
        assert_eq!(numbers(&b), [(Some(11), Some(1)), (Some(-1003), Some(2))]);
        let b = send(&mut t, json!({"event": "pressed", "pad": -1003}), t0);
        assert!(b.board && b.controllers[1].acting && !b.controllers[0].acting);
        let b = send(&mut t, json!({"event": "pressed", "pad": -1003}), t0);
        assert!(!b.board, "the same controller acting again moves nothing");

        let b = send(&mut t, json!({"event": "step", "pad": -1003, "to": 1}), t0);
        assert_eq!(numbers(&b), [(Some(-1003), Some(1)), (Some(11), Some(2))]);
        assert!(b.controllers.iter().all(|c| c.placed));

        let b = send(&mut t, json!({"event": "order", "ask": "start"}), t0);
        assert_eq!(b.waits_on, Some(1));
        assert!(b.controllers.iter().all(|c| c.awaits));
        let b = send(&mut t, json!({"event": "pressed", "pad": 11}), t0);
        assert_eq!(b.waits_on, Some(2));
        assert_eq!(numbers(&b)[0], (Some(11), Some(1)));
        let b = send(&mut t, json!({"event": "order", "ask": "back"}), t0);
        assert_eq!(
            numbers(&b)[0],
            (Some(-1003), Some(1)),
            "Back keeps the old order"
        );

        let b = send(&mut t, json!({"event": "gone", "pad": -1003}), t0);
        assert_eq!(numbers(&b), [(Some(11), Some(1))]);
        assert!(
            b.removed.is_empty(),
            "no game runs, so no wire pad to remove"
        );
    }

    /// The order one process saves is the order the next one starts with.
    #[test]
    fn the_order_outlives_the_process() {
        let _health = crate::trust::store_health_lock();
        let dir = crate::presets::tests::scratch_dir("players-table");
        let open = json!({"event": "open", "dir": dir});
        let t0 = Instant::now();

        let mut first = Table::default();
        send(&mut first, open.clone(), t0);
        send(&mut first, connect(1, "A", None), t0);
        send(&mut first, connect(2, "B", Some(SERIAL)), t0);
        let b = send(&mut first, json!({"event": "step", "pad": 2, "to": 1}), t0);
        assert_eq!(numbers(&b), [(Some(2), Some(1)), (Some(1), Some(2))]);

        let mut second = Table::default();
        send(&mut second, open, t0);
        send(&mut second, connect(7, "A", None), t0);
        let b = send(&mut second, connect(8, "B", Some(SERIAL)), t0);
        assert_eq!(numbers(&b), [(Some(8), Some(1)), (Some(7), Some(2))]);
        assert!(b.controllers.iter().all(|c| c.placed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// After a stream that opened first, one controller there is numbered at once and has not
    /// pressed. Two each wait for a press.
    #[test]
    fn a_stream_that_opens_first_numbers_one_controller_alone() {
        let t0 = Instant::now();
        let open = json!({"event": "open", "dir": "/nonexistent", "stream_first": true});
        let there = |pad, name| {
            let mut ev = connect(pad, name, None);
            ev["at_start"] = json!(true);
            ev
        };
        let mut t = Table::default();
        send(&mut t, open.clone(), t0);
        let b = send(&mut t, there(4, "A"), t0);
        assert_eq!(numbers(&b), [(Some(4), Some(1))]);
        assert!(!b.controllers[0].pressed);
        let b = send(&mut t, there(5, "B"), t0);
        assert_eq!(numbers(&b), [(Some(4), None), (Some(5), None)]);
        let b = send(&mut t, json!({"event": "pressed", "pad": 5}), t0);
        assert_eq!(numbers(&b), [(Some(5), Some(1)), (Some(4), None)]);
        assert!(b.controllers[0].pressed);
    }

    /// Android's captured Steam Controller has one handle in the menu and another in a stream,
    /// under one key. Change order hears it in the menu, and the number goes with it.
    #[test]
    fn a_menu_pad_takes_its_number_into_a_stream() {
        let t0 = Instant::now();
        let mut t = Table::default();
        let steam = |pad, at_start| json!({"event": "connected", "pad": pad, "key": "external:9", "name": "", "at_start": at_start});
        send(&mut t, connect(3, "Built-in", None), t0);
        let b = send(&mut t, steam(-1, true), t0);
        assert_eq!(numbers(&b), [(Some(3), Some(1)), (Some(-1), None)]);

        send(&mut t, json!({"event": "order", "ask": "start"}), t0);
        for pad in [-1, 3] {
            send(&mut t, json!({"event": "pressed", "pad": pad}), t0);
        }
        let b = send(&mut t, json!({"event": "order", "ask": "done"}), t0);
        assert_eq!(numbers(&b), [(Some(-1), Some(1)), (Some(3), Some(2))]);

        send(&mut t, json!({"event": "playing", "on": true}), t0);
        send(&mut t, json!({"event": "gone", "pad": -1}), t0);
        let b = send(&mut t, steam(-1000, false), t0);
        assert_eq!(numbers(&b), [(Some(-1000), Some(1)), (Some(3), Some(2))]);
        assert!(b.controllers.iter().all(|c| c.placed));
    }

    /// A player who drops out of a game with two playing is held, the held card counts down in
    /// its line, a spare resumes the number, and a hold that runs out is removed.
    #[test]
    fn a_held_number_is_resumed() {
        let t0 = Instant::now();
        let mut t = Table::default();
        send(&mut t, connect(1, "A", None), t0);
        send(&mut t, connect(2, "B", None), t0);
        send(&mut t, json!({"event": "playing", "on": true}), t0);
        send(&mut t, json!({"event": "pressed", "pad": 1}), t0);
        send(&mut t, json!({"event": "pressed", "pad": 2}), t0);

        let en = |t: &mut Table, ev, now| pf_l10n::with_language("en", || send(t, ev, now));
        let b = en(&mut t, json!({"event": "gone", "pad": 2}), t0);
        assert!(b.removed.is_empty(), "held, not removed");
        let held = &b.controllers[1];
        assert_eq!(
            (held.pad, held.number, held.id.as_str()),
            (None, Some(2), "held:2")
        );
        assert_eq!(held.held, Some(HOLD_FOR.as_secs() as u32));
        let line = |b: &Board| b.controllers[1].held_line.clone();
        assert_eq!(line(&b).as_deref(), Some("Reconnecting · place held 5:00"));
        assert_eq!(
            b.controllers[0].held_line, None,
            "a connected card has no line"
        );

        let later = t0 + Duration::from_secs(88);
        let b = en(&mut t, json!({"event": "tick"}), later);
        assert!(b.board, "a held card's seconds move");
        assert_eq!(b.controllers[1].held, Some(HOLD_FOR.as_secs() as u32 - 88));
        assert_eq!(line(&b).as_deref(), Some("Reconnecting · place held 3:32"));

        let b = send(&mut t, connect(3, "Spare", None), later);
        assert_eq!(numbers(&b), [(Some(1), Some(1)), (Some(3), Some(2))]);
        assert!(b.removed.is_empty());

        let b = send(&mut t, json!({"event": "gone", "pad": 3}), later);
        assert!(b.removed.is_empty(), "the spare played, so it is held too");
        let b = send(&mut t, json!({"event": "tick"}), later + HOLD_FOR);
        assert_eq!(b.removed, [2]);
        assert_eq!(numbers(&b), [(Some(1), Some(1))]);
    }

    /// Two controllers of one key and no serial are twins, held or not: either may come back
    /// under the other's place. A lone one and one with a serial are not.
    #[test]
    fn controllers_of_one_key_without_a_serial_are_twins() {
        let t0 = Instant::now();
        let mut t = Table::default();
        send(&mut t, connect(1, "X", None), t0);
        let twins = |b: &Board| b.controllers.iter().map(|c| c.twin).collect::<Vec<_>>();
        let b = send(&mut t, connect(2, "Y", Some(SERIAL)), t0);
        assert_eq!(twins(&b), [false, false], "a lone key and a serial");
        send(&mut t, connect(3, "X", None), t0);
        let b = send(&mut t, connect(4, "Y", Some(SERIAL)), t0);
        assert_eq!(
            twins(&b),
            [true, false, true, false],
            "a serial is never a twin"
        );
        send(&mut t, json!({"event": "playing", "on": true}), t0);
        for pad in [1, 2, 3] {
            send(&mut t, json!({"event": "pressed", "pad": pad}), t0);
        }
        let b = send(&mut t, json!({"event": "gone", "pad": 3}), t0);
        let held = b.controllers.iter().find(|c| c.pad.is_none()).unwrap();
        assert!(held.twin, "the held place of a twin");
        assert!(
            b.controllers
                .iter()
                .find(|c| c.pad == Some(1))
                .unwrap()
                .twin
        );
    }

    /// A lone player's drop leaves the host at once, so a single-player game pauses, and one
    /// controller is Player 1, wire index 0, as an older host expects.
    #[test]
    fn a_lone_player_is_removed_at_once() {
        let t0 = Instant::now();
        let mut t = Table::default();
        let b = send(&mut t, connect(5, "A", None), t0);
        assert_eq!(numbers(&b), [(Some(5), Some(1))]);
        send(&mut t, json!({"event": "playing", "on": true}), t0);
        send(&mut t, json!({"event": "pressed", "pad": 5}), t0);
        let b = send(&mut t, json!({"event": "gone", "pad": 5}), t0);
        assert_eq!(b.removed, [1]);
        assert!(b.controllers.is_empty());
    }

    /// A pad a capture link claims leaves the rules before its capture joins, so the only
    /// controller stays Player 1. Without the `gone` the capture would be Player 2.
    #[test]
    fn a_claimed_pad_hands_its_number_to_the_capture() {
        let t0 = Instant::now();
        for leaves in [true, false] {
            let mut t = Table::default();
            send(&mut t, connect(9, "DualSense", None), t0);
            send(&mut t, json!({"event": "pressed", "pad": 9}), t0);
            send(&mut t, json!({"event": "playing", "on": true}), t0);
            if leaves {
                send(&mut t, json!({"event": "gone", "pad": 9}), t0);
            }
            let ev = json!({"event": "connected", "pad": -1000, "key": "external:5", "name": ""});
            let b = send(&mut t, ev, t0);
            let capture = b.controllers.iter().find(|c| c.pad == Some(-1000)).unwrap();
            assert_eq!(capture.number, Some(if leaves { 1 } else { 2 }));
        }
    }

    /// A controller there at the start rests until its first press.
    #[test]
    fn a_controller_there_at_start_rests_until_pressed() {
        let t0 = Instant::now();
        let mut t = Table::default();
        let mut ev = connect(4, "A", None);
        ev["at_start"] = json!(true);
        let b = send(&mut t, ev, t0);
        assert_eq!(numbers(&b), [(Some(4), None)]);
        let b = send(&mut t, json!({"event": "pressed", "pad": 4}), t0);
        assert_eq!(numbers(&b), [(Some(4), Some(1))]);
        let b = send(&mut t, json!({"event": "tick"}), t0 + REST_AFTER);
        assert_eq!(numbers(&b), [(Some(4), None)], "untouched, it rests again");
    }

    /// The serial goes in and never comes out: not in the board, not after a step, not through
    /// the process's table.
    #[test]
    fn the_serial_never_comes_out() {
        let t0 = Instant::now();
        let mut t = Table::default();
        let mut out = vec![t.step_json(&connect(1, "A", Some(SERIAL)).to_string(), t0)];
        out.push(t.step_json(r#"{"event": "step", "pad": 1, "to": 1}"#, t0));
        out.push(t.step_json(r#"{"event": "place", "pad": 1}"#, t0));
        out.push(t.step_json(r#"{"event": "connected", "pad": 2, "serial": 5}"#, t0));
        out.push(step_json(&connect(1, "A", Some(SERIAL)).to_string()));
        for text in out {
            assert!(!text.contains(SERIAL), "{text}");
        }
    }

    /// `split` keeps a held place for the controller that left it, and `hold_ends` lets it go
    /// while the game plays on: the number leaves the host.
    #[test]
    fn split_and_hold_ends_reach_the_rules() {
        let t0 = Instant::now();
        let mut t = Table::default();
        send(&mut t, connect(1, "A", None), t0);
        send(&mut t, connect(2, "B", None), t0);
        let b = send(&mut t, json!({"event": "split", "on": true}), t0);
        assert!(b.removed.is_empty() && b.waits_on.is_none());
        send(&mut t, json!({"event": "playing", "on": true}), t0);
        send(&mut t, json!({"event": "pressed", "pad": 1}), t0);
        send(&mut t, json!({"event": "pressed", "pad": 2}), t0);
        send(&mut t, json!({"event": "gone", "pad": 2}), t0);
        let b = send(&mut t, connect(3, "Spare", None), t0);
        assert_eq!(
            numbers(&b),
            [(Some(1), Some(1)), (None, Some(2)), (Some(3), Some(3))],
            "during a split the spare takes no held place"
        );
        let b = send(&mut t, json!({"event": "hold_ends", "number": 2}), t0);
        assert_eq!(b.removed, [2]);
        assert_eq!(numbers(&b), [(Some(1), Some(1)), (Some(3), Some(3))]);
        assert!(b.board);
    }

    /// Android's events, which never split, answer as they did before the two events existed:
    /// a spare takes the held place.
    #[test]
    fn a_stack_that_never_splits_answers_as_before() {
        let t0 = Instant::now();
        let mut t = Table::default();
        let mut boards = Vec::new();
        for ev in [
            connect(1, "A", None),
            connect(2, "B", None),
            json!({"event": "playing", "on": true}),
            json!({"event": "pressed", "pad": 1}),
            json!({"event": "pressed", "pad": 2}),
            json!({"event": "gone", "pad": 2}),
            connect(3, "Spare", None),
            json!({"event": "playing", "on": false}),
        ] {
            boards.push(send(&mut t, ev, t0));
        }
        assert_eq!(
            numbers(&boards[6]),
            [(Some(1), Some(1)), (Some(3), Some(2))]
        );
        assert!(boards[6].removed.is_empty());
        assert_eq!(
            numbers(&boards[7]),
            [(Some(1), Some(1)), (Some(3), Some(2))]
        );
    }

    /// A serial on a cable and on Bluetooth with `link` is one card, the cable's. Without
    /// `link`, as Android and Apple send it, each connection is a card.
    #[test]
    fn a_link_joins_one_serial_into_one_card() {
        let t0 = Instant::now();
        let on = |pad: i32, link: &str| {
            let mut ev = connect(pad, "DualSense", Some(SERIAL));
            ev["link"] = json!(link);
            ev
        };
        let mut t = Table::default();
        send(&mut t, on(1, "bluetooth"), t0);
        send(&mut t, json!({"event": "pressed", "pad": 1}), t0);
        let b = send(&mut t, on(2, "usb"), t0);
        assert_eq!(numbers(&b), [(Some(2), Some(1))]);
        assert!(
            b.board && b.controllers[0].acting,
            "the card is the cable's now"
        );
        let b = send(&mut t, json!({"event": "gone", "pad": 2}), t0);
        assert_eq!(numbers(&b), [(Some(1), Some(1))]);

        let mut t = Table::default();
        send(&mut t, connect(1, "DualSense", Some(SERIAL)), t0);
        let b = send(&mut t, connect(2, "DualSense", Some(SERIAL)), t0);
        assert_eq!(numbers(&b), [(Some(1), Some(1)), (Some(2), Some(2))]);
    }

    /// With every wire pad taken, a controller in use in a game says so on its card; on the
    /// console it does not.
    #[test]
    fn a_controller_past_the_last_wire_pad_is_left_out_in_a_game() {
        let t0 = Instant::now();
        let mut t = Table::default();
        let max = punktfunk_core::input::MAX_PADS as i32;
        for pad in 1..=max {
            send(&mut t, connect(pad, &format!("P{pad}"), None), t0);
        }
        let b = send(&mut t, connect(max + 1, "Extra", None), t0);
        let extra = |b: &Board| {
            b.controllers
                .iter()
                .find(|c| c.pad == Some(max + 1))
                .unwrap()
                .left_out
        };
        assert!(!extra(&b), "the console");
        let b = send(&mut t, json!({"event": "playing", "on": true}), t0);
        assert!(extra(&b), "a game");
        assert!(b.controllers.iter().filter(|c| c.left_out).count() == 1);
    }

    /// Bad JSON is only the time passing, and the board still answers.
    #[test]
    fn bad_json_is_a_tick() {
        let mut t = Table::default();
        let b: Board = serde_json::from_str(&t.step_json("{ nope", Instant::now())).unwrap();
        assert!(b.controllers.is_empty() && !b.board);
    }
}
