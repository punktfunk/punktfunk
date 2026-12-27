//! The two VR controllers as one gamepad, for the flat game on the room screen. The pair is both
//! controllers of one session in that role ([`Pair`]).
//!
//! The controller route says who gets their buttons, SteamVR or the flat game. The game does while
//! the room screen shows and the driver says that SteamVR's dashboard is closed. In every other
//! case SteamVR does, and also while the driver says nothing of the dashboard. Both have them on the
//! room screen while a game that Steam started in VR has not drawn: it may run flat, or wait in
//! SteamVR for a button. Where the hands are and the PS button go to SteamVR always.
//!
//! [`Pair::take`] puts each of the client's VR states through the route. A press belongs to the
//! side that had the controllers when it began, so no button sticks on either ([`View`]). The
//! gamepad is wire pad [`PAD`] of the session: its events go into the session's input queue as the
//! client's own do, so it has a player number, a grant and a seat like any other. [`Pair`] reads no
//! clock and touches no device. What a game plays on the gamepad goes to both hands as VR output
//! ([`VrPadFeel`]).
//!
//! Design: `design/vr-sense-gamepad-design.md`.

use super::{output, VrHost};
use pf_vr::proto::msg::{device, Haptic};
use pf_vr::proto::pose::{self as plane, button, present, Controller, Edges, PoseSample};
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::gamepad as pad;
use punktfunk_core::input::{
    encode_gamepad_arrival, encode_gamepad_remove, GamepadSnapshot, InputEvent, InputKind, MAX_PADS,
};
use punktfunk_core::quic::v2::vr::Hand;
use punktfunk_core::quic::HidOutput;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};

/// The pair's wire pad: the last one, which a client uses only with 16 gamepads.
pub(super) const PAD: u8 = MAX_PADS as u8 - 1;
/// The source of the trigger effects a game sets on the pair's gamepad.
pub(super) const GAME: &str = "game";

/// A stick and a trigger below these count as let go.
const STICK_REST: f32 = 0.25;
const TRIGGER_REST: f32 = 0.1;
/// A direction of the D-pad is on from the first and off below the second, on each axis of the
/// stick: both axes of a full diagonal are at 0.7.
const DPAD_ON: f32 = 0.5;
const DPAD_OFF: f32 = 0.35;
/// How long a tap of Create shows: some games read a gamepad 30 times a second.
const TAP_NS: u64 = 50_000_000;
/// How long the gamepad stays with no room screen or no controller that reports. The room screen
/// can hide for some seconds, and a gamepad that leaves pauses many games.
const KEEP_NS: u64 = 15_000_000_000;
/// How often an unchanged state goes out again, as a client's does.
const REPEAT_NS: u64 = 100_000_000;

/// Each hand's buttons as a gamepad's. Create, the left hand's [`button::MENU`], is in
/// [`Pair::play`], and PS is SteamVR's.
const LEFT: [(usize, u32); 4] = [
    (button::STICK, pad::BTN_LS_CLICK),
    (button::GRIP, pad::BTN_LB),
    (button::LOWER, pad::BTN_X),
    (button::UPPER, pad::BTN_Y),
];
const RIGHT: [(usize, u32); 5] = [
    (button::STICK, pad::BTN_RS_CLICK),
    (button::GRIP, pad::BTN_RB),
    (button::LOWER, pad::BTN_A),
    (button::UPPER, pad::BTN_B),
    (button::MENU, pad::BTN_START),
];

/// What one side of the route, SteamVR or the game, sees of one controller. It gets a count of
/// edges of its own: only the presses that began while it had the controller, each with its
/// release.
#[derive(Default)]
struct View {
    /// This side has the controller.
    has: bool,
    edges: Edges,
    /// Bit n: button n was down when this side got the controller, and shows once it was let go.
    waits: u8,
    /// The same for the stick and the trigger, until each was near rest or the trigger clicked.
    stick_waits: bool,
    trigger_waits: bool,
    /// Bit n: button n is down. A press whose release came with it is down for this one state.
    down: u8,
}

