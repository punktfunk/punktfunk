//! Player numbers in the pad worker, over plain values. [`Numbers`] holds the process's one
//! [`Players`] table and feeds it what the worker sees: a counted controller once it is open
//! (its serial is readable only then), a disconnect, a press, a stream starting and ending, and
//! the time. [`Numbers::due`] says which open controllers to declare to the host, and where: a
//! controller's wire index is its player number minus one, so one controller is still index 0.
//!
//! A controller the rules leave resting stays open but undeclared during a stream; its first
//! press gives it a number, and the worker declares it before it routes that press.
//!
//! One table serves every side of the window: the numbers freeze with the first stream on any
//! side and are ordered again after the last. A controller that drops out of a game the rules
//! hold keeps its wire pad on the host of its side, at rest and with no remove, until a
//! controller resumes it ([`Numbers::resume`]) or the hold ends ([`Numbers::take_ended`]). A
//! controller whose other link takes over resumes its pad the same way ([`Numbers::pass_on`]).
//!
//! A controller no stream holds shows its number: the number's colour on the light bar and the
//! number on the player lights ([`Lit`]). Identify flashes it ([`flash`]).
//!
//! Change order runs here, not in the console: a controller's first press in it takes the next
//! number, and [`Numbers::awaits`] keeps that press from the console's menu.
//!
//! No SDL type: the tests below run on the Mac.

use crate::menu_nav::{PadInfo, PadLink};
use crate::players::{colour, Ask, Changed, Controller, Event, Placed, Players};
use crate::sides::SideId;
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::ARRIVAL_FLAG_PLACED;
use std::time::{Duration, Instant};

/// How often the rules hear that only time passed: resting and holds count in minutes.
const TICK: Duration = Duration::from_secs(1);

/// The controllers the rules count, of the connected `(pad, steam_virtual)` in plug order:
/// every real one and `deck`, Steam's pad for a Steam Deck's own controls, which have no real
/// pad on the console. With no real one, every one of Steam's pads. Any other Steam pad shadows
/// a real controller and would count it twice.
pub(super) fn counted(pads: &[(u32, bool)], deck: Option<u32>) -> Vec<u32> {
    let none_real = pads.iter().all(|p| p.1);
    (pads.iter())
        .filter(|p| none_real || !p.1 || Some(p.0) == deck)
        .map(|p| p.0)
        .collect()
}

/// Identify's light changes this often: on, off, on…
const FLASH: Duration = Duration::from_millis(150);
/// Light changes in one Identify: three flashes, about a second.
const FLASHES: u128 = 6;

/// [`InputKind::GamepadArrival`](punktfunk_core::input::InputKind::GamepadArrival) `flags`
/// for wire pad `index`. Unplaced, the word is the index alone, as before player numbers.
pub(super) fn arrival_flags(index: u8, placed: bool) -> u32 {
    u32::from(index) | if placed { ARRIVAL_FLAG_PLACED } else { 0 }
}

/// A wire pad the host of `side` keeps for a held number: the kind it was declared as, and the
/// key and kind of the controller that dropped, for its card.
struct Held {
    index: u8,
    side: SideId,
    declared: GamepadPref,
    key: String,
    pref: GamepadPref,
}

/// What a controller declared on a wire pad finds there ([`Numbers::resume`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Resumed {
    /// No place was held on that pad.
    Fresh,
    /// The host of the same side held the place: it built this kind there.
    Kept(GamepadPref),
    /// The host of this other side held the place, and lets its pad go now.
    Elsewhere(SideId),
}

pub(super) struct Numbers {
    players: Players,
    /// Wire pads kept for held numbers.
    held: Vec<Held>,
    /// Wire pads whose hold ended since [`Self::take_ended`], each with its side: a remove is owed.
    ended: Vec<(u8, SideId)>,
    /// The sides a stream is attached on.
    streaming: Vec<SideId>,
    /// SDL's pads when the worker started: the rules rest them until a first press.
    at_start: Vec<u32>,
    acting: Option<u32>,
    ticked: Option<Instant>,
    /// What the steps moved since [`Self::take`].
    changed: Changed,
    /// `(the link that stopped carrying a controller, the link that carries it now)`, since
    /// [`Self::take_handed`].
    handed: Vec<(u32, u32)>,
    /// The key the retired "Use controller" row stored, until its controller is counted.
    pin: Option<String>,
    /// The pin's controller went first in the order, and its key is still stored.
    pin_placed: bool,
}

impl Numbers {
    pub(super) fn new(order: Vec<Placed>, at_start: Vec<u32>) -> Numbers {
        Numbers {
            players: Players::new(order),
            held: Vec::new(),
            ended: Vec::new(),
            streaming: Vec::new(),
            at_start,
            acting: None,
            ticked: None,
            changed: Changed::default(),
            handed: Vec::new(),
            pin: None,
            pin_placed: false,
        }
    }

    /// The process started straight into a stream ([`Players::stream_first`]).
    pub(super) fn stream_first(mut self) -> Numbers {
        self.players = self.players.stream_first();
        self
    }

    /// The retired pin to place first: the controller with this `PadInfo::key`, the first time
    /// the rules count it. A pin whose controller never comes stays.
    pub(super) fn retiring(mut self, pin: Option<String>) -> Numbers {
        self.pin = pin;
        self
    }

    /// True once, after the retired pin's controller was placed: its stored key can go.
    pub(super) fn take_placed_pin(&mut self) -> bool {
        std::mem::take(&mut self.pin_placed)
    }

    /// One event into the rules. A removed number whose pad is held ends that hold. The number
    /// Change order waits on is on the board too, and the acting mark follows a controller to
    /// the link that carries it.
    fn step(&mut self, ev: Event, now: Instant) {
        let waits_on = self.players.waits_on();
        let c = self.players.step(ev, now);
        for &(from, to) in &c.handed {
            self.handed.push((from, to));
            if self.acting == Some(from) {
                self.acting = Some(to);
            }
        }
        self.changed.board |= self.players.waits_on() != waits_on;
        for &number in &c.removed {
            if let Some(i) = self.held.iter().position(|h| h.index + 1 == number) {
                let held = self.held.remove(i);
                self.ended.push((held.index, held.side));
            }
        }
        self.changed.board |= c.board;
        self.changed.order |= c.order;
        self.changed.removed.extend(c.removed);
    }

