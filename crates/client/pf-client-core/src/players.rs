//! Player numbers: which controller is Player 1, 2, 3 on this device. Pure rules with no SDL,
//! no clock and no thread: an [`Event`] goes into [`Players::step`] with the time it happened,
//! and the readers answer. Every pad stack calls the same rules.
//!
//! Words, as `design/controllers-and-players.md` §4 uses them:
//! - *in use*: a controller somebody holds. Only a controller in use has a number.
//! - *resting*: connected, and nobody pressed anything on it for [`REST_AFTER`]. No number.
//! - *placed*: in the remembered order, which [`save_order`] keeps on disk.
//! - *held*: it dropped out of a running game, and its number waits [`HOLD_FOR`] for it.
//! - *link*: one connection of a controller. Two with one serial, one on a cable and one on a
//!   radio, are one controller: the cable carries it, and the rules do not count the other.
//!
//! While nothing plays, controllers in use are numbered 1..n with no gap: placed ones first, in
//! the remembered order, then the rest in the order they came into use. While a stream runs no
//! number changes. When every controller is Steam's virtual one, Steam's plug order is the order.
//! Each rule is a row of the table test in `players/tests.rs`.

use crate::menu_nav::PadLink;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;
use std::time::{Duration, Instant};

/// Untouched this long, a controller rests. About when a wireless controller turns itself off.
pub const REST_AFTER: Duration = Duration::from_secs(10 * 60);
/// A dropped player's number waits this long for a controller to take it.
pub const HOLD_FOR: Duration = Duration::from_secs(5 * 60);
/// The highest number: one per wire pad index.
const MAX_NUMBER: u8 = punktfunk_core::input::MAX_PADS as u8;

/// A player number's colour: blue, red, green, pink, orange, cyan, yellow, purple. The console's
/// tags and the controllers' light bars both read it.
pub const COLOURS: [[u8; 3]; 8] = [
    [107, 166, 255],
    [255, 122, 107],
    [74, 222, 148],
    [245, 140, 222],
    [255, 166, 77],
    [77, 214, 235],
    [245, 214, 77],
    [168, 128, 255],
];

/// The colour of player `number`; numbers past eight start the list again.
pub fn colour(number: u8) -> [u8; 3] {
    COLOURS[usize::from(number.saturating_sub(1)) % COLOURS.len()]
}

/// One controller's identity, stable across runs. A serial is a Bluetooth address, so neither
/// `Debug` nor `Display` prints it; only `players.json` stores it.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PadId(String);

/// A held place's line, with the `left` seconds it still waits as minutes and seconds. The
/// players screen, the stream's chrome and each client's note over the stream say it.
pub fn held_line(left: u32) -> String {
    pf_l10n::console::console_pad_held(format!("{}:{:02}", left / 60, left % 60))
}

/// The serial where the controller reports one, else its `key` (`vid:pid:name`). `ordinal`
/// tells connected controllers with the same serial or key apart: [`Players::id_for`] picks it.
pub fn pad_id(serial: Option<&str>, key: &str, ordinal: u8) -> PadId {
    match serial.filter(|s| !s.is_empty()) {
        Some(serial) if ordinal == 0 => PadId(format!("sn:{serial}")),
        Some(serial) => PadId(format!("sn:{serial}#{ordinal}")),
        None => PadId(format!("key:{key}#{ordinal}")),
    }
}

impl PadId {
    /// The key a controller with no serial is known by, its ordinal left off; `None` for a
    /// serial.
    fn key(&self) -> Option<&str> {
        let rest = self.0.strip_prefix("key:")?;
        Some(rest.rsplit_once('#').map_or(rest, |(key, _)| key))
    }
}

impl fmt::Display for PadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.starts_with("sn:") {
            f.write_str("sn:…")
        } else {
            f.write_str(&self.0)
        }
    }
}

impl fmt::Debug for PadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PadId({self})")
    }
}

/// One entry of the remembered order, with the name the controller last had.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    pub id: PadId,
    pub name: String,
}

