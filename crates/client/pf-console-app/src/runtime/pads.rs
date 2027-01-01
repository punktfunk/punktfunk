//! Pad samples into what the loops act on: wire input for the host, menu events or input test
//! readings for the console, the dial's own presses, and the shortcuts. Pure: samples in, events
//! out.
//!
//! Each pad runs a shortcut [`Engine`] first; only what it forwards reaches the host or the open
//! dial. A pad whose console keeps Create and PS has a touchpad click to stand in: Touchpad + L3
//! and R3 are Select and Guide ([`CHORDS`]).

use std::time::Instant;

use pf_client_core::console::PointerInput;
use pf_client_core::menu_nav::{ring_sector, MenuEvent, MenuNav, MenuSample};
use pf_client_core::overlay_actions::{OverlayConfig, Shortcut, SlotId};
use pf_client_core::ring::RingCommand;
use pf_client_core::shortcuts::{
    key_events, Action, Binding, Device, Engine, Event, Out, OwedEdges, Phase, Shortcuts,
};
use pf_console_ui::PadTestState;
use punktfunk_core::input::{gamepad, InputEvent, InputKind};

use crate::core::dial::{PadDial, PadRoute};
use crate::core::input::event;
use crate::core::model::GamepadType;
use crate::platform::{PadKind, PadSample};

/// Slots the console reports: one per player.
pub const SLOTS: usize = crate::platform::PAD_SLOTS;

/// Every button bit a console's pad reports, for releases. SL and SR ride the paddles.
const BUTTONS: [u32; 21] = [
    gamepad::BTN_A,
    gamepad::BTN_B,
    gamepad::BTN_X,
    gamepad::BTN_Y,
    gamepad::BTN_BACK,
    gamepad::BTN_GUIDE,
    gamepad::BTN_START,
    gamepad::BTN_LS_CLICK,
    gamepad::BTN_RS_CLICK,
    gamepad::BTN_LB,
    gamepad::BTN_RB,
    gamepad::BTN_DPAD_UP,
    gamepad::BTN_DPAD_DOWN,
    gamepad::BTN_DPAD_LEFT,
    gamepad::BTN_DPAD_RIGHT,
    gamepad::BTN_TOUCHPAD,
    gamepad::BTN_MISC1,
    gamepad::BTN_PADDLE1,
    gamepad::BTN_PADDLE2,
    gamepad::BTN_PADDLE3,
    gamepad::BTN_PADDLE4,
];

/// The touchpad click held with one more button: that button's stand-in for a console-owned one.
/// Touchpad + L3 is Select, Touchpad + R3 is Guide.
const CHORDS: [(u32, u32); 2] = [
    (gamepad::BTN_LS_CLICK, gamepad::BTN_BACK),
    (gamepad::BTN_RS_CLICK, gamepad::BTN_GUIDE),
];

/// What one step produced besides wire input.
#[derive(Clone, Debug, PartialEq)]
pub enum Routed {
    /// A shortcut opened or closed the dial, or the dial's Back closed it: on this pad, or on a
    /// keyboard or a remote.
    ToggleDial(Option<u8>),
    /// A press the open dial takes. It is over at once.
    Dial(MenuEvent),
    /// The same of a button that says when it comes up, and that it did.
    Press(MenuEvent),
    Release(MenuEvent),
    /// The finger on the console's screen while the dial is open, in the pixels of its canvas.
    Finger(PointerInput),
    /// A shortcut fired this quick action.
    Command(RingCommand),
}

struct Slot {
    last: PadSample,
    /// Chord buttons that stay off the pad until they lift: letting go of L3 first must not
    /// turn the held touchpad into a click.
    swallowed: u32,
    dial: PadDial,
    engine: Engine,
}

/// The bindings the stream can act on, and the key combinations whose every key this build
/// knows.
pub(super) fn bindings_here(
    shortcuts: &Shortcuts,
    ring: &OverlayConfig,
) -> (Vec<Binding>, Vec<Shortcut>) {
    let keys: Vec<Shortcut> = (ring.shortcuts.iter())
        .filter(|s| !key_events(&s.keys, Phase::Tap).is_empty())
        .cloned()
        .collect();
    let bindings = (shortcuts.bindings.iter())
        .filter(|b| match &b.action {
            Action::Ring => true,
            Action::Slot(SlotId::Shortcut(id)) => keys.iter().any(|s| s.id == *id),
            Action::Slot(slot) => matches!(
                slot,
                SlotId::EndStream | SlotId::DisconnectLinger | SlotId::Stats | SlotId::PadMouse
            ),
            Action::Unknown(_) => false,
        })
        .cloned()
        .collect();
    (bindings, keys)
}

/// Per-slot state across samples, the shortcuts every slot's engine runs, and the edges of the
/// dial's button taps still to go out.
pub struct PadRouter {
    slots: [Option<Slot>; SLOTS],
    bindings: Vec<Binding>,
    /// The key combinations whose every key this build knows.
    keys: Vec<Shortcut>,
    taps: OwedEdges,
    /// The wire bits under the A, B, X and Y labels.
    face: [u32; 4],
}

impl PadRouter {
    /// Runs the bindings this console acts on: the dial, the quick actions the stream runs
    /// without it, and the key combinations `ring` names. The rest stay game input. `face` is
    /// the wire bits under the labels A, B, X and Y.
    pub fn new(shortcuts: &Shortcuts, ring: &OverlayConfig, face: [u32; 4]) -> Self {
        let (bindings, keys) = bindings_here(shortcuts, ring);
        Self {
            slots: Default::default(),
            bindings,
            keys,
            taps: OwedEdges::default(),
            face,
        }
    }

    /// The dial's Guide or Quick Access: a tap of `bit` on `pad`, else on the first pad the host
    /// has, as the desktop client taps it. Quick Access is `MISC1` where the host's pad has that
    /// button and Steam's Guide + A chord elsewhere; `quick_access` answers for the pad's kind.
    /// Nothing goes out with no pad plugged in.
    pub fn tap(
        &mut self,
        bit: u32,
        pad: Option<u8>,
        now: Instant,
        quick_access: impl FnOnce(PadKind) -> bool,
    ) -> Option<u8> {
        let wanted =
            pad.and_then(|p| Some((usize::from(p), self.slots.get(usize::from(p))?.as_ref()?)));
        let (index, slot) = wanted.or_else(|| {
            (self.slots.iter().enumerate()).find_map(|(i, s)| Some((i, s.as_ref()?)))
        })?;
        let pad = index as u8;
        let presses: &[u32] = if bit == gamepad::BTN_MISC1 {
            gamepad::quick_access_presses(quick_access(slot.last.kind))
        } else {
            &[bit]
        };
        self.taps.push(pad, presses, Phase::Tap, now);
        Some(pad)
    }

