//! Player numbers in the pad worker, over plain values. [`Numbers`] holds the process's one
//! [`Players`] table and feeds it what the worker sees: a counted controller once it is open
//! (its serial is readable only then), a disconnect, a press, a stream starting and ending, and
//! the time. [`Numbers::due`] says which open controllers to declare to the host, and where: a
//! controller's wire index is its player number minus one, so one controller is still index 0.
//!
//! A controller the rules leave resting stays open but undeclared during a stream; its first
//! press gives it a number, and the worker declares it before it routes that press.
//!
//! A controller no stream holds shows its number: the number's colour on the light bar and the
//! number on the player lights ([`Lit`]). Identify flashes it ([`flash`]).
//!
//! No SDL type: the tests below run on the Mac.

use crate::menu_nav::PadInfo;
use crate::players::{colour, Changed, Controller, Event, Placed, Players};
use punktfunk_core::input::ARRIVAL_FLAG_PLACED;
use std::time::{Duration, Instant};

/// How often the rules hear that only time passed: resting and holds count in minutes.
const TICK: Duration = Duration::from_secs(1);

/// The controllers the rules count, of the connected `(pad, steam_virtual)` in plug order:
/// every real one, else every one of Steam's virtual pads. A Steam Input shadow beside its real
/// controller would count the controller twice.
pub(super) fn counted(pads: &[(u32, bool)]) -> Vec<u32> {
    let real: Vec<u32> = pads.iter().filter(|p| !p.1).map(|p| p.0).collect();
    if real.is_empty() {
        pads.iter().map(|p| p.0).collect()
    } else {
        real
    }
}

/// Identify's light changes this often: on, off, on…
const FLASH: Duration = Duration::from_millis(150);
/// Light changes in one Identify: three flashes, about a second.
const FLASHES: u128 = 6;

/// The controllers resting at the worker's start, of those connected then. Only a console's
/// start is one a person saw: a process that starts straight into a stream has none, so every
/// controller is in use from the first frame and placed ones come first.
pub(super) fn resting_at_start(console: bool, connected: Vec<u32>) -> Vec<u32> {
    if console {
        connected
    } else {
        Vec::new()
    }
}

/// [`InputKind::GamepadArrival`](punktfunk_core::input::InputKind::GamepadArrival) `flags`
/// for wire pad `index`. Unplaced, the word is the index alone, as before player numbers.
pub(super) fn arrival_flags(index: u8, placed: bool) -> u32 {
    u32::from(index) | if placed { ARRIVAL_FLAG_PLACED } else { 0 }
}

pub(super) struct Numbers {
    players: Players,
    /// SDL's pads when the worker started: each rests until its first press.
    at_start: Vec<u32>,
    acting: Option<u32>,
    ticked: Option<Instant>,
    /// What the steps moved since [`Self::take`].
    changed: Changed,
    /// The key the retired "Use controller" row stored, until its controller is counted.
    pin: Option<String>,
    /// The pin's controller went first in the order, and its key is still stored.
    pin_placed: bool,
}

