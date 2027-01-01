//! Where pad input goes, over plain values. Each [`Side`] of the window keeps its own [`Gates`],
//! what the client asked of that side, one field per `Ctl`; [`Gates::input_route`] reads them
//! as one [`InputRoute`]. [`route`] turns one transition on a forwarded pad into the [`Action`]s
//! the worker performs, in order, under the gates of the pad's own side.
//!
//! Each pad's shortcut [`Engine`] reads its buttons before the mask: only what the engine
//! forwards obeys the mask and a local Guide's hold; a fired shortcut and its lift do not.
//! A Guide or Quick Access the local shell keeps never reaches the engine.
//!
//! [`menu_events`] steers each side's console or ring with the controllers on that side only.
//!
//! No SDL type: the worker maps SDL events to [`PadInput`] and re-reads the pad when an action
//! asks it to. The table tests below pin every route, alone and beside another side.

use crate::menu_nav::{ring_sector, MenuEvent, MenuNav, MenuSample};
use crate::overlay_actions::SlotId;
use crate::shortcuts::{self, pad_events, Binding, Device, Engine, Event, Out, Phase};
use crate::sides::SideId;
use punktfunk_core::client::Sc2Gate;
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::gamepad as wire;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// The client's asks that decide where pad input goes. Each `Ctl` has its own caller, so the
/// fields are kept as sent and read together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Gates {
    /// Console navigation while no session is attached.
    pub(super) menu_mode: bool,
    /// The overlay owns the pads: neutral on the host, slots still open.
    pub(super) masked: bool,
    /// The ring or a console launch hold polls the pads: the forwarded ones, or the menu pads
    /// before a session attaches.
    pub(super) ring_nav: bool,
    /// Physical Guide and Quick Access reach the host; off, they stay with the local shell.
    pub(super) system_forward: bool,
    /// A shortcut opens the ring on Select then A ([`ring_on_select_a`]).
    pub(super) ring_chord: bool,
}

impl Default for Gates {
    fn default() -> Gates {
        Gates {
            menu_mode: false,
            masked: false,
            ring_nav: false,
            system_forward: true,
            ring_chord: false,
        }
    }
}

/// Where pad input goes. Forwarded slots exist only with a session; menu pads only without.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InputRoute {
    /// No session, no menu, no ring: no pad is open.
    Closed,
    /// No session: every pad open and polled into menu events, for the console or for a ring
    /// or launch hold before attach.
    Menu,
    /// No session, menu pads open, the mask alone holds them: nothing moves.
    MenuHeld,
    /// Forwarded pads drive the host.
    Host,
    /// The overlay owns the pads: neutral on the host, slots open.
    Masked,
    /// The ring is up under the mask: forwarded pads polled into menu events.
    Ring,
    /// The ring without the mask: pads drive the host and the ring.
    HostAndRing,
}

/// The open pads menu navigation reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MenuReads {
    Nothing,
    /// What menu mode holds open.
    MenuPads,
    /// The forwarded slots, for the ring.
    Slots,
}

impl InputRoute {
    /// Menu pads are open (no session, and menu mode or the ring wants them).
    pub(super) fn opens_menu_pads(self) -> bool {
        matches!(self, InputRoute::Menu | InputRoute::MenuHeld)
    }

    pub(super) fn menu_reads(self) -> MenuReads {
        match self {
            InputRoute::Menu => MenuReads::MenuPads,
            InputRoute::Ring | InputRoute::HostAndRing => MenuReads::Slots,
            InputRoute::Closed | InputRoute::MenuHeld | InputRoute::Host | InputRoute::Masked => {
                MenuReads::Nothing
            }
        }
    }
}

impl Gates {
    pub(super) fn input_route(&self, session: bool) -> InputRoute {
        match (session, self.masked, self.ring_nav) {
            (true, false, false) => InputRoute::Host,
            (true, true, false) => InputRoute::Masked,
            (true, true, true) => InputRoute::Ring,
            (true, false, true) => InputRoute::HostAndRing,
            // A launch hold over a stream not yet attached: its B cancels the dial.
            (false, _, true) => InputRoute::Menu,
            (false, false, false) if self.menu_mode => InputRoute::Menu,
            (false, true, false) if self.menu_mode => InputRoute::MenuHeld,
            (false, ..) => InputRoute::Closed,
        }
    }

    /// The typed plane's mask, system-button routing and chord, for a raw Steam Controller.
    pub(super) fn sc2(&self) -> Sc2Gate {
        Sc2Gate {
            masked: self.masked,
            system_local: !self.system_forward,
            chords: self.ring_chord,
        }
    }
}

/// Whether a pad press of Select and A opens the ring: the one chord a raw Steam Controller's
/// own filter keeps off its plane.
pub(super) fn ring_on_select_a(bindings: &[Binding]) -> bool {
    let mut chord = vec![wire::BTN_BACK, wire::BTN_A];
    chord.sort_unstable();
    bindings.iter().any(|b| {
        b.action == shortcuts::Action::Ring
            && b.trigger.device() == Device::Pad
            && !b.trigger.hold()
            && b.trigger.ids() == chord
    })
}

/// A pad opened a moment ago reads every button up until its first input report. 50 ms
/// covers a 60 Hz report period three times over.
const MENU_SETTLE: Duration = Duration::from_millis(50);

/// Menu navigation adopts what is held, instead of firing it, for [`MENU_SETTLE`] after a
/// forwarded slot or a menu pad opens. A button held across attach, or while a pad is plugged in
/// under the launcher, would otherwise read up, then down.
#[derive(Default)]
pub(super) struct MenuSettle {
    until: Option<Instant>,
}

impl MenuSettle {
    pub(super) fn start(&mut self, now: Instant) {
        self.until = Some(now + MENU_SETTLE);
    }

    /// True while a menu poll must adopt held state rather than fire it.
    pub(super) fn adopting(&mut self, now: Instant) -> bool {
        let adopting = self.until.is_some_and(|t| now < t);
        if !adopting {
            self.until = None;
        }
        adopting
    }
}

/// Fold every open pad into the one sample [`MenuNav`] steps: buttons and dpad OR'd, each
/// trigger from whoever pulls it furthest, stick from whoever is furthest off centre. Two pads
/// pushing at once read as one hand instead of cancelling, and one `MenuNav` keeps one repeat
/// clock — per-pad ones race on the same list.
pub(super) fn merge_samples(samples: &[MenuSample]) -> MenuSample {
    let mut out = MenuSample::default();
    let mut best = -1i64;
    for s in samples {
        for i in 0..out.buttons.len() {
            out.buttons[i] |= s.buttons[i];
        }
        for i in 0..out.dpad.len() {
            out.dpad[i] |= s.dpad[i];
        }
        for i in 0..out.triggers.len() {
            out.triggers[i] = out.triggers[i].max(s.triggers[i]);
        }
        // i64: two i16::MIN squares sum past i32::MAX.
        let mag = i64::from(s.lx).pow(2) + i64::from(s.ly).pow(2);
        if mag > best {
            best = mag;
            out.lx = s.lx;
            out.ly = s.ly;
        }
    }
    out
}

/// One menu poll over the pads that steer the console, `(id, sample)`. When which pads steer
/// changes, or `adopting`, what they hold is adopted, not fired: the press that lets a pad in
/// during Change order never reaches the console.
pub(super) fn steer(
    nav: &mut MenuNav,
    steering: &mut Vec<u32>,
    pads: &[(u32, MenuSample)],
    adopting: bool,
    now: Instant,
) -> Vec<MenuEvent> {
    let ids: Vec<u32> = pads.iter().map(|p| p.0).collect();
    if adopting || *steering != ids {
        nav.reset();
        *steering = ids;
    }
    let mut out = Vec::new();
    if !pads.is_empty() {
        let samples: Vec<MenuSample> = pads.iter().map(|p| p.1).collect();
        nav.poll(&merge_samples(&samples), now, &mut out);
    }
    out
}