impl View {
    /// The controller as this side sees it when the client says `c` and counted `before` in the
    /// state before.
    fn see(&mut self, has: bool, c: &Controller, before: Edges) -> Controller {
        if has && !self.has {
            let held = (0..8).filter(|b| before.held(*b));
            self.waits = held.fold(0u8, |bits, b| bits | (1 << b));
            (self.stick_waits, self.trigger_waits) = (true, true);
        }
        self.has = has;
        self.down = 0;
        for (b, mut new) in c.edges.since(&before).into_iter().enumerate() {
            if !has {
                new = self.edges.0[b] % 2;
            } else if self.waits & (1 << b) != 0 && new > 0 {
                self.waits &= !(1 << b);
                new -= 1;
            }
            self.edges.0[b] = self.edges.0[b].wrapping_add(new);
            let both = has && new > 0 && new % 2 == 0;
            self.down |= u8::from(self.edges.held(b) != both) << b;
        }
        let edges = self.edges;
        if !has {
            return Controller {
                edges,
                touched: 0,
                stick: [0.0; 2],
                trigger: 0.0,
                grip: 0.0,
                trigger_near: 0.0,
                grip_near: 0.0,
                ..*c
            };
        }
        self.stick_waits &= c.stick[0].hypot(c.stick[1]) >= STICK_REST;
        self.trigger_waits &= c.trigger >= TRIGGER_REST && !edges.held(button::TRIGGER);
        let grip_waits = self.waits & (1 << button::GRIP) != 0;
        Controller {
            edges,
            stick: if self.stick_waits { [0.0; 2] } else { c.stick },
            trigger: if self.trigger_waits { 0.0 } else { c.trigger },
            grip: if grip_waits { 0.0 } else { c.grip },
            ..*c
        }
    }

    fn down(&self, b: usize) -> bool {
        self.down & (1 << b) != 0
    }

    /// From the next state on the stick means something else to this side: it shows once it was
    /// near rest, and its press once it was let go.
    fn stick_turns(&mut self) {
        self.stick_waits = true;
        if self.edges.held(button::STICK) {
            self.edges.0[button::STICK] = self.edges.0[button::STICK].wrapping_add(1);
            self.waits |= 1 << button::STICK;
        }
    }
}

/// One hand's controller on the route: as the client counts its edges, and as each side sees it.
#[derive(Default)]
struct HandRoute {
    edges: Edges,
    /// It reported at the last state.
    reported: bool,
    steamvr: View,
    game: View,
}

impl HandRoute {
    /// Leaves in `c`, the client's controller, what SteamVR gets, and returns what the game gets.
    /// `None` is a controller that is off. One that is silent plays nothing in the game either.
    /// `both`: SteamVR has it beside the game.
    fn take(
        &mut self,
        c: Option<&mut Controller>,
        game: bool,
        both: bool,
        now_ns: u64,
    ) -> Controller {
        let raw = c.as_deref().copied().unwrap_or(Controller {
            edges: self.edges,
            ..Default::default()
        });
        let reports = !plane::stale(raw.reported_ns, now_ns);
        let game = game && reports;
        let before = std::mem::replace(&mut self.edges, raw.edges);
        let mut steamvr = self.steamvr.see(!game || both, &raw, before);
        steamvr.edges.0[button::SYSTEM] = raw.edges.0[button::SYSTEM];
        // The first counts after a silence are where the game's count starts, not edges to show.
        let reported = std::mem::replace(&mut self.reported, reports);
        let played = self
            .game
            .see(game, &raw, if reported { before } else { raw.edges });
        if let Some(c) = c {
            *c = steamvr;
        }
        played
    }
}

/// Both controllers of one session, the route and the gamepad they are.
pub(super) struct Pair {
    left: HandRoute,
    right: HandRoute,
    /// The device the gamepad is built as.
    kind: GamepadPref,
    /// The client has a gamepad of its own on [`PAD`]: the pair is none, and stays SteamVR's.
    taken: bool,
    /// The route: the flat game has the controllers.
    game: bool,
    /// SteamVR has them beside the flat game.
    both: bool,
    /// While Create is down: whether the right stick was used with it, which makes it no tap.
    create: Option<bool>,
    /// A tap of Create shows until then.
    tap_until_ns: u64,
    /// The D-pad's directions that are on.
    dpad: u32,
    /// The gamepad's newest state and when it went out; `None` with no gamepad asked for.
    sent: Option<(GamepadSnapshot, u64)>,
    seq: u8,
    /// When the room screen last showed while a controller reported.
    played_ns: u64,
}

impl Pair {
    pub(super) fn new() -> Pair {
        // SteamVR has both from the start: only what turns to a side waits.
        let steamvr = || HandRoute {
            steamvr: View {
                has: true,
                ..Default::default()
            },
            ..Default::default()
        };
        Pair {
            left: steamvr(),
            right: steamvr(),
            kind: GamepadPref::DualSense,
            taken: false,
            game: false,
            both: false,
            create: None,
            tap_until_ns: 0,
            dpad: 0,
            sent: None,
            seq: 0,
            played_ns: 0,
        }
    }

    /// The controller type the player chose. Without one the gamepad is a DualSense, whose symbols
    /// are those on the PS VR2 Sense.
    pub(super) fn choose(&mut self, kind: GamepadPref) {
        if kind != GamepadPref::Auto {
            self.kind = kind;
        }
    }

    /// The client sent `ev`, an event of its own gamepad.
    pub(super) fn heard(&mut self, ev: &InputEvent) {
        self.taken |= ev.flags as u8 == PAD;
    }