/// Change order (design §3.4): start it, finish it with OK, or leave it with Back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Start,
    Done,
    Back,
}

/// What happened. `pad` is the platform's handle of a connected controller (SDL's instance id,
/// Android's device id), unique while it stays connected. A command names a controller by the
/// handle of either of its links.
#[derive(Clone, Debug)]
pub enum Event {
    /// `id` comes from [`Players::id_for`] just before, with the same `link`. `at_start`: it
    /// was there when the app started, so it rests until its first press; after
    /// [`Players::stream_first`] only when another was there too. `steam`: Steam Input's
    /// virtual pad.
    Connected {
        pad: u32,
        id: PadId,
        name: String,
        at_start: bool,
        steam: bool,
        link: PadLink,
    },
    Gone {
        pad: u32,
    },
    /// The controller on link `from` goes on under `to`, another handle of the same device: a
    /// Steam Deck's own controls are Steam's pad on the console and the raw pad in a stream.
    /// Its number, its place and its side stay. `steam`: `to` is Steam's virtual pad.
    Carried {
        from: u32,
        to: u32,
        steam: bool,
    },
    /// A button, or a stick past its dead zone. `in_game`: the controller's side shows a
    /// stream, so the press reached a game and not the console.
    Pressed {
        pad: u32,
        in_game: bool,
    },
    /// A stream started (`true`) or ended.
    Playing(bool),
    /// The held `number` gives up its place while the game plays on: the stream that kept it
    /// ended beside another.
    HoldEnds {
        number: u8,
    },
    /// The window shows more than one side (`true`), or one again. During a split a held
    /// place waits for the controller that left it: a new controller picks a side first.
    Split(bool),
    /// The Player row: swap with whoever holds number `to`.
    Step {
        pad: u32,
        to: u8,
    },
    Forget {
        pad: u32,
    },
    /// A retired "Use controller" pin: this controller goes first in the remembered order, as a
    /// person's step to 1 would, though it rests or a game runs.
    Place {
        pad: u32,
    },
    Order(Ask),
    /// Only time passed.
    Tick,
}

/// What a step moved, for the caller to act on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    /// A number, a resting, held or placed mark, or the list itself: publish the controllers.
    pub board: bool,
    /// The remembered order: save it ([`save_order`]).
    pub order: bool,
    /// Numbers whose virtual pad goes from the host now: a drop that is not held, a hold that
    /// ran out or ended with its stream.
    pub removed: Vec<u8>,
    /// Controllers that another of their links carries now, as `(the handle that carried it,
    /// the handle that carries it)`. The number and its virtual pad stay.
    pub handed: Vec<(u32, u32)>,
}

/// A connected controller, or the place of a held one.
#[derive(Clone, Debug)]
pub struct Controller {
    /// The link that carries it; `None` while held.
    pub pad: Option<u32>,
    pub id: PadId,
    pub name: String,
    /// `None` while resting.
    pub number: Option<u8>,
    pub placed: bool,
    /// When the hold started.
    pub held: Option<Instant>,
    steam: bool,
    in_use: bool,
    /// It was connected when the app started.
    at_start: bool,
    /// A person pressed it since it connected.
    pressed: bool,
    last_press: Instant,
    /// When it last came into use, as a count of events: the order unplaced ones take.
    came: u64,
    /// When it connected, the same way: Steam's order, and the board's for resting ones.
    plugged: u64,
    /// Sent input in this stream, so the host has built its pad.
    played: bool,
    /// How `pad` reaches this device.
    link: PadLink,
    /// Its other link while it is on a cable and on a radio at once. The rules do not count it.
    spare: Option<(u32, PadLink)>,
    /// The link that carried it before the one that does now, for a window that still knows
    /// it by that handle.
    pub was: Option<u32>,
}

impl Controller {
    pub fn resting(&self) -> bool {
        self.pad.is_some() && self.number.is_none()
    }