    /// A counted controller is open on `link`: the rules hear of it once, under its serial when
    /// SDL reads one, else under its key.
    pub(super) fn opened(
        &mut self,
        pad: u32,
        serial: Option<&str>,
        info: &PadInfo,
        link: PadLink,
        now: Instant,
    ) {
        if self.knows(pad) {
            return;
        }
        let ev = Event::Connected {
            pad,
            id: self.players.id_for(serial, &info.key, link),
            name: info.name.clone(),
            at_start: self.at_start.contains(&pad),
            steam: info.steam_virtual,
            link,
        };
        self.step(ev, now);
        if self.pin.as_deref() == Some(info.key.as_str()) {
            self.pin = None;
            self.pin_placed = true;
            self.step(Event::Place { pad }, now);
        }
    }

    /// The controller on link `from` goes on under the handle `to`
    /// ([`Event::Carried`]).
    pub(super) fn carried(&mut self, from: u32, to: u32, steam: bool, now: Instant) {
        self.step(Event::Carried { from, to, steam }, now);
    }

    /// Every link the rules know that is not in `counted` is gone: unplugged, or a virtual pad
    /// once a real one is there.
    pub(super) fn keep(&mut self, counted: &[u32], now: Instant) {
        let gone: Vec<u32> = (self.players.controllers().iter())
            .flat_map(|c| c.links())
            .filter(|pad| !counted.contains(pad))
            .collect();
        for pad in gone {
            self.step(Event::Gone { pad }, now);
        }
    }

    /// A button went down, or a stick or trigger passed half its travel. `in_game`: the
    /// controller's side has a stream. A controller the rules do not count never acts.
    pub(super) fn press(&mut self, pad: u32, now: Instant, in_game: bool) {
        if self.players.controller(pad).is_none() {
            return;
        }
        if self.acting != Some(pad) {
            self.acting = Some(pad);
            self.changed.board = true;
        }
        self.step(Event::Pressed { pad, in_game }, now);
    }

    /// A stream attaches on `side` (`true`, once the rules know its open controllers) or
    /// detaches. The rules hear a game start with the first stream and end after the last. A
    /// stream that ends beside another gives up the places its host held.
    pub(super) fn stream(&mut self, side: SideId, on: bool, now: Instant) {
        let was = !self.streaming.is_empty();
        self.streaming.retain(|s| *s != side);
        if on {
            self.streaming.push(side);
        }
        let playing = !self.streaming.is_empty();
        if playing != was {
            self.step(Event::Playing(playing), now);
        } else if !on {
            let ends: Vec<u8> = (self.held.iter())
                .filter(|h| h.side == side)
                .map(|h| h.index + 1)
                .collect();
            for number in ends {
                self.step(Event::HoldEnds { number }, now);
            }
        }
        if !on {
            // A pad kept for a link that never resumed it ends with its side's stream.
            let (ended, kept) = std::mem::take(&mut self.held)
                .into_iter()
                .partition(|h| h.side == side);
            self.held = kept;
            self.ended
                .extend(ended.iter().map(|h: &Held| (h.index, h.side)));
        }
    }

    /// The window shows more than one side, or one again. During a split a held place waits
    /// for its own controller, and a new controller takes a free number and picks a side.
    pub(super) fn split(&mut self, on: bool, now: Instant) {
        self.step(Event::Split(on), now);
    }

    /// The time, at most once a [`TICK`]. True when the rules heard it.
    pub(super) fn tick(&mut self, now: Instant) -> bool {
        if self
            .ticked
            .is_some_and(|t| now.saturating_duration_since(t) < TICK)
        {
            return false;
        }
        self.ticked = Some(now);
        self.step(Event::Tick, now);
        true
    }

    pub(super) fn controller(&self, pad: u32) -> Option<&Controller> {
        self.players.controller(pad)
    }

    /// The rules know link `pad`: it carries a controller, or it is a controller's other link.
    pub(super) fn knows(&self, pad: u32) -> bool {
        self.players.carrier(pad).is_some()
    }

    /// Link `pad` is a controller's other link, which the rules do not count.
    pub(super) fn spare(&self, pad: u32) -> bool {
        self.players.spare(pad)
    }

    /// The link that carries the controller `pad` is a link of; a command on either reaches it.
    pub(super) fn carrier(&self, pad: u32) -> Option<u32> {
        self.players.carrier(pad)
    }

    /// Controller `pad` is in use in a running game and every wire pad is taken.
    pub(super) fn left_out(&self, pad: u32) -> bool {
        self.players.left_out(pad)
    }