    /// Leaves in `sample`, the client's newest state at `now_ns`, what SteamVR gets, and returns
    /// what goes into the session's input queue. `room`: the room screen shows. `closed`: the
    /// driver says that the dashboard is closed. `both`: SteamVR keeps what the flat game gets.
    pub(super) fn take(
        &mut self,
        sample: &mut PoseSample,
        room: bool,
        closed: bool,
        both: bool,
        now_ns: u64,
    ) -> Vec<InputEvent> {
        self.both = both;
        let game = room && closed && !self.taken;
        if std::mem::replace(&mut self.game, game) != game {
            match game {
                true => tracing::info!("vr controllers for the flat game"),
                false => tracing::info!("vr controllers for steamvr"),
            }
        }
        let reports = |c: &Controller| !plane::stale(c.reported_ns, now_ns);
        if room && (reports(&sample.left) || reports(&sample.right)) {
            self.played_ns = now_ns;
        }
        let there = |bit: u32| sample.present & bit != 0;
        let (left, right) = (
            there(present::LEFT_CONTROLLER),
            there(present::RIGHT_CONTROLLER),
        );
        let left = left.then_some(&mut sample.left);
        let right = right.then_some(&mut sample.right);
        let state = self.play(left, right, now_ns);
        self.send(state, now_ns)
    }