    /// Diffs one batch against the last. `dial_open` is whether the dial is up now; `kind` is
    /// the pad kind the session asked for (`Auto` mirrors the pad). Wire events land in `wire`.
    pub fn step(
        &mut self,
        batch: &[PadSample],
        now: Instant,
        dial_open: bool,
        kind: GamepadType,
        wire: &mut Vec<InputEvent>,
        routed: &mut Vec<Routed>,
    ) {
        wire.extend(self.taps.due(now));
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let pad = index as u8;
            let Some(sample) = batch.iter().find(|s| usize::from(s.slot) == index) else {
                if let Some(mut gone) = slot.take() {
                    wire.extend(self.taps.flush(Some(pad)));
                    gone.let_go(pad, &self.keys, wire, routed);
                    wire.push(remove_event(pad));
                }
                continue;
            };
            let state = slot.get_or_insert_with(|| {
                wire.extend(arrival_event(resolve_kind(kind, sample.kind), pad));
                Slot {
                    last: PadSample {
                        slot: sample.slot,
                        kind: sample.kind,
                        ..PadSample::default()
                    },
                    swallowed: 0,
                    dial: PadDial::with_face(self.face),
                    engine: Engine::new(&self.bindings, Device::Pad),
                }
            });
            let due = state.engine.tick(now);
            state.apply(pad, due, dial_open, &self.keys, wire, routed);
            state.diff(pad, sample, now, dial_open, &self.keys, wire, routed);
        }
    }

    /// The dial opened: release what the host still holds from every pad, the left stick too.
    pub fn dial_opened(&mut self, wire: &mut Vec<InputEvent>) {
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let Some(slot) = slot else { continue };
            let pad = index as u8;
            let sent = slot.dial.opened();
            for bit in BUTTONS.into_iter().filter(|b| sent & b != 0) {
                wire.push(bit_event(bit, false, pad));
            }
            for (axis, value) in [
                (gamepad::AXIS_LS_X, slot.last.lx),
                (gamepad::AXIS_LS_Y, slot.last.ly),
            ] {
                if value != 0 {
                    wire.push(axis_event(axis, 0, pad));
                }
            }
        }
    }

    /// The dial closed: a button still down on a pad stays the dial's until it lifts, and the
    /// host's left stick is centred, so the next sample sends a held one.
    pub fn dial_closed(&mut self) {
        for slot in self.slots.iter_mut().flatten() {
            slot.dial.closed(slot.last.buttons);
            (slot.last.lx, slot.last.ly) = (0, 0);
        }
    }

    /// Unplugs every pad from the host and plugs it in again as `kind`: the dial's Controller
    /// type, for this stream only. The slots stay, so a button held through it is not pressed
    /// again: the A that picked the type would pick the next one, a frame later, until let go.
    pub fn replug_all(&mut self, kind: GamepadType, wire: &mut Vec<InputEvent>) {
        wire.extend(self.taps.flush(None));
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if let Some(slot) = slot {
                let pad = index as u8;
                release_into(pad, slot.dial.take_sent(), &slot.last, wire);
                wire.push(remove_event(pad));
                wire.extend(arrival_event(resolve_kind(kind, slot.last.kind), pad));
            }
        }
    }

    /// Lets go of everything the host and the dial hold and forgets the pads, so the next step
    /// re-declares them. For focus loss and every way out of a stream.
    pub fn release_all(&mut self, wire: &mut Vec<InputEvent>, routed: &mut Vec<Routed>) {
        wire.extend(self.taps.flush(None));
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if let Some(mut gone) = slot.take() {
                gone.let_go(index as u8, &self.keys, wire, routed);
            }
        }
    }
}

/// The kind the host builds for `pad`: the setting, or on Automatic the pad's own kind. A lone
/// Joy-Con has no kind of its own on the wire; the Pro Controller is the nearest whole pad.
pub(crate) fn resolve_kind(setting: GamepadType, pad: PadKind) -> GamepadType {
    match (setting, pad) {
        (GamepadType::Auto, PadKind::JoyConPair) => GamepadType::JoyConPair,
        (GamepadType::Auto, PadKind::SwitchPro | PadKind::JoyConLeft | PadKind::JoyConRight) => {
            GamepadType::SwitchPro
        }
        (GamepadType::Auto, PadKind::DualSense) => GamepadType::DualSense,
        (GamepadType::Auto, PadKind::DualSenseEdge) => GamepadType::DualSenseEdge,
        (setting, _) => setting,
    }
}

/// Whether a pad of this kind has a touchpad to drive the pointer with.
pub(crate) fn has_touchpad(pad: PadKind) -> bool {
    matches!(pad, PadKind::DualSense | PadKind::DualSenseEdge)
}

/// A pad's buttons with each [`CHORDS`] pair replaced by the button it stands for. The pair stays
/// out of the result until each of its buttons lifts, so only a first press can reach the host.
fn fold_chords(swallowed: &mut u32, raw: u32) -> u32 {
    *swallowed &= raw;
    let mut stood_for = 0;
    for (partner, bit) in CHORDS {
        let pair = gamepad::BTN_TOUCHPAD | partner;
        if raw & pair == pair {
            *swallowed |= pair;
            stood_for |= bit;
        }
    }
    (raw & !*swallowed) | stood_for
}

impl Slot {
    /// One sample: button edges through the engine, axes straight on, the left stick aiming
    /// the open dial instead.
    #[allow(clippy::too_many_arguments)]
    fn diff(
        &mut self,
        pad: u8,
        sample: &PadSample,
        now: Instant,
        dial_open: bool,
        keys: &[Shortcut],
        wire: &mut Vec<InputEvent>,
        routed: &mut Vec<Routed>,
    ) {
        let sample = &PadSample {
            buttons: fold_chords(&mut self.swallowed, sample.buttons),
            ..*sample
        };
        let changed = self.last.buttons ^ sample.buttons;
        for bit in BUTTONS.into_iter().filter(|b| changed & b != 0) {
            let ev = if sample.buttons & bit != 0 {
                Event::Press(bit)
            } else {
                Event::Release(bit)
            };
            let out = self.engine.step(ev, now);
            self.apply(pad, out, dial_open, keys, wire, routed);
        }
        let axes = [
            (gamepad::AXIS_LS_X, self.last.lx, sample.lx),
            (gamepad::AXIS_LS_Y, self.last.ly, sample.ly),
            (gamepad::AXIS_RS_X, self.last.rx, sample.rx),
            (gamepad::AXIS_RS_Y, self.last.ry, sample.ry),
        ];
        for (axis, was, is) in axes {
            if was == is {
                continue;
            }
            if axis == gamepad::AXIS_LS_X || axis == gamepad::AXIS_LS_Y {
                // The dial aims with the menu convention, +y down. It follows the stick while
                // closed too, so it opens on where the stick already is.
                let value = if axis == gamepad::AXIS_LS_Y {
                    is.saturating_neg()
                } else {
                    is
                };
                let aim = self
                    .dial
                    .left_stick(axis == gamepad::AXIS_LS_X, value, dial_open);
                if dial_open {
                    routed.extend(aim.map(Routed::Dial));
                    continue;
                }
            }
            wire.push(axis_event(axis, i32::from(is), pad));
        }
        for (axis, was, is) in [
            (gamepad::AXIS_LT, self.last.lt, sample.lt),
            (gamepad::AXIS_RT, self.last.rt, sample.rt),
        ] {
            if was != is {
                wire.push(axis_event(axis, i32::from(is), pad));
            }
        }
        self.last = *sample;
    }

    /// The engine's outputs: a forwarded edge goes to the host or the open dial, a lift
    /// releases what the host or the dial holds, and a fired shortcut runs.
    fn apply(
        &mut self,
        pad: u8,
        out: Vec<Out>,
        dial_open: bool,
        keys: &[Shortcut],
        wire: &mut Vec<InputEvent>,
        routed: &mut Vec<Routed>,
    ) {
        for o in out {
            match o {
                Out::Forward(bit, down) => {
                    let up = self.dial.let_go(bit);
                    routed.extend(up.map(Routed::Release));
                    // That release is the dial's alone.
                    if up.is_some() && !down {
                        continue;
                    }
                    match self.dial.button(bit, down, dial_open) {
                        PadRoute::Forward => wire.push(bit_event(bit, down, pad)),
                        PadRoute::Drop => {}
                        PadRoute::Menu(MenuEvent::Back) => {
                            routed.push(Routed::ToggleDial(Some(pad)));
                        }
                        PadRoute::Menu(ev @ (MenuEvent::Confirm | MenuEvent::Tertiary)) => {
                            routed.push(Routed::Press(ev));
                        }
                        PadRoute::Menu(ev) => routed.push(Routed::Dial(ev)),
                    }
                }
                Out::Lift(bits) => {
                    for bit in bits {
                        routed.extend(self.dial.let_go(bit).map(Routed::Release));
                        if self.dial.lift(bit) {
                            wire.push(bit_event(bit, false, pad));
                        }
                    }
                }
                Out::Fire(action, phase) => fire(Some(pad), &action, phase, keys, wire, routed),
            }
        }
    }