    /// A person pressed it since it connected: proof that someone holds it.
    pub fn has_pressed(&self) -> bool {
        self.pressed
    }

    /// The handles of its links: the one that carries it, then the other.
    pub fn links(&self) -> impl Iterator<Item = u32> {
        self.pad.into_iter().chain(self.spare.map(|s| s.0))
    }

    /// The time a held number still waits.
    pub fn hold_left(&self, now: Instant) -> Option<Duration> {
        let since = self.held?;
        Some(HOLD_FOR.saturating_sub(now.saturating_duration_since(since)))
    }
}

/// A running Change order: who pressed, in order, and the order Back restores.
#[derive(Debug)]
struct OrderAsk {
    pressed: Vec<PadId>,
    before: Vec<Placed>,
}

/// The rules' state: one per process.
#[derive(Debug, Default)]
pub struct Players {
    /// Board order: numbers first, then resting ones in plug order.
    list: Vec<Controller>,
    order: Vec<Placed>,
    playing: bool,
    /// The window shows more than one side ([`Event::Split`]).
    split: bool,
    ask: Option<OrderAsk>,
    stream_first: bool,
    events: u64,
    order_moved: bool,
    handed: Vec<(u32, u32)>,
}

impl Players {
    /// The rules over a remembered order ([`load_order`]).
    pub fn new(order: Vec<Placed>) -> Players {
        Players {
            order,
            ..Players::default()
        }
    }

    /// The app's first screen was a stream, so nobody chose a controller on a start screen.
    pub fn stream_first(mut self) -> Players {
        self.stream_first = true;
        self
    }

    /// Every connected controller and every held number, in board order.
    pub fn controllers(&self) -> &[Controller] {
        &self.list
    }

    /// `c` has no serial and another controller, connected or held, shares its key: the rules
    /// cannot tell the two apart, and one may come back under the other's id and number.
    pub fn twin(&self, c: &Controller) -> bool {
        let Some(key) = c.id.key() else { return false };
        (self.list.iter()).any(|o| !std::ptr::eq(o, c) && o.id.key() == Some(key))
    }

    /// The controller that link `pad` carries. A link the rules do not count has none.
    pub fn controller(&self, pad: u32) -> Option<&Controller> {
        self.list.iter().find(|c| c.pad == Some(pad))
    }

    /// The handle that carries the controller `pad` is a link of.
    pub fn carrier(&self, pad: u32) -> Option<u32> {
        self.at_link(pad).and_then(|i| self.list[i].pad)
    }

    /// `pad` is the other link of a controller that a cable carries.
    pub fn spare(&self, pad: u32) -> bool {
        self.list
            .iter()
            .any(|c| c.spare.is_some_and(|s| s.0 == pad))
    }

    /// Controller `pad` is in use in a running game and has no number: every wire pad is taken.
    pub fn left_out(&self, pad: u32) -> bool {
        self.playing
            && self
                .controller(pad)
                .is_some_and(|c| c.in_use && c.number.is_none())
    }

    pub fn order(&self) -> &[Placed] {
        &self.order
    }

    /// The number Change order waits on, while it runs. One past the count of controllers in
    /// use means everyone has pressed.
    pub fn waits_on(&self) -> Option<u8> {
        let ask = self.ask.as_ref()?;
        Some(u8::try_from(ask.pressed.len() + 1).unwrap_or(u8::MAX))
    }

    /// Change order runs and controller `pad` has not pressed in it: its next press takes a
    /// number, so that press belongs to Change order alone. A controller the rules do not count
    /// waits as well.
    pub fn awaits(&self, pad: u32) -> bool {
        let Some(ask) = &self.ask else { return false };
        self.controller(pad)
            .is_none_or(|c| !ask.pressed.contains(&c.id))
    }

    /// Every connected controller is Steam's virtual one: Steam sets the order (R8).
    pub fn steam_in_front(&self) -> bool {
        let mut connected = self.list.iter().filter(|c| c.pad.is_some()).peekable();
        connected.peek().is_some() && connected.all(|c| c.steam)
    }