    /// The gamepad's state. Create with the right stick is the D-pad, and with its press the
    /// touchpad's click: the pair has neither. Create alone shows once it was let go.
    fn play(
        &mut self,
        left: Option<&mut Controller>,
        right: Option<&mut Controller>,
        now_ns: u64,
    ) -> GamepadSnapshot {
        let left = self.left.take(left, self.game, self.both, now_ns);
        let create = self.left.game.down(button::MENU);
        if create != self.create.is_some() {
            self.right.game.stick_turns();
        }
        let right = self.right.take(right, self.game, self.both, now_ns);
        let on = |view: &View, map: &[(usize, u32)]| {
            let down = map.iter().filter(|(b, _)| view.down(*b));
            down.fold(0u32, |bits, (_, bit)| bits | bit)
        };
        let mut buttons = on(&self.left.game, &LEFT) | on(&self.right.game, &RIGHT);
        let mut look = right.stick;
        if create {
            self.dpad = dpad(self.dpad, std::mem::take(&mut look));
            if buttons & pad::BTN_RS_CLICK != 0 {
                buttons ^= pad::BTN_RS_CLICK | pad::BTN_TOUCHPAD;
            }
            buttons |= self.dpad;
            let used = self.dpad != 0 || buttons & pad::BTN_TOUCHPAD != 0;
            self.create = Some(used || self.create == Some(true));
        } else {
            self.dpad = 0;
            if self.create.take() == Some(false) && self.left.game.has {
                self.tap_until_ns = now_ns + TAP_NS;
            }
        }
        if self.left.game.has && now_ns < self.tap_until_ns {
            buttons |= pad::BTN_BACK;
        }
        let stick = |v: f32| (v.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        let pull = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        GamepadSnapshot {
            buttons,
            left_trigger: pull(left.trigger),
            right_trigger: pull(right.trigger),
            ls_x: stick(left.stick[0]),
            ls_y: stick(left.stick[1]),
            rs_x: stick(look[0]),
            rs_y: stick(look[1]),
            ..Default::default()
        }
    }

    /// The events that bring the gamepad to `state`. The pair asks for it with the first press or
    /// push of a controller, so it takes a player number no sooner than another gamepad would, and
    /// gives it up [`KEEP_NS`] after it last could play. The host may build another kind, or none.
    fn send(&mut self, state: GamepadSnapshot, now_ns: u64) -> Vec<InputEvent> {
        if self.taken {
            self.sent = None;
            return Vec::new();
        }
        let event = |kind, code, flags| InputEvent {
            kind,
            _pad: [0; 3],
            code,
            x: 0,
            y: 0,
            flags,
        };
        let mut events = Vec::new();
        match self.sent {
            None if !in_use(&state) => return events,
            None => {
                tracing::info!(
                    kind = self.kind.as_str(),
                    "gamepad asked for by the vr controllers"
                );
                let (kind, pad) = (self.kind.to_u8().into(), encode_gamepad_arrival(PAD, 0));
                events.push(event(InputKind::GamepadArrival, kind, pad));
            }
            Some(_) if now_ns.saturating_sub(self.played_ns) > KEEP_NS => {
                tracing::info!("gamepad given up by the vr controllers");
                self.sent = None;
                self.seq = self.seq.wrapping_add(1);
                let pad = encode_gamepad_remove(PAD, self.seq);
                events.push(event(InputKind::GamepadRemove, 0, pad));
                return events;
            }
            Some((last, at)) if last == state && now_ns.saturating_sub(at) < REPEAT_NS => {
                return events;
            }
            Some(_) => {}
        }
        self.sent = Some((state, now_ns));
        self.seq = self.seq.wrapping_add(1);
        let numbered = GamepadSnapshot {
            pad: PAD,
            seq: self.seq,
            ..state
        };
        events.push(numbered.to_event());
        events
    }
}

/// The D-pad's directions for a stick at `x` and `y`, when `last` were on.
fn dpad(last: u32, [x, y]: [f32; 2]) -> u32 {
    let on = |v: f32, bit: u32| {
        let from = if last & bit != 0 { DPAD_OFF } else { DPAD_ON };
        if v >= from {
            bit
        } else {
            0
        }
    };
    on(y, pad::BTN_DPAD_UP)
        | on(-y, pad::BTN_DPAD_DOWN)
        | on(-x, pad::BTN_DPAD_LEFT)
        | on(x, pad::BTN_DPAD_RIGHT)
}

/// Whether the player does something: a button, or a stick or a trigger past a quarter, as
/// [`InputEvent::is_activity`] has it.
fn in_use(s: &GamepadSnapshot) -> bool {
    let sticks = [s.ls_x, s.ls_y, s.rs_x, s.rs_y];
    s.buttons != 0
        || s.left_trigger.max(s.right_trigger) > 63
        || sticks.iter().any(|v| v.unsigned_abs() > 8192)
}

/// The pitch of a gamepad's heavy motor, in the left hand, and of its light one, in the right: the
/// PS VR2 Sense's 60 Hz vibration and its classic rumble.
const PITCH_HZ: [f32; 2] = [60.0, 90.0];
/// A level holds until the next one and a pulse ends by itself, so a level is a pulse this long
/// that is played again after [`AGAIN_NS`].
const PULSE_S: f32 = 10.0;
const AGAIN_NS: u64 = 5_000_000_000;

/// What the flat game last wrote to the gamepad, for both hands.
#[derive(Default)]
struct Felt {
    /// As [`Pair::taken`].
    taken: bool,
    /// The pair has its gamepad and the flat game has the pair: the hands feel it only then.
    game: bool,
    /// The heavy motor's level and the light one's.
    levels: [u16; 2],
    /// The level each hand plays, and since when.
    played: [(u16, u64); 2],
    effects: [output::Effect; 2],
}

impl Felt {
    /// The pulses that bring both hands to their levels at `now_ns`.
    fn pulses(&mut self, now_ns: u64) -> Vec<Haptic> {
        let mut due = Vec::new();
        for (i, device) in [device::LEFT, device::RIGHT].into_iter().enumerate() {
            let level = if self.game { self.levels[i] } else { 0 };
            let (played, at) = self.played[i];
            let again = level != 0 && now_ns.saturating_sub(at) >= AGAIN_NS;
            if level != played || again {
                self.played[i] = (level, now_ns);
                due.push(Haptic {
                    device,
                    frequency_hz: PITCH_HZ[i],
                    amplitude: f32::from(level) / f32::from(u16::MAX),
                    duration_s: if level == 0 { 0.0 } else { PULSE_S },
                });
            }
        }
        due
    }
}

/// The way back from the pair's gamepad to both hands, shared by the thread that takes the VR
/// states and the one that hears the gamepad's device.
#[derive(Clone)]
pub(in crate::native) struct VrPadFeel {
    host: Arc<VrHost>,
    /// The stop flag of the session the pair belongs to.
    stop: Arc<AtomicBool>,
    felt: Arc<Mutex<Felt>>,
}

impl VrPadFeel {
    pub(super) fn new(host: Arc<VrHost>, stop: Arc<AtomicBool>) -> VrPadFeel {
        VrPadFeel {
            host,
            stop,
            felt: Arc::default(),
        }
    }

    /// Taken before the slot's lock, never under it. The holder can wait for that one, so a call
    /// for another gamepad must not take this.
    fn felt(&self) -> MutexGuard<'_, Felt> {
        self.felt.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// [`Self::felt`] when wire pad `pad` is the pair's gamepad.
    fn felt_on(&self, pad: u16) -> Option<MutexGuard<'_, Felt>> {
        let felt = (pad == u16::from(PAD)).then(|| self.felt());
        felt.filter(|felt| !felt.taken)
    }

    fn play(&self, felt: &mut Felt, now_ns: u64) {
        let due = felt.pulses(now_ns);
        if !due.is_empty() {
            self.host.play(&self.stop, due);
        }
    }