    /// The pad is gone or the stream lets go: a held key combination comes up, and the host
    /// lets go of every button and axis this slot holds there, and the dial of its presses.
    fn let_go(
        &mut self,
        pad: u8,
        keys: &[Shortcut],
        wire: &mut Vec<InputEvent>,
        routed: &mut Vec<Routed>,
    ) {
        routed.extend(self.dial.let_go_all().map(Routed::Release));
        let out = self.engine.flush();
        self.apply(pad, out, false, keys, wire, &mut Vec::new());
        release_into(pad, self.dial.take_sent(), &self.last, wire);
    }
}

/// A fired shortcut on `pad`, or on the keyboard: the dial toggles, a key combination goes down or up on the host
/// ([`key_events`]), a quick action goes to the main thread.
pub(super) fn fire(
    pad: Option<u8>,
    action: &Action,
    phase: Phase,
    keys: &[Shortcut],
    wire: &mut Vec<InputEvent>,
    routed: &mut Vec<Routed>,
) {
    match action {
        Action::Ring => routed.push(Routed::ToggleDial(pad)),
        Action::Slot(SlotId::Shortcut(id)) => {
            let combination = keys.iter().find(|s| s.id == *id);
            wire.extend(combination.map_or_else(Vec::new, |s| key_events(&s.keys, phase)));
        }
        Action::Slot(slot) => routed.extend(RingCommand::for_slot(slot).map(Routed::Command)),
        Action::Unknown(_) => {}
    }
}

/// Releases for `sent`, the buttons the host holds, and centred axes for what `last` held.
fn release_into(pad: u8, sent: u32, last: &PadSample, wire: &mut Vec<InputEvent>) {
    for bit in BUTTONS.into_iter().filter(|b| sent & b != 0) {
        wire.push(bit_event(bit, false, pad));
    }
    let axes = [
        (gamepad::AXIS_LS_X, i32::from(last.lx)),
        (gamepad::AXIS_LS_Y, i32::from(last.ly)),
        (gamepad::AXIS_RS_X, i32::from(last.rx)),
        (gamepad::AXIS_RS_Y, i32::from(last.ry)),
        (gamepad::AXIS_LT, i32::from(last.lt)),
        (gamepad::AXIS_RT, i32::from(last.rt)),
    ];
    for (axis, value) in axes {
        if value != 0 {
            wire.push(axis_event(axis, 0, pad));
        }
    }
}

/// The pads folded into the one sample the shared menu synthesizer steps: buttons OR'd by
/// label (`face`, the wire bits under A, B, X and Y), the stick from whichever is furthest off
/// centre.
pub fn menu_sample(batch: &[PadSample], face: [u32; 4]) -> MenuSample {
    let mut out = MenuSample::default();
    let mut best = -1i64;
    for s in batch {
        let b = |bit: u32| s.buttons & bit != 0;
        let [a, back, x, y] = face;
        for (o, v) in out.buttons.iter_mut().zip([
            b(a),
            b(back),
            b(x),
            b(y),
            b(gamepad::BTN_LB),
            b(gamepad::BTN_RB),
            b(gamepad::BTN_START),
            b(gamepad::BTN_BACK),
        ]) {
            *o |= v;
        }
        for (o, v) in out.triggers.iter_mut().zip([s.lt, s.rt]) {
            *o = (*o).max(i16::from(v) << 7);
        }
        for (o, v) in out.dpad.iter_mut().zip([
            b(gamepad::BTN_DPAD_UP),
            b(gamepad::BTN_DPAD_DOWN),
            b(gamepad::BTN_DPAD_LEFT),
            b(gamepad::BTN_DPAD_RIGHT),
        ]) {
            *o |= v;
        }
        let mag = i64::from(s.lx).pow(2) + i64::from(s.ly).pow(2);
        if mag > best {
            best = mag;
            out.lx = s.lx;
            // The synthesizer reads +y as down; the wire's +y is up.
            out.ly = s.ly.saturating_neg();
        }
    }
    out
}

/// Whether `s` alone makes the menu event `ev`. `false` where a stick halfway back repeats its
/// direction: the synthesizer holds one past the point where a new one starts.
fn makes(s: &PadSample, face: [u32; 4], ev: MenuEvent) -> bool {
    let own = menu_sample(std::slice::from_ref(s), face);
    match ev {
        MenuEvent::Move(dir) => MenuNav::resolve_dir(&own) == Some(dir),
        MenuEvent::Sector(slot) => slot.is_some() && ring_sector(own.lx, own.ly, slot) == slot,
        press => own.holds(press),
    }
}

/// A pad's `PadInfo::id`, by which the console names the one it tests.
pub fn pad_id(s: &PadSample) -> String {
    format!("slot{}", s.slot)
}

/// What the console's input test shows of pad `pad`, or of every pad for `None`: buttons held
/// except `hide`, a trigger past half travel as held, the axes of the pad pushed furthest
/// (sticks -1..1 with +y down, triggers 0..1) and one finger on a touchpad. B held on any pad
/// ends the test.
pub fn pad_test_state(batch: &[PadSample], pad: Option<&str>, hide: u32) -> PadTestState {
    let tested = || (batch.iter()).filter(|s| pad.is_none_or(|p| pad_id(s) == p));
    let mut held = PadTestState::held_names(tested().fold(0, |b, s| b | s.buttons) & !hide);
    for (name, down) in [
        ("LT", tested().any(|s| s.lt > 127)),
        ("RT", tested().any(|s| s.rt > 127)),
    ] {
        if down {
            held.push(name.to_string());
        }
    }
    let stick = |v: i16| (f32::from(v) / 32767.0).clamp(-1.0, 1.0);
    let trigger = |v: u8| f32::from(v) / 255.0;
    let reach = |a: &[f32; 6]| a.iter().map(|v| v * v).sum::<f32>();
    let axes = tested()
        .map(|s| {
            [
                stick(s.lx),
                -stick(s.ly),
                stick(s.rx),
                -stick(s.ry),
                trigger(s.lt),
                trigger(s.rt),
            ]
        })
        .max_by(|a, b| reach(a).total_cmp(&reach(b)))
        .unwrap_or_default();
    let mut axes: Vec<(String, f32)> = (["LX", "LY", "RX", "RY", "LT", "RT"].iter())
        .zip(axes)
        .map(|(name, v)| ((*name).to_string(), v))
        .collect();
    if let Some(finger) = tested().find_map(|s| s.touch.into_iter().flatten().next()) {
        let across = |v: u16| f32::from(v) / 32767.5 - 1.0;
        axes.push(("TouchpadX".to_string(), across(finger.x)));
        axes.push(("TouchpadY".to_string(), across(finger.y)));
    }
    PadTestState {
        held,
        axes,
        leave: (batch.iter()).any(|s| s.buttons & !hide & gamepad::BTN_B != 0),
        ..PadTestState::default()
    }
}