    /// The id a controller connecting now over `link` takes: the id of the connected controller
    /// it is the other link of ([`Self::second_link`]), else [`pad_id`] with the lowest ordinal
    /// no connected controller has. Twins without a serial therefore share their placements as
    /// a group.
    pub fn id_for(&self, serial: Option<&str>, key: &str, link: PadLink) -> PadId {
        let first = pad_id(serial, key, 0);
        if self.second_link(&first, link).is_some() {
            return first;
        }
        (0..=u8::MAX)
            .map(|n| pad_id(serial, key, n))
            .find(|id| !self.list.iter().any(|c| c.pad.is_some() && c.id == *id))
            .unwrap_or_else(|| pad_id(serial, key, u8::MAX))
    }

    /// Apply one event at `now`, then the rules that run on time.
    pub fn step(&mut self, ev: Event, now: Instant) -> Changed {
        let before = self.shown();
        self.order_moved = false;
        let mut removed = Vec::new();
        match ev {
            Event::Connected {
                pad,
                id,
                name,
                at_start,
                steam,
                link,
            } => {
                if !self.joins(pad, &id, link) {
                    self.connected(pad, id, name, at_start, steam, link, now);
                }
            }
            Event::Gone { pad } => self.gone(pad, now, &mut removed),
            Event::Carried { from, to, steam } => self.carried(from, to, steam),
            Event::Pressed { pad, in_game } => self.pressed(pad, in_game, now),
            Event::Playing(on) => self.set_playing(on, &mut removed),
            Event::HoldEnds { number } => {
                let before = self.list.len();
                (self.list).retain(|c| c.pad.is_some() || c.number != Some(number));
                if self.list.len() != before {
                    removed.push(number);
                }
            }
            Event::Step { pad, to } => self.step_to(pad, to),
            Event::Forget { pad } => {
                if let Some(id) = self.at_link(pad).map(|i| self.list[i].id.clone()) {
                    let order = self.order.iter().filter(|p| p.id != id).cloned().collect();
                    self.set_order(order);
                }
            }
            Event::Place { pad } => {
                if let Some(i) = self.at_link(pad) {
                    self.place_first(&[i]);
                }
            }
            Event::Order(ask) => self.order_ask(ask),
            Event::Split(on) => self.split = on,
            Event::Tick => {}
        }
        self.settle(now, &mut removed);
        Changed {
            board: self.shown() != before,
            order: self.order_moved,
            removed,
            handed: std::mem::take(&mut self.handed),
        }
    }

    fn at(&self, pad: u32) -> Option<usize> {
        self.list.iter().position(|c| c.pad == Some(pad))
    }

    /// The controller `pad` is either link of.
    fn at_link(&self, pad: u32) -> Option<usize> {
        self.list.iter().position(|c| c.links().any(|l| l == pad))
    }

    /// The connected controller that a connection with `id` over `link` is the other link of:
    /// a serial, and one link on a cable while the other is on a radio. Without a serial, or
    /// with a link not known, a connection is a controller of its own.
    fn second_link(&self, id: &PadId, link: PadLink) -> Option<usize> {
        let cable = |l: PadLink| l == PadLink::Usb;
        let radio = |l: PadLink| matches!(l, PadLink::Bluetooth | PadLink::Wireless);
        let pair = |a: PadLink| (cable(a) && radio(link)) || (radio(a) && cable(link));
        if !id.0.starts_with("sn:") {
            return None;
        }
        (self.list.iter())
            .position(|c| c.pad.is_some() && c.spare.is_none() && c.id == *id && pair(c.link))
    }

    /// Connection `pad` is the other link of a connected controller: it joins that controller,
    /// and the cable carries it. True when it joined.
    fn joins(&mut self, pad: u32, id: &PadId, link: PadLink) -> bool {
        if self.at_link(pad).is_some() {
            return true;
        }
        let Some(i) = self.second_link(id, link) else {
            return false;
        };
        let c = &mut self.list[i];
        if link == PadLink::Usb {
            let was = c.pad.replace(pad).unwrap_or(pad);
            c.spare = Some((was, std::mem::replace(&mut c.link, link)));
            c.was = Some(was);
            self.handed.push((was, pad));
        } else {
            c.spare = Some((pad, link));
        }
        true
    }