    /// `pair` took a state at `now_ns`. The hands feel what the game last wrote while it has the
    /// controllers, and nothing of a gamepad that is gone.
    pub(super) fn follow(&self, pair: &Pair, now_ns: u64) {
        let mut felt = self.felt();
        felt.taken = pair.taken;
        if pair.sent.is_none() {
            (felt.levels, felt.effects) = Default::default();
        }
        let game = pair.game && pair.sent.is_some();
        if std::mem::replace(&mut felt.game, game) != game {
            let effects = self.host.effects();
            let set = [Hand::Left, Hand::Right].into_iter().zip(felt.effects);
            let set = set.filter(|(_, effect)| *effect != output::Effect::default());
            self.host.while_held(&self.stop, || match game {
                true => set.for_each(|(hand, effect)| effects.set(GAME, hand, effect)),
                false => effects.end(GAME),
            });
        }
        self.play(&mut felt, now_ns);
    }

    /// The motors of wire pad `pad` are at `low` and `high`. `false` when that is not the pair's
    /// gamepad.
    pub(in crate::native) fn rumble(&self, pad: u16, low: u16, high: u16) -> bool {
        let Some(mut felt) = self.felt_on(pad) else {
            return false;
        };
        felt.levels = [low, high];
        self.play(&mut felt, pf_vr::proto::monotonic_ns());
        true
    }