    /// `(from, to)` for each controller that link `to` carries now in place of link `from`:
    /// the slot of `from` gives its wire pad to `to` ([`Self::pass_on`]).
    pub(super) fn take_handed(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.handed)
    }

    pub(super) fn acting(&self) -> Option<u32> {
        self.acting
    }

    pub(super) fn order(&self) -> &[Placed] {
        self.players.order()
    }

    /// Of the open, undeclared pads, those with a number, as `(pad, wire index)` in number
    /// order. One without a number rests and waits for its first press.
    pub(super) fn due(&self, undeclared: &[u32]) -> Vec<(u32, u8)> {
        let mut due: Vec<(u32, u8)> = (undeclared.iter())
            .filter_map(|&pad| Some((pad, self.controller(pad)?.number? - 1)))
            .collect();
        due.sort_by_key(|&(_, index)| index);
        due
    }

    /// The slot on wire pad `index` of `side` closes. True when the rules hold its number, or
    /// another link of its controller resumes the pad ([`Self::pass_on`]): the host of that
    /// side keeps the pad, at rest, and no remove goes out. False: the caller removes it.
    pub(super) fn hold(
        &mut self,
        index: u8,
        side: SideId,
        declared: GamepadPref,
        key: &str,
        pref: GamepadPref,
    ) -> bool {
        if self.held.iter().any(|h| h.index == index && h.side == side) {
            return true;
        }
        let held = (self.players.controllers().iter())
            .any(|c| c.held.is_some() && c.number == Some(index + 1));
        if held {
            self.held.push(Held {
                index,
                side,
                declared,
                key: key.to_owned(),
                pref,
            });
        }
        held
    }

    /// The slot on wire pad `index` of `side` closes because another link carries its
    /// controller now: the host keeps the pad for that link to resume ([`Self::resume`]).
    pub(super) fn pass_on(
        &mut self,
        index: u8,
        side: SideId,
        declared: GamepadPref,
        key: &str,
        pref: GamepadPref,
    ) {
        self.held.push(Held {
            index,
            side,
            declared,
            key: key.to_owned(),
            pref,
        });
    }

    /// A controller is declared on wire pad `index` of `side`. A hold of that side keeps the
    /// kind the host built there, so the game keeps its pad. A hold of another side answers
    /// that side: the caller removes the pad there before the arrival, and the controller
    /// declares a kind of its own.
    pub(super) fn resume(&mut self, index: u8, side: SideId) -> Resumed {
        let Some(i) = self.held.iter().position(|h| h.index == index) else {
            return Resumed::Fresh;
        };
        let held = self.held.remove(i);
        if held.side == side {
            Resumed::Kept(held.declared)
        } else {
            Resumed::Elsewhere(held.side)
        }
    }

    /// The side whose host holds the number controller `pad` takes, while it holds it. `None`
    /// for a twin: the place it took may be its twin's, so it picks a side.
    pub(super) fn held_side(&self, pad: u32) -> Option<SideId> {
        let c = self.controller(pad)?;
        let number = c.number.filter(|_| !self.players.twin(c))?;
        self.held
            .iter()
            .find(|h| h.index + 1 == number)
            .map(|h| h.side)
    }

    /// Wire pads whose hold ended, after [`HOLD_FOR`](crate::players::HOLD_FOR) or with the
    /// stream, each with its side: their remove goes out now, where that side still streams.
    pub(super) fn take_ended(&mut self) -> Vec<(u8, SideId)> {
        std::mem::take(&mut self.ended)
    }

    pub(super) fn any_held(&self) -> bool {
        !self.held.is_empty()
    }

    /// A card for each held number: its number, its name, and the seconds its place still
    /// waits. `id` names no open controller, so a command on it does nothing.
    pub(super) fn held_pads(&self, now: Instant) -> Vec<PadInfo> {
        (self.players.controllers().iter())
            .filter_map(|c| {
                let (number, left) = (c.number?, c.hold_left(now)?);
                let pad = self.held.iter().find(|h| h.index + 1 == number);
                Some(PadInfo {
                    id: format!("held:{number}"),
                    name: c.name.clone(),
                    key: pad.map(|h| h.key.clone()).unwrap_or_default(),
                    pref: pad.map_or(GamepadPref::default(), |h| h.pref),
                    number: Some(number),
                    placed: c.placed,
                    forwarded: true,
                    held: Some(u32::try_from(left.as_secs()).unwrap_or(u32::MAX)),
                    side: pad.map(|h| h.side),
                    ..Default::default()
                })
            })
            .collect()
    }

    pub(super) fn take(&mut self) -> Changed {
        std::mem::take(&mut self.changed)
    }

    /// The Player row: `pad` takes number `to`, and whoever held it takes `pad`'s.
    pub(super) fn step_to(&mut self, pad: u32, to: u8, now: Instant) {
        self.step(Event::Step { pad, to }, now);
    }

    /// `pad` leaves the remembered order.
    pub(super) fn forget(&mut self, pad: u32, now: Instant) {
        self.step(Event::Forget { pad }, now);
    }

    /// Change order: start it, finish it, or leave it with the old order.
    pub(super) fn change_order(&mut self, ask: Ask, now: Instant) {
        self.step(Event::Order(ask), now);
    }

    /// The number Change order waits on, while it runs.
    pub(super) fn waits_on(&self) -> Option<u8> {
        self.players.waits_on()
    }

    /// Change order runs and `pad` has not pressed in it: the console's menu must not hear it.
    pub(super) fn awaits(&self, pad: u32) -> bool {
        self.players.awaits(pad)
    }
}

/// What a controller's lights show: its number's colour on the light bar and its SDL player
/// index (the number minus one) on the player lights. Without a number, dark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Light {
    pub(super) colour: [u8; 3],
    pub(super) player: Option<u16>,
}

pub(super) fn light(number: Option<u8>) -> Light {
    Light {
        colour: number.map_or([0; 3], colour),
        player: number.map(|n| u16::from(n.saturating_sub(1))),
    }
}

/// The lights written to the controllers no stream holds, so each is written once per change.
#[derive(Default)]
pub(super) struct Lit(Vec<(u32, Light)>);

impl Lit {
    /// The lights to write now, of the open `(pad, number)`. A pad missing from `open` is
    /// forgotten, so it is written again when it reopens after a stream.
    pub(super) fn plan(&mut self, open: &[(u32, Option<u8>)]) -> Vec<(u32, Light)> {
        self.0.retain(|(pad, _)| open.iter().any(|(p, _)| p == pad));
        let mut out = Vec::new();
        for &(pad, number) in open {
            let want = light(number);
            match self.0.iter_mut().find(|(p, _)| *p == pad) {
                Some((_, shown)) if *shown == want => continue,
                Some((_, shown)) => *shown = want,
                None => self.0.push((pad, want)),
            }
            out.push((pad, want));
        }
        out
    }

    /// Write `pad` again at the next plan, as after Identify's flashes.
    pub(super) fn forget(&mut self, pad: u32) {
        self.0.retain(|(p, _)| *p != pad);
    }
}

/// Identify's light `elapsed` after it began: `Some(true)` on, `Some(false)` off, `None` once
/// it is over and the number's light comes back.
pub(super) fn flash(elapsed: Duration) -> Option<bool> {
    let step = elapsed.as_millis() / FLASH.as_millis();
    (step < FLASHES).then_some(step % 2 == 0)
}

#[cfg(test)]
mod tests {
    use super::super::route::{route, Action, Gates, PadInput, PadRoute};
    use super::*;
    use crate::players::{pad_id, HOLD_FOR};
    use punktfunk_core::input::gamepad::BTN_A;

    fn info(name: &str, steam: bool) -> PadInfo {
        PadInfo {
            name: name.into(),
            key: format!("045e:0b12:{name}"),
            steam_virtual: steam,
            ..Default::default()
        }
    }

    fn number(n: &Numbers, pad: u32) -> Option<u8> {
        n.controller(pad).and_then(|c| c.number)
    }

    /// Placed controllers come first, and each opens on its number's index, in number order.
    /// One controller alone is index 0, as before player numbers.
    #[test]
    fn a_controller_gets_its_number_as_wire_index() {
        let t = Instant::now();
        let mut alone = Numbers::new(Vec::new(), Vec::new());
        alone.stream(SideId::FIRST, true, t);
        alone.opened(7, None, &info("Pad", false), PadLink::Unknown, t);
        assert_eq!(alone.due(&[7]), [(7, 0)]);

        let b = Placed {
            id: pad_id(None, &info("B", false).key, 0),
            name: "B".into(),
        };
        let mut n = Numbers::new(vec![b], Vec::new());
        n.opened(1, None, &info("A", false), PadLink::Unknown, t);
        n.opened(2, None, &info("B", false), PadLink::Unknown, t);
        n.stream(SideId::FIRST, true, t);
        assert_eq!((number(&n, 1), number(&n, 2)), (Some(2), Some(1)));
        assert_eq!(n.due(&[1, 2]), [(2, 0), (1, 1)]);
        assert!(n.controller(2).unwrap().placed);
        assert_eq!(n.order().len(), 1, "opening places nobody");
    }