    fn next_event(&mut self) -> u64 {
        self.events += 1;
        self.events
    }

    #[allow(clippy::too_many_arguments)]
    fn connected(
        &mut self,
        pad: u32,
        id: PadId,
        name: String,
        at_start: bool,
        steam: bool,
        link: PadLink,
        now: Instant,
    ) {
        let plugged = self.next_event();
        let in_use = !at_start || steam || self.stream_first;
        let came = if in_use { self.next_event() } else { 0 };
        self.list.push(Controller {
            pad: Some(pad),
            id,
            name,
            number: None,
            placed: false,
            held: None,
            steam,
            in_use,
            at_start,
            pressed: false,
            last_press: now,
            came,
            plugged,
            played: false,
            link,
            spare: None,
            was: None,
        });
    }

    /// A controller whose other link stays goes on over that link, as the same player. A drop
    /// in a game is held when it has played and someone else has too (design §5.3).
    fn gone(&mut self, pad: u32, now: Instant, removed: &mut Vec<u8>) {
        if let Some(c) = (self.list.iter_mut()).find(|c| c.spare.is_some_and(|s| s.0 == pad)) {
            c.spare = None;
            return;
        }
        let Some(i) = self.at(pad) else { return };
        if let Some((other, link)) = self.list[i].spare.take() {
            (self.list[i].pad, self.list[i].link) = (Some(other), link);
            self.list[i].was = Some(pad);
            self.handed.push((pad, other));
            return;
        }
        if let Some(ask) = &mut self.ask {
            ask.pressed.retain(|id| *id != self.list[i].id);
        }
        if let (true, Some(number)) = (self.playing, self.list[i].number) {
            let players = self.list.iter().filter(|c| c.played).count();
            if self.list[i].played && players >= 2 {
                let c = &mut self.list[i];
                c.pad = None;
                c.held = Some(now);
                return;
            }
            removed.push(number);
        }
        self.list.remove(i);
    }

    /// The controller link `from` carries goes on under `to`. A handle the rules know already
    /// stays as it is.
    fn carried(&mut self, from: u32, to: u32, steam: bool) {
        if self.at_link(to).is_some() {
            return;
        }
        let Some(i) = self.at(from) else { return };
        let c = &mut self.list[i];
        (c.pad, c.was, c.steam) = (Some(to), Some(from), steam);
        self.handed.push((from, to));
    }

    /// A press counts as playing only when it reached a game: a controller that steers the
    /// console beside another side's game is not held when it drops (design §8.6).
    fn pressed(&mut self, pad: u32, in_game: bool, now: Instant) {
        let Some(i) = self.at(pad) else { return };
        let playing = self.playing && in_game;
        let came = if self.list[i].in_use {
            None
        } else {
            Some(self.next_event())
        };
        let c = &mut self.list[i];
        c.last_press = now;
        c.pressed = true;
        c.played |= playing;
        if let Some(came) = came {
            c.in_use = true;
            c.came = came;
        }
        let id = c.id.clone();
        if let Some(ask) = &mut self.ask {
            if !ask.pressed.contains(&id) {
                ask.pressed.push(id);
                self.place_asked();
            }
        }
    }

    /// A stream's start cancels Change order and starts a fresh count of who played. Its end
    /// drops every hold.
    fn set_playing(&mut self, on: bool, removed: &mut Vec<u8>) {
        if on == self.playing {
            return;
        }
        self.playing = on;
        for c in &mut self.list {
            c.played = false;
        }
        if on {
            self.order_ask(Ask::Back);
        } else {
            removed.extend(
                self.list
                    .iter()
                    .filter(|c| c.pad.is_none())
                    .filter_map(|c| c.number),
            );
            self.list.retain(|c| c.pad.is_some());
        }
    }