/// The console's pads: menu events, or while its input test runs, readings for that instead.
pub struct MenuPads {
    nav: MenuNav,
    /// The wire bits under the A, B, X and Y labels.
    face: [u32; 4],
    /// The slot of the pad that made the last menu event.
    acted: Option<u8>,
    /// The last reading sent; `None` while the test is off.
    test_last: Option<PadTestState>,
    /// Held as the test began, kept out of it until let go. An A that opened it on a pad whose
    /// A is east is missed by the console's own check for that press, a south A.
    test_hide: u32,
}

impl MenuPads {
    pub fn new(face: [u32; 4]) -> Self {
        Self {
            nav: MenuNav::new(),
            face,
            acted: None,
            test_last: None,
            test_hide: 0,
        }
    }

    /// One poll. While `testing` nothing moves the menu and a changed reading of `pad`, or of
    /// every pad for `None`, comes back; what is still held as the test ends counts as down, not
    /// pressed.
    pub fn poll(
        &mut self,
        batch: &[PadSample],
        testing: bool,
        pad: Option<&str>,
        now: Instant,
        out: &mut Vec<MenuEvent>,
    ) -> Option<PadTestState> {
        if !testing {
            self.test_last = None;
            let first = out.len();
            self.nav.poll(&menu_sample(batch, self.face), now, out);
            for &ev in &out[first..] {
                let pad = batch.iter().find(|s| makes(s, self.face, ev));
                self.acted = pad.map(|s| s.slot).or(self.acted);
            }
            return None;
        }
        self.nav.reset();
        let held = batch.iter().fold(0, |b, s| b | s.buttons);
        if self.test_last.is_none() {
            self.test_hide = held;
        }
        self.test_hide &= held;
        let state = pad_test_state(batch, pad, self.test_hide);
        if self.test_last.as_ref() == Some(&state) {
            return None;
        }
        self.test_last = Some(state.clone());
        Some(state)
    }

    /// The pad that made the last menu event, while it is still in `batch`.
    pub fn acted<'a>(&self, batch: &'a [PadSample]) -> Option<&'a PadSample> {
        batch.iter().find(|s| Some(s.slot) == self.acted)
    }
}

pub fn bit_event(bit: u32, pressed: bool, pad: u8) -> InputEvent {
    let at = (i32::from(pressed), 0);
    event(InputKind::GamepadButton, bit, at, u32::from(pad))
}

/// Sticks in the wire's range and sign (+y up), triggers 0..=255.
pub fn axis_event(axis: u32, value: i32, pad: u8) -> InputEvent {
    event(InputKind::GamepadAxis, axis, (value, 0), u32::from(pad))
}

/// Declares pad `pad`'s kind to the host. `None` for `Auto`: the host's own choice is what it means.
pub fn arrival_event(kind: GamepadType, pad: u8) -> Option<InputEvent> {
    let pref = kind.to_core();
    if pref == punktfunk_core::config::GamepadPref::Auto {
        return None;
    }
    let flags = punktfunk_core::input::encode_gamepad_arrival(pad, 0);
    let code = u32::from(pref.to_u8());
    Some(event(InputKind::GamepadArrival, code, (0, 0), flags))
}