/// The menu navigation of one side's console or ring: one [`MenuNav`] over the merged sample of
/// the pads it reads, the settle after one of them opens, and the pad that steered last.
#[derive(Default)]
pub(super) struct Steer {
    nav: MenuNav,
    /// The pads the last poll read ([`steer`]).
    steering: Vec<u32>,
    /// Each pad's sample at the last poll, to tell which pad changed.
    was: Vec<(u32, MenuSample)>,
    /// A slot or a menu pad just opened: navigation adopts until it has reported.
    pub(super) settle: MenuSettle,
    /// The pad whose input made the last event other than ☰: a detent pulse belongs in its
    /// hands, and ☰ moves no detent.
    pub(super) last: Option<u32>,
}

impl Steer {
    /// The next poll adopts what is held instead of firing it.
    pub(super) fn reset(&mut self) {
        self.nav.reset();
    }

    /// One poll over `pads`, each event with the pad whose input made it ([`Self::sender`]).
    fn poll(&mut self, pads: &[(u32, MenuSample)], now: Instant) -> Vec<(u32, MenuEvent)> {
        let adopting = self.settle.adopting(now);
        let events = steer(&mut self.nav, &mut self.steering, pads, adopting, now);
        let out: Vec<(u32, MenuEvent)> = (events.into_iter())
            .filter_map(|e| Some((self.sender(pads, e)?, e)))
            .collect();
        if let Some(&(pad, _)) = out.iter().rev().find(|(_, e)| *e != MenuEvent::Menu) {
            self.last = Some(pad);
        }
        self.was = pads.to_vec();
        out
    }

    /// The pad whose input made `event`: one that pressed its button or trigger, or turned its
    /// stick or D-pad that way, since the last poll; else one that still holds it; else one that
    /// just let it go, as a stick back in the centre ends a sector; else the first.
    fn sender(&self, pads: &[(u32, MenuSample)], event: MenuEvent) -> Option<u32> {
        let makes = |s: &MenuSample| match event {
            MenuEvent::Move(dir) => {
                MenuNav::resolve_dir(s) == Some(dir) || MenuNav::stick_holds(s, dir)
            }
            MenuEvent::Sector(_) => ring_sector(s.lx, s.ly, None).is_some(),
            _ => s.holds(event),
        };
        let made = |id: u32| (self.was.iter()).any(|(pad, s)| *pad == id && makes(s));
        (pads.iter().find(|(id, s)| makes(s) && !made(*id)))
            .or_else(|| pads.iter().find(|(_, s)| makes(s)))
            .or_else(|| pads.iter().find(|(id, _)| made(*id)))
            .or(pads.first())
            .map(|(id, _)| *id)
    }
}

/// One side of the window as its controllers see it: what the client asked of it, what the
/// launch on it chose for its controllers, and the navigation of its console or ring.
pub(super) struct Side {
    pub(super) id: SideId,
    pub(super) gates: Gates,
    pub(super) prefs: Prefs,
    pub(super) menu: Steer,
}

/// The controller settings a launch on one side resolved from its host's settings.
pub(super) struct Prefs {
    /// Off: the side forwards no controller, and their hidraw nodes stay free.
    pub(super) forwarding: bool,
    /// Applied at open to the kind declared to the host, never to the physical kind.
    pub(super) kind: GamepadPref,
    /// Off: the host's rumble is drained and dropped.
    pub(super) rumble: bool,
    /// bit0 = haptics, bit1 = speaker. `0`: tier-A detection never runs.
    pub(super) pad_audio: u8,
    /// Speaker volume in percent by [`crate::menu_nav::PadInfo::key`]; absent = full.
    pub(super) speaker_volumes: BTreeMap<String, u8>,
    /// The pad shortcuts each slot of the side opens with.
    pub(super) bindings: Vec<Binding>,
}

impl Prefs {
    /// A side no launch has set: every controller forwarded as its own kind, with rumble and
    /// no shortcut.
    pub(super) const fn unlaunched() -> Prefs {
        Prefs {
            forwarding: true,
            kind: GamepadPref::Auto,
            rumble: true,
            pad_audio: 0,
            speaker_volumes: BTreeMap::new(),
            bindings: Vec::new(),
        }
    }
}

/// How one connected controller is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Open {
    Shut,
    /// A slot on the stream of this side.
    Slot(SideId),
    /// A menu pad of this side's console, or of its ring before the stream attaches. `None`:
    /// a controller with no side during a split, which steers only the side picker.
    Menu(Option<SideId>),
}

/// How a controller on `side` is open. `forwarded`: it is among the pads a stream forwards.
/// `menu`: among the pads a console reads. A controller with no side opens for the side picker
/// while any side reads pads or streams.
pub(super) fn open_as(
    side: Option<SideId>,
    sides: &[Side],
    streaming: &[SideId],
    forwarded: bool,
    menu: bool,
) -> Open {
    let reads = |side: &Side| side.gates.input_route(false).opens_menu_pads();
    let Some(side) = side else {
        let busy = !streaming.is_empty() || sides.iter().any(reads);
        return if menu && busy {
            Open::Menu(None)
        } else {
            Open::Shut
        };
    };
    if streaming.contains(&side) {
        return if forwarded {
            Open::Slot(side)
        } else {
            Open::Shut
        };
    }
    if menu && self::side(sides, side).is_some_and(reads) {
        Open::Menu(Some(side))
    } else {
        Open::Shut
    }
}

/// Side `id`, once the client has named it.
pub(super) fn side(sides: &[Side], id: SideId) -> Option<&Side> {
    sides.iter().find(|s| s.id == id)
}

pub(super) fn side_mut(sides: &mut [Side], id: SideId) -> Option<&mut Side> {
    sides.iter_mut().find(|s| s.id == id)
}

/// A menu event from the controllers, with the side it steers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadMenuEvent {
    /// `None`: a controller with no side during a split. Only the side picker hears it.
    pub side: Option<SideId>,
    /// The controller it came from, as [`PadInfo::id`](crate::menu_nav::PadInfo::id) names it:
    /// the handle [`Sides`](crate::sides::Sides) takes.
    pub pad: u32,
    pub event: MenuEvent,
}

/// One menu poll of every side in `reading`, the sides whose route reads pads now, and of each
/// controller with no side. `pads` are the open pads they read, each with its side. A side hears
/// only its own pads; a controller with no side steers alone, in `alone`.
pub(super) fn menu_events(
    sides: &mut [Side],
    alone: &mut Vec<(u32, Steer)>,
    pads: &[(u32, Option<SideId>, MenuSample)],
    reading: &[SideId],
    now: Instant,
) -> Vec<PadMenuEvent> {
    let mut out = Vec::new();
    let mut tag = |side, events: Vec<(u32, MenuEvent)>| {
        out.extend(
            events
                .into_iter()
                .map(|(pad, event)| PadMenuEvent { side, pad, event }),
        );
    };
    for side in sides.iter_mut().filter(|s| reading.contains(&s.id)) {
        let own: Vec<(u32, MenuSample)> = (pads.iter())
            .filter(|(_, on, _)| *on == Some(side.id))
            .map(|&(id, _, s)| (id, s))
            .collect();
        tag(Some(side.id), side.menu.poll(&own, now));
    }
    let sideless: Vec<(u32, MenuSample)> = (pads.iter())
        .filter(|(_, on, _)| on.is_none())
        .map(|&(id, _, s)| (id, s))
        .collect();
    alone.retain(|(id, _)| sideless.iter().any(|(pad, _)| pad == id));
    for (id, sample) in sideless {
        let i = match alone.iter().position(|(pad, _)| *pad == id) {
            Some(i) => i,
            None => {
                let mut steer = Steer::default();
                // It just opened: it reads every button up until it reports.
                steer.settle.start(now);
                alone.push((id, steer));
                alone.len() - 1
            }
        };
        tag(None, alone[i].1.poll(&[(id, sample)], now));
    }
    out
}