    /// R4. Everyone up to the higher of the two numbers becomes placed, so the swap moves
    /// nobody else.
    fn step_to(&mut self, pad: u32, to: u8) {
        if self.playing || self.ask.is_some() || self.steam_in_front() {
            return;
        }
        let mut ranked = self.ranked();
        ranked.truncate(usize::from(MAX_NUMBER));
        let at = self.at_link(pad);
        let Some(from) = ranked.iter().position(|&i| Some(i) == at) else {
            return;
        };
        let to = usize::from(to);
        if to == 0 || to > ranked.len() || to - 1 == from {
            return;
        }
        ranked.swap(from, to - 1);
        ranked.truncate(from.max(to - 1) + 1);
        self.place_first(&ranked);
    }

    fn order_ask(&mut self, ask: Ask) {
        match ask {
            Ask::Start if !self.playing && self.ask.is_none() && !self.steam_in_front() => {
                let before = self.order.clone();
                self.ask = Some(OrderAsk {
                    pressed: Vec::new(),
                    before,
                });
            }
            Ask::Done if self.ask.is_some() => {
                self.place_asked();
                self.ask = None;
            }
            Ask::Back => {
                if let Some(ask) = self.ask.take() {
                    self.set_order(ask.before);
                }
            }
            Ask::Start | Ask::Done => {}
        }
    }

    /// R5: those who pressed, in press order, then everyone else in use as numbered now.
    fn place_asked(&mut self) {
        let Some(ask) = &self.ask else { return };
        let mut first: Vec<usize> = (ask.pressed.iter())
            .filter_map(|id| {
                self.list
                    .iter()
                    .position(|c| c.pad.is_some() && c.id == *id)
            })
            .collect();
        let rest: Vec<usize> = self
            .ranked()
            .into_iter()
            .filter(|i| !first.contains(i))
            .collect();
        first.extend(rest);
        self.place_first(&first);
    }

    /// The order becomes these controllers, then the rest of the old order as it was.
    fn place_first(&mut self, list: &[usize]) {
        let mut order: Vec<Placed> = (list.iter())
            .map(|&i| Placed {
                id: self.list[i].id.clone(),
                name: self.list[i].name.clone(),
            })
            .collect();
        let rest: Vec<Placed> = (self.order.iter())
            .filter(|p| !order.iter().any(|o| o.id == p.id))
            .cloned()
            .collect();
        order.extend(rest);
        self.set_order(order);
    }

    fn set_order(&mut self, order: Vec<Placed>) {
        if order != self.order {
            self.order = order;
            self.order_moved = true;
        }
    }

    /// Controllers in use, in number order as R2 or R8 has it.
    fn ranked(&self) -> Vec<usize> {
        let steam = self.steam_in_front();
        let mut ranked: Vec<usize> = (0..self.list.len())
            .filter(|&i| self.list[i].pad.is_some() && self.list[i].in_use)
            .collect();
        if steam {
            ranked.sort_by_key(|&i| self.list[i].plugged);
        } else {
            let place = |i: usize| self.order.iter().position(|p| p.id == self.list[i].id);
            ranked.sort_by_key(|&i| (place(i).unwrap_or(usize::MAX), self.list[i].came));
        }
        ranked
    }

    /// The one place that keeps controllers from resting: a running game or an open split
    /// (design §8.4).
    fn never_rests(&self) -> bool {
        self.playing || self.split
    }