/// Pad `pad` is gone: the host tears its virtual device down.
pub fn remove_event(pad: u8) -> InputEvent {
    let flags = punktfunk_core::input::encode_gamepad_remove(pad, 0);
    event(InputKind::GamepadRemove, 0, (0, 0), flags)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use pf_client_core::menu_nav::MenuDir;
    use pf_client_core::overlay_actions::RingPlatform;
    use pf_client_core::shortcuts::{defaults, resolve, Client, Kind, Trigger, HOLD, TAP_PRESS};
    use punktfunk_core::input::key_vk;

    use super::*;
    use crate::platform::PadTouch;

    /// One key's edge on the wire, by its name.
    fn key(kind: InputKind, name: &str) -> InputEvent {
        let vk = key_vk(name).expect("a known key");
        event(kind, u32::from(vk), (0, 0), 0)
    }

    /// A Switch's labels: its A sits east, the wire's `BTN_B`, and its X north.
    const NX_FACE: [u32; 4] = [
        gamepad::BTN_B,
        gamepad::BTN_A,
        gamepad::BTN_Y,
        gamepad::BTN_X,
    ];
    /// A `DualSense`'s labels sit where the wire's do.
    const PS_FACE: [u32; 4] = [
        gamepad::BTN_A,
        gamepad::BTN_B,
        gamepad::BTN_X,
        gamepad::BTN_Y,
    ];
    /// Minus is Select on the wire.
    const MINUS: u32 = gamepad::BTN_BACK;
    /// L+R+Plus+Minus.
    const NX_EXIT: u32 = gamepad::BTN_LB | gamepad::BTN_RB | gamepad::BTN_START | MINUS;
    const TOUCHPAD: u32 = gamepad::BTN_TOUCHPAD;
    /// `Client::Ps5`'s End stream hold.
    const PS_EXIT: u32 = gamepad::BTN_LB | gamepad::BTN_RB | gamepad::BTN_START | TOUCHPAD;

    fn ring() -> OverlayConfig {
        OverlayConfig::platform_default(RingPlatform::Desktop)
    }

    fn switch() -> PadRouter {
        PadRouter::new(&defaults(Client::Switch, false, ""), &ring(), NX_FACE)
    }

    fn ps5() -> PadRouter {
        PadRouter::new(&resolve("", Client::Ps5, false, ""), &ring(), PS_FACE)
    }

    /// The Shortcuts page names the defaults by the Switch's own buttons.
    #[test]
    fn the_page_lists_the_defaults_in_nintendo_names() {
        let groups = defaults(Client::Switch, false, "").rows(Client::Switch, false);
        let pad = groups
            .iter()
            .find(|g| g.kind == Kind::Pad)
            .expect("a pad group");
        let rows: Vec<String> = pad.items.iter().map(|i| i.keys.to_string()).collect();
        assert_eq!(rows, ["Minus + A", "Hold L + R + Plus + Minus"]);
    }

    fn pad(buttons: u32) -> PadSample {
        PadSample {
            slot: 0,
            kind: PadKind::JoyConPair,
            buttons,
            ..PadSample::default()
        }
    }

    fn dualsense(buttons: u32) -> PadSample {
        PadSample {
            kind: PadKind::DualSense,
            ..pad(buttons)
        }
    }

    fn step(
        router: &mut PadRouter,
        batch: &[PadSample],
        at: Instant,
        open: bool,
    ) -> (Vec<InputEvent>, Vec<Routed>) {
        let (mut wire, mut routed) = (Vec::new(), Vec::new());
        router.step(batch, at, open, GamepadType::Auto, &mut wire, &mut routed);
        (wire, routed)
    }

    #[test]
    fn a_new_pad_arrives_and_presses_go_out_once() {
        for (mut r, sample) in [(switch(), pad as fn(u32) -> PadSample), (ps5(), dualsense)] {
            let t = Instant::now();
            let (wire, _) = step(&mut r, &[sample(0)], t, false);
            assert_eq!(wire.len(), 1);
            assert_eq!(wire[0].kind, InputKind::GamepadArrival);
            let (wire, _) = step(&mut r, &[sample(gamepad::BTN_A)], t, false);
            assert_eq!(wire, [bit_event(gamepad::BTN_A, true, 0)]);
            let (wire, _) = step(&mut r, &[sample(gamepad::BTN_A)], t, false);
            assert!(wire.is_empty(), "a held button is not re-sent");
        }
    }

    #[test]
    fn the_dials_guide_presses_then_lets_go_apart() {
        let mut r = switch();
        let t = Instant::now();
        step(&mut r, &[pad(0)], t, false);
        assert_eq!(
            r.tap(gamepad::BTN_GUIDE, None, t, |_| unreachable!(
                "Guide asks nothing"
            )),
            Some(0)
        );
        let (wire, _) = step(&mut r, &[pad(0)], t, true);
        assert_eq!(
            wire,
            [bit_event(gamepad::BTN_GUIDE, true, 0)],
            "goes out with the dial up"
        );
        let (wire, _) = step(&mut r, &[pad(0)], t + TAP_PRESS / 2, true);
        assert!(wire.is_empty(), "held for a while");
        let (wire, _) = step(&mut r, &[pad(0)], t + TAP_PRESS, false);
        assert_eq!(wire, [bit_event(gamepad::BTN_GUIDE, false, 0)]);
        let (wire, _) = step(&mut r, &[pad(0)], t + TAP_PRESS * 4, false);
        assert!(wire.is_empty(), "once");
    }

    #[test]
    fn quick_access_is_its_button_or_steams_chord() {
        let t = Instant::now();
        let mut r = switch();
        step(&mut r, &[pad(0)], t, false);
        r.tap(gamepad::BTN_MISC1, None, t, |kind| {
            assert_eq!(kind, PadKind::JoyConPair);
            true
        });
        let (wire, _) = step(&mut r, &[pad(0)], t, false);
        assert_eq!(wire, [bit_event(gamepad::BTN_MISC1, true, 0)]);
        let (wire, _) = step(&mut r, &[pad(0)], t + TAP_PRESS, false);
        assert_eq!(wire, [bit_event(gamepad::BTN_MISC1, false, 0)]);

        let mut r = switch();
        step(&mut r, &[pad(0)], t, false);
        r.tap(gamepad::BTN_MISC1, None, t, |_| false);
        let (wire, _) = step(&mut r, &[pad(0)], t, false);
        assert_eq!(wire, [bit_event(gamepad::BTN_GUIDE, true, 0)]);
        let (wire, _) = step(&mut r, &[pad(0)], t + TAP_PRESS, false);
        assert_eq!(
            wire,
            [bit_event(gamepad::BTN_A, true, 0)],
            "A once Guide is held"
        );
        let (wire, _) = step(&mut r, &[pad(0)], t + TAP_PRESS * 2, false);
        assert_eq!(
            wire,
            [
                bit_event(gamepad::BTN_A, false, 0),
                bit_event(gamepad::BTN_GUIDE, false, 0)
            ]
        );
    }

    /// A tap goes to the pad that opened the dial, else the first one the host has.
    #[test]
    fn a_tap_goes_to_the_dials_pad_or_the_first_and_needs_one() {
        let t = Instant::now();
        let mut r = switch();
        assert_eq!(r.tap(gamepad::BTN_GUIDE, None, t, |_| false), None);
        let (wire, _) = step(&mut r, &[], t, false);
        assert!(wire.is_empty());
        let second = PadSample { slot: 2, ..pad(0) };
        let third = PadSample { slot: 3, ..pad(0) };
        step(&mut r, &[second, third], t, false);
        assert_eq!(r.tap(gamepad::BTN_GUIDE, None, t, |_| false), Some(2));
        let (wire, _) = step(&mut r, &[second, third], t, false);
        assert_eq!(wire, [bit_event(gamepad::BTN_GUIDE, true, 2)]);
        let later = t + TAP_PRESS * 4;
        step(&mut r, &[second, third], later, false);
        assert_eq!(
            r.tap(gamepad::BTN_GUIDE, Some(3), later, |_| false),
            Some(3)
        );
        assert_eq!(
            r.tap(gamepad::BTN_GUIDE, Some(1), later, |_| false),
            Some(2),
            "a pad that left gives way to the first"
        );
    }

    #[test]
    fn letting_go_mid_tap_releases_only_what_went_out() {
        let t = Instant::now();
        let mut r = switch();
        step(&mut r, &[pad(0)], t, false);
        r.tap(gamepad::BTN_MISC1, None, t, |_| false);
        step(&mut r, &[pad(0)], t, false);
        let mut wire = Vec::new();
        r.release_all(&mut wire, &mut Vec::new());
        assert_eq!(
            wire,
            [bit_event(gamepad::BTN_GUIDE, false, 0)],
            "A never went down"
        );
        let (wire, _) = step(&mut r, &[], t + TAP_PRESS * 4, false);
        assert!(wire.is_empty(), "nothing left queued");
    }

    #[test]
    fn a_vanished_pad_releases_then_leaves() {
        let mut r = switch();
        let t = Instant::now();
        step(&mut r, &[pad(gamepad::BTN_A)], t, false);
        let (wire, _) = step(&mut r, &[], t, false);
        assert_eq!(wire, [bit_event(gamepad::BTN_A, false, 0), remove_event(0)]);
    }

    /// An edge after the removal would plug the pad in again on the host.
    #[test]
    fn a_vanished_pad_takes_its_tap_along() {
        let mut r = switch();
        let t = Instant::now();
        step(&mut r, &[pad(0)], t, false);
        r.tap(gamepad::BTN_GUIDE, None, t, |_| false);
        step(&mut r, &[pad(0)], t, false);
        let (wire, _) = step(&mut r, &[], t, false);
        let lift = bit_event(gamepad::BTN_GUIDE, false, 0);
        assert_eq!(wire, [lift, remove_event(0)]);
        let (wire, _) = step(&mut r, &[], t + TAP_PRESS, false);
        assert!(wire.is_empty());
    }

    /// Minus + A on a Switch, the touchpad + cross on a `DualSense`: the host gets the first
    /// button and lets go of it, the confirm never reaches it, and the releases stay home.
    #[test]
    fn the_dial_chord_opens_the_dial_and_its_confirm_never_reaches_the_host() {
        let consoles = [
            (
                switch(),
                pad as fn(u32) -> PadSample,
                MINUS,
                NX_FACE[0],
                false,
            ),
            (ps5(), dualsense, TOUCHPAD, gamepad::BTN_A, true),
        ];
        for (mut r, sample, first, confirm, open) in consoles {
            let t = Instant::now();
            step(&mut r, &[sample(0)], t, false);
            let (wire, _) = step(&mut r, &[sample(first)], t, false);
            assert_eq!(wire, [bit_event(first, true, 0)]);
            let (wire, routed) = step(&mut r, &[sample(first | confirm)], t, false);
            assert_eq!(wire, [bit_event(first, false, 0)], "the host lets go");
            assert_eq!(routed, [Routed::ToggleDial(Some(0))]);
            let (wire, routed) = step(&mut r, &[sample(0)], t, open);
            assert!(
                wire.is_empty() && routed.is_empty(),
                "the releases stay home"
            );
        }
    }

    #[test]
    fn the_dial_closes_on_its_chord_and_minus_stays_the_games() {
        let mut r = switch();
        let t = Instant::now();
        step(&mut r, &[pad(0)], t, true);
        let (wire, _) = step(&mut r, &[pad(MINUS)], t, true);
        assert!(wire.is_empty(), "the open dial owns every press");
        let (wire, routed) = step(&mut r, &[pad(MINUS | NX_FACE[0])], t, true);
        assert!(wire.is_empty());
        assert_eq!(routed, [Routed::ToggleDial(Some(0))]);
        r.dial_closed();
        step(&mut r, &[pad(0)], t, false);
        let (wire, _) = step(&mut r, &[pad(MINUS)], t, false);
        assert_eq!(wire, [bit_event(MINUS, true, 0)]);
        let (wire, _) = step(&mut r, &[pad(0)], t, false);
        assert_eq!(
            wire,
            [bit_event(MINUS, false, 0)],
            "a fresh Minus lets go too"
        );
    }

    #[test]
    fn touchpad_with_l3_or_r3_is_select_or_guide_and_the_pair_never_lands_after_it() {
        const LS: u32 = gamepad::BTN_LS_CLICK;
        const RS: u32 = gamepad::BTN_RS_CLICK;
        let mut r = ps5();
        let t = Instant::now();
        step(&mut r, &[dualsense(0)], t, false);
        let (wire, _) = step(&mut r, &[dualsense(TOUCHPAD)], t, false);
        assert_eq!(
            wire,
            [bit_event(TOUCHPAD, true, 0)],
            "alone it is the host's click"
        );
        let (wire, _) = step(&mut r, &[dualsense(TOUCHPAD | LS)], t, false);
        assert_eq!(
            wire,
            [
                bit_event(gamepad::BTN_BACK, true, 0),
                bit_event(TOUCHPAD, false, 0)
            ],
            "Select goes down, the host lets go of the touchpad, L3 never goes"
        );
        let (wire, _) = step(&mut r, &[dualsense(TOUCHPAD)], t, false);
        assert_eq!(
            wire,
            [bit_event(gamepad::BTN_BACK, false, 0)],
            "no click when L3 lifts first"
        );
        let (wire, _) = step(&mut r, &[dualsense(TOUCHPAD | RS)], t, false);
        assert_eq!(wire, [bit_event(gamepad::BTN_GUIDE, true, 0)]);
        let (wire, _) = step(&mut r, &[dualsense(RS)], t, false);
        assert_eq!(
            wire,
            [bit_event(gamepad::BTN_GUIDE, false, 0)],
            "no R3 when the touchpad lifts first"
        );
        let (wire, _) = step(&mut r, &[dualsense(0)], t, false);
        assert!(wire.is_empty(), "the chord's releases stay local");
    }

    #[test]
    fn the_open_dial_takes_presses_and_back_closes_it() {
        let mut r = ps5();
        let t = Instant::now();
        step(&mut r, &[dualsense(0)], t, true);
        let (wire, routed) = step(&mut r, &[dualsense(gamepad::BTN_DPAD_RIGHT)], t, true);
        assert!(wire.is_empty());
        assert_eq!(routed, [Routed::Dial(MenuEvent::Move(MenuDir::Right))]);
        let (wire, routed) = step(&mut r, &[dualsense(gamepad::BTN_B)], t, true);
        assert!(wire.is_empty());
        assert_eq!(routed, [Routed::ToggleDial(Some(0))]);
    }

    /// A and X hold a key down on the keyboard over the stream, so they say when they come up: as they
    /// lift, when the pad goes, and when the stream loses the input.
    #[test]
    fn a_and_x_on_the_open_dial_have_both_edges() {
        use MenuEvent::{Confirm, Tertiary};
        let mut r = ps5();
        let t = Instant::now();
        step(&mut r, &[dualsense(0)], t, true);
        for (bit, ev) in [(gamepad::BTN_A, Confirm), (gamepad::BTN_X, Tertiary)] {
            let (wire, routed) = step(&mut r, &[dualsense(bit)], t, true);
            assert!(wire.is_empty());
            assert_eq!(routed, [Routed::Press(ev)]);
            let (_, routed) = step(&mut r, &[dualsense(bit)], t, true);
            assert!(routed.is_empty(), "it stays down");
            let (wire, routed) = step(&mut r, &[dualsense(0)], t, true);
            assert!(wire.is_empty());
            assert_eq!(routed, [Routed::Release(ev)]);
        }
        step(&mut r, &[dualsense(gamepad::BTN_A)], t, true);
        let (_, routed) = step(&mut r, &[], t, true);
        assert_eq!(routed, [Routed::Release(Confirm)], "the pad is gone");
        step(&mut r, &[dualsense(gamepad::BTN_X)], t, true);
        let (mut wire, mut routed) = (Vec::new(), Vec::new());
        r.release_all(&mut wire, &mut routed);
        assert_eq!(routed, [Routed::Release(Tertiary)], "focus is lost");
    }

    #[test]
    fn the_escape_chord_ends_the_stream_after_its_hold() {
        let mut r = switch();
        let t = Instant::now();
        step(&mut r, &[pad(0)], t, false);
        let (wire, _) = step(&mut r, &[pad(NX_EXIT)], t, false);
        let pressed = [MINUS, gamepad::BTN_START, gamepad::BTN_LB];
        assert_eq!(
            wire,
            pressed.map(|b| bit_event(b, true, 0)),
            "R completes it and waits"
        );
        let (_, routed) = step(
            &mut r,
            &[pad(NX_EXIT)],
            t + Duration::from_millis(500),
            false,
        );
        assert!(routed.is_empty());
        let (wire, routed) = step(&mut r, &[pad(NX_EXIT)], t + HOLD, false);
        assert_eq!(routed, [Routed::Command(RingCommand::EndStream)]);
        assert_eq!(wire, pressed.map(|b| bit_event(b, false, 0)));
        let (_, routed) = step(&mut r, &[pad(NX_EXIT)], t + HOLD * 2, false);
        assert!(routed.is_empty(), "re-arms only after a release");
    }

    #[test]
    fn the_touchpad_exit_chord_ends_the_stream_once_after_its_hold() {
        let mut r = ps5();
        let t = Instant::now();
        let (wire, _) = step(&mut r, &[dualsense(PS_EXIT)], t, false);
        assert!(
            !wire.contains(&bit_event(TOUCHPAD, true, 0)),
            "the completing press waits"
        );
        let (_, routed) = step(
            &mut r,
            &[dualsense(PS_EXIT)],
            t + Duration::from_millis(500),
            false,
        );
        assert!(routed.is_empty());
        let (wire, routed) = step(&mut r, &[dualsense(PS_EXIT)], t + HOLD, false);
        assert_eq!(routed, [Routed::Command(RingCommand::EndStream)]);
        assert!(
            wire.contains(&bit_event(gamepad::BTN_START, false, 0)),
            "the rest of the chord lifts"
        );
        assert!(!wire.contains(&bit_event(TOUCHPAD, true, 0)));
        let (_, routed) = step(&mut r, &[dualsense(PS_EXIT)], t + HOLD * 2, false);
        assert!(routed.is_empty(), "re-arms only after a release");
    }

    #[test]
    fn a_short_escape_chord_is_game_input() {
        let mut r = switch();
        let t = Instant::now();
        step(&mut r, &[pad(0)], t, false);
        step(&mut r, &[pad(NX_EXIT)], t, false);
        let early = t + Duration::from_millis(200);
        let (wire, routed) = step(&mut r, &[pad(NX_EXIT & !gamepad::BTN_RB)], early, false);
        assert_eq!(wire, [bit_event(gamepad::BTN_RB, true, 0)]);
        assert!(routed.is_empty());
        let (wire, _) = step(
            &mut r,
            &[pad(NX_EXIT & !gamepad::BTN_RB)],
            early + TAP_PRESS,
            false,
        );
        assert_eq!(
            wire,
            [bit_event(gamepad::BTN_RB, false, 0)],
            "a tap, its halves apart"
        );
        let (_, routed) = step(
            &mut r,
            &[pad(NX_EXIT & !gamepad::BTN_RB)],
            t + HOLD * 2,
            false,
        );
        assert!(routed.is_empty());
    }

    #[test]
    fn a_held_key_combination_stays_down_until_its_button_lifts() {
        let mut ring = ring();
        ring.shortcuts.push(Shortcut {
            id: "switcher".into(),
            label: String::new(),
            keys: vec!["alt".into(), "tab".into()],
        });
        let hold = |bit, action| Binding {
            trigger: Trigger::Pad {
                buttons: vec![bit],
                hold: true,
            },
            action,
        };
        let bindings = vec![
            hold(MINUS, Action::Slot(SlotId::Shortcut("switcher".into()))),
            // No Guide on this console: X stays the game's.
            hold(gamepad::BTN_X, Action::Slot(SlotId::Guide)),
        ];
        let mut r = PadRouter::new(&Shortcuts { bindings }, &ring, NX_FACE);
        let t = Instant::now();
        step(&mut r, &[pad(0)], t, false);
        let (wire, _) = step(&mut r, &[pad(gamepad::BTN_X)], t, false);
        assert_eq!(wire, [bit_event(gamepad::BTN_X, true, 0)]);
        step(&mut r, &[pad(0)], t, false);
        let (wire, _) = step(&mut r, &[pad(MINUS)], t, false);
        assert!(wire.is_empty(), "held back while the hold is armed");
        let (wire, _) = step(&mut r, &[pad(MINUS)], t + HOLD, false);
        assert_eq!(
            wire,
            [
                key(InputKind::KeyDown, "alt"),
                key(InputKind::KeyDown, "tab")
            ]
        );
        let (wire, _) = step(&mut r, &[pad(0)], t + HOLD * 2, false);
        assert_eq!(
            wire,
            [key(InputKind::KeyUp, "tab"), key(InputKind::KeyUp, "alt")]
        );
    }

    #[test]
    fn a_key_combination_taps_on_the_host_and_an_action_this_console_lacks_is_game_input() {
        let shortcuts = r#"{"v":1,"bindings":[
            {"on":"pad","keys":["touchpad","y"],"do":"shortcut:s1"},
            {"on":"pad","keys":["touchpad","x"],"do":"mic"}]}"#;
        let ring = r#"{"v":2,"shortcuts":[{"id":"s1","keys":["alt","tab"]}]}"#;
        let mut r = PadRouter::new(
            &resolve(shortcuts, Client::Ps5, false, ""),
            &OverlayConfig::parse(ring, RingPlatform::Desktop),
            PS_FACE,
        );
        let t = Instant::now();
        step(&mut r, &[dualsense(TOUCHPAD)], t, false);
        let (wire, _) = step(&mut r, &[dualsense(TOUCHPAD | gamepad::BTN_Y)], t, false);
        assert_eq!(
            wire,
            [
                bit_event(TOUCHPAD, false, 0),
                key(InputKind::KeyDown, "alt"),
                key(InputKind::KeyDown, "tab"),
                key(InputKind::KeyUp, "tab").tap_release(),
                key(InputKind::KeyUp, "alt").tap_release(),
            ]
        );
        let (wire, routed) = step(&mut r, &[dualsense(TOUCHPAD | gamepad::BTN_X)], t, false);
        assert_eq!(
            wire,
            [bit_event(gamepad::BTN_X, true, 0)],
            "the console has no mic"
        );
        assert!(routed.is_empty());
    }

    #[test]
    fn replug_plugs_in_as_the_new_kind_and_a_held_button_stays_held() {
        let mut r = switch();
        let (mut wire, mut routed) = (Vec::new(), Vec::new());
        let now = Instant::now();
        r.step(
            &[pad(gamepad::BTN_A)],
            now,
            false,
            GamepadType::Auto,
            &mut wire,
            &mut routed,
        );
        wire.clear();
        r.replug_all(GamepadType::DualSense, &mut wire);
        let kinds: Vec<InputKind> = wire.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                InputKind::GamepadButton,
                InputKind::GamepadRemove,
                InputKind::GamepadArrival
            ]
        );
        assert_eq!(
            wire[2].code,
            u32::from(GamepadType::DualSense.to_core().to_u8())
        );
        wire.clear();
        r.step(
            &[pad(gamepad::BTN_A)],
            now,
            false,
            GamepadType::DualSense,
            &mut wire,
            &mut routed,
        );
        assert!(
            wire.is_empty() && routed.is_empty(),
            "the held button is not a new press"
        );
    }

    #[test]
    fn release_all_centres_sticks_and_lifts_buttons() {
        let mut r = switch();
        let t = Instant::now();
        let held = PadSample {
            lx: 1000,
            rt: 200,
            ..pad(gamepad::BTN_B)
        };
        step(&mut r, &[held], t, false);
        let mut wire = Vec::new();
        r.release_all(&mut wire, &mut Vec::new());
        assert!(wire.contains(&bit_event(gamepad::BTN_B, false, 0)));
        assert!(wire.contains(&axis_event(gamepad::AXIS_LS_X, 0, 0)));
        assert!(wire.contains(&axis_event(gamepad::AXIS_RT, 0, 0)));
    }

    #[test]
    fn the_dial_takes_a_held_left_stick_from_the_host_until_it_closes() {
        let mut r = ps5();
        let t = Instant::now();
        let held = PadSample {
            lx: 20_000,
            ..dualsense(0)
        };
        step(&mut r, &[held], t, false);
        let mut wire = Vec::new();
        r.dial_opened(&mut wire);
        assert_eq!(
            wire,
            [axis_event(gamepad::AXIS_LS_X, 0, 0)],
            "the host lets go"
        );
        let (wire, routed) = step(
            &mut r,
            &[PadSample {
                ly: -20_000,
                ..held
            }],
            t,
            true,
        );
        assert!(wire.is_empty(), "the open dial keeps the stick");
        assert_eq!(routed.len(), 1, "it aims from both axes at once");
        r.dial_closed();
        let (wire, _) = step(&mut r, &[held], t, false);
        assert_eq!(
            wire,
            [axis_event(gamepad::AXIS_LS_X, 20_000, 0)],
            "the host gets it back"
        );
    }

    /// The menu reads buttons by their labels: on a Switch pad the east A confirms and the
    /// south B backs; on a `DualSense` the south cross confirms.
    #[test]
    fn the_menu_sample_reads_labels_flips_y_and_ors_buttons() {
        let a = PadSample {
            ly: 20_000,
            ..pad(gamepad::BTN_B)
        };
        let b = PadSample {
            slot: 1,
            ..pad(gamepad::BTN_DPAD_LEFT)
        };
        let s = menu_sample(&[a, b], NX_FACE);
        assert!(s.buttons[0] && s.dpad[2]);
        assert_eq!(s.ly, -20_000);
        let s = menu_sample(&[a, b], PS_FACE);
        assert!(!s.buttons[0] && s.buttons[1], "east is Back on a DualSense");
    }

    /// A (east, the wire's `BTN_B`) confirms and B (south) backs in the console.
    #[test]
    fn east_confirms_and_south_backs() {
        let mut nav = MenuNav::new();
        let t = Instant::now();
        let mut out = Vec::new();
        nav.poll(&menu_sample(&[pad(0)], NX_FACE), t, &mut out);
        nav.poll(&menu_sample(&[pad(gamepad::BTN_B)], NX_FACE), t, &mut out);
        nav.poll(&menu_sample(&[pad(0)], NX_FACE), t, &mut out);
        nav.poll(&menu_sample(&[pad(gamepad::BTN_A)], NX_FACE), t, &mut out);
        assert_eq!(out, [MenuEvent::Confirm, MenuEvent::Back]);
    }

    /// ⧉ and the triggers reach the console from every kind of controller, one event a pull, and
    /// name the pad they came from.
    #[test]
    fn view_and_the_triggers_reach_the_console() {
        let t = Instant::now();
        for (face, rest) in [(NX_FACE, pad(0)), (PS_FACE, dualsense(0))] {
            let mut pads = MenuPads::new(face);
            let mut acted = |second: PadSample, ms: u64| {
                let (batch, mut out) = ([rest, PadSample { slot: 1, ..second }], Vec::new());
                pads.poll(&batch, false, None, t + Duration::from_millis(ms), &mut out);
                (out, pads.acted(&batch).map(|s| s.slot))
            };
            acted(rest, 0);
            let view = PadSample {
                buttons: gamepad::BTN_BACK,
                ..rest
            };
            assert_eq!(acted(view, 10), (vec![MenuEvent::View], Some(1)));
            let l2 = |lt| PadSample { lt, ..rest };
            assert_eq!(acted(l2(100), 20).0, []);
            assert_eq!(acted(l2(255), 30), (vec![MenuEvent::PageBack], Some(1)));
            assert_eq!(acted(l2(100), 40).0, [], "held, and no second press");
            let r2 = PadSample { rt: 255, ..rest };
            assert_eq!(acted(r2, 50), (vec![MenuEvent::PageForward], Some(1)));
        }
    }

    /// Wire names (east is `B`), a trigger past half travel held, +y down from the furthest pad.
    #[test]
    fn the_input_test_reads_wire_names_triggers_and_y_down() {
        let a = PadSample {
            ly: 32767,
            rt: 255,
            ..pad(gamepad::BTN_B | gamepad::BTN_PADDLE1)
        };
        let b = PadSample {
            slot: 1,
            lx: 100,
            lt: 100,
            ..pad(gamepad::BTN_DPAD_UP)
        };
        let s = pad_test_state(&[a, b], None, 0);
        assert_eq!(s.held, ["B", "Up", "R4", "RT"]);
        let axis = |n: &str| s.axes.iter().find(|(k, _)| k == n).map(|(_, v)| *v);
        assert_eq!(axis("LY"), Some(-1.0), "the wire's up is the test's -y");
        assert_eq!(axis("RT"), Some(1.0));
        assert_eq!(axis("LX"), Some(0.0), "from the pad pushed furthest");
        assert_eq!(
            pad_test_state(&[a], None, gamepad::BTN_B).held,
            ["R4", "RT"],
            "hidden"
        );
    }

    #[test]
    fn the_test_reading_names_the_touchpad_and_holds_a_trigger_past_half() {
        let a = PadSample {
            ly: 32767,
            lt: 128,
            rt: 127,
            ..dualsense(TOUCHPAD | gamepad::BTN_B)
        };
        let b = PadSample {
            slot: 1,
            rx: 100,
            ..dualsense(gamepad::BTN_PADDLE4)
        };
        let r = pad_test_state(&[a, b], None, 0);
        assert_eq!(r.held, ["B", "Touchpad", "L5", "LT"]);
        let axis = |name: &str| r.axes.iter().find(|(n, _)| n == name).unwrap().1;
        assert_eq!(axis("LY"), -1.0, "the wire's up is the console's -y");
        assert_eq!(axis("RX"), 0.0, "axes come from the pad pushed furthest");
        assert!((axis("LT") - 128.0 / 255.0).abs() < 1e-6);
    }

    /// The test shows the pad it names, finger included; another pad's B only ends it.
    #[test]
    fn the_input_test_reads_the_pad_it_names() {
        let finger = PadTouch {
            x: u16::MAX,
            ..PadTouch::default()
        };
        let named = PadSample {
            slot: 1,
            touch: [None, Some(finger)],
            ..dualsense(TOUCHPAD)
        };
        let other = pad(gamepad::BTN_B);
        let r = pad_test_state(&[other, named], Some("slot1"), 0);
        assert_eq!(r.held, ["Touchpad"]);
        assert!(r.leave);
        assert_eq!(
            r.axes[6..],
            [
                ("TouchpadX".to_string(), 1.0),
                ("TouchpadY".to_string(), -1.0)
            ]
        );
        assert!(!pad_test_state(&[named], Some("slot1"), 0).leave);
    }

    #[test]
    fn the_input_test_takes_the_pads_off_the_menu() {
        let mut pads = MenuPads::new(NX_FACE);
        let t = Instant::now();
        let mut out = Vec::new();
        let [a, b, ..] = NX_FACE;
        pads.poll(&[pad(0)], false, None, t, &mut out);
        pads.poll(&[pad(a)], false, None, t, &mut out);
        assert_eq!(out, [MenuEvent::Confirm]);
        out.clear();
        let first = pads
            .poll(&[pad(a)], true, None, t, &mut out)
            .expect("a first reading");
        assert!(
            first.held.is_empty(),
            "the A that opened the test stays out of it"
        );
        assert!(
            pads.poll(&[pad(a)], true, None, t, &mut out).is_none(),
            "an unchanged reading"
        );
        pads.poll(&[pad(0)], true, None, t, &mut out);
        let lit = pads.poll(&[pad(b | gamepad::BTN_DPAD_DOWN)], true, None, t, &mut out);
        assert_eq!(lit.expect("B lights").held, ["A", "Down"]);
        assert!(out.is_empty(), "no menu moves while the test runs");
        pads.poll(&[pad(b)], false, None, t, &mut out);
        pads.poll(&[pad(0)], false, None, t, &mut out);
        assert!(
            out.is_empty(),
            "the B that left the test does not back out too"
        );
        pads.poll(&[pad(a)], false, None, t, &mut out);
        assert_eq!(out, [MenuEvent::Confirm], "the menu has the pads back");
    }

    /// Buttons, the D-pad and either deflection of the stick name the pad they came from; a
    /// repeat of a stick on its way back stays with the pad that made the move.
    #[test]
    fn the_pad_that_acted_is_named() {
        let mut pads = MenuPads::new(NX_FACE);
        let t = Instant::now();
        let [a, ..] = NX_FACE;
        let mut acted = |first: PadSample, second: PadSample, at: Duration| {
            let (batch, mut out) = ([first, PadSample { slot: 1, ..second }], Vec::new());
            pads.poll(&batch, false, None, t + at, &mut out);
            (out, pads.acted(&batch).map(|s| s.slot))
        };
        let stick = |lx| PadSample { lx, ..pad(0) };
        let right = MenuEvent::Move(MenuDir::Right);
        assert_eq!(acted(pad(0), pad(0), Duration::ZERO), (vec![], None));
        let (out, slot) = acted(pad(0), pad(a), Duration::ZERO);
        assert_eq!((out, slot), (vec![MenuEvent::Confirm], Some(1)));
        let (out, slot) = acted(pad(gamepad::BTN_DPAD_RIGHT), pad(0), Duration::ZERO);
        assert_eq!((out, slot), (vec![right], Some(0)));
        acted(pad(0), pad(0), Duration::ZERO);
        let (out, slot) = acted(pad(0), stick(30_000), Duration::ZERO);
        assert!(out.contains(&right));
        assert_eq!(slot, Some(1));
        let (out, slot) = acted(pad(0), stick(12_000), Duration::from_secs(1));
        assert_eq!((out, slot), (vec![right], Some(1)), "a repeat");
        assert!(pads.acted(&[pad(0)]).is_none(), "the pad left");
    }

    #[test]
    fn automatic_declares_the_pad_in_hand() {
        let auto = |pad| resolve_kind(GamepadType::Auto, pad);
        assert_eq!(auto(PadKind::JoyConPair), GamepadType::JoyConPair);
        assert_eq!(auto(PadKind::JoyConLeft), GamepadType::SwitchPro);
        assert_eq!(auto(PadKind::DualSense), GamepadType::DualSense);
        assert_eq!(auto(PadKind::DualSenseEdge), GamepadType::DualSenseEdge);
        assert_eq!(
            resolve_kind(GamepadType::XboxOne, PadKind::SwitchPro),
            GamepadType::XboxOne
        );
    }
}