impl Numbers {
    pub(super) fn new(order: Vec<Placed>, at_start: Vec<u32>) -> Numbers {
        Numbers {
            players: Players::new(order),
            at_start,
            acting: None,
            ticked: None,
            changed: Changed::default(),
            pin: None,
            pin_placed: false,
        }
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

    fn step(&mut self, ev: Event, now: Instant) {
        let c = self.players.step(ev, now);
        self.changed.board |= c.board;
        self.changed.order |= c.order;
        self.changed.removed.extend(c.removed);
    }

    /// A counted controller is open: the rules hear of it once, under its serial when SDL
    /// reads one, else under its key.
    pub(super) fn opened(&mut self, pad: u32, serial: Option<&str>, info: &PadInfo, now: Instant) {
        if self.players.controller(pad).is_some() {
            return;
        }
        let ev = Event::Connected {
            pad,
            id: self.players.id_for(serial, &info.key),
            name: info.name.clone(),
            at_start: self.at_start.contains(&pad),
            steam: info.steam_virtual,
        };
        self.step(ev, now);
        if self.pin.as_deref() == Some(info.key.as_str()) {
            self.pin = None;
            self.pin_placed = true;
            self.step(Event::Place { pad }, now);
        }
    }

    /// Every controller the rules know that is not in `counted` is gone: unplugged, or a
    /// virtual pad once a real one is there.
    pub(super) fn keep(&mut self, counted: &[u32], now: Instant) {
        let gone: Vec<u32> = (self.players.controllers().iter())
            .filter_map(|c| c.pad)
            .filter(|pad| !counted.contains(pad))
            .collect();
        for pad in gone {
            self.step(Event::Gone { pad }, now);
        }
    }

    /// A button went down, or a stick or trigger passed half its travel. A controller the
    /// rules do not count never acts.
    pub(super) fn press(&mut self, pad: u32, now: Instant) {
        if self.players.controller(pad).is_none() {
            return;
        }
        if self.acting != Some(pad) {
            self.acting = Some(pad);
            self.changed.board = true;
        }
        self.step(Event::Pressed { pad }, now);
    }

    /// A session attaches (`true`, once the rules know its open controllers) or detaches.
    pub(super) fn playing(&mut self, on: bool, now: Instant) {
        self.step(Event::Playing(on), now);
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
    use crate::players::pad_id;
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
        alone.playing(true, t);
        alone.opened(7, None, &info("Pad", false), t);
        assert_eq!(alone.due(&[7]), [(7, 0)]);

        let b = Placed {
            id: pad_id(None, &info("B", false).key, 0),
            name: "B".into(),
        };
        let mut n = Numbers::new(vec![b], Vec::new());
        n.opened(1, None, &info("A", false), t);
        n.opened(2, None, &info("B", false), t);
        n.playing(true, t);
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
        n.playing(true, t);
        for pad in [1, 2, 3] {
            n.opened(pad, None, &info(&format!("P{pad}"), false), t);
        }
        assert_eq!(n.due(&[3, 1, 2]), [(1, 0), (2, 1), (3, 2)]);
        let live = |n: &Numbers| (number(n, 2), number(n, 3));
        n.keep(&[2, 3], t);
        assert_eq!(live(&n), (Some(2), Some(3)), "a drop");
        n.opened(4, None, &info("P4", false), t);
        assert_eq!(n.due(&[4]), [(4, 0)], "a newcomer takes the free number");
        n.press(3, t);
        n.tick(t + Duration::from_secs(11 * 60));
        assert_eq!(live(&n), (Some(2), Some(3)), "a press, then eleven minutes");
    }

    /// A controller there when the worker started rests: opened, but not due. Its first press
    /// makes it due at the lowest free number.
    #[test]
    fn a_resting_controller_is_declared_on_its_first_press() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), vec![1, 2]);
        n.playing(true, t);
        n.opened(1, None, &info("A", false), t);
        n.opened(2, None, &info("B", false), t);
        assert!(n.due(&[1, 2]).is_empty());
        n.press(2, t);
        assert_eq!(n.due(&[1, 2]), [(2, 0)]);
        n.press(1, t);
        assert_eq!(n.due(&[1]), [(1, 1)]);
    }

    /// A console's start lets the controllers already there rest until a press. A process that
    /// starts straight into a stream rests none: the stream's attach numbers everyone, placed
    /// ones first, before the numbers freeze.
    #[test]
    fn only_a_console_start_rests_the_controllers_there() {
        let t = Instant::now();
        let b = Placed {
            id: pad_id(None, &info("B", false).key, 0),
            name: "B".into(),
        };
        let attach = |console| {
            let mut n = Numbers::new(vec![b.clone()], resting_at_start(console, vec![1, 2]));
            n.opened(1, None, &info("A", false), t);
            n.opened(2, None, &info("B", false), t);
            n.playing(true, t);
            n.due(&[1, 2])
        };
        assert!(attach(true).is_empty(), "both rest until a press");
        assert_eq!(attach(false), [(2, 0), (1, 1)], "placed B first");
    }

    /// The worker's order for a press on a resting controller: the rules hear it, the
    /// controller is declared, then the press is routed through its new slot. The arrival goes
    /// out first and the press follows on the same index.
    #[test]
    fn a_first_press_reaches_the_host_behind_its_arrival() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), vec![5]);
        n.playing(true, t);
        n.opened(5, None, &info("A", false), t);
        let mut undeclared = vec![5];
        let mut slots: Vec<(u32, u8, PadRoute)> = Vec::new();
        let mut wire: Vec<(&str, u8)> = Vec::new();

        n.press(5, t);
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
    /// virtual pads connected, they are counted, in plug order.
    #[test]
    fn a_shadow_pad_has_no_number() {
        let t = Instant::now();
        assert_eq!(counted(&[(1, false), (2, true), (3, false)]), [1, 3]);
        assert_eq!(counted(&[(4, true), (2, true)]), [4, 2]);

        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.opened(1, None, &info("DualSense", false), t);
        n.press(1, t);
        n.press(2, t);
        assert_eq!((number(&n, 1), number(&n, 2)), (Some(1), None));
        assert_eq!(n.acting(), Some(1));
        assert!(n.due(&[2]).is_empty());

        let mut steam = Numbers::new(Vec::new(), vec![4, 2]);
        steam.opened(4, None, &info("Steam Virtual Gamepad", true), t);
        steam.opened(2, None, &info("Steam Virtual Gamepad", true), t);
        assert_eq!((number(&steam, 4), number(&steam, 2)), (Some(1), Some(2)));
    }

    /// `acting` moves when another controller presses, not on each press.
    #[test]
    fn acting_moves_only_when_another_controller_presses() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.opened(1, None, &info("A", false), t);
        n.opened(2, None, &info("B", false), t);
        n.take();
        n.press(1, t);
        assert!(n.take().board);
        n.press(1, t);
        assert!(!n.take().board);
        n.press(2, t);
        assert_eq!((n.acting(), n.take().board), (Some(2), true));
    }

    /// A step swaps two numbers and places both; Forget takes a controller out of the order.
    #[test]
    fn step_and_forget_reach_the_rules() {
        let t = Instant::now();
        let mut n = Numbers::new(Vec::new(), Vec::new());
        n.opened(1, None, &info("A", false), t);
        n.opened(2, None, &info("B", false), t);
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
        n.opened(1, None, &info("A", false), t);
        assert!(!n.take_placed_pin(), "A is not the pin's controller");
        n.take();
        n.opened(2, None, &info("B", false), t);
        assert_eq!((number(&n, 2), number(&n, 1)), (Some(1), Some(2)));
        assert!(n.controller(2).unwrap().placed);
        assert!(n.take().order, "the order is saved");
        assert!(n.take_placed_pin(), "the stored key can go");
        assert!(!n.take_placed_pin(), "once");
        n.opened(3, None, &info("B", false), t);
        assert!(!n.take_placed_pin(), "a twin of it later changes nothing");

        let b = Placed {
            id: pad_id(None, &info("B", false).key, 0),
            name: "B".into(),
        };
        let mut first = Numbers::new(vec![b], Vec::new()).retiring(pin);
        first.opened(2, None, &info("B", false), t);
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
        n.opened(1, None, &info("A", false), t);
        n.opened(2, Some("test-serial-b"), &info("B", false), t);
        n.press(1, t);
        n.press(2, t);
        assert_eq!((number(&n, 2), number(&n, 1)), (Some(1), Some(2)));
        assert_eq!(n.order()[0].name, "B");
        assert_eq!(n.order()[0].id, n.controller(2).unwrap().id);
        assert!(n.take_placed_pin());

        let mut n = Numbers::new(Vec::new(), Vec::new()).retiring(Some(info("B", false).key));
        n.opened(1, None, &info("A", false), t);
        n.playing(true, t);
        n.opened(2, None, &info("B", false), t);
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