/// One transition on a forwarded pad, with SDL's button already a wire bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PadInput {
    Button {
        bit: u32,
        down: bool,
    },
    /// A Steam pad's trackpad click: a touch surface, never the button plane.
    Click {
        surface: u8,
        down: bool,
    },
    /// A thumb on a Steam pad's stick, as its wire bit. A resting thumb is never a shortcut's
    /// chord partner, so it skips the shortcuts.
    Touch {
        bit: u32,
        down: bool,
    },
    /// A stick, trigger, touch or motion sample.
    Analog,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Action {
    /// A button transition on the wire.
    Wire { bit: u32, down: bool },
    /// The trackpad click on its surface.
    Click { surface: u8, down: bool },
    /// The analog sample on the wire.
    Forward,
    /// Zero what the host holds for this pad.
    Flush,
    /// The local Guide lifted: re-read the pad into [`PadRoute::adopt`].
    Readopt,
    /// A shortcut fired an action the client performs.
    Fire(shortcuts::Action, Phase),
}

/// One forwarded slot's routing memory.
pub(super) struct PadRoute {
    /// Wire bits the host may hold for this pad: forwarded presses, a shortcut's Guide held
    /// down, and what [`Self::adopt`] took.
    held: Vec<u32>,
    /// Guide is down and stays local. It is the local shell's chord key (Steam: Guide+A opens
    /// the QAM), so the rest of this pad stays off the wire until it lifts.
    guide_local: bool,
    shortcuts: Engine,
    /// What Quick Access presses on this pad's host device ([`wire::quick_access_presses`]).
    quick_access: &'static [u32],
    /// A shortcut's Guide or Quick Access presses still due, in send order.
    owed: Vec<(Instant, u32, bool)>,
}

impl PadRoute {
    pub(super) fn new(bindings: &[Binding], quick_access: &'static [u32]) -> PadRoute {
        PadRoute {
            held: Vec::new(),
            guide_local: false,
            shortcuts: Engine::new(bindings, Device::Pad),
            quick_access,
            owed: Vec::new(),
        }
    }

    /// Every press the host holds for this pad, as releases: a shortcut's owed releases, then
    /// each held button. The shortcuts keep their state: a hold outlives the mask.
    pub(super) fn release(&mut self) -> Vec<(u32, bool)> {
        let owed = self.owed.drain(..).filter(|&(_, _, down)| !down);
        let mut out: Vec<_> = owed.map(|(_, b, _)| (b, false)).collect();
        out.extend(self.held.drain(..).map(|b| (b, false)));
        out
    }

    /// The pad is ours again. What is `down` now (wire bits, trackpad clicks left out) is held
    /// without a wire press: an A that picked a QAM row must not fire in the game. False while
    /// a local Guide still holds the pad; true when the caller re-sends the sticks.
    pub(super) fn adopt(
        &mut self,
        down: impl IntoIterator<Item = u32>,
        guide_down: bool,
        system_forward: bool,
    ) -> bool {
        self.held.clear();
        self.guide_local = !system_forward && guide_down;
        if self.guide_local {
            return false;
        }
        let ours = |b: &u32| system_forward || !is_system(*b);
        self.held.extend(down.into_iter().filter(ours));
        true
    }

    /// The clock: owed Guide presses that came due, then a hold that fired.
    pub(super) fn poll(&mut self, gates: &Gates, now: Instant) -> Vec<Action> {
        let mut acts = Vec::new();
        self.owed.retain(|&(due, bit, down)| {
            let keep = now < due;
            if !keep {
                acts.push(Action::Wire { bit, down });
            }
            keep
        });
        let outs = self.shortcuts.tick(now);
        acts.extend(self.perform(outs, gates, now));
        acts
    }

    /// The slot closes, or its bindings change: whatever the shortcuts hold comes up.
    pub(super) fn flush(&mut self, gates: &Gates, now: Instant) -> Vec<Action> {
        let outs = self.shortcuts.flush();
        self.perform(outs, gates, now)
    }

    /// The next stream's bindings, after a [`Self::flush`] of the old ones.
    pub(super) fn rebind(
        &mut self,
        bindings: &[Binding],
        gates: &Gates,
        now: Instant,
    ) -> Vec<Action> {
        let acts = self.flush(gates, now);
        self.shortcuts = Engine::new(bindings, Device::Pad);
        acts
    }

    fn perform(&mut self, outs: Vec<Out>, gates: &Gates, now: Instant) -> Vec<Action> {
        let mut acts = Vec::new();
        for out in outs {
            match out {
                Out::Forward(..) if gates.masked || self.guide_local => {}
                Out::Forward(bit, down) => {
                    self.held.retain(|&b| b != bit);
                    if down {
                        self.held.push(bit);
                    }
                    acts.push(Action::Wire { bit, down });
                }
                Out::Lift(bits) => {
                    for bit in bits {
                        if self.held.contains(&bit) {
                            self.held.retain(|&b| b != bit);
                            acts.push(Action::Wire { bit, down: false });
                        }
                    }
                }
                Out::Fire(shortcuts::Action::Slot(SlotId::Guide), phase) => {
                    self.system(&[wire::BTN_GUIDE], phase, now, &mut acts);
                }
                Out::Fire(shortcuts::Action::Slot(SlotId::Qam), phase) => {
                    let presses = self.quick_access;
                    self.system(presses, phase, now, &mut acts);
                }
                Out::Fire(action, phase) => acts.push(Action::Fire(action, phase)),
            }
        }
        acts
    }

    /// A shortcut's Guide or Quick Access on this pad's wire: a tap, or the presses held down
    /// until its `Up`. After whatever this pad still owes, so a quick Up never overtakes a press.
    fn system(&mut self, presses: &[u32], phase: Phase, now: Instant, acts: &mut Vec<Action>) {
        let start = self
            .owed
            .iter()
            .map(|o| o.0)
            .max()
            .map_or(now, |t| t.max(now));
        for (bit, down, after) in pad_events(presses, phase) {
            self.held.retain(|&b| b != bit);
            if phase == Phase::Down {
                self.held.push(bit);
            }
            match start + after {
                due if due <= now => acts.push(Action::Wire { bit, down }),
                due => self.owed.push((due, bit, down)),
            }
        }
    }
}

fn is_system(bit: u32) -> bool {
    matches!(bit, wire::BTN_GUIDE | wire::BTN_MISC1)
}