    /// A game wrote `h`. `false` when that is not for the pair's gamepad. Of all it can say, the
    /// hands play the trigger effects alone.
    pub(in crate::native) fn output(&self, h: &HidOutput) -> bool {
        let Some(mut felt) = self.felt_on(h.pad()) else {
            return false;
        };
        let HidOutput::Trigger { which, effect, .. } = h else {
            return true;
        };
        let hand = match which {
            0 => Hand::Left,
            _ => Hand::Right,
        };
        let mut block = output::Effect::default();
        for (to, from) in block.iter_mut().zip(effect) {
            *to = *from;
        }
        felt.effects[hand as usize] = block;
        if felt.game {
            let set = || self.host.effects().set(GAME, hand, block);
            self.host.while_held(&self.stop, set);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;
    const L: usize = 0;
    const R: usize = 1;

    /// A client's two controllers, SteamVR's view of them and a game's view of the gamepad.
    struct Rig {
        pair: Pair,
        now: u64,
        room: bool,
        closed: bool,
        both: bool,
        /// What the client says of each controller, and which of them are on and report.
        hands: [Controller; 2],
        on: [bool; 2],
        reports: [bool; 2],
        steamvr: [Controller; 2],
        pad: GamepadSnapshot,
        events: Vec<InputKind>,
    }

    impl Rig {
        /// Both controllers have reported to SteamVR, and the flat game has them if `game`.
        fn new(game: bool) -> Rig {
            let mut rig = Rig {
                pair: Pair::new(),
                now: 1_000 * MS,
                room: true,
                closed: false,
                both: false,
                hands: Default::default(),
                on: [true; 2],
                reports: [true; 2],
                steamvr: Default::default(),
                pad: Default::default(),
                events: Vec::new(),
            };
            rig.after(10);
            rig.closed = game;
            rig.after(10);
            rig
        }

        /// The next edge of the button, a press or its release, and a state with it: the buttons
        /// the game then sees.
        fn edge(&mut self, hand: usize, b: usize) -> u32 {
            self.count(hand, b);
            self.after(10)
        }

        fn count(&mut self, hand: usize, b: usize) {
            let count = &mut self.hands[hand].edges.0[b];
            *count = count.wrapping_add(1);
        }

        /// The client's state `ms` after the last one, and the buttons the game sees.
        fn after(&mut self, ms: u64) -> u32 {
            self.now += ms * MS;
            for (hand, reports) in self.hands.iter_mut().zip(self.reports) {
                if reports {
                    hand.reported_ns = self.now;
                }
            }
            let mut sample = PoseSample::default();
            if self.on[L] {
                (sample.left, sample.present) = (self.hands[L], present::LEFT_CONTROLLER);
            }
            if self.on[R] {
                sample.right = self.hands[R];
                sample.present |= present::RIGHT_CONTROLLER;
            }
            let (room, closed, both) = (self.room, self.closed, self.both);
            let events = (self.pair).take(&mut sample, room, closed, both, self.now);
            for ev in events {
                self.events.push(ev.kind);
                assert_eq!(ev.flags as u8, PAD);
                self.pad = GamepadSnapshot::from_event(&ev).unwrap_or(self.pad);
            }
            self.steamvr = [sample.left, sample.right];
            self.pad.buttons
        }

        /// Both sticks and both triggers of the gamepad.
        fn axes(&self) -> ([i16; 4], [u8; 2]) {
            let p = &self.pad;
            let sticks = [p.ls_x, p.ls_y, p.rs_x, p.rs_y];
            (sticks, [p.left_trigger, p.right_trigger])
        }

        fn steamvr_holds(&self, hand: usize, b: usize) -> bool {
            self.steamvr[hand].edges.held(b)
        }
    }

    /// While a game that Steam started in VR has not drawn, a press is the flat game's and SteamVR's,
    /// and SteamVR's stays whole when the room screen goes in the middle of it.
    #[test]
    fn both_get_the_buttons_while_a_vr_game_is_awaited() {
        let mut rig = Rig::new(false);
        (rig.closed, rig.both) = (true, true);
        rig.after(10);
        rig.hands[R].trigger = 1.0;
        assert_eq!(rig.edge(R, button::LOWER), pad::BTN_A);
        assert!(rig.steamvr_holds(R, button::LOWER));
        assert_eq!((rig.axes().1[R], rig.steamvr[R].trigger), (255, 1.0));
        (rig.room, rig.both) = (false, false);
        assert_eq!(rig.after(10), 0, "the game draws");
        assert!(rig.steamvr_holds(R, button::LOWER));
        assert_eq!(rig.edge(R, button::LOWER), 0);
        assert!(!rig.steamvr_holds(R, button::LOWER));
    }

    /// Every button and axis lands in its place on the gamepad, and SteamVR sees none but PS,
    /// which it sees on either route.
    #[test]
    fn each_input_has_its_place() {
        for (hand, b, want) in [
            (L, button::STICK, pad::BTN_LS_CLICK),
            (L, button::GRIP, pad::BTN_LB),
            (L, button::LOWER, pad::BTN_X),
            (L, button::UPPER, pad::BTN_Y),
            (L, button::SYSTEM, 0),
            (R, button::STICK, pad::BTN_RS_CLICK),
            (R, button::GRIP, pad::BTN_RB),
            (R, button::LOWER, pad::BTN_A),
            (R, button::UPPER, pad::BTN_B),
            (R, button::MENU, pad::BTN_START),
            (R, button::SYSTEM, 0),
        ] {
            let mut rig = Rig::new(true);
            assert_eq!(rig.edge(hand, b), want, "{hand} {b}");
            assert_eq!(rig.steamvr_holds(hand, b), b == button::SYSTEM);
            rig.closed = false;
            assert_eq!(rig.after(10), 0, "{hand} {b}: the dashboard opens");
            assert_eq!(rig.steamvr_holds(hand, b), b == button::SYSTEM);
            assert_eq!(rig.edge(hand, b), 0, "{hand} {b} let go");
            assert!(!rig.steamvr_holds(hand, b));
        }
        let mut rig = Rig::new(true);
        let [l, r] = &mut rig.hands;
        (l.stick, l.trigger, l.grip) = ([-1.0, 0.5], 0.5, 1.0);
        (l.trigger_near, l.charge, l.touched) = (1.0, 77, 0xFF);
        (r.stick, r.trigger) = ([2.0, -1.0], 1.0);
        rig.after(10);
        assert_eq!(rig.axes(), ([-32_767, 16_384, 32_767, -32_767], [128, 255]));
        let want = Controller {
            charge: 77,
            reported_ns: rig.now,
            ..Default::default()
        };
        assert_eq!(rig.steamvr[L], want, "its charge and its report pass");
    }

    /// Buttons, a trigger, a grip and a stick held while the route turns, either way, end where
    /// they began, and count on the other side only once they were let go.
    #[test]
    fn what_is_held_through_a_turn_stays_with_its_side() {
        const REST: ([i16; 4], [u8; 2]) = ([0; 4], [0; 2]);
        let hold = |rig: &mut Rig, pull: f32| {
            (rig.hands[R].trigger, rig.hands[R].stick) = (pull, [0.0, pull]);
            rig.hands[R].grip = pull;
            rig.count(R, button::TRIGGER);
            rig.count(R, button::GRIP);
            rig.edge(R, button::LOWER)
        };
        let steamvr = |rig: &Rig| {
            let c = &rig.steamvr[R];
            let buttons = [button::LOWER, button::TRIGGER, button::GRIP];
            let held = buttons.map(|b| c.edges.held(b));
            (held, [c.trigger, c.grip, c.stick[1]])
        };
        let (down, up) = (([true; 3], [1.0; 3]), ([false; 3], [0.0; 3]));
        let mut rig = Rig::new(false);
        hold(&mut rig, 1.0);
        assert_eq!(steamvr(&rig), down);
        rig.closed = true;
        for _ in 0..3 {
            assert_eq!(rig.after(10), 0);
            assert_eq!((steamvr(&rig), rig.axes()), (up, REST));
        }
        hold(&mut rig, 0.0);
        assert_eq!(hold(&mut rig, 1.0), pad::BTN_A | pad::BTN_RB);
        let played = ([0, 0, 0, 32_767], [0, 255]);
        assert_eq!((steamvr(&rig), rig.axes()), (up, played));
        // A VR game draws: the room screen is gone while the player still holds all of it.
        rig.room = false;
        for _ in 0..3 {
            assert_eq!(rig.after(10), 0);
            assert_eq!((steamvr(&rig), rig.axes()), (up, REST));
        }
        hold(&mut rig, 0.0);
        assert_eq!(hold(&mut rig, 1.0), 0);
        assert_eq!((steamvr(&rig), rig.axes()), (down, REST));
    }

    /// A trigger pulled halfway while the route turns counts from its next click on, though the
    /// player never let it go.
    #[test]
    fn a_half_pulled_trigger_counts_from_its_click() {
        let mut rig = Rig::new(false);
        rig.hands[R].trigger = 0.5;
        rig.after(10);
        rig.closed = true;
        rig.after(10);
        assert_eq!(rig.axes().1, [0, 0]);
        rig.hands[R].trigger = 1.0;
        rig.edge(R, button::TRIGGER);
        assert_eq!(rig.axes().1, [0, 255]);
    }

    /// Both sides' counts wrap at 256 and keep telling a press from a release, though they differ
    /// from the client's by what the other side had.
    #[test]
    fn the_counts_wrap() {
        let mut rig = Rig::new(true);
        for closed in [true, false, true, false] {
            rig.closed = closed;
            rig.after(10);
            for n in 0..602 {
                let played = rig.edge(R, button::LOWER) == pad::BTN_A;
                let sides = (played, rig.steamvr_holds(R, button::LOWER));
                let held = n % 2 == 0;
                assert_eq!(sides, (held && closed, held && !closed), "edge {n}");
            }
        }
    }

    /// A press and its release that came in one state show for that state, and a release and the
    /// next press the other way round. SteamVR's driver gets both edges.
    #[test]
    fn a_pair_of_edges_in_one_state_shows() {
        let mut rig = Rig::new(true);
        let shows = [2, 0, 0, 1, 2, 0].map(|edges| {
            (0..edges).for_each(|_| rig.count(R, button::LOWER));
            rig.after(10) == pad::BTN_A
        });
        assert_eq!(shows, [true, false, false, true, false, true]);
        let mut rig = Rig::new(false);
        rig.count(R, button::LOWER);
        rig.edge(R, button::LOWER);
        assert_eq!(rig.steamvr[R].edges.0[button::LOWER], 2);
    }

    /// A controller that is off, or silent for half a second, is at rest in the game while the
    /// other one plays on. What it held when it returns waits until it was let go.
    #[test]
    fn a_missing_hand_rests_and_the_other_plays() {
        for off in [true, false] {
            let mut rig = Rig::new(true);
            rig.hands[L].stick = [0.0, 1.0];
            rig.edge(L, button::LOWER);
            let both = pad::BTN_X | pad::BTN_A;
            assert_eq!(rig.edge(R, button::LOWER), both);
            (rig.on[L], rig.reports[L]) = (!off, false);
            if !off {
                assert_eq!(rig.after(490), both, "a short silence");
            }
            assert_eq!(rig.after(20), pad::BTN_A);
            assert_eq!(rig.axes().0, [0; 4]);
            (rig.on[L], rig.reports[L]) = (true, true);
            assert_eq!(rig.after(10), pad::BTN_A, "still held");
            rig.edge(L, button::LOWER);
            assert_eq!(rig.edge(L, button::LOWER), both);
        }
    }

    /// Create alone shows for 50 ms once it was let go. With the right stick it is the D-pad in
    /// eight directions, with its press the touchpad, and then it is no tap. Nor is it one when
    /// the dashboard opens meanwhile.
    #[test]
    fn create_is_a_tap_a_dpad_and_a_touchpad() {
        let mut rig = Rig::new(true);
        assert_eq!(rig.edge(L, button::MENU), 0, "held");
        assert_eq!(rig.edge(L, button::MENU), pad::BTN_BACK);
        assert_eq!(rig.after(40), pad::BTN_BACK);
        assert_eq!(rig.after(10), 0);

        rig.edge(L, button::MENU);
        for (stick, want) in [
            ([0.0, 0.45], 0),
            ([0.0, 0.55], pad::BTN_DPAD_UP),
            ([0.0, 0.45], pad::BTN_DPAD_UP),
            ([0.7, 0.7], pad::BTN_DPAD_UP | pad::BTN_DPAD_RIGHT),
            ([0.7, 0.3], pad::BTN_DPAD_RIGHT),
            ([-0.7, -0.7], pad::BTN_DPAD_LEFT | pad::BTN_DPAD_DOWN),
        ] {
            rig.hands[R].stick = stick;
            assert_eq!(rig.after(10), want, "{stick:?}");
            assert_eq!(rig.axes().0, [0; 4], "the game's right stick rests");
        }
        // Released with the stick still pushed: no tap, and the stick waits for its rest.
        for (x, want) in [(0.7, 0), (0.3, 0), (0.2, 6_553), (0.7, 22_937)] {
            rig.hands[R].stick = [x, 0.0];
            if x == 0.7 && want == 0 {
                rig.count(L, button::MENU);
            }
            assert_eq!((rig.after(10), rig.axes().0[2]), (0, want));
        }
        rig.hands[R].stick = [0.0; 2];
        rig.edge(L, button::MENU);
        assert_eq!(rig.edge(R, button::STICK), pad::BTN_TOUCHPAD);
        assert_eq!(rig.edge(L, button::MENU), 0, "neither a tap nor R3");
        rig.edge(R, button::STICK);
        assert_eq!(rig.edge(R, button::STICK), pad::BTN_RS_CLICK);
        rig.edge(R, button::STICK);

        rig.edge(L, button::MENU);
        for closed in [false, true] {
            rig.closed = closed;
            assert_eq!(rig.after(10), 0);
        }
        assert_eq!(rig.edge(L, button::MENU), 0);
    }

    /// The gamepad is built with the first press, repeats an unchanged state each 100 ms, and goes
    /// 15 s after the room screen or the last controller did. The next press builds it anew.
    #[test]
    fn the_gamepad_comes_with_a_press_and_stays_a_while() {
        use InputKind::{GamepadArrival, GamepadRemove, GamepadState};
        let mut rig = Rig::new(true);
        rig.hands[L].stick = [0.2, 0.0];
        rig.after(5_000);
        assert!(rig.events.is_empty(), "nobody uses it");
        for silent in [false, true] {
            assert_eq!(rig.edge(R, button::LOWER), pad::BTN_A);
            assert_eq!(rig.events, [GamepadArrival, GamepadState]);
            (0..10).for_each(|_| assert_eq!(rig.after(10), pad::BTN_A));
            assert_eq!(rig.events.len(), 3, "one repeat in 100 ms");
            rig.edge(R, button::LOWER);
            // The silence of a controller begins half a second after its last report.
            (rig.room, rig.reports) = (silent, [!silent; 2]);
            rig.after(if silent { 500 } else { 0 });
            rig.after(15_000);
            assert_eq!(rig.events.last(), Some(&GamepadState), "it stays");
            rig.after(10);
            assert_eq!(rig.events.last(), Some(&GamepadRemove));
            rig.events.clear();
            rig.after(1_000);
            assert!(rig.events.is_empty(), "once");
            (rig.room, rig.reports) = (true, [true; 2]);
            rig.after(10);
        }
    }

    /// The gamepad is the controller type the player chose, if any. A client with 16 gamepads of
    /// its own has the pair's place: the pair is none, and SteamVR keeps the controllers.
    #[test]
    fn the_client_says_what_the_gamepad_is() {
        let mut rig = Rig::new(true);
        for (chosen, want) in [
            (GamepadPref::Auto, GamepadPref::DualSense),
            (GamepadPref::XboxOne, GamepadPref::XboxOne),
        ] {
            rig.pair.choose(chosen);
            assert_eq!(rig.pair.kind, want);
        }
        for (theirs, played) in [(PAD - 1, pad::BTN_A), (PAD, 0)] {
            let own = GamepadSnapshot {
                pad: theirs,
                ..Default::default()
            };
            rig.pair.heard(&own.to_event());
            rig.events.clear();
            assert_eq!(rig.edge(R, button::LOWER), played, "beside pad {theirs}");
            assert_eq!(rig.events.is_empty(), played == 0);
            assert_eq!(rig.steamvr_holds(R, button::LOWER), played == 0);
            rig.edge(R, button::LOWER);
        }
    }

    /// The heavy motor is the left hand's and the light one the right hand's. A level that holds
    /// is played again after 5 s, and it stops with the level or with the route.
    #[test]
    fn a_level_is_a_pulse_played_again() {
        const FULL: u16 = u16::MAX;
        let (heavy, light) = ((device::LEFT, 60.0), (device::RIGHT, 90.0));
        let plays = |(device, hz): (u32, f32)| (device, hz, 1.0f32, 10.0f32);
        let quiet = |(device, hz): (u32, f32)| (device, hz, 0.0f32, 0.0f32);
        let mut felt = Felt::default();
        for (s, game, levels, want) in [
            (1, false, [FULL, 0], vec![]),
            (2, true, [FULL, 0], vec![plays(heavy)]),
            (3, true, [FULL, FULL], vec![plays(light)]),
            (6, true, [FULL, FULL], vec![]),
            (7, true, [FULL, FULL], vec![plays(heavy)]),
            (8, true, [0, FULL], vec![quiet(heavy), plays(light)]),
            (9, false, [0, FULL], vec![quiet(light)]),
            (10, true, [0, FULL], vec![plays(light)]),
        ] {
            (felt.game, felt.levels) = (game, levels);
            let due = felt.pulses(s * 1_000 * MS).into_iter();
            let due = due.map(|h| (h.device, h.frequency_hz, h.amplitude, h.duration_s));
            assert_eq!(due.collect::<Vec<_>>(), want, "at {s} s");
        }
    }
}