    /// The rules that run on time and on every event: holds run out, controllers rest, then
    /// numbers follow (R2, R3, R8).
    fn settle(&mut self, now: Instant, removed: &mut Vec<u8>) {
        self.list.retain(|c| {
            let over = c
                .held
                .is_some_and(|since| now.saturating_duration_since(since) >= HOLD_FOR);
            if over {
                removed.extend(c.number);
            }
            !over
        });
        let steam = self.steam_in_front();
        let rests = !steam && !self.never_rests();
        // No start screen showed who plays: one controller there is the player's, and of
        // several each waits for its press.
        let several = self.stream_first && self.list.iter().filter(|c| c.at_start).count() > 1;
        for c in self.list.iter_mut().filter(|c| c.pad.is_some()) {
            let waits = several && c.at_start && !c.pressed;
            let idle = rests && now.saturating_duration_since(c.last_press) >= REST_AFTER;
            if steam {
                c.in_use = true;
            } else if waits || idle {
                c.in_use = false;
            }
        }
        if self.playing {
            self.seat_newcomers();
        } else {
            let ranked = self.ranked();
            for c in &mut self.list {
                c.number = None;
            }
            for (n, i) in (1..=MAX_NUMBER).zip(ranked) {
                self.list[i].number = Some(n);
            }
        }
        for c in &mut self.list {
            c.placed = !steam && self.order.iter().any(|p| p.id == c.id);
        }
        self.list
            .sort_by_key(|c| (c.number.unwrap_or(u8::MAX), c.plugged));
    }

    /// R3: in a game a controller that comes into use takes its own held number, else the
    /// lowest held one, else the lowest free one. During a split it takes no held number but
    /// its own.
    fn seat_newcomers(&mut self) {
        let mut fresh: Vec<usize> = (0..self.list.len())
            .filter(|&i| {
                let c = &self.list[i];
                c.pad.is_some() && c.in_use && c.number.is_none()
            })
            .collect();
        fresh.sort_by_key(|&i| self.list[i].came);
        for i in fresh {
            let holds = || {
                self.list
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.held.is_some())
            };
            let own = holds()
                .find(|(_, c)| c.id == self.list[i].id)
                .map(|(j, _)| j);
            let spare = || holds().min_by_key(|(_, c)| c.number).map(|(j, _)| j);
            let hold = own.or_else(|| (!self.split).then(spare).flatten());
            let number = match hold {
                Some(j) => {
                    self.list[j].held = None;
                    self.list[i].played = true;
                    self.list[j].number.take()
                }
                None => (1..=MAX_NUMBER).find(|n| !self.list.iter().any(|c| c.number == Some(*n))),
            };
            self.list[i].number = number;
        }
        self.list.retain(|c| c.pad.is_some() || c.held.is_some());
    }

    /// What the board shows, to tell whether a step moved it. `plugged` names the controller,
    /// and the handles of its links name its card.
    fn shown(&self) -> Vec<Shown> {
        (self.list.iter())
            .map(|c| {
                let left_out = c.pad.is_some_and(|p| self.left_out(p));
                let marks = [c.placed, c.held.is_some(), left_out];
                (c.plugged, c.number, marks, [c.pad, c.spare.map(|s| s.0)])
            })
            .collect()
    }
}

/// One controller as the board shows it: when it connected, its number, its marks, and the
/// handles of its links.
type Shown = (u64, Option<u8>, [bool; 3], [Option<u32>; 2]);

/// The file beside the known-hosts store.
const FILE: &str = "client-players.json";

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    order: Vec<Placed>,
}

/// The remembered order. A missing or broken file is an empty order.
pub fn load_order() -> Vec<Placed> {
    (crate::trust::config_dir().ok())
        .map(|dir| load_at(&dir.join(FILE)))
        .unwrap_or_default()
}

/// Keep the order, through the known-hosts store's atomic write.
pub fn save_order(order: &[Placed]) -> anyhow::Result<()> {
    save_at(&crate::trust::config_dir()?.join(FILE), order)
}

fn load_at(path: &Path) -> Vec<Placed> {
    crate::trust::load_json_or_default::<Stored>(path).order
}

fn save_at(path: &Path, order: &[Placed]) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let stored = Stored {
        order: order.to_vec(),
    };
    crate::trust::write_atomic(path, &serde_json::to_vec_pretty(&stored)?)?;
    Ok(())
}

pub mod table;

#[cfg(test)]
mod tests;