/// Where one transition on a forwarded pad goes. A Guide or Quick Access the local shell keeps
/// goes to the shell; every other button goes through the shortcuts, which forward what is the
/// game's. A stick touch goes straight out. Under the mask or a local Guide nothing reaches the
/// host but what a shortcut sends.
pub(super) fn route(
    input: PadInput,
    gates: &Gates,
    pad: &mut PadRoute,
    now: Instant,
) -> Vec<Action> {
    let off = gates.masked || pad.guide_local;
    match input {
        PadInput::Analog if !off => vec![Action::Forward],
        PadInput::Click { surface, down } if !off => vec![Action::Click { surface, down }],
        PadInput::Touch { bit, down } if !off => {
            pad.held.retain(|&b| b != bit);
            if down {
                pad.held.push(bit);
            }
            vec![Action::Wire { bit, down }]
        }
        PadInput::Analog | PadInput::Click { .. } | PadInput::Touch { .. } => Vec::new(),
        // The host never saw this Guide go down: its lift only hands the pad back.
        PadInput::Button {
            bit: wire::BTN_GUIDE,
            down: false,
        } if pad.guide_local && !gates.masked => vec![Action::Readopt],
        PadInput::Button { bit, down } if !gates.system_forward && is_system(bit) => {
            // Neutral for the hold, as under the mask: what is pressed with Guide is the
            // shell's chord, and one already held must not stay down host-side.
            if bit == wire::BTN_GUIDE && down && !gates.masked {
                pad.guide_local = true;
                return vec![Action::Flush];
            }
            Vec::new()
        }
        PadInput::Button { bit, down } => {
            let event = if down {
                Event::Press(bit)
            } else {
                Event::Release(bit)
            };
            let outs = pad.shortcuts.step(event, now);
            let tap = outs.contains(&Out::Forward(bit, true));
            let acts = pad.perform(outs, gates, now);
            // A release the engine kept was never sent, or was lifted when its chord fired.
            if !down && !tap {
                pad.held.retain(|&b| b != bit);
            }
            acts
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::{defaults, Client, Trigger, HOLD, KEY_TAP, TAP_PRESS};
    use wire::{
        BTN_A as A, BTN_B as B, BTN_BACK as SELECT, BTN_GUIDE as GUIDE, BTN_LB as LB,
        BTN_LS_TOUCH as LS_TOUCH, BTN_MISC1 as QAM, BTN_RB as RB, BTN_RS_TOUCH as RS_TOUCH,
        BTN_START as START, BTN_X as X, BTN_Y as Y,
    };
    use Action::{Forward, Readopt};

    /// The desktop's defaults: under Game Mode they hold Select for Guide.
    fn desktop() -> Vec<Binding> {
        defaults(Client::Desktop, false, "auto").bindings
    }
    fn deck() -> Vec<Binding> {
        defaults(Client::Desktop, true, "auto").bindings
    }
    /// A client with no ring to open.
    fn no_ring() -> Vec<Binding> {
        let mut b = desktop();
        b.retain(|b| b.action != shortcuts::Action::Ring);
        b
    }

    fn host() -> Gates {
        Gates::default()
    }
    fn masked() -> Gates {
        Gates {
            masked: true,
            ..host()
        }
    }
    fn local() -> Gates {
        Gates {
            system_forward: false,
            ..host()
        }
    }

    fn down(bit: u32) -> PadInput {
        PadInput::Button { bit, down: true }
    }
    fn up(bit: u32) -> PadInput {
        PadInput::Button { bit, down: false }
    }
    fn click(down: bool) -> PadInput {
        PadInput::Click { surface: 1, down }
    }
    fn touch(bit: u32, down: bool) -> PadInput {
        PadInput::Touch { bit, down }
    }
    fn on(bit: u32) -> Action {
        Action::Wire { bit, down: true }
    }
    fn off(bit: u32) -> Action {
        Action::Wire { bit, down: false }
    }
    fn fire(slot: SlotId) -> Action {
        Action::Fire(shortcuts::Action::Slot(slot), Phase::Once)
    }

    /// One step on one forwarded pad, as the worker takes it.
    enum Step {
        /// A `Ctl` moves the gates.
        Set(Gates),
        /// A transition, and what [`route`] makes of it.
        In(PadInput, Vec<Action>),
        /// The worker's flush (mask on, or [`Action::Flush`]): the button releases it sends.
        Release(Vec<(u32, bool)>),
        /// The worker re-reads the pad: bits down, Guide down, and whether sticks are re-sent.
        Adopt(Vec<u32>, bool, bool),
        /// Time passes and the worker's poll runs.
        Wait(Duration, Vec<Action>),
    }
    use Step::{Adopt, In, Release, Set, Wait};

    /// What else the window holds beside the side under test.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Beside {
        /// It is the only side.
        Nothing,
        /// Another side shows its console.
        Console,
        /// Another side streams, its ring up under the mask.
        Streaming,
    }
    const BESIDE: [Beside; 3] = [Beside::Nothing, Beside::Console, Beside::Streaming];

    impl Beside {
        /// The window's sides, the other one first: the side under test is never `sides[0]`.
        fn sides(self) -> (Vec<Side>, SideId) {
            let mut window = crate::sides::Sides::new(2);
            let other = window
                .open(crate::sides::Who::Keyboard)
                .expect("a second side");
            let side = |id, gates| Side {
                id,
                gates,
                prefs: Prefs::unlaunched(),
                menu: Steer::default(),
            };
            let this = side(SideId::FIRST, host());
            match self {
                Beside::Nothing => (vec![this], SideId::FIRST),
                Beside::Console => {
                    let console = Gates {
                        menu_mode: true,
                        ..host()
                    };
                    (vec![side(other, console), this], SideId::FIRST)
                }
                Beside::Streaming => (vec![side(other, ring()), this], SideId::FIRST),
            }
        }

        /// The other side still reads as it did: nothing done on this side reached it.
        fn check(self, sides: &[Side], at: &str) {
            let other = sides.iter().find(|s| s.id != SideId::FIRST);
            let route = other.map(|s| s.gates.input_route(self == Beside::Streaming));
            let want = match self {
                Beside::Nothing => None,
                Beside::Console => Some(InputRoute::Menu),
                Beside::Streaming => Some(InputRoute::Ring),
            };
            assert_eq!(route, want, "{at}: the other side moved");
        }
    }

    fn ring() -> Gates {
        Gates {
            masked: true,
            ring_nav: true,
            ..host()
        }
    }

    /// Runs the steps on one forwarded pad, alone and beside each other side: the side under test
    /// reads only its own gates, so every answer is the same.
    fn walk(name: &str, bindings: Vec<Binding>, steps: Vec<Step>) {
        for beside in BESIDE {
            let mut now = Instant::now();
            let (mut sides, this) = beside.sides();
            let mut pad = PadRoute::new(&bindings, wire::quick_access_presses(false));
            for (i, step) in steps.iter().enumerate() {
                let at = format!("{name} ({beside:?}), step {i}");
                let gates = &mut side_mut(&mut sides, this).expect("the side").gates;
                match step {
                    Set(g) => *gates = *g,
                    In(input, want) => {
                        let got = route(*input, gates, &mut pad, now);
                        assert_eq!(&got, want, "{at}: {input:?}");
                    }
                    Release(want) => assert_eq!(&pad.release(), want, "{at}: flush"),
                    Adopt(down, guide, want) => {
                        let got = pad.adopt(down.clone(), *guide, gates.system_forward);
                        assert_eq!(&got, want, "{at}: adopt");
                    }
                    Wait(d, want) => {
                        now += *d;
                        let got = pad.poll(gates, now);
                        assert_eq!(&got, want, "{at}: poll");
                    }
                }
                beside.check(&sides, &at);
            }
        }
    }

    /// Every route a forwarded pad's input takes, plus one row per fix that moved one.
    #[test]
    fn every_route_of_a_forwarded_pad() {
        let guide_a = Binding {
            trigger: Trigger::Pad {
                buttons: vec![GUIDE, A],
                hold: false,
            },
            action: shortcuts::Action::Ring,
        };
        let rows: Vec<(&str, Vec<Binding>, Vec<Step>)> = vec![
            (
                "a button goes out",
                desktop(),
                vec![In(down(A), vec![on(A)]), In(up(A), vec![off(A)])],
            ),
            (
                "a stick, touch or motion sample goes out",
                desktop(),
                vec![In(PadInput::Analog, vec![Forward])],
            ),
            (
                "a Steam trackpad click is a touch surface",
                desktop(),
                vec![
                    In(
                        click(true),
                        vec![Action::Click {
                            surface: 1,
                            down: true,
                        }],
                    ),
                    In(
                        click(false),
                        vec![Action::Click {
                            surface: 1,
                            down: false,
                        }],
                    ),
                ],
            ),
            (
                "forwarded Guide and Quick Access are buttons",
                desktop(),
                vec![
                    In(down(GUIDE), vec![on(GUIDE)]),
                    In(down(QAM), vec![on(QAM)]),
                    In(up(QAM), vec![off(QAM)]),
                    In(up(GUIDE), vec![off(GUIDE)]),
                ],
            ),
            (
                "a local Quick Access stays with the shell",
                desktop(),
                vec![Set(local()), In(down(QAM), vec![]), In(up(QAM), vec![])],
            ),
            (
                "a Guide the shell keeps never reaches the shortcuts",
                vec![guide_a],
                vec![
                    Set(local()),
                    In(down(GUIDE), vec![Action::Flush]),
                    Release(vec![]),
                    In(down(A), vec![]),
                ],
            ),
            (
                "the ring without the mask leaves the host its input",
                desktop(),
                vec![
                    Set(Gates {
                        ring_nav: true,
                        ..host()
                    }),
                    In(down(A), vec![on(A)]),
                    In(PadInput::Analog, vec![Forward]),
                ],
            ),
            (
                "under the ring the host sees nothing",
                desktop(),
                vec![
                    Set(Gates {
                        ring_nav: true,
                        ..masked()
                    }),
                    In(down(A), vec![]),
                    In(PadInput::Analog, vec![]),
                ],
            ),
            (
                "8fe3637a3: a released capture masks the pads, then adopts what is held",
                desktop(),
                vec![
                    In(down(A), vec![on(A)]),
                    Set(masked()),
                    Release(vec![(A, false)]),
                    In(up(A), vec![]),
                    In(down(GUIDE), vec![]),
                    In(PadInput::Analog, vec![]),
                    In(click(true), vec![]),
                    Set(host()),
                    Adopt(vec![X], false, true),
                    In(up(X), vec![off(X)]),
                ],
            ),
            (
                "the escape chord pressed again under the mask toggles capture",
                desktop(),
                vec![
                    Set(masked()),
                    In(down(LB), vec![]),
                    In(down(RB), vec![]),
                    In(down(START), vec![]),
                    In(down(SELECT), vec![]),
                    In(up(SELECT), vec![fire(SlotId::ReleaseInput)]),
                    In(up(LB), vec![]),
                ],
            ),
            (
                "bb43ccda7: the escape hold outlives the mask it raises",
                deck(),
                vec![
                    In(down(LB), vec![on(LB)]),
                    In(down(RB), vec![on(RB)]),
                    In(down(START), vec![on(START)]),
                    In(down(SELECT), vec![]),
                    Set(masked()),
                    Release(vec![(LB, false), (RB, false), (START, false)]),
                    Wait(HOLD, vec![fire(SlotId::EndStream)]),
                    In(up(SELECT), vec![]),
                ],
            ),
            (
                "b42b33132: a local Guide holds its pad off the wire until it lifts",
                desktop(),
                vec![
                    Set(local()),
                    In(down(A), vec![on(A)]),
                    In(down(GUIDE), vec![Action::Flush]),
                    Release(vec![(A, false)]),
                    In(up(A), vec![]),
                    In(down(X), vec![]),
                    In(PadInput::Analog, vec![]),
                    In(click(true), vec![]),
                    In(up(GUIDE), vec![Readopt]),
                    Adopt(vec![X, QAM], false, true),
                    Release(vec![(X, false)]),
                ],
            ),
            (
                "b42b33132: a mask lifting under a held local Guide leaves the pad with the shell",
                desktop(),
                vec![
                    Set(local()),
                    In(down(GUIDE), vec![Action::Flush]),
                    Release(vec![]),
                    Adopt(vec![A], true, false),
                    In(PadInput::Analog, vec![]),
                    In(up(GUIDE), vec![Readopt]),
                    Adopt(vec![], false, true),
                    In(PadInput::Analog, vec![Forward]),
                ],
            ),
            (
                "51adfbb8e: Select then A opens the ring and lifts the Select",
                desktop(),
                vec![
                    In(down(SELECT), vec![on(SELECT)]),
                    In(
                        down(A),
                        vec![
                            off(SELECT),
                            Action::Fire(shortcuts::Action::Ring, Phase::Once),
                        ],
                    ),
                    In(up(A), vec![]),
                    In(up(SELECT), vec![]),
                ],
            ),
            (
                "51adfbb8e: under the ring the next A is the game's again",
                desktop(),
                vec![
                    In(down(SELECT), vec![on(SELECT)]),
                    In(
                        down(A),
                        vec![
                            off(SELECT),
                            Action::Fire(shortcuts::Action::Ring, Phase::Once),
                        ],
                    ),
                    Set(Gates {
                        masked: true,
                        ring_nav: true,
                        ..host()
                    }),
                    Release(vec![]),
                    In(up(A), vec![]),
                    In(up(SELECT), vec![]),
                    Set(host()),
                    Adopt(vec![], false, true),
                    In(down(A), vec![on(A)]),
                    In(up(A), vec![off(A)]),
                ],
            ),
            (
                "with the guide hold, a held-back Select goes with the ring chord",
                deck(),
                vec![
                    In(down(SELECT), vec![]),
                    In(
                        down(A),
                        vec![Action::Fire(shortcuts::Action::Ring, Phase::Once)],
                    ),
                    In(up(A), vec![]),
                    In(up(SELECT), vec![]),
                ],
            ),
            (
                "Select then X steps the stats; X stays off the wire",
                desktop(),
                vec![
                    In(down(SELECT), vec![on(SELECT)]),
                    In(down(X), vec![off(SELECT), fire(SlotId::Stats)]),
                    In(up(X), vec![]),
                ],
            ),
            (
                "a05b711ac: with no ring to open, Select then A is the game's",
                no_ring(),
                vec![In(down(SELECT), vec![on(SELECT)]), In(down(A), vec![on(A)])],
            ),
            (
                "a Select tap goes out on release, its lift later",
                deck(),
                vec![
                    In(down(SELECT), vec![]),
                    Wait(TAP_PRESS, vec![]),
                    In(up(SELECT), vec![on(SELECT)]),
                    Wait(TAP_PRESS, vec![off(SELECT)]),
                ],
            ),
            (
                "a long Select hold holds Guide down until Select lifts",
                deck(),
                vec![
                    In(down(SELECT), vec![]),
                    Wait(HOLD, vec![on(GUIDE)]),
                    In(up(SELECT), vec![off(GUIDE)]),
                ],
            ),
            (
                "a stick touch goes out and never breaks the Select hold",
                deck(),
                vec![
                    In(touch(LS_TOUCH, true), vec![on(LS_TOUCH)]),
                    In(down(SELECT), vec![]),
                    In(touch(RS_TOUCH, true), vec![on(RS_TOUCH)]),
                    Wait(HOLD, vec![on(GUIDE)]),
                    In(up(SELECT), vec![off(GUIDE)]),
                    In(touch(RS_TOUCH, false), vec![off(RS_TOUCH)]),
                ],
            ),
            (
                "the mask lifts a stick touch and holds the next one back",
                desktop(),
                vec![
                    In(touch(LS_TOUCH, true), vec![on(LS_TOUCH)]),
                    Set(masked()),
                    Release(vec![(LS_TOUCH, false)]),
                    In(touch(LS_TOUCH, false), vec![]),
                    In(touch(RS_TOUCH, true), vec![]),
                ],
            ),
            (
                "a Select released past the key tap taps Guide",
                deck(),
                vec![
                    In(down(SELECT), vec![]),
                    Wait(KEY_TAP, vec![]),
                    In(up(SELECT), vec![on(GUIDE)]),
                    Wait(TAP_PRESS, vec![off(GUIDE)]),
                ],
            ),
            (
                "an exit-chord partner makes the held-back Select real",
                deck(),
                vec![
                    In(down(SELECT), vec![]),
                    Wait(KEY_TAP * 2, vec![]),
                    In(down(START), vec![on(SELECT), on(START)]),
                    Wait(HOLD, vec![]),
                    In(up(SELECT), vec![off(SELECT)]),
                ],
            ),
            (
                "a press while Select is held back makes the Select real first",
                deck(),
                vec![
                    In(down(SELECT), vec![]),
                    In(down(Y), vec![on(SELECT), on(Y)]),
                    In(up(SELECT), vec![off(SELECT)]),
                ],
            ),
            (
                "the mask's flush lifts a shortcut's held Guide",
                deck(),
                vec![
                    In(down(SELECT), vec![]),
                    Wait(HOLD, vec![on(GUIDE)]),
                    Set(masked()),
                    Release(vec![(GUIDE, false)]),
                    In(up(SELECT), vec![off(GUIDE)]),
                ],
            ),
        ];
        for (name, bindings, steps) in rows {
            walk(name, bindings, steps);
        }
    }

    /// A Quick Access hold on a pad without the button holds Guide, then A, and lets go of
    /// both: A first, never before it went down.
    #[test]
    fn a_quick_access_hold_presses_its_chord_in_order() {
        let qam = Binding {
            trigger: Trigger::Pad {
                buttons: vec![START],
                hold: true,
            },
            action: shortcuts::Action::Slot(SlotId::Qam),
        };
        walk(
            "hold Start for Quick Access, released at once",
            vec![qam],
            vec![
                In(down(START), vec![]),
                Wait(HOLD, vec![on(GUIDE)]),
                In(up(START), vec![]),
                Wait(TAP_PRESS, vec![on(A), off(A), off(GUIDE)]),
            ],
        );
    }

    /// New bindings, or a slot closing, leave nothing down: the held Guide comes up, and the
    /// Select still held reaches the game as a press the new bindings never saw.
    #[test]
    fn a_rebind_lets_go_of_what_the_old_bindings_held() {
        let t = Instant::now();
        let mut pad = PadRoute::new(&deck(), wire::quick_access_presses(false));
        assert_eq!(route(down(SELECT), &host(), &mut pad, t), []);
        assert_eq!(pad.poll(&host(), t + HOLD), [on(GUIDE)]);
        assert_eq!(pad.rebind(&desktop(), &host(), t + HOLD), [off(GUIDE)]);
        assert_eq!(
            route(up(SELECT), &host(), &mut pad, t + HOLD),
            [off(SELECT)]
        );
        assert!(pad.release().is_empty());
    }

    /// The exit chord in every press order, at three paces, released either way round.
    /// Guide never reaches the host, Select at most as one plain hold, and End stream fires
    /// once. The worker polls every 10 ms.
    #[test]
    fn the_exit_chord_never_sends_guide() {
        fn orders(rest: &[u32]) -> Vec<Vec<u32>> {
            if rest.is_empty() {
                return vec![Vec::new()];
            }
            let mut out = Vec::new();
            for (i, &b) in rest.iter().enumerate() {
                let mut others = rest.to_vec();
                others.remove(i);
                for mut tail in orders(&others) {
                    tail.insert(0, b);
                    out.push(tail);
                }
            }
            out
        }
        let bindings = deck();
        let gates = host();
        let tick = Duration::from_millis(10);
        for gap in [0, 150, 600].map(Duration::from_millis) {
            for order in orders(&[SELECT, START, LB, RB]) {
                let mut reversed = order.clone();
                reversed.reverse();
                for lift in [order.clone(), reversed] {
                    let t0 = Instant::now();
                    let mut steps: Vec<(Instant, PadInput)> = Vec::new();
                    for (i, &b) in order.iter().enumerate() {
                        steps.push((t0 + gap * i as u32, down(b)));
                    }
                    let held = t0 + gap * 3 + Duration::from_millis(1600);
                    for (i, &b) in lift.iter().enumerate() {
                        steps.push((held + gap * i as u32, up(b)));
                    }
                    let mut pad = PadRoute::new(&bindings, wire::quick_access_presses(false));
                    let mut got = Vec::new();
                    let mut now = t0;
                    let end = held + gap * 3 + Duration::from_millis(200);
                    let mut next = steps.iter().peekable();
                    while now <= end {
                        while let Some(&&(at, input)) = next.peek() {
                            if at > now {
                                break;
                            }
                            next.next();
                            got.extend(route(input, &gates, &mut pad, now));
                        }
                        got.extend(pad.poll(&gates, now));
                        now += tick;
                    }
                    let at = format!("{order:?} lifted {lift:?}, {gap:?} apart: {got:?}");
                    let wired = |bit| {
                        got.iter()
                            .any(|a| matches!(a, Action::Wire { bit: b, .. } if *b == bit))
                    };
                    assert!(!wired(GUIDE), "Guide: {at}");
                    let select: Vec<_> = got
                        .iter()
                        .filter(|a| matches!(a, Action::Wire { bit, .. } if *bit == SELECT))
                        .collect();
                    let plain = [&on(SELECT), &off(SELECT)];
                    assert!(select.is_empty() || select == plain, "Select: {at}");
                    let fired: Vec<_> = got
                        .iter()
                        .filter(|a| matches!(a, Action::Fire(..)))
                        .collect();
                    assert_eq!(fired, [&fire(SlotId::EndStream)], "{at}");
                }
            }
        }
    }

    /// Every combination of the asks: the route, what menu navigation reads, and whether a
    /// forwarded pad's press reaches the host.
    #[test]
    fn the_asks_read_as_one_route() {
        use InputRoute::*;
        use MenuReads::*;
        // (session, menu_mode, masked, ring_nav)
        let rows = [
            ((false, false, false, false), Closed, Nothing),
            ((false, false, false, true), Menu, MenuPads),
            ((false, false, true, false), Closed, Nothing),
            // A launch hold before attach reads the menu pads, with or without menu mode.
            ((false, false, true, true), Menu, MenuPads),
            ((false, true, false, false), Menu, MenuPads),
            // The mask alone, with no session, moves nothing.
            ((false, true, true, false), MenuHeld, Nothing),
            ((false, true, false, true), Menu, MenuPads),
            ((false, true, true, true), Menu, MenuPads),
            ((true, false, false, false), Host, Nothing),
            ((true, true, false, false), Host, Nothing),
            ((true, false, true, false), Masked, Nothing),
            ((true, true, true, false), Masked, Nothing),
            ((true, false, true, true), Ring, Slots),
            ((true, true, true, true), Ring, Slots),
            ((true, false, false, true), HostAndRing, Slots),
            ((true, true, false, true), HostAndRing, Slots),
        ];
        for beside in BESIDE {
            for ((session, menu_mode, masked, ring_nav), want, reads) in rows {
                let (mut sides, this) = beside.sides();
                side_mut(&mut sides, this).expect("the side").gates = Gates {
                    menu_mode,
                    masked,
                    ring_nav,
                    ..host()
                };
                let gates = side(&sides, this).expect("the side").gates;
                let at = format!("{:?} ({beside:?})", (session, menu_mode, masked, ring_nav));
                assert_eq!(gates.input_route(session), want, "{at}");
                assert_eq!(want.menu_reads(), reads, "{at}");
                let opens = !session && (menu_mode || ring_nav);
                assert_eq!(want.opens_menu_pads(), opens, "{at}");
                if session {
                    let pad = &mut PadRoute::new(&desktop(), &[]);
                    let sent = route(down(A), &gates, pad, Instant::now()).contains(&on(A));
                    assert_eq!(sent, matches!(want, Host | HostAndRing), "{at}");
                }
                beside.check(&sides, &at);
            }
        }
    }

    /// A B held through a launch hold and across attach never fires Back, so it cannot
    /// reveal the stream; the next real press does. The new slots read B up until they report.
    #[test]
    fn a_button_held_across_attach_is_adopted() {
        use crate::menu_nav::{MenuEvent, MenuNav, MenuSample};
        let b = |down| MenuSample {
            buttons: [false, down, false, false, false, false, false, false],
            ..MenuSample::default()
        };
        // What `menu_poll` does with one merged sample.
        fn poll(
            nav: &mut MenuNav,
            settle: &mut MenuSettle,
            s: &MenuSample,
            now: Instant,
        ) -> Vec<MenuEvent> {
            if settle.adopting(now) {
                nav.reset();
            }
            let mut out = Vec::new();
            nav.poll(s, now, &mut out);
            out
        }
        let (mut nav, mut settle) = (MenuNav::new(), MenuSettle::default());
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        // The hold reads the menu pads: B pressed then is a Back, for the cancel.
        assert!(poll(&mut nav, &mut settle, &b(false), ms(0)).is_empty());
        assert_eq!(
            poll(&mut nav, &mut settle, &b(true), ms(10)),
            [MenuEvent::Back]
        );
        // Attach with B still down: the slots open, the first sample reads B up.
        settle.start(ms(20));
        for (at, down) in [(20, false), (30, true), (60, true), (90, true)] {
            let fired = poll(&mut nav, &mut settle, &b(down), ms(at));
            assert!(fired.is_empty(), "B fired at {at} ms");
        }
        assert!(poll(&mut nav, &mut settle, &b(false), ms(100)).is_empty());
        assert_eq!(
            poll(&mut nav, &mut settle, &b(true), ms(110)),
            [MenuEvent::Back]
        );
        // The forwarded slot under the hold's mask sends nothing; the hand-back adopts B.
        let gates = Gates {
            masked: true,
            ring_nav: true,
            ..host()
        };
        let mut pad = PadRoute::new(&desktop(), &[]);
        assert_eq!(route(down(B), &gates, &mut pad, ms(30)), []);
        assert!(pad.adopt(vec![B], false, true));
        assert_eq!(route(up(B), &host(), &mut pad, ms(120)), [off(B)]);
    }

    /// A raw Steam Controller runs the mask, system buttons and ring chord itself.
    #[test]
    fn a_raw_steam_controller_reads_the_same_asks() {
        let none = Sc2Gate::default();
        assert_eq!(host().sc2(), none);
        assert_eq!(
            masked().sc2(),
            Sc2Gate {
                masked: true,
                ..none
            }
        );
        assert_eq!(
            local().sc2(),
            Sc2Gate {
                system_local: true,
                ..none
            }
        );
        let ring = Gates {
            ring_chord: true,
            ..host()
        };
        assert_eq!(
            ring.sc2(),
            Sc2Gate {
                chords: true,
                ..none
            }
        );
        assert!(ring_on_select_a(&desktop()));
        assert!(!ring_on_select_a(&no_ring()));
    }
    fn a_down(down: bool) -> MenuSample {
        MenuSample {
            buttons: [down, false, false, false, false, false, false, false],
            ..MenuSample::default()
        }
    }

    /// One side named by the client, with `gates`.
    fn one_side(gates: Gates) -> Vec<Side> {
        vec![Side {
            id: SideId::FIRST,
            gates,
            prefs: Prefs::unlaunched(),
            menu: Steer::default(),
        }]
    }

    /// With one side, its console hears every pad as one merged sample, as [`steer`] makes it.
    /// An event names the pad whose press made it, and a reset or a settle adopts what is held.
    #[test]
    fn one_side_steers_as_one_console() {
        let first = SideId::FIRST;
        let mut sides = one_side(host());
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let on = Some(first);
        let pads = |one, two| [(4, on, a_down(one)), (9, on, a_down(two))];
        let poll = |sides: &mut [Side], pads: &[(u32, Option<SideId>, MenuSample)], at| {
            menu_events(sides, &mut Vec::new(), pads, &[first], at)
        };
        assert!(poll(&mut sides, &pads(false, false), ms(0)).is_empty());
        let confirm = |pad| PadMenuEvent {
            side: on,
            pad,
            event: MenuEvent::Confirm,
        };
        assert_eq!(poll(&mut sides, &pads(false, true), ms(10)), [confirm(9)]);
        assert_eq!(sides[0].menu.last, Some(9));
        assert!(poll(&mut sides, &pads(false, false), ms(20)).is_empty());
        assert_eq!(poll(&mut sides, &pads(true, false), ms(30)), [confirm(4)]);
        // A side that reads nothing hears nothing.
        let none = menu_events(&mut sides, &mut Vec::new(), &pads(false, true), &[], ms(40));
        assert!(none.is_empty());
        sides[0].menu.reset();
        assert!(poll(&mut sides, &pads(true, false), ms(50)).is_empty());
        assert!(poll(&mut sides, &pads(false, false), ms(60)).is_empty());
        sides[0].menu.settle.start(ms(70));
        assert!(poll(&mut sides, &pads(true, false), ms(80)).is_empty());
    }

    /// Two pads on one side: an event names the pad whose press made it, not the one holding
    /// another button. ☰ moves no detent: the pad that steered last keeps it.
    #[test]
    fn an_event_names_the_controller_whose_press_made_it() {
        let first = SideId::FIRST;
        let mut sides = one_side(host());
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let held = |a, b, menu| MenuSample {
            buttons: [a, b, false, false, false, false, menu, false],
            ..MenuSample::default()
        };
        let poll = |sides: &mut [Side], four, nine, at| {
            let pads = [(4, Some(first), four), (9, Some(first), nine)];
            let events = menu_events(sides, &mut Vec::new(), &pads, &[first], at);
            events.iter().map(|e| (e.pad, e.event)).collect::<Vec<_>>()
        };
        let idle = held(false, false, false);
        assert!(poll(&mut sides, idle, idle, ms(0)).is_empty());
        let nine_a = held(true, false, false);
        assert_eq!(
            poll(&mut sides, idle, nine_a, ms(10)),
            [(9, MenuEvent::Confirm)]
        );
        let four_b = held(false, true, false);
        assert_eq!(
            poll(&mut sides, four_b, nine_a, ms(20)),
            [(4, MenuEvent::Back)]
        );
        assert_eq!(sides[0].menu.last, Some(4));
        let nine_menu = held(true, false, true);
        assert_eq!(
            poll(&mut sides, four_b, nine_menu, ms(30)),
            [(9, MenuEvent::Menu)]
        );
        assert_eq!(sides[0].menu.last, Some(4), "☰ moves no detent");
        // A trigger that rests a little way down on one controller does not stop another's pull.
        let l2 = |travel| MenuSample {
            triggers: [travel, 0],
            ..idle
        };
        assert!(poll(&mut sides, l2(8_000), idle, ms(40)).is_empty());
        assert_eq!(
            poll(&mut sides, l2(8_000), l2(i16::MAX), ms(50)),
            [(9, MenuEvent::PageBack)]
        );
        assert_eq!(sides[0].menu.last, Some(9));
    }

    /// How a controller is open follows what its side shows: a slot where the side streams, a
    /// menu pad where its console or a ring before attach reads pads, else shut.
    #[test]
    fn a_controller_opens_as_its_side_asks() {
        use Open::{Menu, Shut, Slot};
        let first = SideId::FIRST;
        let console = Gates {
            menu_mode: true,
            ..host()
        };
        let hold = Gates {
            ring_nav: true,
            ..host()
        };
        // (gates, streaming, forwarded, menu) → how it is open.
        let rows = [
            ((host(), false, true, true), Shut),
            ((console, false, true, true), Menu(Some(first))),
            ((console, false, true, false), Shut),
            ((hold, false, true, true), Menu(Some(first))),
            ((host(), true, true, true), Slot(first)),
            ((console, true, true, true), Slot(first)),
            ((ring(), true, true, true), Slot(first)),
            ((host(), true, false, true), Shut),
        ];
        for ((gates, streaming, forwarded, menu), want) in rows {
            let sides = one_side(gates);
            let streams: &[SideId] = if streaming { &[first] } else { &[] };
            let got = open_as(Some(first), &sides, streams, forwarded, menu);
            assert_eq!(
                got, want,
                "{gates:?}, streaming {streaming}, forwarded {forwarded}"
            );
        }
    }

    /// The first side and a second one, as a window opens them.
    fn two_sides() -> (SideId, SideId) {
        let mut window = crate::sides::Sides::new(2);
        let right = window
            .open(crate::sides::Who::Keyboard)
            .expect("a second side");
        (SideId::FIRST, right)
    }

    fn named(id: SideId, gates: Gates) -> Side {
        Side {
            id,
            gates,
            prefs: Prefs::unlaunched(),
            menu: Steer::default(),
        }
    }

    fn console() -> Gates {
        Gates {
            menu_mode: true,
            ..host()
        }
    }

    /// A side no launch has set forwards every controller as its own kind, with rumble, no pad
    /// audio and no shortcut.
    #[test]
    fn a_side_no_launch_set_forwards_every_controller_as_itself() {
        let side = named(SideId::FIRST, host());
        let p = &side.prefs;
        assert!(p.forwarding && p.rumble);
        assert_eq!(
            (p.kind, p.pad_audio, p.speaker_volumes.len()),
            (GamepadPref::Auto, 0, 0)
        );
        assert!(p.bindings.is_empty());
    }

    /// Two consoles side by side: a press steers only the console of its controller's side, and
    /// each side keeps its own navigation. Beside a stream, a controller on the console side
    /// stays a menu pad.
    #[test]
    fn a_press_never_reaches_the_other_sides_console() {
        let (left, right) = two_sides();
        let mut sides = vec![named(left, console()), named(right, console())];
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let pads = |l, r| [(4, Some(left), a_down(l)), (9, Some(right), a_down(r))];
        let mut poll =
            |l, r, at| menu_events(&mut sides, &mut Vec::new(), &pads(l, r), &[left, right], at);
        let confirm = |side, pad| PadMenuEvent {
            side: Some(side),
            pad,
            event: MenuEvent::Confirm,
        };
        assert!(poll(false, false, ms(0)).is_empty());
        assert_eq!(poll(true, false, ms(10)), [confirm(left, 4)]);
        assert_eq!(poll(true, true, ms(20)), [confirm(right, 9)]);
        assert!(poll(true, true, ms(30)).is_empty(), "held, neither repeats");
        assert_eq!(poll(false, true, ms(40)), [], "a release on the left");
        assert_eq!(poll(true, true, ms(50)), [confirm(left, 4)]);

        let beside = [named(left, host()), named(right, console())];
        assert_eq!(
            open_as(Some(right), &beside, &[left], true, true),
            Open::Menu(Some(right))
        );
        assert_eq!(
            open_as(Some(left), &beside, &[left], true, true),
            Open::Slot(left)
        );
    }

    /// During a split a controller with no side opens only for the side picker, never as a slot.
    /// Its presses come out with no side, and no side hears them.
    #[test]
    fn a_controller_without_a_side_steers_nothing() {
        let (left, right) = two_sides();
        let sides = [named(left, console()), named(right, host())];
        assert_eq!(
            open_as(None, &sides, &[right], true, true),
            Open::Menu(None)
        );
        assert_eq!(
            open_as(None, &sides[1..], &[], true, true),
            Open::Shut,
            "nothing reads pads"
        );

        let mut sides = vec![named(left, console()), named(right, host())];
        let mut alone = Vec::new();
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let pads = |down| [(4, Some(left), a_down(false)), (7, None, a_down(down))];
        let mut poll = |down, at| menu_events(&mut sides, &mut alone, &pads(down), &[left], at);
        assert!(
            poll(true, ms(0)).is_empty(),
            "it just opened: what it holds is adopted"
        );
        assert!(poll(false, ms(60)).is_empty());
        let picked = PadMenuEvent {
            side: None,
            pad: 7,
            event: MenuEvent::Confirm,
        };
        assert_eq!(
            poll(true, ms(70)),
            [picked],
            "only the side picker hears it"
        );
        let left_only = [(4, Some(left), a_down(false))];
        assert!(menu_events(&mut sides, &mut alone, &left_only, &[left], ms(80)).is_empty());
        assert!(
            alone.is_empty(),
            "a controller that takes a side steers alone no more"
        );
    }

    /// A controller that changes sides lets go on the side it leaves before the new side hears
    /// it. Forwarded, the old slot releases what it held, and the new slot never sees that
    /// press. On a console, the new side adopts what is held.
    #[test]
    fn a_side_change_lets_go_first() {
        let t = Instant::now();
        let mut on_left = PadRoute::new(&desktop(), &[]);
        assert_eq!(route(down(A), &host(), &mut on_left, t), [on(A)]);
        assert_eq!(
            on_left.flush(&host(), t),
            [off(A)],
            "the left side's host lets go"
        );
        assert_eq!(on_left.release(), [], "nothing is left held there");
        let mut on_right = PadRoute::new(&desktop(), &[]);
        assert_eq!(route(up(A), &host(), &mut on_right, t), [off(A)]);
        assert_eq!(on_right.release(), [], "the right side's host never held A");

        let (left, right) = two_sides();
        let mut sides = vec![named(left, console()), named(right, console())];
        let ms = |n| t + Duration::from_millis(n);
        let mut poll = |side, down, at| {
            let pads = [(7, Some(side), a_down(down))];
            menu_events(&mut sides, &mut Vec::new(), &pads, &[left, right], at)
        };
        assert!(poll(left, false, ms(0)).is_empty());
        assert_eq!(poll(left, true, ms(10)).len(), 1, "a Confirm on the left");
        assert!(
            poll(right, true, ms(20)).is_empty(),
            "the right adopts the held A"
        );
        assert!(poll(right, false, ms(30)).is_empty());
        let fired = poll(right, true, ms(40));
        assert_eq!(
            fired.iter().map(|e| e.side).collect::<Vec<_>>(),
            [Some(right)]
        );
    }

    /// ☰ on a console side is [`MenuEvent::Menu`] from its controller. On a streaming side it
    /// stays the game's Start, forwarded both ways.
    #[test]
    fn the_menu_button_is_a_menu_event_on_the_console_and_the_games_in_a_stream() {
        let first = SideId::FIRST;
        let t = Instant::now();
        let mut sides = one_side(console());
        let menu = |held| MenuSample {
            buttons: [false, false, false, false, false, false, held, false],
            ..MenuSample::default()
        };
        let mut poll = |held, at| {
            let pads = [(3, Some(first), menu(held))];
            menu_events(&mut sides, &mut Vec::new(), &pads, &[first], at)
        };
        assert!(poll(false, t).is_empty());
        let fired = poll(true, t + Duration::from_millis(10));
        assert_eq!(
            fired
                .iter()
                .map(|e| (e.side, e.pad, e.event))
                .collect::<Vec<_>>(),
            [(Some(first), 3, MenuEvent::Menu)]
        );

        let mut pad = PadRoute::new(&desktop(), &[]);
        assert_eq!(route(down(START), &host(), &mut pad, t), [on(START)]);
        assert_eq!(route(up(START), &host(), &mut pad, t), [off(START)]);
    }
}