    /// While a stream runs, a declared controller keeps its number whatever else happens, so
    /// its slot's index stays right.
    #[test]
    fn a_live_slot_is_never_renumbered() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.stream(SideId::FIRST, true, t);
        for pad in [1, 2, 3] {
            n.opened(
                pad,
                None,
                &info(&format!("P{pad}"), false),
                PadLink::Unknown,
                t,
            );
        }
        assert_eq!(n.due(&[3, 1, 2]), [(1, 0), (2, 1), (3, 2)]);
        let live = |n: &Numbers| (number(n, 2), number(n, 3));
        n.keep(&[2, 3], t);
        assert_eq!(live(&n), (Some(2), Some(3)), "a drop");
        n.opened(4, None, &info("P4", false), PadLink::Unknown, t);
        assert_eq!(n.due(&[4]), [(4, 0)], "a newcomer takes the free number");
        n.press(3, t, true);
        n.tick(t + Duration::from_secs(11 * 60));
        assert_eq!(live(&n), (Some(2), Some(3)), "a press, then eleven minutes");
    }

    /// A controller there when the worker started rests: opened, but not due. Its first press
    /// makes it due at the lowest free number.
    #[test]
    fn a_resting_controller_is_declared_on_its_first_press() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), vec![1, 2]);
        n.stream(SideId::FIRST, true, t);
        n.opened(1, None, &info("A", false), PadLink::Unknown, t);
        n.opened(2, None, &info("B", false), PadLink::Unknown, t);
        assert!(n.due(&[1, 2]).is_empty());
        n.press(2, t, true);
        assert_eq!(n.due(&[1, 2]), [(2, 0)]);
        n.press(1, t, true);
        assert_eq!(n.due(&[1]), [(1, 1)]);
    }

    /// A console's start rests the controllers already there. A process that starts straight
    /// into a stream numbers one controller alone at the stream's attach, and rests several.
    #[test]
    fn a_start_into_a_stream_numbers_only_a_controller_alone() {
        let t = Instant::now();
        let b = Placed {
            id: pad_id(None, &info("B", false).key, 0),
            name: "B".into(),
        };
        let attach = |console: bool, pads: &[u32]| {
            let mut n = Numbers::new(vec![b.clone()], pads.to_vec());
            if !console {
                n = n.stream_first();
            }
            for &pad in pads {
                let name = if pad == 2 { "B" } else { "A" };
                n.opened(pad, None, &info(name, false), PadLink::Unknown, t);
            }
            n.stream(SideId::FIRST, true, t);
            n.due(pads)
        };
        assert!(attach(true, &[2]).is_empty(), "rests until a press");
        assert_eq!(attach(false, &[2]), [(2, 0)], "alone: numbered at once");
        assert!(attach(false, &[1, 2]).is_empty(), "each waits for a press");
    }

    /// The worker's order for a press on a resting controller: the rules hear it, the
    /// controller is declared, then the press is routed through its new slot. The arrival goes
    /// out first and the press follows on the same index.
    #[test]
    fn a_first_press_reaches_the_host_behind_its_arrival() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), vec![5]);
        n.stream(SideId::FIRST, true, t);
        n.opened(5, None, &info("A", false), PadLink::Unknown, t);
        let mut undeclared = vec![5];
        let mut slots: Vec<(u32, u8, PadRoute)> = Vec::new();
        let mut wire: Vec<(&str, u8)> = Vec::new();

        n.press(5, t, true);
        for (pad, index) in n.due(&undeclared) {
            undeclared.retain(|&u| u != pad);
            wire.push(("arrival", index));
            slots.push((pad, index, PadRoute::new(&[], &[])));
        }
        let (_, index, slot) = slots.iter_mut().find(|s| s.0 == 5).expect("a slot");
        let press = PadInput::Button {
            bit: BTN_A,
            down: true,
        };
        for action in route(press, &Gates::default(), slot, t) {
            if matches!(
                action,
                Action::Wire {
                    bit: BTN_A,
                    down: true
                }
            ) {
                wire.push(("A down", *index));
            }
        }
        assert_eq!(wire, [("arrival", 0), ("A down", 0)]);
    }

    /// A shadow is never counted, so it has no number and never acts. With only Steam's
    /// virtual pads connected, they are counted, in plug order. Steam's pad for a Deck's own
    /// controls is counted beside a real pad.
    #[test]
    fn a_shadow_pad_has_no_number() {
        let t = Instant::now();
        assert_eq!(counted(&[(1, false), (2, true), (3, false)], None), [1, 3]);
        assert_eq!(counted(&[(4, true), (2, true)], None), [4, 2]);
        // A Deck's own controls are Steam's pad 2; pad 4 shadows the real pad 3.
        let deck = [(2, true), (3, false), (4, true)];
        assert_eq!(counted(&deck, Some(2)), [2, 3]);
        assert_eq!(counted(&[(2, true), (4, true)], Some(2)), [2, 4]);

        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.opened(1, None, &info("DualSense", false), PadLink::Unknown, t);
        n.press(1, t, true);
        n.press(2, t, true);
        assert_eq!((number(&n, 1), number(&n, 2)), (Some(1), None));
        assert_eq!(n.acting(), Some(1));
        assert!(n.due(&[2]).is_empty());

        let mut steam = Numbers::new(Vec::new(), vec![4, 2]);
        steam.opened(
            4,
            None,
            &info("Steam Virtual Gamepad", true),
            PadLink::Unknown,
            t,
        );
        steam.opened(
            2,
            None,
            &info("Steam Virtual Gamepad", true),
            PadLink::Unknown,
            t,
        );
        assert_eq!((number(&steam, 4), number(&steam, 2)), (Some(1), Some(2)));
    }

    /// `acting` moves when another controller presses, not on each press.
    #[test]
    fn acting_moves_only_when_another_controller_presses() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.opened(1, None, &info("A", false), PadLink::Unknown, t);
        n.opened(2, None, &info("B", false), PadLink::Unknown, t);
        n.take();
        n.press(1, t, true);
        assert!(n.take().board);
        n.press(1, t, true);
        assert!(!n.take().board);
        n.press(2, t, true);
        assert_eq!((n.acting(), n.take().board), (Some(2), true));
    }

    /// A step swaps two numbers and places both; Forget takes a controller out of the order.
    #[test]
    fn step_and_forget_reach_the_rules() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.opened(1, None, &info("A", false), PadLink::Unknown, t);
        n.opened(2, None, &info("B", false), PadLink::Unknown, t);
        n.take();
        n.step_to(2, 1, t);
        assert_eq!((number(&n, 1), number(&n, 2)), (Some(2), Some(1)));
        let c = n.take();
        assert!(c.board && c.order);
        assert_eq!(n.order().len(), 2);
        n.forget(1, t);
        assert!(n.take().order);
        assert_eq!(n.order().len(), 1);
        assert!(!n.controller(1).unwrap().placed);
    }

    /// The retired pin places its controller first the first time it is counted, once, and the
    /// order says so. A pin whose controller is absent waits; one already first is still done.
    #[test]
    fn a_retired_pin_places_its_controller_first_once() {
        let t = Instant::now();
        let pin = Some(info("B", false).key);
        let mut n = Numbers::new(Vec::new(), Vec::new()).retiring(pin.clone());
        n.opened(1, None, &info("A", false), PadLink::Unknown, t);
        assert!(!n.take_placed_pin(), "A is not the pin's controller");
        n.take();
        n.opened(2, None, &info("B", false), PadLink::Unknown, t);
        assert_eq!((number(&n, 2), number(&n, 1)), (Some(1), Some(2)));
        assert!(n.controller(2).unwrap().placed);
        assert!(n.take().order, "the order is saved");
        assert!(n.take_placed_pin(), "the stored key can go");
        assert!(!n.take_placed_pin(), "once");
        n.opened(3, None, &info("B", false), PadLink::Unknown, t);
        assert!(!n.take_placed_pin(), "a twin of it later changes nothing");

        let b = Placed {
            id: pad_id(None, &info("B", false).key, 0),
            name: "B".into(),
        };
        let mut first = Numbers::new(vec![b], Vec::new()).retiring(pin);
        first.opened(2, None, &info("B", false), PadLink::Unknown, t);
        assert!(!first.take().order, "already first: nothing to save");
        assert!(first.take_placed_pin(), "and its key goes all the same");
    }

    /// A pin names a controller by its key, so a serial's id is placed from the open controller,
    /// not from the key. During a stream the order moves and the numbers stay.
    #[test]
    fn a_retired_pin_places_a_controller_with_a_serial_and_a_resting_one() {
        let t = Instant::now();
        let pin = Some(info("B", false).key);
        let mut n = Numbers::new(Vec::new(), vec![1, 2]).retiring(pin);
        n.opened(1, None, &info("A", false), PadLink::Unknown, t);
        n.opened(
            2,
            Some("test-serial-b"),
            &info("B", false),
            PadLink::Unknown,
            t,
        );
        n.press(1, t, true);
        n.press(2, t, true);
        assert_eq!((number(&n, 2), number(&n, 1)), (Some(1), Some(2)));
        assert_eq!(n.order()[0].name, "B");
        assert_eq!(n.order()[0].id, n.controller(2).unwrap().id);
        assert!(n.take_placed_pin());

        let mut n = Numbers::new(Vec::new(), Vec::new()).retiring(Some(info("B", false).key));
        n.opened(1, None, &info("A", false), PadLink::Unknown, t);
        n.stream(SideId::FIRST, true, t);
        n.opened(2, None, &info("B", false), PadLink::Unknown, t);
        assert_eq!(number(&n, 1), Some(1), "a game keeps its numbers");
        assert_eq!(n.order().len(), 1);
    }

    /// A controller no stream holds shows its number's colour and player lights, each written
    /// once. A stream takes it from the menu pads, and after the stream it is written again.
    #[test]
    fn the_lights_show_the_number_until_a_stream_then_again() {
        let mut lit = Lit::default();
        let one = Light {
            colour: crate::players::COLOURS[0],
            player: Some(0),
        };
        let two = Light {
            colour: crate::players::COLOURS[1],
            player: Some(1),
        };
        let dark = Light {
            colour: [0; 3],
            player: None,
        };
        let console = [(1, Some(1)), (2, Some(2)), (3, None)];
        assert_eq!(lit.plan(&console), [(1, one), (2, two), (3, dark)]);
        assert!(lit.plan(&console).is_empty(), "nothing moved");
        assert_eq!(
            lit.plan(&[(1, Some(2)), (2, Some(1)), (3, None)]),
            [(1, two), (2, one)],
            "a step"
        );
        assert!(lit.plan(&[]).is_empty(), "a stream holds them");
        assert_eq!(lit.plan(&[(1, Some(2))]), [(1, two)], "after the stream");
        lit.forget(1);
        assert_eq!(lit.plan(&[(1, Some(2))]), [(1, two)], "after Identify");
    }

    /// Identify flashes on and off three times, then gives the light back.
    #[test]
    fn identify_flashes_three_times() {
        let at = |ms| flash(Duration::from_millis(ms));
        let seen: Vec<Option<bool>> = (0..8).map(|i| at(i * 150 + 10)).collect();
        let on_off = [Some(true), Some(false)];
        assert_eq!(seen[..6], [on_off, on_off, on_off].concat()[..]);
        assert_eq!(seen[6..], [None, None]);
    }

    /// A stream where each of `pads` opened, in order, and pressed: each has played.
    fn played(pads: &[u32], t: Instant) -> Numbers {
        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.stream(SideId::FIRST, true, t);
        for &pad in pads {
            n.opened(
                pad,
                None,
                &info(&format!("P{pad}"), false),
                PadLink::Unknown,
                t,
            );
            n.press(pad, t, true);
        }
        n
    }

    /// The worker's close of the slot `pad` held on wire pad `index`: true when a remove goes out.
    fn close(n: &mut Numbers, pad: u32, index: u8, t: Instant) -> bool {
        close_on(n, pad, index, SideId::FIRST, t)
    }

    /// [`close`] for a slot on `side`, as its controller disconnects.
    fn close_on(n: &mut Numbers, pad: u32, index: u8, side: SideId, t: Instant) -> bool {
        let left: Vec<u32> = (n.players.controllers().iter())
            .filter_map(|c| c.pad)
            .filter(|&p| p != pad)
            .collect();
        n.keep(&left, t);
        !n.hold(
            index,
            side,
            GamepadPref::DualSense,
            "054c:0ce6:P",
            GamepadPref::DualSense,
        )
    }

    /// The first side and a second one, as a window opens them.
    fn two_sides() -> (SideId, SideId) {
        let mut window = crate::sides::Sides::new(2);
        let right = window
            .open(crate::sides::Who::Keyboard)
            .expect("a second side");
        (SideId::FIRST, right)
    }

    /// The numbers freeze with the first stream on either side and are ordered again only after
    /// the last one ends. A step on the Player row is refused while they are frozen.
    #[test]
    fn numbers_freeze_with_the_first_stream_and_thaw_after_the_last() {
        let t = Instant::now();
        let (left, right) = two_sides();
        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.opened(1, None, &info("A", false), PadLink::Unknown, t);
        n.opened(2, None, &info("B", false), PadLink::Unknown, t);
        let step = |n: &mut Numbers| {
            n.step_to(2, 1, t);
            number(n, 2)
        };
        n.stream(left, true, t);
        assert_eq!(step(&mut n), Some(2), "the first stream freezes them");
        n.stream(right, true, t);
        n.stream(left, false, t);
        assert_eq!(step(&mut n), Some(2), "a stream still plays");
        n.stream(right, false, t);
        assert_eq!(step(&mut n), Some(1), "the last stream ended");
    }

    /// A controller that moves to the other side leaves its slot there with a remove, not a
    /// hold, and is declared on the new side on the same wire index: its number minus one.
    #[test]
    fn a_controller_keeps_its_wire_index_across_sides() {
        let t = Instant::now();
        let (left, right) = two_sides();
        let mut n = played(&[1, 2], t);
        n.stream(right, true, t);
        let held = n.hold(
            1,
            left,
            GamepadPref::DualSense,
            "054c:0ce6:P",
            GamepadPref::DualSense,
        );
        assert!(
            !held,
            "a connected controller is removed from the side it left"
        );
        assert_eq!(n.due(&[2]), [(2, 1)], "the same wire index on the right");
        assert_eq!(n.resume(1, right), Resumed::Fresh, "nothing held to resume");
        assert!(n.take_ended().is_empty());
    }

    /// The same controller back takes its held number on the side whose host kept it.
    #[test]
    fn a_held_number_comes_back_on_its_side() {
        let t = Instant::now();
        let (_, right) = two_sides();
        let mut n = played(&[1, 2, 3], t);
        n.split(true, t);
        n.stream(right, true, t);
        assert!(!close_on(&mut n, 3, 2, right, t));
        n.opened(
            9,
            None,
            &info("P3", false),
            PadLink::Unknown,
            t + Duration::from_secs(30),
        );
        assert_eq!(n.due(&[9]), [(9, 2)]);
        assert_eq!(n.held_side(9), Some(right), "it comes back on the right");
        assert_eq!(n.resume(2, right), Resumed::Kept(GamepadPref::DualSense));
        assert_eq!(n.held_side(9), None, "it holds nothing now");
    }

    /// Two controllers of one model and no serial both drop during a split. The one back
    /// first takes the lowest free place of that model, which may be its twin's: it has no
    /// side until it picks one, and neither has the twin after it.
    #[test]
    fn a_twin_back_on_a_held_number_picks_its_side() {
        let t = Instant::now();
        let (left, right) = two_sides();
        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.stream(SideId::FIRST, true, t);
        for (pad, name) in [(1, "Other"), (2, "Twin"), (3, "Twin")] {
            n.opened(pad, None, &info(name, false), PadLink::Unknown, t);
            n.press(pad, t, true);
        }
        n.split(true, t);
        n.stream(right, true, t);
        assert!(!close_on(&mut n, 2, 1, right, t));
        assert!(!close_on(&mut n, 3, 2, left, t));
        let later = t + Duration::from_secs(30);
        n.opened(8, None, &info("Twin", false), PadLink::Unknown, later);
        assert_eq!(n.due(&[8]), [(8, 1)], "the lowest held place of its model");
        assert_eq!(n.held_side(8), None, "that place may be its twin's");
        n.opened(9, None, &info("Twin", false), PadLink::Unknown, later);
        assert_eq!(n.due(&[9]), [(9, 2)]);
        assert_eq!(
            n.held_side(9),
            None,
            "nor is the place left over surely its own"
        );
    }

    /// During a split a new controller takes no held place: it takes a free number and has no
    /// side until it picks one. The held place waits for the controller that left it, which
    /// takes it back on the side whose host kept it.
    #[test]
    fn a_new_controller_during_a_split_takes_no_held_place() {
        let t = Instant::now();
        let (left, right) = two_sides();
        let mut n = played(&[1, 2, 3], t);
        n.split(true, t);
        n.stream(right, true, t);
        assert!(!close_on(&mut n, 2, 1, left, t));
        n.opened(8, None, &info("Spare", false), PadLink::Unknown, t);
        assert_eq!(number(&n, 8), Some(4), "a free number, not the held 2");
        assert_eq!(n.held_side(8), None, "no side until it picks one");
        assert_eq!(n.held_pads(t)[0].number, Some(2), "the place still waits");
        n.opened(9, None, &info("P2", false), PadLink::Unknown, t);
        assert_eq!(n.due(&[9]), [(9, 1)], "its own place");
        assert_eq!(n.held_side(9), Some(left), "on the side that kept it");
    }

    /// A controller back on the other side than the one whose host held its place: that host
    /// lets the pad go in the same pass, not with the next hold that ends.
    #[test]
    fn a_hold_resumed_on_another_side_is_removed_there_at_once() {
        let t = Instant::now();
        let (left, right) = two_sides();
        let mut n = played(&[1, 2, 3], t);
        n.split(true, t);
        n.stream(right, true, t);
        assert!(!close_on(&mut n, 2, 1, left, t));
        n.opened(9, None, &info("P2", false), PadLink::Unknown, t);
        assert_eq!(n.due(&[9]), [(9, 1)]);
        assert_eq!(n.resume(1, right), Resumed::Elsewhere(left));
        assert!(n.take_ended().is_empty(), "no remove left for later");
        assert!(n.held_pads(t).is_empty());
    }

    /// A stream that ends on one side drops only the places its host held. The other side plays
    /// on, its holds kept and its numbers frozen.
    #[test]
    fn a_detach_on_one_side_leaves_the_other_streaming() {
        let t = Instant::now();
        let (left, right) = two_sides();
        let mut n = played(&[1, 2, 3, 4], t);
        n.stream(right, true, t);
        assert!(!close_on(&mut n, 2, 1, left, t));
        assert!(!close_on(&mut n, 4, 3, right, t));
        n.stream(left, false, t);
        assert_eq!(
            n.take_ended(),
            [(1, left)],
            "only the left side's hold ends"
        );
        let held: Vec<Option<u8>> = n.held_pads(t).iter().map(|p| p.number).collect();
        assert_eq!(held, [Some(4)]);
        assert_eq!(n.held_pads(t)[0].side, Some(right));
        n.step_to(3, 1, t);
        assert_eq!(number(&n, 3), Some(3), "the right side still plays");
    }

    /// One player alone: a drop removes the pad at once, so a single-player game pauses.
    #[test]
    fn a_lone_controller_is_removed_at_once() {
        let t = Instant::now();
        let mut n = played(&[1], t);
        assert!(close(&mut n, 1, 0, t), "the remove goes out");
        assert!(n.take().removed.contains(&1));
        assert!(n.held_pads(t).is_empty() && n.take_ended().is_empty());
    }

    /// With two players, a drop keeps its pad on the host. The same controller back, under a
    /// new SDL id, opens on that index with the kind the host built, and is not removed.
    #[test]
    fn a_second_one_is_held_and_resumes() {
        let t = Instant::now();
        let mut n = played(&[1, 2], t);
        assert!(!close(&mut n, 2, 1, t), "no remove");
        assert_eq!(n.held_pads(t)[0].number, Some(2));
        n.opened(
            7,
            None,
            &info("P2", false),
            PadLink::Unknown,
            t + Duration::from_secs(30),
        );
        assert_eq!(n.due(&[7]), [(7, 1)]);
        assert_eq!(
            n.resume(1, SideId::FIRST),
            Resumed::Kept(GamepadPref::DualSense)
        );
        assert!(n.held_pads(t).is_empty());
        n.tick(t + HOLD_FOR);
        assert!(
            n.take_ended().is_empty(),
            "a resumed hold never ends in a remove"
        );
    }

    /// A spare takes the held number, the lower of two first, and keeps the kind declared
    /// there. A resting spare's first press seats it, so the press follows its arrival.
    #[test]
    fn a_spare_takes_the_held_number() {
        let t = Instant::now();
        let mut n = played(&[1, 2, 3], t);
        assert!(!close(&mut n, 3, 2, t));
        assert!(!close(&mut n, 2, 1, t));
        n.opened(8, None, &info("Spare", false), PadLink::Unknown, t);
        assert_eq!(n.due(&[8]), [(8, 1)], "the lower held number");
        assert_eq!(
            n.resume(1, SideId::FIRST),
            Resumed::Kept(GamepadPref::DualSense)
        );

        n.at_start.push(9);
        n.opened(9, None, &info("Resting", false), PadLink::Unknown, t);
        assert!(n.due(&[9]).is_empty(), "a resting spare waits for a press");
        n.press(9, t, true);
        assert_eq!(n.due(&[9]), [(9, 2)]);
        assert_eq!(
            n.resume(2, SideId::FIRST),
            Resumed::Kept(GamepadPref::DualSense)
        );
    }

    /// A player on Bluetooth whose cable arrives goes on over the cable on the same wire pad:
    /// the host keeps the pad and the cable resumes it with the kind built there. The cable
    /// leaving hands it back the same way. No remove goes out.
    #[test]
    fn a_controller_keeps_its_wire_pad_across_its_links() {
        let t = Instant::now();
        let ds = GamepadPref::DualSense;
        let mut n = played(&[1], t);
        let dualsense = info("DualSense", false);
        n.opened(2, Some("test-serial"), &dualsense, PadLink::Bluetooth, t);
        n.press(2, t, true);
        assert_eq!(n.due(&[2]), [(2, 1)]);
        n.opened(3, Some("test-serial"), &dualsense, PadLink::Usb, t);
        assert_eq!(n.take_handed(), [(2, 3)]);
        assert!(
            n.spare(2) && n.due(&[2]).is_empty(),
            "Bluetooth is not counted"
        );
        assert_eq!((n.carrier(2), n.acting()), (Some(3), Some(3)));
        n.pass_on(1, SideId::FIRST, ds, "k", ds);
        assert!(n.hold(1, SideId::FIRST, ds, "k", ds), "no remove");
        assert_eq!(n.due(&[3]), [(3, 1)]);
        assert_eq!(n.held_side(3), Some(SideId::FIRST));
        assert_eq!(n.resume(1, SideId::FIRST), Resumed::Kept(ds));
        assert!(n.held_pads(t).is_empty());

        n.keep(&[1, 2], t);
        assert_eq!(n.take_handed(), [(3, 2)], "the cable leaves");
        assert_eq!(n.due(&[2]), [(2, 1)]);
        assert!(n.take().removed.is_empty() && n.take_ended().is_empty());

        n.pass_on(1, SideId::FIRST, ds, "k", ds);
        n.stream(SideId::FIRST, false, t);
        assert_eq!(
            n.take_ended(),
            [(1, SideId::FIRST)],
            "a pad no link resumed ends with its stream"
        );
    }

    /// With every wire pad taken, a controller in use in a game has no number, is never
    /// declared, and its card says it is left out.
    #[test]
    fn a_controller_past_the_last_wire_pad_is_left_out() {
        let t = Instant::now();
        let last = punktfunk_core::input::MAX_PADS as u32;
        let pads: Vec<u32> = (1..=last + 1).collect();
        let n = played(&pads, t);
        assert!(n.due(&[last + 1]).is_empty());
        assert!(n.left_out(last + 1) && !n.left_out(last));
    }

    /// A controller that never sent input in this stream is removed at once, though others play.
    #[test]
    fn one_that_never_played_is_not_held() {
        let t = Instant::now();
        let mut n = played(&[1, 2], t);
        n.opened(3, None, &info("Idle", false), PadLink::Unknown, t);
        assert_eq!(n.due(&[3]), [(3, 2)]);
        assert!(close(&mut n, 3, 2, t), "the remove goes out");
        assert!(n.held_pads(t).is_empty());
    }

    /// Nobody takes a held number for five minutes: its remove goes out then, once.
    #[test]
    fn a_hold_ends_in_a_remove() {
        let t = Instant::now();
        let mut n = played(&[1, 2], t);
        assert!(!close(&mut n, 2, 1, t));
        n.tick(t + HOLD_FOR - Duration::from_secs(1));
        assert!(n.take_ended().is_empty());
        n.tick(t + HOLD_FOR);
        assert_eq!(n.take_ended(), [(1, SideId::FIRST)]);
        assert!(n.take_ended().is_empty() && n.held_pads(t + HOLD_FOR).is_empty());
        assert_eq!(n.resume(1, SideId::FIRST), Resumed::Fresh);
    }

    /// The stream's end drops every hold, each with its remove.
    #[test]
    fn a_detach_drops_the_hold() {
        let t = Instant::now();
        let mut n = played(&[1, 2, 3], t);
        assert!(!close(&mut n, 2, 1, t));
        assert!(!close(&mut n, 3, 2, t));
        n.stream(SideId::FIRST, false, t);
        let mut ended = n.take_ended();
        ended.sort_unstable();
        assert_eq!(ended, [(1, SideId::FIRST), (2, SideId::FIRST)]);
        assert!(!n.any_held() && n.held_pads(t).is_empty());
    }

    /// A held number's card: its number, name and key, the seconds left, an id no command
    /// reaches, and no pad behind it.
    #[test]
    fn a_held_pad_is_published_with_its_wait() {
        let t = Instant::now();
        let mut n = played(&[1, 2], t);
        assert!(!close(&mut n, 2, 1, t));
        let pads = n.held_pads(t + Duration::from_secs(28));
        assert_eq!(pads.len(), 1);
        let p = &pads[0];
        assert_eq!(
            (p.number, p.held, p.name.as_str()),
            (Some(2), Some(272), "P2")
        );
        assert_eq!(
            (p.key.as_str(), p.pref),
            ("054c:0ce6:P", GamepadPref::DualSense)
        );
        assert!(
            p.id.parse::<u32>().is_err(),
            "a command on it names no controller"
        );
    }

    /// Change order in the worker: presses take numbers in press order, one that never pressed
    /// keeps its place behind them, a resting one that never presses stays resting, and OK
    /// leaves everyone placed. Each step that moves the wait is on the board.
    #[test]
    fn change_order_numbers_by_press_and_keeps_the_rest() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), vec![4]);
        for pad in [1, 2, 3, 4] {
            n.opened(
                pad,
                None,
                &info(&format!("P{pad}"), false),
                PadLink::Unknown,
                t,
            );
        }
        n.take();
        n.change_order(Ask::Start, t);
        assert_eq!((n.waits_on(), n.take().board), (Some(1), true));
        n.press(3, t, true);
        n.press(2, t, true);
        assert_eq!(n.waits_on(), Some(3));
        assert!(n.take().board);
        let numbers = |n: &Numbers| [1, 2, 3, 4].map(|pad| number(n, pad));
        assert_eq!(numbers(&n), [Some(3), Some(2), Some(1), None]);
        n.change_order(Ask::Done, t);
        assert_eq!(n.waits_on(), None);
        assert_eq!(numbers(&n), [Some(3), Some(2), Some(1), None]);
        let order: Vec<&str> = n.order().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(order, ["P3", "P2", "P1"], "the resting one stays out");
    }

    /// Back puts the old order back, and with it the numbers.
    #[test]
    fn change_order_back_keeps_the_old_order() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.opened(1, None, &info("A", false), PadLink::Unknown, t);
        n.opened(2, None, &info("B", false), PadLink::Unknown, t);
        n.change_order(Ask::Start, t);
        n.press(2, t, true);
        assert_eq!((number(&n, 1), number(&n, 2)), (Some(2), Some(1)));
        n.change_order(Ask::Back, t);
        assert_eq!((number(&n, 1), number(&n, 2)), (Some(1), Some(2)));
        assert!(n.order().is_empty() && n.waits_on().is_none());
    }

    /// While a game runs Change order does not start, and a game's start ends one that runs.
    #[test]
    fn change_order_is_absent_in_a_game() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.opened(1, None, &info("A", false), PadLink::Unknown, t);
        n.opened(2, None, &info("B", false), PadLink::Unknown, t);
        n.stream(SideId::FIRST, true, t);
        n.change_order(Ask::Start, t);
        assert_eq!(n.waits_on(), None);
        n.press(2, t, true);
        assert!(!n.awaits(2));
        assert_eq!(number(&n, 2), Some(2));

        n.stream(SideId::FIRST, false, t);
        n.change_order(Ask::Start, t);
        n.stream(SideId::FIRST, true, t);
        assert_eq!(n.waits_on(), None);
        assert!(!n.awaits(1));
    }

    /// A controller's first press in Change order steers nothing: it waits until then, and
    /// the menu poll adopts what it holds as it joins. Its next press steers the console.
    #[test]
    fn a_press_during_change_order_does_not_reach_the_console() {
        use super::super::route::steer;
        use crate::menu_nav::{MenuEvent, MenuNav, MenuSample};
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.opened(1, None, &info("A", false), PadLink::Unknown, t);
        n.opened(2, None, &info("B", false), PadLink::Unknown, t);
        n.change_order(Ask::Start, t);
        let a = |down: bool| MenuSample {
            buttons: [down, false, false, false, false, false, false, false],
            ..MenuSample::default()
        };
        let (mut nav, mut steering) = (MenuNav::new(), Vec::new());
        let mut poll = |n: &Numbers, held: [bool; 2]| {
            let pads: Vec<(u32, MenuSample)> = [(1, held[0]), (2, held[1])]
                .into_iter()
                .filter(|(pad, _)| !n.awaits(*pad))
                .map(|(pad, down)| (pad, a(down)))
                .collect();
            steer(&mut nav, &mut steering, &pads, false, t)
        };
        assert!(poll(&n, [false, false]).is_empty());
        assert!(
            poll(&n, [true, false]).is_empty(),
            "A before its press counts"
        );
        n.press(1, t, true);
        assert!(
            poll(&n, [true, false]).is_empty(),
            "the press that took Player 1"
        );
        assert!(poll(&n, [false, false]).is_empty());
        assert_eq!(n.waits_on(), Some(2));
        assert_eq!(
            poll(&n, [true, false]),
            [MenuEvent::Confirm],
            "its next press"
        );
        assert!(poll(&n, [false, true]).is_empty(), "B's press still waits");
    }

    /// A host that ignores bit 10 reads the same index and pad-audio bits, and an unplaced
    /// controller sends the word it always sent.
    #[test]
    fn an_old_host_reads_the_same_arrival() {
        use punktfunk_core::input::decode_gamepad_arrival;
        assert_eq!(arrival_flags(3, false), 3);
        assert_eq!(decode_gamepad_arrival(arrival_flags(3, true)), (3, 0));
        let with_audio = arrival_flags(2, true) | (0b11 << 8);
        assert_eq!(decode_gamepad_arrival(with_audio), (2, 0b11));
    }
}
